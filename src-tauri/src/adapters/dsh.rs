use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::types::UsageRecord;

use super::util::split_env_paths;
use super::ParseResult;

pub const AGENT: &str = "deepseek-harness";

fn session_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("DSH_SESSIONS_DIR")
        .map(|raw| split_env_paths(&raw.to_string_lossy()))
        .filter(|paths| !paths.is_empty())
        .unwrap_or_else(|| {
            dirs::home_dir()
                .map(|home| vec![home.join(".dsh").join("sessions")])
                .unwrap_or_default()
        });
    roots.sort();
    roots.dedup();
    roots
}

pub fn data_dirs() -> Vec<PathBuf> {
    session_roots()
        .into_iter()
        .filter(|path| path.is_dir())
        .collect()
}

pub fn collect_files() -> Vec<PathBuf> {
    collect_files_in(&data_dirs())
}

pub fn collect_files_in(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in dirs {
        super::util::walk_files(
            &root,
            &|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("session.")
                            && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd"))
                    })
            },
            &mut files,
        );
    }
    files.sort();
    files.dedup();
    files
}

fn json_error(path: &Path, line: u64, message: impl std::fmt::Display) -> String {
    format!("{}:{}: {}", path.display(), line, message)
}

fn session_metadata(value: &Value) -> ParseResult<(String, Option<String>)> {
    let version = value.get("version").and_then(Value::as_u64);
    if version != Some(4) {
        return Err(format!("unsupported DSH session format version: {version:?}").into());
    }
    let session_id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or("DSH session header has no valid id")?
        .to_string();
    let project = value.get("cwd").and_then(Value::as_str).and_then(|cwd| {
        Path::new(cwd)
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
    });
    Ok((session_id, project))
}

fn timestamp_ms(value: &Value, path: &Path, line: u64) -> ParseResult<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|time| i64::try_from(time).ok()))
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|time| time.timestamp_millis())
        .ok_or_else(|| {
            json_error(path, line, "event time must be a valid epoch millisecond").into()
        })
}

fn token_count(usage: &Value, field: &str, path: &Path, line: u64) -> ParseResult<u64> {
    usage.get(field).and_then(Value::as_u64).filter(|count| *count <= super::util::MAX_TOKENS).ok_or_else(|| {
        json_error(
            path,
            line,
            format!("usage.{field} must be a non-negative integer no greater than {}", super::util::MAX_TOKENS),
        )
        .into()
    })
}

fn model_name(message: &Value) -> Option<String> {
    let source = message.get("source")?;
    if source.get("kind").and_then(Value::as_str) != Some("model") {
        return None;
    }
    let provider = source.get("provider").and_then(Value::as_str)?;
    let model = source.get("model").and_then(Value::as_str)?;
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    Some(model.to_owned())
}

fn parse_reader<R: BufRead>(mut reader: R, path: &Path) -> ParseResult<Vec<UsageRecord>> {
    let mut line = Vec::new();
    let mut line_number = 0u64;
    let mut session: Option<(String, Option<String>)> = None;
    let mut records = BTreeMap::<u64, UsageRecord>::new();

    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        line_number += 1;
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        let event: Value =
            serde_json::from_slice(&line).map_err(|error| json_error(path, line_number, error))?;
        let event_type = event
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| json_error(path, line_number, "event has no valid type"))?;
        if event_type == "session" {
            if session.is_some() {
                return Err(json_error(path, line_number, "multiple session headers").into());
            }
            session = Some(session_metadata(&event)?);
            continue;
        }
        let (session_id, project) = session
            .as_ref()
            .ok_or_else(|| json_error(path, line_number, "event appears before session header"))?;
        if event_type != "assistant/message" {
            continue;
        }
        let sequence = event
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| json_error(path, line_number, "assistant/message has no valid seq"))?;
        let data = event.get("data").unwrap_or(&Value::Null);
        let usage = data.get("usage").unwrap_or(&Value::Null);
        let message = data.get("message").unwrap_or(&Value::Null);
        let model = model_name(message).ok_or_else(|| {
            json_error(path, line_number, "assistant message has no model source")
        })?;
        let record = UsageRecord {
            agent: AGENT.to_string(),
            project: project.clone().unwrap_or_else(|| "unknown".to_string()),
            session_id: session_id.clone(),
            timestamp_ms: timestamp_ms(
                event.get("time").unwrap_or(&Value::Null),
                path,
                line_number,
            )?,
            model,
            request_count: 1,
            input_tokens: token_count(usage, "inputTokens", path, line_number)?,
            output_tokens: token_count(usage, "outputTokens", path, line_number)?,
            cache_creation_5m: token_count(usage, "cacheWriteTokens", path, line_number)?,
            cache_creation_1h: 0,
            cache_read_tokens: token_count(usage, "cacheReadTokens", path, line_number)?,
            cache_usage_known: true,
            cache_write_tier_known: false,
            cost_usd: None,
            dedup_key: Some(format!("dsh:{session_id}:{sequence}")),
        };
        if let Some(previous) = records.get(&sequence) {
            if previous.dedup_key != record.dedup_key
                || previous.model != record.model
                || previous.input_tokens != record.input_tokens
                || previous.output_tokens != record.output_tokens
                || previous.timestamp_ms != record.timestamp_ms
                || previous.cache_creation_5m != record.cache_creation_5m
                || previous.cache_read_tokens != record.cache_read_tokens
            {
                return Err(json_error(
                    path,
                    line_number,
                    "conflicting duplicate session sequence",
                )
                .into());
            }
            continue;
        }
        records.insert(sequence, record);
    }

    if session.is_none() {
        return Err(format!("{}: missing DSH session header", path.display()).into());
    }
    Ok(records.into_values().collect())
}

pub fn parse_file(path: &Path) -> ParseResult<Vec<UsageRecord>> {
    let file = File::open(path)?;
    let is_zstd = path.extension().and_then(|extension| extension.to_str()) == Some("zstd");
    if is_zstd {
        let decoder = zstd::stream::read::Decoder::new(file)?;
        parse_reader(BufReader::new(decoder), path)
    } else {
        parse_reader(BufReader::new(file), path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    const FIXTURE: &str = include_str!("../../tests/fixtures/dsh/session.v4.jsonl");

    #[test]
    fn parses_model_usage_and_deduplicates_replayed_events() {
        let records =
            parse_reader(Cursor::new(FIXTURE.as_bytes()), Path::new("fixture.jsonl")).unwrap();

        assert_eq!(records.len(), 3);
        assert_eq!(
            records
                .iter()
                .map(|record| record.input_tokens)
                .collect::<Vec<_>>(),
            vec![20, 20, 30]
        );
        assert_eq!(records[0].cache_read_tokens, 80);
        assert_eq!(records[0].cache_creation_5m, 7);
        assert_eq!(records[0].timestamp_ms, 1_760_000_001_000);
        assert_eq!(records[0].project, "project");
        assert_eq!(
            records[0].dedup_key.as_deref(),
            Some("dsh:fixture-session:1")
        );
        assert_ne!(records[0].dedup_key, records[1].dedup_key);
    }

    #[test]
    fn reads_zstandard_stream_without_loading_whole_file() {
        let mut encoder = zstd::stream::Encoder::new(Vec::new(), 0).unwrap();
        encoder.write_all(FIXTURE.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let decoder = zstd::stream::read::Decoder::new(Cursor::new(compressed)).unwrap();
        let records = parse_reader(BufReader::new(decoder), Path::new("fixture.zstd")).unwrap();

        assert_eq!(records.len(), 3);
        assert_eq!(records[2].output_tokens, 5);
    }

    #[test]
    fn rejects_unsupported_versions_and_conflicting_replays() {
        let unsupported = FIXTURE.replace("\"version\":4", "\"version\":3");
        assert!(parse_reader(Cursor::new(unsupported), Path::new("old.jsonl")).is_err());

        let conflict = FIXTURE.replacen("\"inputTokens\":20", "\"inputTokens\":21", 1);
        assert!(parse_reader(Cursor::new(conflict), Path::new("conflict.jsonl")).is_err());
    }

    #[test]
    fn rejects_token_counts_above_maximum_without_emitting_records() {
        let oversized = FIXTURE.replace("\"inputTokens\":20", "\"inputTokens\":18446744073709551615");
        assert!(parse_reader(Cursor::new(oversized), Path::new("oversized.jsonl")).is_err());
    }

}
