use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

pub const QUIET_PERIOD: Duration = Duration::from_millis(200);
pub const MAX_BATCH_WAIT: Duration = Duration::from_secs(1);

struct BatchWindow {
    started_at: Duration,
    last_event_at: Duration,
}

impl BatchWindow {
    fn remaining(&self, elapsed: Duration) -> Duration {
        let quiet_remaining = QUIET_PERIOD.saturating_sub(elapsed.saturating_sub(self.last_event_at));
        let maximum_remaining = MAX_BATCH_WAIT.saturating_sub(elapsed.saturating_sub(self.started_at));
        quiet_remaining.min(maximum_remaining)
    }
}

pub fn merge_events(receiver: &Receiver<bool>, mut reset: bool) -> bool {
    let started = Instant::now();
    let mut window = BatchWindow { started_at: Duration::ZERO, last_event_at: Duration::ZERO };
    loop {
        let remaining = window.remaining(started.elapsed());
        if remaining.is_zero() {
            return reset;
        }
        match receiver.recv_timeout(remaining) {
            Ok(next_reset) => {
                reset |= next_reset;
                window.last_event_at = started.elapsed();
            }
            Err(_) => return reset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tokens_watcher_quiet_period_and_hard_deadline() {
        let mut window = BatchWindow { started_at: Duration::ZERO, last_event_at: Duration::ZERO };
        assert_eq!(window.remaining(Duration::ZERO), QUIET_PERIOD);
        assert_eq!(window.remaining(QUIET_PERIOD), Duration::ZERO);
        for milliseconds in (100..1_000).step_by(100) {
            window.last_event_at = Duration::from_millis(milliseconds);
        }
        assert_eq!(window.remaining(Duration::from_millis(950)), Duration::from_millis(50));
        assert_eq!(window.remaining(Duration::from_millis(1_000)), Duration::ZERO);
        assert_eq!(window.remaining(Duration::from_secs(30)), Duration::ZERO);
    }

    #[test]
    fn live_tokens_watcher_preserves_reset_and_disconnect() {
        let (sender, receiver) = std::sync::mpsc::channel();
        sender.send(true).unwrap();
        sender.send(false).unwrap();
        drop(sender);
        assert!(merge_events(&receiver, false));
    }

    fn synthetic_line(sequence: usize) -> String {
        serde_json::json!({
            "sessionId": "o2-synthetic",
            "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "requestId": format!("request-{sequence}"),
            "message": {
                "id": format!("message-{sequence}"), "model": "o2-unpriced-synthetic",
                "usage": { "input_tokens": 60, "output_tokens": 40 }
            }
        }).to_string() + "\n"
    }

    fn measure_source_to_commit(continuous: bool) {
        use std::io::Write;
        use notify::{RecursiveMode, Watcher};
        use crate::{adapters, db, live_tokens, pricing::PricingMap};
        let directory = tempfile::tempdir().unwrap();
        let log_directory = directory.path().join("logs");
        std::fs::create_dir(&log_directory).unwrap();
        let source = log_directory.join("synthetic.jsonl");
        let connection = std::sync::Mutex::new(db::open(&directory.path().join("usage.db")).unwrap());
        let pricing = PricingMap::load(None);
        let adapter = adapters::by_agent("claude-code").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
            let reset = event.map(|event| event.kind.is_remove()).unwrap_or(true);
            let _ = sender.send(reset);
        }).unwrap();
        watcher.watch(&log_directory, RecursiveMode::Recursive).unwrap();
        let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer_times = writes.clone();
        let writer_source = source.clone();
        let writer = std::thread::spawn(move || {
            let mut last_line = String::new();
            if continuous {
                for sequence in 0..20 {
                    last_line = synthetic_line(sequence);
                    let written_at = Instant::now();
                    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&writer_source).unwrap();
                    file.write_all(last_line.as_bytes()).unwrap();
                    file.flush().unwrap();
                    drop(file);
                    writer_times.lock().unwrap().push(written_at);
                    std::thread::sleep(Duration::from_millis(100));
                }
            } else {
                let lines = (0..20).map(synthetic_line).collect::<String>();
                let written_at = Instant::now();
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&writer_source).unwrap();
                file.write_all(lines.as_bytes()).unwrap();
                file.flush().unwrap();
                writer_times.lock().unwrap().push(written_at);
                last_line = lines.lines().last().unwrap().to_string() + "\n";
            }
            last_line
        });
        let reset = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!merge_events(&receiver, reset));
        db::scan_sources(&connection, &pricing, [(adapter, source.clone())], |_, _| {}).unwrap();
        let committed_at = Instant::now();
        let first_write = writes.lock().unwrap()[0];
        let first_delay = committed_at.duration_since(first_write);
        let sample = live_tokens::sample_at(&db::lock(&connection), chrono::Utc::now().timestamp_millis()).unwrap();
        let first_tokens = sample.buckets.iter().map(|bucket| bucket.total_tokens).sum::<i64>();
        assert!(first_tokens > 0);
        assert!(first_delay < Duration::from_secs(3), "{first_delay:?}");
        if continuous {
            assert!(!writer.is_finished(), "continuous writes completed before the first commit");
        }
        let duplicate = writer.join().unwrap();
        if let Ok(reset) = receiver.recv_timeout(QUIET_PERIOD) {
            merge_events(&receiver, reset);
        }
        db::scan_sources(&connection, &pricing, [(adapter, source.clone())], |_, _| {}).unwrap();
        let mut file = std::fs::OpenOptions::new().append(true).open(&source).unwrap();
        file.write_all(duplicate.as_bytes()).unwrap();
        file.flush().unwrap();
        db::scan_sources(&connection, &pricing, [(adapter, source.clone())], |_, _| {}).unwrap();
        let final_tokens: i64 = db::lock(&connection).query_row("SELECT SUM(total_tokens) FROM entries", [], |row| row.get(0)).unwrap();
        assert_eq!(final_tokens, 2_000);
        let unchanged = db::scan_sources(&connection, &pricing, [(adapter, source)], |_, _| {}).unwrap();
        assert_eq!(unchanged.files_parsed, 0);
        println!("O2 {} source-write-to-commit={}ms first-window-tokens={} final-deduplicated-tokens={}",
            if continuous { "continuous" } else { "batch" }, first_delay.as_millis(), first_tokens, final_tokens);
    }

    #[test]
    fn live_tokens_watcher_continuous_synthetic_disk_to_commit() {
        measure_source_to_commit(true);
    }

    #[test]
    fn live_tokens_watcher_batch_synthetic_disk_to_commit() {
        measure_source_to_commit(false);
    }


    #[test]
    fn live_tokens_watcher_continuous_events_stop_at_hard_deadline() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let producer = std::thread::spawn(move || {
            for _sequence in 0..75 {
                if sender.send(false).is_err() { break; }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        receiver.recv_timeout(Duration::from_secs(1)).unwrap();
        let started_at = Instant::now();
        assert!(!merge_events(&receiver, false));
        let delay = started_at.elapsed();
        let producer_was_running = !producer.is_finished();
        drop(receiver);
        producer.join().unwrap();
        assert!(producer_was_running);
        assert!(delay >= Duration::from_millis(950), "{delay:?}");
        assert!(delay < Duration::from_millis(1_500), "{delay:?}");
        println!("O2 continuous-event merge hard-cap={}ms", delay.as_millis());
    }

    #[test]
    fn live_tokens_watcher_incomplete_append_recovers_without_recounting() {
        use std::io::Write;
        use crate::{adapters, db, live_tokens, pricing::PricingMap};
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("synthetic.jsonl");
        let connection = std::sync::Mutex::new(db::open(&directory.path().join("usage.db")).unwrap());
        let pricing = PricingMap::load(None);
        let adapter = adapters::by_agent("claude-code").unwrap();
        let next_line = synthetic_line(2);
        let partial = next_line.len() / 2;
        std::fs::write(&source, synthetic_line(1) + &next_line[..partial]).unwrap();
        db::scan_sources(&connection, &pricing, [(adapter, source.clone())], |_, _| {}).unwrap();
        let total = || live_tokens::sample_at(&db::lock(&connection), chrono::Utc::now().timestamp_millis())
            .unwrap().buckets.iter().map(|bucket| bucket.total_tokens).sum::<i64>();
        assert_eq!(total(), 100);
        let mut file = std::fs::OpenOptions::new().append(true).open(&source).unwrap();
        file.write_all(next_line[partial..].as_bytes()).unwrap();
        file.flush().unwrap();
        drop(file);
        db::scan_sources(&connection, &pricing, [(adapter, source.clone())], |_, _| {}).unwrap();
        assert_eq!(total(), 200);
        db::scan_sources(&connection, &pricing, [(adapter, source)], |_, _| {}).unwrap();
        assert_eq!(total(), 200);
    }

}
