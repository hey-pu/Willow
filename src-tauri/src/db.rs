use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

use chrono::{Local, TimeZone};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::adapters::{self, copilot, jsonl, AdapterDef};
use crate::cost::{calculate_cost, calculate_cost_with, TokenCounts};
use crate::pricing::PricingMap;
use crate::types::UsageRecord;

const SCHEMA_VERSION: i64 = 7;

/// Lock a mutex even if a panicking thread poisoned it: every write here
/// is transactional, so the data behind it is still consistent.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn open(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if version > SCHEMA_VERSION {
        return Err(format!("Unsupported Willow database version {version}"));
    }
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "willow_fold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |context| Ok(context.get::<String>(0)?.to_lowercase()),
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS entries (
           id INTEGER PRIMARY KEY,
           dedup_key TEXT UNIQUE,
           file_path TEXT NOT NULL,
           agent TEXT NOT NULL,
           project TEXT NOT NULL,
           session_id TEXT NOT NULL,
           timestamp_ms INTEGER NOT NULL,
           date_local TEXT NOT NULL,
           model TEXT NOT NULL,
           input_tokens INTEGER NOT NULL,
           output_tokens INTEGER NOT NULL,
           cache_creation_5m INTEGER NOT NULL,
           cache_creation_1h INTEGER NOT NULL,
           cache_read_tokens INTEGER NOT NULL,
           cache_usage_known INTEGER NOT NULL DEFAULT 0,
           cache_write_tier_known INTEGER NOT NULL DEFAULT 0,
           total_tokens INTEGER NOT NULL,
           request_count INTEGER NOT NULL DEFAULT 1,
           cost_usd REAL,
           calculated_cost REAL NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_entries_ts ON entries(timestamp_ms);
         CREATE INDEX IF NOT EXISTS idx_entries_date ON entries(date_local);
         CREATE INDEX IF NOT EXISTS idx_entries_file ON entries(file_path);
         CREATE INDEX IF NOT EXISTS idx_entries_session ON entries(agent, session_id);
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS copilot_shutdown_coverage (
           file_path TEXT NOT NULL, session_id TEXT NOT NULL, model TEXT NOT NULL,
           tokens_through INTEGER, requests_through INTEGER,
           PRIMARY KEY (file_path, session_id, model)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS codex_copies (
           path TEXT NOT NULL, dedup_key TEXT NOT NULL, PRIMARY KEY (path, dedup_key)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_codex_copies_key ON codex_copies(dedup_key);",
    )
    .map_err(|e| e.to_string())?;

    if version < 5 {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let has_count: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries') WHERE name = 'request_count')",
            [], |row| row.get(0),
        ).map_err(|e| e.to_string())?;
        if !has_count {
            tx.execute_batch(
                "ALTER TABLE entries ADD COLUMN request_count INTEGER NOT NULL DEFAULT 1",
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute_batch(
            "DROP TABLE IF EXISTS scanned_files;
             INSERT OR IGNORE INTO copilot_shutdown_coverage
             SELECT file_path, session_id, model, MAX(CASE WHEN total_tokens > 0 THEN timestamp_ms END), MAX(timestamp_ms)
             FROM entries WHERE agent = 'copilot' AND dedup_key GLOB 'copilot:shutdown:*'
             GROUP BY file_path, session_id, model;
             DELETE FROM meta WHERE key = 'pricing_fingerprint';
             PRAGMA user_version = 5;",
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    if version < 7 {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let has_cache_metadata: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries')
                 WHERE name = 'cache_usage_known')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !has_cache_metadata {
            tx.execute_batch(
                "ALTER TABLE entries ADD COLUMN cache_usage_known INTEGER NOT NULL DEFAULT 0",
            )
            .map_err(|e| e.to_string())?;
        }
        let has_write_tier: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries')
             WHERE name='cache_write_tier_known')", [], |row| row.get(0),
        ).map_err(|e| e.to_string())?;
        if !has_write_tier {
            tx.execute_batch(
                "ALTER TABLE entries ADD COLUMN cache_write_tier_known INTEGER NOT NULL DEFAULT 0",
            ).map_err(|e| e.to_string())?;
        }
        let has_scanned_files: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='scanned_files')",
            [],
            |row| row.get(0),
        ).map_err(|e| e.to_string())?;
        if has_scanned_files {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS cache_metadata_rescans (path TEXT PRIMARY KEY NOT NULL);
                 INSERT OR IGNORE INTO cache_metadata_rescans(path) SELECT path FROM scanned_files;",
            ).map_err(|e| e.to_string())?;
        }
        tx.execute_batch("PRAGMA user_version = 7;").map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS scanned_files (
           path TEXT PRIMARY KEY,
           agent TEXT NOT NULL,
           mtime_ms INTEGER NOT NULL,
           size INTEGER NOT NULL,
           -- incremental parsing: bytes consumed, hash of the bytes just
           -- before that offset, and the adapter's resume state
           parsed_bytes INTEGER NOT NULL DEFAULT 0,
           tail_hash INTEGER,
           state TEXT
         );
         CREATE TABLE IF NOT EXISTS pending_rescans (path TEXT PRIMARY KEY NOT NULL);
         CREATE TABLE IF NOT EXISTS cache_metadata_rescans (path TEXT PRIMARY KEY NOT NULL);
         CREATE TABLE IF NOT EXISTS source_diagnostics (
           agent TEXT PRIMARY KEY,
           last_scan_ms INTEGER NOT NULL,
           last_success_ms INTEGER,
           file_count INTEGER NOT NULL,
           reason TEXT
         );",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStats {
    pub files_total: usize,
    pub files_parsed: usize,
    pub files_removed: usize,
    pub entries_inserted: usize,
    /// Stored entries whose cost changed because prices changed.
    pub entries_repriced: usize,
    pub duration_ms: u128,
}

impl ScanStats {
    /// Whether anything visible may have changed.
    pub fn changed(&self) -> bool {
        self.files_parsed > 0 || self.files_removed > 0 || self.entries_repriced > 0
    }
}

/// A file discovered on disk during the scan, with its stat metadata.
struct FileMeta {
    adapter: &'static AdapterDef,
    path: String,
    file: PathBuf,
    mtime_ms: i64,
    size: i64,
}

/// Cached scan state of one file.
struct Known {
    mtime_ms: i64,
    size: i64,
    parsed_bytes: i64,
    tail_hash: Option<i64>,
    state: Option<String>,
}

/// Pure diff of the on-disk file list against the cached scan state:
/// returns indices (into `current`) of changed/new files plus the paths
/// of files that disappeared since the last scan.
fn diff_files(
    current: &[FileMeta],
    known: &HashMap<String, (i64, i64)>,
) -> (Vec<usize>, Vec<String>) {
    let current_paths: HashSet<&str> = current.iter().map(|f| f.path.as_str()).collect();
    let changed = current
        .iter()
        .enumerate()
        .filter(|(_, f)| known.get(&f.path) != Some(&(f.mtime_ms, f.size)))
        .map(|(i, _)| i)
        .collect();
    let deleted = known
        .keys()
        .filter(|p| !current_paths.contains(p.as_str()))
        .cloned()
        .collect();
    (changed, deleted)
}

/// Agents whose files dedup against each other at parse time (Copilot
/// drops OTel rows that a later `session.shutdown` snapshot in another
/// file already covers). When any of their files changes, all of them
/// are re-parsed so those cross-file decisions are re-made.
const CROSS_FILE_AGENTS: &[&str] = &[adapters::copilot::AGENT];

fn expand_cross_file_agents(
    current: &[FileMeta],
    changed: &mut Vec<usize>,
    pending: &HashSet<String>,
) -> HashSet<&'static str> {
    let touched: HashSet<&str> = changed
        .iter()
        .map(|&i| current[i].adapter.agent)
        .filter(|a| CROSS_FILE_AGENTS.contains(a))
        .collect();
    if touched.is_empty() && pending.is_empty() {
        return touched;
    }
    let already: HashSet<usize> = changed.iter().copied().collect();
    changed.extend(
        current
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                !already.contains(i)
                    && (touched.contains(f.adapter.agent) || pending.contains(&f.path))
            })
            .map(|(i, _)| i),
    );
    touched
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Stat a source file. SQLite sources in WAL mode (OpenCode, Kilo, ...)
/// write new rows to `<db>-wal` and only touch the main file at
/// checkpoints, so the WAL's size and mtime are folded in.
fn stat_source(file: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(file).ok()?;
    let mut mtime = mtime_ms(&meta);
    let mut size = meta.len() as i64;
    let is_jsonl = file
        .extension()
        .is_some_and(|e| e == "jsonl" || e == "json");
    if !is_jsonl {
        let mut wal = file.as_os_str().to_owned();
        wal.push("-wal");
        if let Ok(w) = std::fs::metadata(PathBuf::from(wal)) {
            mtime = mtime.max(mtime_ms(&w));
            size += w.len() as i64;
        }
    }
    Some((mtime, size))
}

/// How many changed files to parse before pausing to write them out in
/// one transaction. Bounds both memory (parsed records held in RAM) and
/// how long the connection lock is held per batch.
const WRITE_CHUNK: usize = 32;

/// Parse output for one file, ready to write.
struct Parsed<'a> {
    fm: &'a FileMeta,
    /// Replace the file's rows (full parse) or add to them (append).
    full: bool,
    records: Vec<(UsageRecord, f64)>,
    parsed_bytes: i64,
    tail_hash: Option<i64>,
    state: Option<String>,
    coverage: Option<copilot::SessionCoverage>,
    metadata_only: bool,
}

type CopilotHistory = HashMap<String, HashMap<String, copilot::ShutdownCoverage>>;

fn historical_copilot_coverage(
    conn: &Connection,
    present: &HashSet<&str>,
) -> rusqlite::Result<CopilotHistory> {
    let mut stmt = conn.prepare(
        "SELECT c.file_path, c.session_id, c.model, c.tokens_through, c.requests_through
         FROM copilot_shutdown_coverage c
         WHERE NOT EXISTS (SELECT 1 FROM scanned_files s WHERE s.path = c.file_path)",
    )?;
    let mut rows = stmt.query([])?;
    let mut history = CopilotHistory::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if present.contains(path.as_str()) {
            continue;
        }
        let coverage = history
            .entry(row.get(1)?)
            .or_default()
            .entry(row.get(2)?)
            .or_default();
        coverage.tokens_through = coverage.tokens_through.max(row.get(3)?);
        coverage.requests_through = coverage.requests_through.max(row.get(4)?);
    }
    Ok(history)
}

/// Incremental scan: re-parse only files whose mtime/size changed (and
/// for append-only logs only the bytes appended since last time), dedup
/// via UNIQUE(dedup_key) with "more tokens wins" conflict resolution
/// (ccusage replace strategy). Re-prices stored usage first when prices
/// changed. `on_progress(done, total)` is invoked per parsed file.
///
/// Takes the connection *mutex* rather than the connection: directory
/// walking and file parsing (the slow parts) run without the lock, so
/// UI queries and tray updates stay responsive during a scan. Callers
/// must serialize whole scans via `AppState.scan_lock`.
pub fn scan_all(
    conn: &Mutex<Connection>,
    pricing: &PricingMap,
    on_progress: impl FnMut(usize, usize),
) -> Result<ScanStats, String> {
    let sources = adapters::ALL.iter().flat_map(|adapter| {
        (adapter.collect_files)()
            .into_iter()
            .map(move |file| (adapter, file))
    });
    scan_sources(conn, pricing, sources, on_progress)
}

pub fn scan_with_sources(
    conn: &Mutex<Connection>,
    pricing: &PricingMap,
    custom_dirs: &std::collections::BTreeMap<String, Vec<PathBuf>>,
    on_progress: impl FnMut(usize, usize),
) -> Result<ScanStats, String> {
    scan_with_adapters(conn, pricing, custom_dirs, adapters::ALL, on_progress)
}

fn scan_with_adapters(
    conn: &Mutex<Connection>,
    pricing: &PricingMap,
    custom_dirs: &std::collections::BTreeMap<String, Vec<PathBuf>>,
    adapters: &'static [AdapterDef],
    on_progress: impl FnMut(usize, usize),
) -> Result<ScanStats, String> {
    let mut seen = HashSet::new();
    let sources = adapters.iter().flat_map(|adapter| {
        let dirs = custom_dirs.get(adapter.agent).into_iter().flatten().cloned()
            .filter_map(|dir| std::fs::canonicalize(&dir).ok())
            .collect::<HashSet<_>>().into_iter().collect::<Vec<_>>();
        let mut files = (adapter.collect_files)();
        files.extend(adapters::collect_files_in(adapter.agent, &dirs));
        files.into_iter().map(move |file| (adapter, file))
    }).filter(|(_, file)| {
        let canonical = std::fs::canonicalize(file).unwrap_or_else(|_| file.clone());
        seen.insert(canonical)
    }).collect::<Vec<_>>();
    let mut errors = HashMap::new();
    for adapter in adapters {
        for dir in (adapter.data_dirs)().into_iter()
            .chain(custom_dirs.get(adapter.agent).into_iter().flatten().cloned())
        {
            if let Err(error) = check_source_directory(&dir) {
                errors.insert(adapter.agent.to_string(), error);
            }
        }
    }
    scan_sources_inner(conn, pricing, sources, on_progress, true, Some(errors))
}

fn check_source_directory(dir: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        let kind = entry.file_type().map_err(|error| format!("{}: {error}", entry.path().display()))?;
        if kind.is_dir() {
            check_source_directory(&entry.path())?;
        }
    }
    Ok(())
}

pub(crate) fn scan_sources(
    conn: &Mutex<Connection>,
    pricing: &PricingMap,
    sources: impl IntoIterator<Item = (&'static AdapterDef, PathBuf)>,
    on_progress: impl FnMut(usize, usize),
) -> Result<ScanStats, String> {
    scan_sources_inner(conn, pricing, sources, on_progress, false, None)
}

fn scan_sources_inner(
    conn: &Mutex<Connection>,
    pricing: &PricingMap,
    sources: impl IntoIterator<Item = (&'static AdapterDef, PathBuf)>,
    mut on_progress: impl FnMut(usize, usize),
    preserve_missing: bool,
    mut diagnostics: Option<HashMap<String, String>>,
) -> Result<ScanStats, String> {
    let started = std::time::Instant::now();
    let mut stats = ScanStats {
        entries_repriced: reprice_if_needed(conn, pricing)?,
        ..Default::default()
    };

    // Phase A (lock-free): walk every agent's directories and stat files.
    let mut current: Vec<FileMeta> = Vec::new();
    let mut unavailable = HashSet::new();
    for (adapter, file) in sources {
        let path = file.to_string_lossy().into_owned();
        if let Some((mtime_ms, size)) = stat_source(&file) {
            current.push(FileMeta {
                adapter,
                path,
                file,
                mtime_ms,
                size,
            });
        } else {
            if let Some(errors) = diagnostics.as_mut() {
                errors.insert(adapter.agent.to_string(), format!("Cannot read {}", file.display()));
            }
            unavailable.insert(path);
        }
    }
    stats.files_total = current.len() + unavailable.len();
    let present: HashSet<&str> = current
        .iter()
        .map(|f| f.path.as_str())
        .chain(unavailable.iter().map(String::as_str))
        .collect();
    let mut codex_locations = HashMap::new();
    for path in current
        .iter()
        .filter(|f| f.adapter.agent == adapters::codex::AGENT)
        .map(|f| &f.file)
    {
        if let Some(location) = codex_location(path) {
            *codex_locations.entry(location).or_insert(0usize) += 1;
        }
    }

    // Phase B (short lock): load the cached scan state in one query,
    // diff, and forget files that disappeared. Their entries are kept:
    // agents prune old logs (Claude Code after 30 days by default), and
    // that history should stay in the dashboard.
    let (changed, mut known, metadata_pending, stamps) = {
        let guard = lock(conn);
        let known: HashMap<String, Known> = {
            let mut stmt = guard
                .prepare(
                    "SELECT path, mtime_ms, size, parsed_bytes, tail_hash, state FROM scanned_files",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        Known {
                            mtime_ms: row.get(1)?,
                            size: row.get(2)?,
                            parsed_bytes: row.get(3)?,
                            tail_hash: row.get(4)?,
                            state: row.get(5)?,
                        },
                    ))
                })
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|e| e.to_string())?
        };
        let stamps: HashMap<String, (i64, i64)> = known
            .iter()
            .map(|(p, k)| (p.clone(), (k.mtime_ms, k.size)))
            .collect();
        let (mut changed, mut deleted) = diff_files(&current, &stamps);
        deleted.retain(|path| !unavailable.contains(path));
        if preserve_missing {
            deleted.clear();
        }
        let pending = {
            let mut stmt = guard
                .prepare("SELECT path FROM pending_rescans")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<HashSet<_>>>()
                .map_err(|e| e.to_string())?
        };
        let touched = expand_cross_file_agents(&current, &mut changed, &pending);
        let metadata_pending = {
            let mut stmt = guard
                .prepare("SELECT path FROM cache_metadata_rescans")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<rusqlite::Result<HashSet<_>>>()
                .map_err(|e| e.to_string())?
        };
        let already: HashSet<usize> = changed.iter().copied().collect();
        changed.extend(current.iter().enumerate().filter(|(index, file)| {
            !already.contains(index) && metadata_pending.contains(&file.path)
        }).map(|(index, _)| index));
        if !deleted.is_empty() || !touched.is_empty() {
            let mut guard = guard;
            let tx = guard.transaction().map_err(|e| e.to_string())?;
            for agent in touched {
                tx.execute(
                    "INSERT OR IGNORE INTO pending_rescans(path) SELECT path FROM scanned_files WHERE agent = ?",
                    [agent],
                ).map_err(|e| e.to_string())?;
            }
            for gone in &deleted {
                tx.execute("DELETE FROM pending_rescans WHERE path = ?", [gone])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM cache_metadata_rescans WHERE path = ?", [gone])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM scanned_files WHERE path = ?1", params![gone])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM codex_copies WHERE path = ?", [gone])
                    .map_err(|e| e.to_string())?;
            }
            for gone in &deleted {
                tx.execute(
                    "UPDATE entries SET file_path = (SELECT MIN(path) FROM codex_copies WHERE dedup_key = entries.dedup_key)
                     WHERE file_path = ? AND agent IN ('codex','deepseek-harness') AND EXISTS (
                       SELECT 1 FROM codex_copies WHERE dedup_key = entries.dedup_key
                     )", [gone],
                ).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            stats.files_removed = deleted.len();
        }
        (changed, known, metadata_pending, stamps)
    };

    let history = if changed.iter().any(|&i| {
        current[i].adapter.agent == copilot::AGENT
            && !copilot::is_session_state_file(&current[i].file)
    }) {
        historical_copilot_coverage(&lock(conn), &present).map_err(|e| e.to_string())?
    } else {
        CopilotHistory::new()
    };

    // Phases C+D, chunked: parse a batch of files without the lock, then
    // take the lock briefly to write the whole batch in one transaction.
    let total_changed = changed.len();
    let mut done = 0usize;
    let mut successfully_read = HashSet::new();
    for chunk in changed.chunks(WRITE_CHUNK) {
        let mut batch: Vec<Parsed> = Vec::with_capacity(chunk.len());
        for &idx in chunk {
            let fm = &current[idx];
            let refresh_metadata = metadata_pending.contains(&fm.path)
                && stamps.get(&fm.path) == Some(&(fm.mtime_ms, fm.size))
                && fm.adapter.agent != copilot::AGENT;
            match parse_one(fm, known.remove(&fm.path), pricing, &history, refresh_metadata) {
                Ok(parsed) => batch.push(parsed),
                Err(error) => {
                    if let Some(errors) = diagnostics.as_mut() {
                        errors.insert(fm.adapter.agent.to_string(), error);
                    }
                }
            }
            done += 1;
            on_progress(done, total_changed);
        }

        let mut guard = lock(conn);
        let tx = guard.transaction().map_err(|e| e.to_string())?;
        let mut committed_files = Vec::new();
        for p in &batch {
            if p.fm.adapter.agent == adapters::dsh::AGENT {
                if let Some(error) = dsh_copy_conflict(&tx, p)? {
                    if let Some(errors) = diagnostics.as_mut() {
                        errors.insert(p.fm.adapter.agent.to_string(), error);
                    }
                    continue;
                }
            }
            if p.metadata_only {
                for (record, _) in &p.records {
                    if let Some(key) = &record.dedup_key {
                        tx.execute(
                            "UPDATE entries SET cache_usage_known=?2,cache_write_tier_known=?8 WHERE dedup_key=?1
                             AND input_tokens=?3 AND output_tokens=?4 AND cache_creation_5m=?5
                             AND cache_creation_1h=?6 AND cache_read_tokens=?7",
                            params![key, record.cache_usage_known, record.input_tokens, record.output_tokens,
                                record.cache_creation_5m, record.cache_creation_1h, record.cache_read_tokens,
                                record.cache_write_tier_known],
                        ).map_err(|error| error.to_string())?;
                    }
                }
                tx.execute("DELETE FROM cache_metadata_rescans WHERE path = ?", [&p.fm.path])
                    .map_err(|error| error.to_string())?;
                committed_files.push(p);
                continue;
            }
            if let Some(coverage) = &p.coverage {
                tx.execute(
                    "DELETE FROM copilot_shutdown_coverage WHERE file_path = ?",
                    [&p.fm.path],
                )
                .map_err(|e| e.to_string())?;
                let mut insert = tx.prepare_cached(
                    "INSERT INTO copilot_shutdown_coverage (file_path, session_id, model, tokens_through, requests_through)
                     VALUES(?,?,?,?,?)",
                ).map_err(|e| e.to_string())?;
                for (model, through) in &coverage.models {
                    insert
                        .execute(params![
                            p.fm.path,
                            coverage.session_id,
                            model,
                            through.tokens_through,
                            through.requests_through
                        ])
                        .map_err(|e| e.to_string())?;
                }
            }
            if p.fm.adapter.agent == adapters::codex::AGENT {
                let unique_location = codex_location(&p.fm.file)
                    .is_some_and(|location| codex_locations.get(&location) == Some(&1));
                reconcile_codex(&tx, p, unique_location).map_err(|e| e.to_string())?;
            } else if p.fm.adapter.agent == adapters::dsh::AGENT {
                reconcile_source_copies(&tx, p, "dsh:*").map_err(|e| e.to_string())?;
            } else if p.full {
                tx.execute(
                    "DELETE FROM entries WHERE file_path = ?1",
                    params![p.fm.path],
                )
                .map_err(|e| e.to_string())?;
            }
            for (rec, cost) in &p.records {
                let written = insert_record(&tx, &p.fm.path, rec, *cost)?;
                stats.entries_inserted += written;
                if written == 0 && matches!(rec.agent.as_str(), adapters::codex::AGENT | adapters::dsh::AGENT) {
                    if let Some(key) = rec.dedup_key.as_deref() {
                        remember_source_copy(&tx, key, &p.fm.path, &present)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            tx.execute(
                "INSERT INTO scanned_files (path, agent, mtime_ms, size, parsed_bytes, tail_hash, state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(path) DO UPDATE SET mtime_ms = excluded.mtime_ms,
                   size = excluded.size, parsed_bytes = excluded.parsed_bytes,
                   tail_hash = excluded.tail_hash, state = excluded.state",
                params![
                    p.fm.path,
                    p.fm.adapter.agent,
                    p.fm.mtime_ms,
                    p.fm.size,
                    p.parsed_bytes,
                    p.tail_hash,
                    p.state
                ],
            )
            .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM pending_rescans WHERE path = ?", [&p.fm.path])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM cache_metadata_rescans WHERE path = ?", [&p.fm.path])
                .map_err(|e| e.to_string())?;
            committed_files.push(p);
        }
        tx.commit().map_err(|e| e.to_string())?;
        stats.files_parsed += committed_files.len();
        for parsed in committed_files {
            successfully_read.insert(parsed.fm.adapter.agent);
        }
    }

    if let Some(errors) = diagnostics {
        let now = chrono::Utc::now().timestamp_millis();
        let guard = lock(conn);
        for adapter in adapters::ALL {
            let count = current.iter().filter(|file| file.adapter.agent == adapter.agent).count();
            let reason = errors.get(adapter.agent);
            let success = successfully_read.contains(adapter.agent).then_some(now);
            guard.execute(
                "INSERT INTO source_diagnostics(agent,last_scan_ms,last_success_ms,file_count,reason)
                 VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(agent) DO UPDATE SET last_scan_ms=excluded.last_scan_ms,
                 last_success_ms=COALESCE(excluded.last_success_ms,source_diagnostics.last_success_ms),
                 file_count=excluded.file_count,reason=excluded.reason",
                params![adapter.agent, now, success, count as i64, reason],
            ).map_err(|error| error.to_string())?;
        }
    }
    stats.duration_ms = started.elapsed().as_millis();
    Ok(stats)
}

/// Parse one changed file: incrementally from where the last parse
/// stopped when the adapter supports it and the parsed prefix is
/// unchanged, otherwise in full. Adapter panics are contained so one
/// malformed file cannot take the scanner down.
fn parse_one<'a>(
    fm: &'a FileMeta,
    known: Option<Known>,
    pricing: &PricingMap,
    history: &CopilotHistory,
    metadata_only: bool,
) -> Result<Parsed<'a>, String> {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> adapters::ParseResult<_> {
            let Some(parse_append) = fm.adapter.parse_append else {
                if fm.adapter.agent == copilot::AGENT && copilot::is_session_state_file(&fm.file) {
                    let (records, coverage) = copilot::parse_session_state_file(&fm.file)?;
                    return Ok((records, fm.size, None, None, true, Some(coverage)));
                }
                return Ok((
                    (fm.adapter.parse_file)(&fm.file)?,
                    fm.size,
                    None,
                    None,
                    true,
                    None,
                ));
            };
            let mut resume = None;
            if let Some(k) = known.filter(|k| !metadata_only && k.parsed_bytes > 0 && fm.size >= k.parsed_bytes) {
                if let Some(saved) = k.tail_hash {
                    if jsonl::tail_hash(&fm.file, k.parsed_bytes as u64)? == saved {
                        resume = Some(k);
                    }
                }
            }
            let (offset, state) = resume
                .as_ref()
                .map(|k| (k.parsed_bytes as u64, k.state.as_deref()))
                .unwrap_or((0, None));
            let out = parse_append(&fm.file, offset, state)?;
            let tail = jsonl::tail_hash(&fm.file, out.offset)?;
            Ok((
                out.records,
                out.offset as i64,
                Some(tail),
                out.state,
                resume.is_none(),
                None,
            ))
        },
    ));
    let (mut records, parsed_bytes, tail_hash, state, full, coverage) = match outcome {
        Ok(Ok(parsed)) => parsed,
        Ok(Err(error)) => {
            return Err(format!("{}: {error}", fm.path));
        }
        Err(_) => {
            return Err(format!("{}: parser failed", fm.path));
        }
    };
    if fm.adapter.agent == copilot::AGENT && coverage.is_none() {
        records.retain_mut(|rec| {
            let Some(through) = history
                .get(&rec.session_id)
                .and_then(|models| models.get(&rec.model))
            else {
                return true;
            };
            if through.includes_requests(rec.timestamp_ms) {
                rec.request_count = 0;
            }
            !through.includes_tokens(rec.timestamp_ms)
        });
    }
    let records = records
        .into_iter()
        .map(|rec| {
            let cost = pricing
                .resolve_for(&rec.agent, &rec.model, rec.timestamp_ms)
                .map_or(0.0, |p| calculate_cost_with(&rec, &p));
            (rec, cost)
        })
        .collect();
    Ok(Parsed {
        fm,
        full,
        records,
        parsed_bytes,
        tail_hash,
        state,
        coverage,
        metadata_only,
    })
}

fn remember_source_copy(
    tx: &rusqlite::Transaction,
    key: &str,
    path: &str,
    present: &HashSet<&str>,
) -> rusqlite::Result<()> {
    let owner: String = tx
        .prepare_cached("SELECT file_path FROM entries WHERE dedup_key = ?")?
        .query_row([key], |r| r.get(0))?;
    if owner != path {
        if present.contains(owner.as_str()) {
            tx.prepare_cached("INSERT OR IGNORE INTO codex_copies(path, dedup_key) VALUES(?, ?)")?
                .execute([path, key])?;
        } else {
            tx.prepare_cached("UPDATE entries SET file_path = ? WHERE dedup_key = ?")?
                .execute([path, key])?;
        }
    }
    Ok(())
}

fn dsh_copy_conflict(
    tx: &rusqlite::Transaction,
    parsed: &Parsed<'_>,
) -> Result<Option<String>, String> {
    let mut statement = tx.prepare_cached(
        "SELECT EXISTS(
           SELECT 1 FROM entries WHERE dedup_key=?1 AND file_path<>?2
             AND (model<>?3 OR timestamp_ms<>?4 OR input_tokens<>?5 OR output_tokens<>?6
                  OR cache_creation_5m<>?7 OR cache_creation_1h<>?8 OR cache_read_tokens<>?9)
         )",
    ).map_err(|error| error.to_string())?;
    for (record, _) in &parsed.records {
        let conflict: bool = statement.query_row(
            params![record.dedup_key, parsed.fm.path, record.model, record.timestamp_ms,
                record.input_tokens, record.output_tokens, record.cache_creation_5m,
                record.cache_creation_1h, record.cache_read_tokens],
            |row| row.get(0),
        ).map_err(|error| error.to_string())?;
        if conflict {
            return Ok(Some(format!("{}: conflicting DSH session event in another source file", parsed.fm.path)));
        }
    }
    Ok(None)
}

fn reconcile_source_copies(
    tx: &rusqlite::Transaction,
    parsed: &Parsed<'_>,
    pattern: &str,
) -> rusqlite::Result<()> {
    let keys: HashSet<&str> = parsed
        .records
        .iter()
        .filter_map(|(r, _)| r.dedup_key.as_deref())
        .collect();
    if parsed.full {
        tx.execute("DELETE FROM codex_copies WHERE path = ?", [&parsed.fm.path])?;
        let mut stmt = tx.prepare_cached(
            "SELECT id, dedup_key FROM entries WHERE file_path = ?1 AND dedup_key GLOB ?2",
        )?;
        let rows = stmt.query_map(params![parsed.fm.path, pattern], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut stale = Vec::new();
        for row in rows {
            let (id, key) = row?;
            if !keys.contains(key.as_str()) {
                stale.push((id, key));
            }
        }
        for (id, key) in stale {
            let other: Option<String> = tx.query_row(
                "SELECT MIN(path) FROM codex_copies WHERE dedup_key = ?",
                [key],
                |r| r.get(0),
            )?;
            if let Some(owner) = other {
                tx.execute(
                    "UPDATE entries SET file_path = ? WHERE id = ?",
                    params![owner, id],
                )?;
            } else {
                tx.execute("DELETE FROM entries WHERE id = ?", [id])?;
            }
        }
    }
    Ok(())
}

fn reconcile_codex(
    tx: &rusqlite::Transaction,
    parsed: &Parsed<'_>,
    unique_location: bool,
) -> rusqlite::Result<()> {
    reconcile_source_copies(tx, parsed, "codex:v2:*")?;
    let has_legacy: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM entries WHERE dedup_key >= 'codex:-' AND dedup_key < 'codex::')",
        [], |r| r.get(0),
    )?;
    if !has_legacy {
        return Ok(());
    }
    let keys: HashSet<&str> = parsed
        .records
        .iter()
        .filter_map(|(record, _)| record.dedup_key.as_deref())
        .collect();
    let mut legacy_candidates = HashMap::new();
    for key in keys {
        let Some(identity) = key.strip_prefix("codex:v2:") else {
            continue;
        };
        let mut parts = identity.rsplitn(5, ':');
        let (Some(reasoning), Some(output), Some(cached), Some(input), Some(time_model)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let counts = format!("{input}:{cached}:{output}:{reasoning}");
        for legacy in [
            format!("codex:{identity}"),
            format!("codex:{time_model}-fast:{counts}"),
        ] {
            legacy_candidates
                .entry(legacy)
                .and_modify(|candidate| *candidate = None)
                .or_insert(Some(key));
        }
    }
    let mut matches: HashMap<&str, Vec<i64>> = HashMap::new();
    let mut find = tx.prepare_cached(
        "SELECT id, file_path, model FROM entries WHERE agent = 'codex' AND dedup_key = ?",
    )?;
    for (legacy, candidate) in legacy_candidates {
        let Some(key) = candidate else { continue };
        let row = find
            .query_row([legacy], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .optional()?;
        if let Some((id, path, model)) = row {
            if !model.ends_with("-fast")
                || path == parsed.fm.path
                || (unique_location && moved_codex_source(Path::new(&path), &parsed.fm.file))
            {
                matches.entry(key).or_default().push(id);
            }
        }
    }
    for (key, mut ids) in matches {
        if let Some(stable_id) = tx
            .query_row("SELECT id FROM entries WHERE dedup_key = ?", [key], |r| {
                r.get::<_, i64>(0)
            })
            .optional()?
        {
            ids.push(stable_id);
        }
        ids.sort_unstable();
        for &duplicate in &ids[1..] {
            tx.execute("DELETE FROM entries WHERE id = ?", [duplicate])?;
        }
        tx.execute(
            "UPDATE entries SET dedup_key = ? WHERE id = ?",
            params![key, ids[0]],
        )?;
    }
    Ok(())
}

fn codex_location(file: &Path) -> Option<(&Path, &std::ffi::OsStr, &std::ffi::OsStr)> {
    let dir = file.ancestors().find(|p| {
        p.file_name()
            .is_some_and(|n| n == "sessions" || n == "archived_sessions")
    })?;
    Some((dir.parent()?, dir.file_name()?, file.file_name()?))
}

fn moved_codex_source(old: &Path, current: &Path) -> bool {
    let (Some((home, dir, name)), Some((new_home, new_dir, new_name))) =
        (codex_location(old), codex_location(current))
    else {
        return false;
    };
    home == new_home && dir != new_dir && name == new_name && matches!(old.try_exists(), Ok(false))
}

fn insert_record(
    tx: &rusqlite::Transaction,
    file_path: &str,
    rec: &UsageRecord,
    calculated: f64,
) -> Result<usize, String> {
    let date_local = Local
        .timestamp_millis_opt(rec.timestamp_ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "unknown".to_string());
    // Every row needs a key so a moved/renamed log never double counts.
    let dedup_key = rec.dedup_key.clone().unwrap_or_else(|| {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}",
            rec.agent,
            rec.session_id,
            rec.timestamp_ms,
            rec.model,
            rec.input_tokens,
            rec.output_tokens,
            rec.cache_creation_5m,
            rec.cache_creation_1h,
            rec.cache_read_tokens
        )
    });
    crate::backup::reconnect_restored_key(tx, &dedup_key)?;
    let n = tx
        .execute(
            "INSERT INTO entries (
               dedup_key, file_path, agent, project, session_id, timestamp_ms, date_local,
               model, input_tokens, output_tokens, cache_creation_5m, cache_creation_1h,
               cache_read_tokens, total_tokens, cost_usd, calculated_cost, request_count, cache_usage_known,
               cache_write_tier_known
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
             ON CONFLICT(dedup_key) DO UPDATE SET
               file_path = excluded.file_path,
               project = excluded.project,
               input_tokens = excluded.input_tokens,
               output_tokens = excluded.output_tokens,
               cache_creation_5m = excluded.cache_creation_5m,
               cache_creation_1h = excluded.cache_creation_1h,
               cache_read_tokens = excluded.cache_read_tokens,
               cache_usage_known = excluded.cache_usage_known,
               cache_write_tier_known = excluded.cache_write_tier_known,
               total_tokens = excluded.total_tokens,
               request_count = excluded.request_count,
               cost_usd = excluded.cost_usd,
               calculated_cost = excluded.calculated_cost
             WHERE excluded.total_tokens > entries.total_tokens
                OR (excluded.total_tokens = entries.total_tokens AND excluded.request_count > entries.request_count)
                OR (excluded.total_tokens = entries.total_tokens AND excluded.request_count = entries.request_count
                    AND (excluded.cache_usage_known > entries.cache_usage_known
                         OR excluded.cache_write_tier_known > entries.cache_write_tier_known))",
            params![
                dedup_key,
                file_path,
                rec.agent,
                rec.project,
                rec.session_id,
                rec.timestamp_ms,
                date_local,
                rec.model,
                rec.input_tokens as i64,
                rec.output_tokens as i64,
                rec.cache_creation_5m as i64,
                rec.cache_creation_1h as i64,
                rec.cache_read_tokens as i64,
                rec.total_tokens() as i64,
                rec.cost_usd,
                calculated,
                rec.request_count as i64,
                rec.cache_usage_known,
                rec.cache_write_tier_known
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(n)
}

/// Costs are stored per entry for fast aggregation, so they must follow
/// price changes: when the pricing fingerprint differs from the one the
/// stored costs were computed with (online refresh, app update with new
/// built-in prices, a model that was unpriced getting a price), every
/// entry is re-priced from its stored token counts and timestamp.
/// Returns how many entries changed cost.
pub fn reprice_if_needed(conn: &Mutex<Connection>, pricing: &PricingMap) -> Result<usize, String> {
    let fingerprint = pricing.fingerprint();
    let rows: Vec<(i64, String, String, i64, TokenCounts, f64)> = {
        let guard = lock(conn);
        let stored: Option<String> = guard
            .query_row(
                "SELECT value FROM meta WHERE key = 'pricing_fingerprint'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if stored.as_deref() == Some(fingerprint.as_str()) {
            return Ok(0);
        }
        let mut stmt = guard
            .prepare(
                "SELECT id, agent, model, timestamp_ms, input_tokens, output_tokens, cache_creation_5m,
                        cache_creation_1h, cache_read_tokens, calculated_cost FROM entries",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    TokenCounts {
                        input: r.get::<_, i64>(4)? as u64,
                        output: r.get::<_, i64>(5)? as u64,
                        cache_write_5m: r.get::<_, i64>(6)? as u64,
                        cache_write_1h: r.get::<_, i64>(7)? as u64,
                        cache_read: r.get::<_, i64>(8)? as u64,
                    },
                    r.get(9)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
    };

    // Compute without holding the lock.
    let updates: Vec<(i64, f64)> = rows
        .into_iter()
        .filter_map(|(id, agent, model, ts, tokens, old)| {
            let new = pricing
                .resolve_for(&agent, &model, ts)
                .map_or(0.0, |p| calculate_cost(tokens, &p));
            ((new - old).abs() > 1e-12).then_some((id, new))
        })
        .collect();

    let mut guard = lock(conn);
    let tx = guard.transaction().map_err(|e| e.to_string())?;
    {
        let mut stmt = tx
            .prepare_cached("UPDATE entries SET calculated_cost = ?2 WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        for (id, cost) in &updates {
            stmt.execute(params![id, cost]).map_err(|e| e.to_string())?;
        }
    }
    tx
        .execute(
            "INSERT INTO meta (key, value) VALUES ('pricing_fingerprint', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![fingerprint],
        )
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(updates.len())
}

/// Distinct models with usage but no known price (their cost reads $0).
pub fn unpriced_models(conn: &Connection, pricing: &PricingMap) -> Result<Vec<String>, String> {
    crate::pricing_rules::unpriced_for(conn, pricing, None, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(path: &str, mtime_ms: i64, size: i64) -> FileMeta {
        FileMeta {
            adapter: &adapters::ALL[0],
            path: path.to_string(),
            file: PathBuf::from(path),
            mtime_ms,
            size,
        }
    }

    #[test]
    fn diff_detects_new_changed_deleted_and_skips_unchanged() {
        let current = vec![meta("a", 1, 10), meta("b", 2, 20), meta("c", 3, 30)];
        let mut known = HashMap::new();
        known.insert("a".to_string(), (1, 10)); // unchanged -> skipped
        known.insert("b".to_string(), (1, 20)); // mtime changed -> reparse
        known.insert("gone".to_string(), (9, 9)); // vanished -> delete
        let (changed, deleted) = diff_files(&current, &known);
        let changed_paths: Vec<&str> = changed.iter().map(|&i| current[i].path.as_str()).collect();
        assert_eq!(changed_paths, vec!["b", "c"]);
        assert_eq!(deleted, vec!["gone".to_string()]);
    }

    #[test]
    fn diff_size_change_alone_triggers_reparse() {
        let current = vec![meta("a", 1, 11)];
        let mut known = HashMap::new();
        known.insert("a".to_string(), (1, 10));
        let (changed, deleted) = diff_files(&current, &known);
        assert_eq!(changed, vec![0]);
        assert!(deleted.is_empty());
    }

    #[test]
    fn diff_empty_cache_marks_everything_changed() {
        let current = vec![meta("a", 1, 10), meta("b", 2, 20)];
        let (changed, deleted) = diff_files(&current, &HashMap::new());
        assert_eq!(changed, vec![0, 1]);
        assert!(deleted.is_empty());
    }

    fn record(key: &str, model: &str, input: u64) -> UsageRecord {
        UsageRecord {
            request_count: 1,
            agent: "claude-code".into(),
            project: "p".into(),
            session_id: "s".into(),
            timestamp_ms: 1_790_000_000_000,
            model: model.into(),
            input_tokens: input,
            output_tokens: 0,
            cache_creation_5m: 0,
            cache_creation_1h: 0,
            cache_read_tokens: 0,
            cache_usage_known: true,
            cache_write_tier_known: true,
            cost_usd: None,
            dedup_key: Some(key.into()),
        }
    }

    #[test]
    fn version_five_reopens_with_history_and_scan_cursors() {
        let dir = adapters::util::test_dir("v1-upgrade-baseline");
        let database = dir.join("willow.db");
        let log = dir.join("pruned.jsonl");
        let mut conn = open(&database).unwrap();
        let tx = conn.transaction().unwrap();
        let mut cached = record("cached", "fixture-model", 100);
        cached.output_tokens = 10;
        cached.cache_creation_5m = 20;
        cached.cache_creation_1h = 30;
        cached.cache_read_tokens = 50;
        cached.cost_usd = Some(0.0);
        insert_record(&tx, log.to_str().unwrap(), &cached, 0.125).unwrap();
        let mut fresh = record("fresh", "fixture-model", 300);
        fresh.output_tokens = 40;
        insert_record(&tx, log.to_str().unwrap(), &fresh, 0.25).unwrap();
        tx.commit().unwrap();
        conn.execute(
            "INSERT INTO scanned_files VALUES (?1,'claude-code',123,456,400,789,'resume-state')",
            [log.to_str().unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO meta VALUES ('pricing_fingerprint','baseline-price')",
            [],
        )
        .unwrap();
        conn.execute_batch(
            "ALTER TABLE entries DROP COLUMN cache_usage_known;
             ALTER TABLE entries DROP COLUMN cache_write_tier_known; PRAGMA user_version = 5;",
        )
        .unwrap();
        let modes = [
            crate::cost::CostMode::Auto,
            crate::cost::CostMode::Calculate,
            crate::cost::CostMode::Display,
        ];
        let before: Vec<_> = modes
            .iter()
            .map(|mode| {
                serde_json::to_value(
                    crate::aggregate::overview(&conn, None, None, *mode).unwrap(),
                )
                .unwrap()
            })
            .collect();
        assert_eq!(before[0]["totals"]["totalTokens"], 550);
        assert_eq!(before[0]["totals"]["requests"], 2);
        assert_eq!(before[0]["totals"]["sessions"], 1);
        assert_eq!(before[0]["totals"]["cost"], 0.25);
        assert_eq!(before[1]["totals"]["cost"], 0.375);
        assert_eq!(before[2]["totals"]["cost"], 0.0);
        drop(conn);
        assert!(!log.exists());
        for _ in 0..2 {
            let conn = Mutex::new(open(&database).unwrap());
            assert_eq!(
                stamp(&conn, &log),
                (123, 456, 400, Some(789), Some("resume-state".into()))
            );
            let guard = lock(&conn);
            for (mode, expected) in modes.iter().zip(&before) {
                let actual = crate::aggregate::overview(&guard, None, None, *mode).unwrap();
                assert_eq!(serde_json::to_value(actual).unwrap(), *expected);
            }
            let fingerprint: String = guard
                .query_row(
                    "SELECT value FROM meta WHERE key='pricing_fingerprint'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(fingerprint, "baseline-price");
            let known: i64 = guard
                .query_row("SELECT SUM(cache_usage_known) FROM entries", [], |row| row.get(0))
                .unwrap();
            assert_eq!(known, 0);
        }
    }

    #[test]
    fn future_schema_is_rejected_before_database_changes() {
        let dir = adapters::util::test_dir("future-schema");
        let database = dir.join("willow.db");
        let conn = Connection::open(&database).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE future_data(value TEXT);
             INSERT INTO future_data VALUES ('preserve-me');
             PRAGMA user_version = {};",
            SCHEMA_VERSION + 1
        ))
        .unwrap();
        drop(conn);
        let before = std::fs::read(&database).unwrap();
        assert!(open(&database).unwrap_err().contains("Unsupported"));
        assert_eq!(std::fs::read(&database).unwrap(), before);
    }

    #[test]
    fn failed_repricing_rolls_back_every_row_and_the_fingerprint() {
        let dir = adapters::util::test_dir("atomic-reprice");
        let conn = Mutex::new(open(&dir.join("willow.db")).unwrap());
        lock(&conn).execute_batch(
            "WITH RECURSIVE ids(id) AS (
               SELECT 1 UNION ALL SELECT id + 1 FROM ids WHERE id < 5001
             )
             INSERT INTO entries (id, dedup_key, file_path, agent, project, session_id,
               timestamp_ms, date_local, model, input_tokens, output_tokens,
               cache_creation_5m, cache_creation_1h, cache_read_tokens, total_tokens, calculated_cost)
             SELECT id, 'atomic:' || id, 'fixture.jsonl', 'codex', 'project', 'session',
               1790000000000, '2026-09-22', 'gpt-5', 1000, 0, 0, 0, 0, 1000, 0 FROM ids;
             INSERT INTO meta VALUES ('pricing_fingerprint','before');
             CREATE TRIGGER reject_reprice BEFORE UPDATE ON entries WHEN OLD.id=5001
             BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
        ).unwrap();
        assert!(reprice_if_needed(&conn, &PricingMap::load(None)).is_err());
        let guard = lock(&conn);
        let changed: i64 = guard.query_row(
            "SELECT COUNT(*) FROM entries WHERE calculated_cost <> 0", [], |row| row.get(0),
        ).unwrap();
        assert_eq!(changed, 0);
        let fingerprint: String = guard.query_row(
            "SELECT value FROM meta WHERE key='pricing_fingerprint'", [], |row| row.get(0),
        ).unwrap();
        assert_eq!(fingerprint, "before");
    }

    fn scan_fixture(conn: &Mutex<Connection>, agent: &str, paths: &[&Path]) -> ScanStats {
        let adapter = adapters::by_agent(agent).unwrap();
        scan_sources(
            conn,
            &PricingMap::load(None),
            paths.iter().map(|p| (adapter, p.to_path_buf())),
            |_, _| {},
        )
        .unwrap()
    }

    #[test]
    fn dsh_copies_preserve_events_and_reject_cross_file_conflicts() {
        let dir = adapters::util::test_dir("dsh-copies");
        let first = dir.join("session.v4.jsonl");
        let copy = dir.join("session.jsonl");
        let fixture = include_str!("../tests/fixtures/dsh/session.v4.jsonl");
        std::fs::write(&first, fixture).unwrap();
        std::fs::write(&copy, fixture).unwrap();
        let conn = Mutex::new(open(&dir.join("willow.db")).unwrap());
        scan_fixture(&conn, adapters::dsh::AGENT, &[&first, &copy]);
        assert_eq!(stored_totals(&conn), (3, 269));
        let shorter = fixture.lines().take(2).collect::<Vec<_>>().join("\n") + "\n";
        std::fs::write(&first, shorter).unwrap();
        scan_fixture(&conn, adapters::dsh::AGENT, &[&first, &copy]);
        assert_eq!(stored_totals(&conn), (3, 269));
        let previous_stamp = stamp(&conn, &copy);
        let conflict = fixture.replace("\"inputTokens\":20", "\"inputTokens\":21");
        std::fs::write(&copy, conflict).unwrap();
        assert_eq!(scan_fixture(&conn, adapters::dsh::AGENT, &[&first, &copy]).files_parsed, 0);
        assert_eq!(stored_totals(&conn), (3, 269));
        assert_eq!(stamp(&conn, &copy), previous_stamp);
        std::fs::write(&copy, fixture).unwrap();
        std::fs::remove_file(&first).unwrap();
        scan_fixture(&conn, adapters::dsh::AGENT, &[&copy]);
        assert_eq!(stored_totals(&conn), (3, 269));
        assert_eq!(scan_fixture(&conn, adapters::dsh::AGENT, &[&copy]).files_parsed, 0);
    }

    #[test]
    fn v5_cache_metadata_backfill_preserves_cursor_history_and_retries() {
        let dir = adapters::util::test_dir("cache-metadata-backfill");
        let database = dir.join("willow.db");
        let log = dir.join("session.jsonl");
        std::fs::write(&log, concat!(
            "{\"sessionId\":\"sample\",\"timestamp\":\"2026-09-20T10:00:00Z\",",
            "\"requestId\":\"r1\",\"message\":{\"id\":\"m1\",\"model\":\"claude-opus-5-5\",",
            "\"usage\":{\"input_tokens\":60,\"output_tokens\":10,",
            "\"cache_read_input_tokens\":40,\"cache_creation_input_tokens\":0}}}\n"
        )).unwrap();
        let conn = Mutex::new(open(&database).unwrap());
        scan_fixture(&conn, "claude-code", &[&log]);
        let original_stamp = stamp(&conn, &log);
        let expected = stored_totals(&conn);
        {
            let mut guard = lock(&conn);
            let tx = guard.transaction().unwrap();
            let mut historic = record("pruned-history", "fixture-model", 15);
            historic.cache_usage_known = false;
            insert_record(&tx, "removed.jsonl", &historic, 0.0).unwrap();
            tx.commit().unwrap();
            guard.execute_batch(
                "ALTER TABLE entries DROP COLUMN cache_usage_known;
                 ALTER TABLE entries DROP COLUMN cache_write_tier_known; PRAGMA user_version=5;",
            ).unwrap();
        }
        drop(conn);
        let conn = Mutex::new(open(&database).unwrap());
        assert_eq!(stamp(&conn, &log), original_stamp);
        let stats = scan_fixture(&conn, "claude-code", &[&log]);
        assert_eq!(stats.files_parsed, 1);
        assert_eq!(stamp(&conn, &log), original_stamp);
        let guard = lock(&conn);
        let values: Vec<(String, i64)> = {
            let mut statement = guard.prepare(
                "SELECT dedup_key,cache_usage_known FROM entries ORDER BY dedup_key",
            ).unwrap();
            statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(values, vec![("m1:r1".into(), 1), ("pruned-history".into(), 0)]);
        drop(guard);
        assert_eq!(stored_totals(&conn), (expected.0 + 1, expected.1 + 15));
        assert_eq!(scan_fixture(&conn, "claude-code", &[&log]).files_parsed, 0);
    }

    #[test]
    fn source_diagnostics_preserve_history_and_cursor_after_parse_failure() {
        let dir = adapters::util::test_dir("source-diagnostics");
        let file = dir.join("session.fixture.jsonl");
        let fixture = include_str!("../tests/fixtures/dsh/session.v4.jsonl");
        std::fs::write(&file, fixture).unwrap();
        let db = Mutex::new(open(&dir.join("willow.db")).unwrap());
        let adapter = adapters::by_agent(adapters::dsh::AGENT).unwrap();
        let scan = || scan_sources_inner(
            &db,
            &PricingMap::load(None),
            [(adapter, file.clone())],
            |_, _| {},
            true,
            Some(HashMap::new()),
        ).unwrap();
        assert_eq!(scan().files_parsed, 1);
        let totals = stored_totals(&db);
        let previous = stamp(&db, &file);
        std::fs::write(&file, format!("{}\n", fixture.replace("\"version\":4", "\"version\":3"))).unwrap();
        assert_eq!(scan().files_parsed, 0);
        assert_eq!(stored_totals(&db), totals);
        assert_eq!(stamp(&db, &file), previous);
        let (success, reason): (Option<i64>, Option<String>) = lock(&db).query_row(
            "SELECT last_success_ms,reason FROM source_diagnostics WHERE agent=?1",
            [adapters::dsh::AGENT], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert!(success.is_some());
        assert!(reason.unwrap().contains("unsupported DSH"));
        std::fs::write(&file, format!("{fixture}\n\n")).unwrap();
        scan();
        assert_eq!(stored_totals(&db), totals);
    }

    #[test]
    fn custom_source_overlap_removal_and_readdition_preserve_records() {
        static SOURCE: &[AdapterDef] = &[AdapterDef {
            agent: adapters::dsh::AGENT,
            data_dirs: Vec::new,
            collect_files: Vec::new,
            parse_file: adapters::dsh::parse_file,
            parse_append: None,
        }];
        let dir = adapters::util::test_dir("source-overlap");
        let child = dir.join("logs");
        std::fs::create_dir_all(&child).unwrap();
        let file = child.join("session.fixture.jsonl");
        std::fs::write(&file, include_str!("../tests/fixtures/dsh/session.v4.jsonl")).unwrap();
        let db = Mutex::new(open(&dir.join("willow.db")).unwrap());
        let pricing = PricingMap::load(None);
        let mut dirs = std::collections::BTreeMap::new();
        dirs.insert(adapters::dsh::AGENT.to_string(), vec![dir.clone(), child.clone()]);
        let scan = |dirs: &std::collections::BTreeMap<String, Vec<PathBuf>>| {
            scan_with_adapters(&db, &pricing, dirs, SOURCE, |_, _| {}).unwrap()
        };
        assert_eq!(scan(&dirs).files_total, 1);
        let totals = stored_totals(&db);
        let canonical_file = std::fs::canonicalize(&file).unwrap();
        let previous = stamp(&db, &canonical_file);
        assert_eq!(scan(&dirs).files_parsed, 0);
        dirs.clear();
        scan(&dirs);
        assert_eq!(stored_totals(&db), totals);
        assert_eq!(stamp(&db, &canonical_file), previous);
        dirs.insert(adapters::dsh::AGENT.to_string(), vec![child]);
        assert_eq!(scan(&dirs).files_parsed, 0);
        assert_eq!(stored_totals(&db), totals);
    }

    fn stored_totals(conn: &Mutex<Connection>) -> (i64, i64) {
        lock(conn).query_row("SELECT COALESCE(SUM(request_count), 0), COALESCE(SUM(total_tokens), 0) FROM entries",
            [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    fn stamp(
        conn: &Mutex<Connection>,
        path: &Path,
    ) -> (i64, i64, i64, Option<i64>, Option<String>) {
        lock(conn).query_row("SELECT mtime_ms, size, parsed_bytes, tail_hash, state FROM scanned_files WHERE path = ?",
            [path.to_str().unwrap()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap()
    }

    #[test]
    fn locked_qoder_retries_and_other_files_commit_in_the_same_batch() {
        let dir = adapters::util::test_dir("scan-lock");
        let db = Mutex::new(open(&dir.join("willow.db")).unwrap());
        let file = dir.join("local.db");
        let source = Connection::open(&file).unwrap();
        source.execute_batch("PRAGMA journal_mode=DELETE;
            CREATE TABLE chat_message(request_id, session_id, token_info, model_info, gmt_create, role);
            CREATE TABLE chat_session(session_id, project_name, project_uri);
            INSERT INTO chat_message VALUES ('r1', 's', '{\"input_tokens\":100}', '{}', 1780000000, 'assistant');").unwrap();
        scan_fixture(&db, "qoder-ide", &[&file]);
        assert_eq!(stored_totals(&db), (1, 100));
        let previous = stamp(&db, &file);
        source.execute_batch("INSERT INTO chat_message VALUES ('r2','s','{\"output_tokens\":10}', '{}',1780000001,'assistant');
            INSERT INTO chat_message VALUES ('padding','s',NULL, zeroblob(16384),0,'user');
            BEGIN EXCLUSIVE;").unwrap();
        let good = dir.join("good.json");
        std::fs::write(&good, "{}").unwrap();
        let sources = [
            (adapters::by_agent("qoder-ide").unwrap(), file.clone()),
            (adapters::by_agent("amp").unwrap(), good.clone()),
        ];
        let stats = scan_sources(&db, &PricingMap::load(None), sources, |_, _| {}).unwrap();
        assert_eq!((stats.files_total, stats.files_parsed), (2, 1));
        assert_eq!(stored_totals(&db), (1, 100));
        assert_eq!(stamp(&db, &file), previous);
        assert_eq!(stamp(&db, &good).1, 2);
        source.execute_batch("ROLLBACK").unwrap();
        scan_fixture(&db, "qoder-ide", &[&file]);
        assert_eq!(stored_totals(&db), (2, 110));
        let previous = stamp(&db, &file);
        source.execute_batch("INSERT INTO chat_message VALUES ('bad', 's', '{\"input_tokens\":1}', '{}','bad time','assistant');
            INSERT INTO chat_message VALUES ('padding2','s',NULL,zeroblob(16384),0,'user');").unwrap();
        assert_eq!(scan_fixture(&db, "qoder-ide", &[&file]).files_parsed, 0);
        assert_eq!(stamp(&db, &file), previous);
        assert_eq!(stored_totals(&db), (2, 110));
        source
            .execute_batch("DELETE FROM chat_message; VACUUM;")
            .unwrap();
        scan_fixture(&db, "qoder-ide", &[&file]);
        assert_eq!(stored_totals(&db), (0, 0));
    }

    fn parse_fixture_otel(path: &Path) -> adapters::ParseResult<Vec<UsageRecord>> {
        #[cfg(not(windows))]
        if path.with_extension("blocked").exists() {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
        }
        let state_root = path.parent().unwrap().join("session-state");
        copilot::parse_otel_file(path, Some(&state_root))
    }

    fn scan_copilot(conn: &Mutex<Connection>, event: &Path, otel: &Path) -> ScanStats {
        static OTEL: AdapterDef = AdapterDef {
            agent: copilot::AGENT,
            data_dirs: Vec::new,
            collect_files: Vec::new,
            parse_file: parse_fixture_otel,
            parse_append: None,
        };
        let mut sources = vec![(&OTEL, otel.to_path_buf())];
        if event.exists() {
            sources.push((
                adapters::by_agent(copilot::AGENT).unwrap(),
                event.to_path_buf(),
            ));
        }
        scan_sources(conn, &PricingMap::load(None), sources, |_, _| {}).unwrap()
    }

    fn copilot_span(day: i64, input: u64) -> String {
        let seconds = 1_767_225_600 + (day - 1) * 86400;
        serde_json::json!({
            "type":"span", "traceId":format!("t{day}"), "spanId":"span", "name":"chat test-model",
            "endTime":[seconds,0], "attributes":{"gen_ai.operation.name":"chat",
                "gen_ai.response.model":"test-model", "gen_ai.conversation.id":"s", "gen_ai.usage.input_tokens":input}
        }).to_string()
    }

    fn copilot_shutdown(day: i64, requests: u64, input: u64) -> String {
        serde_json::json!({
            "type":"session.shutdown", "id":format!("d{day}"), "timestamp":format!("2026-01-0{day}T01:00:00Z"),
            "data":{"modelMetrics":{"test-model":{"usage":{"inputTokens":input},"requests":{"count":requests}}}}
        }).to_string()
    }

    #[test]
    fn failed_dependency_rescan_retries_unchanged_otel_after_restart() {
        let dir = adapters::util::test_dir("copilot-dependent-retry");
        let store = dir.join("willow.db");
        let event = dir.join("session-state/s/events.jsonl");
        let otel = dir.join("otel.jsonl");
        std::fs::create_dir_all(event.parent().unwrap()).unwrap();
        std::fs::write(&otel, copilot_span(1, 100)).unwrap();
        let db = Mutex::new(open(&store).unwrap());
        scan_copilot(&db, &event, &otel);
        assert_eq!(stored_totals(&db), (1, 100));
        let before = stamp(&db, &otel);
        std::fs::write(&event, copilot_shutdown(1, 20, 100)).unwrap();
        #[cfg(windows)]
        let locked = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&otel)
                .unwrap()
        };
        #[cfg(not(windows))]
        std::fs::write(otel.with_extension("blocked"), "").unwrap();
        assert_eq!(scan_copilot(&db, &event, &otel).files_parsed, 1);
        assert_eq!(stored_totals(&db), (21, 200));
        assert_eq!(stamp(&db, &otel), before);
        drop(db);
        #[cfg(windows)]
        drop(locked);
        #[cfg(not(windows))]
        std::fs::remove_file(otel.with_extension("blocked")).unwrap();
        let db = Mutex::new(open(&store).unwrap());
        assert_eq!(scan_copilot(&db, &event, &otel).files_parsed, 1);
        assert_eq!(stored_totals(&db), (20, 100));
        assert_eq!(scan_copilot(&db, &event, &otel).files_parsed, 0);
    }

    #[test]
    fn pruned_shutdown_preserves_independent_token_and_request_coverage() {
        for (requests_only, upgrade) in [(false, false), (true, false), (false, true)] {
            let dir = adapters::util::test_dir("copilot-pruned");
            let store = dir.join("willow.db");
            let otel = dir.join("otel.jsonl");
            let event = dir.join("session-state/s/events.jsonl");
            std::fs::create_dir_all(event.parent().unwrap()).unwrap();
            let mut events = copilot_shutdown(1, 20, 100);
            let mut spans = copilot_span(1, 100);
            if requests_only {
                events += &format!("\n{}", copilot_shutdown(2, 21, 0));
                spans += &format!("\n{}", copilot_span(2, 9));
            }
            std::fs::write(&event, events).unwrap();
            std::fs::write(&otel, &spans).unwrap();
            let db = Mutex::new(open(&store).unwrap());
            scan_copilot(&db, &event, &otel);
            let prior = if requests_only { (21, 109) } else { (20, 100) };
            assert_eq!(stored_totals(&db), prior);
            std::fs::remove_file(&event).unwrap();
            scan_copilot(&db, &event, &otel);
            if upgrade {
                lock(&db)
                    .execute_batch("DELETE FROM copilot_shutdown_coverage; PRAGMA user_version=4;")
                    .unwrap();
            }
            drop(db);
            let db = Mutex::new(open(&store).unwrap());
            spans += &format!("\n{}", copilot_span(3, 5));
            std::fs::write(&otel, spans).unwrap();
            scan_copilot(&db, &event, &otel);
            assert_eq!(stored_totals(&db), (prior.0 + 1, prior.1 + 5));
        }
    }

    #[test]
    fn whole_json_failure_preserves_rows_until_valid_empty_snapshot() {
        let dir = adapters::util::test_dir("partial-json");
        let file = dir.join("session.settings.json");
        let db = Mutex::new(open(&dir.join("willow.db")).unwrap());
        std::fs::write(
            &file,
            r#"{"model":"gpt-5","tokenUsage":{"inputTokens":15}}"#,
        )
        .unwrap();
        scan_fixture(&db, "droid", &[&file]);
        let previous = stamp(&db, &file);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(scan_fixture(&db, "droid", &[&file]).files_parsed, 0);
        assert_eq!(stamp(&db, &file), previous);
        assert_eq!(stored_totals(&db), (1, 15));
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(scan_fixture(&db, "droid", &[&file]).files_parsed, 1);
        assert_eq!(stored_totals(&db), (0, 0));
    }

    fn codex_line(ts: &str, input: u64, reasoning: u64) -> String {
        serde_json::json!({
            "timestamp":ts, "type":"event_msg",
            "payload":{"type":"token_count","info":{"model":"gpt-5","last_token_usage":{
                "input_tokens":input, "output_tokens":10, "reasoning_output_tokens":reasoning
            }}}
        })
        .to_string()
            + "\n"
    }

    #[test]
    fn interrupted_append_keeps_cursor_and_retries_without_duplicates() {
        fn interrupt(
            path: &Path,
            offset: u64,
            state: Option<&str>,
        ) -> adapters::ParseResult<adapters::AppendParse> {
            let parsed = adapters::codex::parse_append(path, offset, state)?;
            if path.with_extension("interrupt").exists() {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            Ok(parsed)
        }
        static SOURCE: AdapterDef = AdapterDef {
            agent: "codex",
            data_dirs: Vec::new,
            collect_files: Vec::new,
            parse_file: adapters::codex::parse_file,
            parse_append: Some(interrupt),
        };
        let dir = adapters::util::test_dir("append-retry");
        let sessions = dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let file = sessions.join("one.jsonl");
        let db = Mutex::new(open(&dir.join("willow.db")).unwrap());
        let scan = || {
            scan_sources(
                &db,
                &PricingMap::load(None),
                [(&SOURCE, file.clone())],
                |_, _| {},
            )
            .unwrap()
        };
        let first = codex_line("2026-01-01T00:00:00Z", 100, 2);
        std::fs::write(&file, &first).unwrap();
        scan();
        let previous = stamp(&db, &file);
        std::fs::write(&file, first + &codex_line("2026-01-01T01:00:00Z", 50, 0)).unwrap();
        let marker = file.with_extension("interrupt");
        std::fs::write(&marker, "").unwrap();
        assert_eq!(scan().files_parsed, 0);
        assert_eq!(stamp(&db, &file), previous);
        assert_eq!(stored_totals(&db), (1, 110));
        std::fs::remove_file(marker).unwrap();
        assert_eq!(scan().files_parsed, 1);
        assert_eq!(scan().files_parsed, 0);
        assert_eq!(stored_totals(&db), (2, 170));
    }

    #[test]
    fn codex_archive_and_tier_switch_preserve_first_tier_and_cost() {
        for first_fast in [false, true] {
            let dir = adapters::util::test_dir("codex-archive");
            let active = dir.join("sessions").join("one.jsonl");
            let archive = dir.join("archived_sessions").join("one.jsonl");
            for file in [&active, &archive] {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            }
            let config = dir.join("config.toml");
            let fast = "service_tier = 'fast'";
            std::fs::write(&config, if first_fast { fast } else { "" }).unwrap();
            let first = codex_line("2026-01-01T00:00:00Z", 100, 3);
            std::fs::write(&active, &first).unwrap();
            let db = Mutex::new(open(&dir.join("willow.db")).unwrap());
            let model_cost = || {
                lock(&db)
                    .query_row("SELECT model, calculated_cost FROM entries", [], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
                    })
                    .unwrap()
            };
            scan_fixture(&db, "codex", &[&active]);
            let original = model_cost();
            assert_eq!(original.0, if first_fast { "gpt-5-fast" } else { "gpt-5" });
            assert!(original.1 > 0.0);
            std::fs::write(config, if first_fast { "" } else { fast }).unwrap();
            std::fs::copy(&active, &archive).unwrap();
            scan_fixture(&db, "codex", &[&archive, &active]);
            std::fs::remove_file(&active).unwrap();
            scan_fixture(&db, "codex", &[&archive]);
            scan_fixture(&db, "codex", &[&archive]);
            assert_eq!(stored_totals(&db), (1, 110));
            assert_eq!(model_cost(), original);
            let extra = codex_line("2026-01-01T00:00:00Z", 101, 3);
            std::fs::write(&archive, first + &extra).unwrap();
            scan_fixture(&db, "codex", &[&archive]);
            assert_eq!(stored_totals(&db), (2, 221));
            std::fs::write(&archive, "").unwrap();
            scan_fixture(&db, "codex", &[&archive]);
            assert_eq!(stored_totals(&db), (0, 0));
        }
    }

    #[test]
    fn v4_upgrade_rescans_once_and_preserves_verified_codex_tier_and_missing_history() {
        let dir = adapters::util::test_dir("v4-upgrade");
        let store = dir.join("willow.db");
        let active = dir.join("sessions").join("one.jsonl");
        let archive = dir.join("archived_sessions").join("one.jsonl");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        let first = codex_line("2026-01-01T00:00:00Z", 100, 3);
        let second = codex_line("2026-01-01T00:00:00Z", 100, 4);
        std::fs::write(&archive, first + &second).unwrap();
        let copilot = dir.join("session-state").join("s").join("events.jsonl");
        std::fs::create_dir_all(copilot.parent().unwrap()).unwrap();
        let snap = serde_json::json!({"type":"session.shutdown","timestamp":"2026-01-01T00:00:00Z","id":"last",
            "data":{"modelMetrics":{"gpt-5":{"usage":{"inputTokens":12},"requests":{"count":25}}}}});
        std::fs::write(&copilot, snap.to_string()).unwrap();
        {
            let mut conn = open(&store).unwrap();
            let tx = conn.transaction().unwrap();
            let mut legacy = adapters::codex::parse_file(&archive).unwrap().remove(0);
            let time = legacy.timestamp_ms;
            for (model, reason, path) in [
                ("gpt-5-fast", 3, active.as_path()),
                ("gpt-5", 3, archive.as_path()),
                ("gpt-5-fast", 4, archive.as_path()),
                ("native-fast", 3, Path::new("missing-native.jsonl")),
            ] {
                legacy.model = model.into();
                legacy.dedup_key = Some(format!("codex:{time}:{model}:100:0:10:{reason}"));
                insert_record(&tx, path.to_str().unwrap(), &legacy, 0.0).unwrap();
            }
            for (key, path) in [
                ("will-be-replaced", copilot.to_str().unwrap()),
                ("gone", "gone.jsonl"),
            ] {
                let mut old = record(key, "gpt-5", 12);
                old.agent = adapters::copilot::AGENT.into();
                insert_record(&tx, path, &old, 0.0).unwrap();
            }
            for (agent, path) in [
                (adapters::codex::AGENT, &archive),
                (adapters::copilot::AGENT, &copilot),
            ] {
                let (mtime, size) = stat_source(path).unwrap();
                tx.execute(
                    "INSERT INTO scanned_files(path, agent, mtime_ms, size) VALUES(?,?,?,?)",
                    params![path.to_str().unwrap(), agent, mtime, size],
                )
                .unwrap();
            }
            tx.commit().unwrap();
            conn.execute_batch(
                "ALTER TABLE entries DROP COLUMN request_count; PRAGMA user_version=4;",
            )
            .unwrap();
        }
        let sources = || {
            [
                (adapters::by_agent("codex").unwrap(), archive.clone()),
                (
                    adapters::by_agent(adapters::copilot::AGENT).unwrap(),
                    copilot.clone(),
                ),
            ]
        };
        for expected_parses in [2, 0] {
            let conn = Mutex::new(open(&store).unwrap());
            let stats = scan_sources(&conn, &PricingMap::load(None), sources(), |_, _| {}).unwrap();
            assert_eq!(stats.files_parsed, expected_parses);
            assert_eq!(stored_totals(&conn), (29, 354));
            let count: i64 = lock(&conn).query_row(
                "SELECT COUNT(*) FROM entries WHERE dedup_key GLOB 'codex:v2:*' AND model='gpt-5-fast'", [], |r| r.get(0)).unwrap();
            assert_eq!(count, 2);
            let historical: i64 = lock(&conn)
                .query_row(
                    "SELECT request_count FROM entries WHERE dedup_key='gone'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(historical, 1);
        }
    }

    #[test]
    fn legacy_fast_key_belongs_to_its_verified_source_model() {
        for literal_first in [true, false] {
            let dir = adapters::util::test_dir("literal-fast");
            let sessions = dir.join("sessions");
            std::fs::create_dir_all(&sessions).unwrap();
            let plain = sessions.join("plain.jsonl");
            let literal = sessions.join("literal.jsonl");
            let line = codex_line("2026-01-01T00:00:00Z", 100, 3);
            std::fs::write(&plain, &line).unwrap();
            std::fs::write(&literal, line.replace("gpt-5", "gpt-5-fast")).unwrap();
            let mut conn = open(&dir.join("willow.db")).unwrap();
            let tx = conn.transaction().unwrap();
            let mut legacy = adapters::codex::parse_file(&literal).unwrap().remove(0);
            let stable = legacy.dedup_key.clone().unwrap();
            legacy.dedup_key = Some(stable.replacen("codex:v2:", "codex:", 1));
            insert_record(&tx, literal.to_str().unwrap(), &legacy, 0.0).unwrap();
            let id = tx.last_insert_rowid();
            tx.commit().unwrap();
            let db = Mutex::new(conn);
            let paths = if literal_first {
                [&literal, &plain]
            } else {
                [&plain, &literal]
            };
            scan_fixture(&db, "codex", &[paths[0], paths[1]]);
            assert_eq!(stored_totals(&db), (2, 220));
            let migrated: String = lock(&db)
                .query_row("SELECT dedup_key FROM entries WHERE id = ?", [id], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(migrated, stable);
        }
    }

    #[test]
    fn conflict_can_increase_requests_at_equal_token_count() {
        let dir = adapters::util::test_dir("request-upsert");
        let mut conn = open(&dir.join("willow.db")).unwrap();
        let tx = conn.transaction().unwrap();
        let mut rec = record("same", "gpt-5", 12);
        rec.request_count = 20;
        insert_record(&tx, "first", &rec, 0.0).unwrap();
        rec.request_count = 25;
        assert_eq!(insert_record(&tx, "revision", &rec, 0.0).unwrap(), 1);
        assert_eq!(insert_record(&tx, "revision", &rec, 0.0).unwrap(), 0);
        tx.commit().unwrap();
        assert_eq!(stored_totals(&Mutex::new(conn)), (25, 12));
    }

    #[test]
    fn reprices_stored_entries_when_prices_change() {
        let conn = Mutex::new(Connection::open_in_memory().unwrap());
        {
            let mut g = lock(&conn);
            g.execute_batch(
                "CREATE TABLE entries (id INTEGER PRIMARY KEY, dedup_key TEXT UNIQUE,
                   file_path TEXT, agent TEXT, project TEXT, session_id TEXT, timestamp_ms INTEGER,
                   date_local TEXT, model TEXT, input_tokens INTEGER, output_tokens INTEGER,
                   cache_creation_5m INTEGER, cache_creation_1h INTEGER, cache_read_tokens INTEGER,
                   total_tokens INTEGER, cost_usd REAL, calculated_cost REAL NOT NULL,
                   request_count INTEGER NOT NULL DEFAULT 1, cache_usage_known INTEGER NOT NULL DEFAULT 0,
                   cache_write_tier_known INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
            )
            .unwrap();
            let tx = g.transaction().unwrap();
            // Stored at $0 as if the model had been unpriced at scan time.
            insert_record(&tx, "f", &record("k1", "claude-opus-5-5", 1_000_000), 0.0).unwrap();
            tx.commit().unwrap();
        }
        let pricing = PricingMap::load(None);
        assert_eq!(reprice_if_needed(&conn, &pricing).unwrap(), 1);
        let cost: f64 = lock(&conn)
            .query_row("SELECT calculated_cost FROM entries", [], |r| r.get(0))
            .unwrap();
        assert!((cost - 4.0).abs() < 1e-9);
        // Same fingerprint: nothing to do.
        assert_eq!(reprice_if_needed(&conn, &pricing).unwrap(), 0);
    }
}
