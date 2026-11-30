use rusqlite::{params, Connection};
use serde::Serialize;

pub const WINDOW_MS: i64 = 10_000;
pub const GENERATION_WINDOW_MS: i64 = 3_000;

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveTokenBucket {
    pub timestamp_ms: i64,
    pub total_tokens: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTokenSample {
    pub sampled_at_ms: i64,
    pub window_ms: i64,
    pub buckets: Vec<LiveTokenBucket>,
    pub generation_window_ms: i64,
    pub generation_buckets: Vec<LiveTokenBucket>,
}

pub fn sample_at(connection: &Connection, sampled_at_ms: i64) -> Result<LiveTokenSample, String> {
    let mut statement = connection.prepare(
        "SELECT timestamp_ms, SUM(total_tokens) FROM entries
         WHERE timestamp_ms > ?1 AND timestamp_ms <= ?2
         GROUP BY timestamp_ms ORDER BY timestamp_ms",
    ).map_err(|error| error.to_string())?;
    let buckets = statement.query_map(
        params![sampled_at_ms.saturating_sub(WINDOW_MS), sampled_at_ms],
        |row| Ok(LiveTokenBucket { timestamp_ms: row.get(0)?, total_tokens: row.get(1)? }),
    ).map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    let mut statement = connection.prepare(
        "SELECT (timestamp_ms / 1000) * 1000, SUM(output_tokens) FROM entries
         WHERE agent = 'codex' AND timestamp_ms > ?1 AND timestamp_ms <= ?2 AND output_tokens > 0
         GROUP BY timestamp_ms / 1000 ORDER BY timestamp_ms / 1000",
    ).map_err(|error| error.to_string())?;
    let generation_buckets = statement.query_map(
        params![sampled_at_ms.saturating_sub(GENERATION_WINDOW_MS), sampled_at_ms],
        |row| Ok(LiveTokenBucket { timestamp_ms: row.get(0)?, total_tokens: row.get(1)? }),
    ).map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    Ok(LiveTokenSample {
        sampled_at_ms,
        window_ms: WINDOW_MS,
        buckets,
        generation_window_ms: GENERATION_WINDOW_MS,
        generation_buckets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tokens_fixed_clock_boundaries_sources_and_deduplication() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(
            "CREATE TABLE entries (dedup_key TEXT UNIQUE, agent TEXT, timestamp_ms INTEGER, total_tokens INTEGER, output_tokens INTEGER);
             CREATE INDEX idx_entries_ts ON entries(timestamp_ms);",
        ).unwrap();
        let sampled_at = 1_800_000_000_000_i64;
        for (key, agent, timestamp, tokens, output) in [
            ("first", "claude-code", sampled_at - 9_000, 1_200, 0),
            ("second", "codex", sampled_at - 1_000, 2_000, 400),
            ("yesterday", "codex", sampled_at - 86_400_000, 1_000_000, 1_000_000),
            ("excluded-left", "codex", sampled_at - 10_000, 1_000_000, 1_000_000),
            ("future", "codex", sampled_at + 20_000, 1_000_000, 1_000_000),
            ("first", "claude-code", sampled_at - 9_000, 1_200, 0),
        ] {
            connection.execute("INSERT OR IGNORE INTO entries VALUES (?1, ?2, ?3, ?4, ?5)",
                params![key, agent, timestamp, tokens, output]).unwrap();
        }
        let tokens_at = |timestamp| sample_at(&connection, timestamp).unwrap().buckets
            .iter().map(|bucket| bucket.total_tokens).sum::<i64>() as f64 / 10.0;
        assert_eq!(tokens_at(sampled_at), 320.0);
        assert_eq!(tokens_at(sampled_at + 1_000), 200.0);
        assert_eq!(tokens_at(sampled_at + 9_000), 0.0);
        connection.execute("INSERT INTO entries VALUES ('parallel', 'kimi', ?1, 3, 0)", [sampled_at]).unwrap();
        let sample = sample_at(&connection, sampled_at).unwrap();
        assert_eq!(sample.sampled_at_ms, sampled_at);
        assert_eq!(sample.window_ms, 10_000);
        assert_eq!(sample.generation_window_ms, GENERATION_WINDOW_MS);
        assert_eq!(sample.generation_buckets.iter().map(|bucket| bucket.total_tokens).sum::<i64>(), 400);
        assert_eq!(sample.generation_buckets.len(), 1);
        assert_eq!(sample_at(&connection, sampled_at + 2_000).unwrap().generation_buckets.len(), 0);
        assert_eq!(tokens_at(sampled_at), 320.3);
        let plan: String = connection.query_row(
            "EXPLAIN QUERY PLAN SELECT timestamp_ms, SUM(total_tokens) FROM entries
             WHERE timestamp_ms > ?1 AND timestamp_ms <= ?2 GROUP BY timestamp_ms ORDER BY timestamp_ms",
            params![sampled_at - WINDOW_MS, sampled_at], |row| row.get(3),
        ).unwrap();
        assert!(plan.contains("idx_entries_ts"), "{plan}");
        connection.execute_batch("DROP TABLE entries").unwrap();
        assert!(sample_at(&connection, sampled_at).is_err());
    }
}
