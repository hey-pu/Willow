use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, types::Value, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;

use crate::{budgets, db, pricing_rules, subscriptions, Settings};
use crate::model_names::{self, ModelDisplayNames};

const FORMAT_VERSION: u32 = 1;
const DATABASE_NAME: &str = "usage.sqlite";
const PREFERENCES_NAME: &str = "preferences.json";
const MANIFEST_NAME: &str = "manifest.json";
const JOURNAL_KEY: &str = "backup_restore_journal";
const RESTORED_KEY: &str = "backup_restored_id";
const RESTORED_PREFERENCES_KEY: &str = "backup_restored_preferences";
const WAITING_KEY: &str = "backup_waiting_for_collection";
const MAX_DATABASE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 64 * 1024;
const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;
const CATALOG_KEY: &str = "backup_public_price_catalog";
const CATALOG_FILE: &str = "litellm-pricing.json";
const META_KEYS: &[&str] = &["subscriptions_v2", "custom_pricing_rules", "budgets_v1", CATALOG_KEY];
const DATA_TABLES: &[&str] = &["entries", "copilot_shutdown_coverage"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Appearance {
    pub theme: String,
    pub accent: String,
}

impl Appearance {
    fn validate(&self) -> Result<(), String> {
        if !matches!(self.theme.as_str(), "light" | "dark")
            || !matches!(self.accent.as_str(), "amber" | "blue" | "emerald" | "violet" | "rose")
        {
            return Err("Invalid backup appearance preferences".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub tray_mode: String,
    pub cost_mode: String,
    pub language: String,
    pub token_unit: crate::token_units::TokenUnit,
    #[serde(default)]
    pub primary_metric: crate::primary_metric::PrimaryMetric,
    #[serde(default)]
    pub model_display_names: ModelDisplayNames,
    pub appearance: Appearance,
}

impl Preferences {
    pub(crate) fn capture(settings: &Settings, appearance: Appearance) -> Result<Self, String> {
        let preferences = Self {
            tray_mode: settings.tray_mode.clone(),
            cost_mode: settings.cost_mode.clone(),
            language: settings.language.clone(),
            token_unit: settings.token_unit,
            primary_metric: settings.primary_metric,
            model_display_names: settings.model_display_names.clone(),
            appearance,
        };
        preferences.validate()?;
        Ok(preferences)
    }

    fn validate(&self) -> Result<(), String> {
        if !matches!(self.tray_mode.as_str(), "cost" | "tokens" | "off")
            || !matches!(self.cost_mode.as_str(), "auto" | "calculate" | "display")
            || !matches!(self.language.as_str(), "en" | "zh")
        {
            return Err("Invalid backup preferences".into());
        }
        model_names::validate_display_names(&self.model_display_names)?;
        self.appearance.validate()
    }

    fn apply(&self, local: &Settings) -> Settings {
        let mut restored = local.clone();
        restored.tray_mode = self.tray_mode.clone();
        restored.cost_mode = self.cost_mode.clone();
        restored.language = self.language.clone();
        restored.token_unit = self.token_unit;
        restored.primary_metric = self.primary_metric;
        restored.model_display_names = self.model_display_names.clone();
        restored.collection_initialized = false;
        restored
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceSummary {
    pub agent: String,
    pub records: i64,
    pub requests: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Summary {
    pub records: i64,
    pub first_timestamp_ms: Option<i64>,
    pub last_timestamp_ms: Option<i64>,
    pub sources: Vec<SourceSummary>,
    pub subscriptions: usize,
    pub price_rules: usize,
    pub budgets: usize,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    format_version: u32,
    app_version: String,
    database_version: i64,
    created_at_ms: i64,
    database_sha256: String,
    preferences_sha256: String,
    summary: Summary,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub backup_id: String,
    pub format_version: u32,
    pub app_version: String,
    pub database_version: i64,
    pub created_at_ms: i64,
    pub summary: Summary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub path: String,
    pub preview: Preview,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub collection_ready: bool,
    pub can_restore: bool,
    pub restored_pending_collection: bool,
    pub recovery_pending: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestoreJournal {
    backup_id: String,
    settings: Settings,
    preferences: Preferences,
    pricing_catalog: Option<String>,
}

pub struct Prepared {
    database: Connection,
    _directory: TempDir,
    pub preview: Preview,
    pub preferences: Preferences,
    pub(crate) pricing: crate::pricing::PricingMap,
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn version(database: &Connection) -> Result<i64, String> {
    database.query_row("PRAGMA user_version", [], |row| row.get(0)).map_err(error)
}

fn stored(database: &Connection, key: &str) -> Result<Option<String>, String> {
    database.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| row.get(0))
        .optional().map_err(error)
}

fn set_meta(database: &Connection, key: &str, value: &str) -> Result<(), String> {
    database.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    ).map_err(error)?;
    Ok(())
}

pub fn waiting_for_collection(database: &Connection) -> Result<bool, String> {
    Ok(stored(database, WAITING_KEY)?.is_some())
}

pub fn confirm_collection(database: &Connection) -> Result<(), String> {
    database.execute("DELETE FROM meta WHERE key = ?1", [WAITING_KEY]).map_err(error)?;
    Ok(())
}

pub fn recovery_pending(database: &Connection) -> Result<bool, String> {
    Ok(stored(database, JOURNAL_KEY)?.is_some())
}

pub fn restored_preferences(database: &Connection) -> Result<Option<Preferences>, String> {
    stored(database, RESTORED_PREFERENCES_KEY)?
        .map(|encoded| serde_json::from_str(&encoded).map_err(error))
        .transpose()
}

pub fn acknowledge_preferences(database: &Connection) -> Result<(), String> {
    database.execute("DELETE FROM meta WHERE key = ?1", [RESTORED_PREFERENCES_KEY]).map_err(error)?;
    Ok(())
}

fn rate_field(name: &str) -> bool {
    [
        "cache_creation_input_token_cost_above_1hr",
        "cache_creation_input_token_cost",
        "cache_read_input_token_cost",
        "input_cost_per_token",
        "output_cost_per_token",
    ].iter().any(|prefix| {
        let Some(suffix) = name.strip_prefix(prefix) else {
            return false;
        };
        let suffix = suffix.strip_suffix("_priority").unwrap_or(suffix);
        suffix.is_empty() || suffix.strip_prefix("_above_")
            .and_then(|suffix| suffix.strip_suffix("k_tokens"))
            .and_then(|threshold| threshold.parse::<u64>().ok())
            .is_some_and(|threshold| threshold > 0 && threshold.checked_mul(1000).is_some())
    })
}

fn public_catalog(raw: &str) -> Result<String, String> {
    if raw.len() as u64 > MAX_CATALOG_BYTES {
        return Err("Backup pricing catalog exceeds 16 MiB".into());
    }
    let catalog: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw).map_err(error)?;
    let filtered = catalog.into_iter().filter_map(|(model, value)| {
        if machine_identity(&model) {
            return None;
        }
        let values: serde_json::Map<String, serde_json::Value> = value.as_object()?.iter()
            .filter(|(name, value)| rate_field(name)
                && value.as_f64().is_some_and(|number| number.is_finite() && number >= 0.0))
            .map(|(name, value)| (name.clone(), value.clone())).collect();
        (!values.is_empty()).then_some((model, serde_json::Value::Object(values)))
    }).collect::<serde_json::Map<_, _>>();
    serde_json::to_string(&filtered).map_err(error)
}

pub(crate) fn read_catalog(directory: &Path) -> Result<Option<String>, String> {
    let path = directory.join(CATALOG_FILE);
    if !path.try_exists().map_err(error)? {
        return Ok(None);
    }
    if std::fs::metadata(&path).map_err(error)?.len() > MAX_CATALOG_BYTES {
        return Err("Backup pricing catalog exceeds 16 MiB".into());
    }
    let raw = std::fs::read_to_string(path).map_err(error)?;
    public_catalog(&raw).map(Some)
}

fn verify_pricing(database: &Connection, directory: &Path) -> Result<crate::pricing::PricingMap, String> {
    if let Some(catalog) = stored(database, CATALOG_KEY)? {
        if public_catalog(&catalog)? != catalog {
            return Err("Backup pricing catalog contains unsupported fields".into());
        }
        std::fs::write(directory.join(CATALOG_FILE), catalog).map_err(error)?;
    }
    crate::pricing::PricingMap::load(Some(directory.to_path_buf()))
        .with_rules(pricing_rules::load(database)?)
}

fn validate_user_state(database: &Connection) -> Result<(), String> {
    if let Some(state) = subscriptions::get(database)? {
        if !state.plans.is_array() {
            return Err("Invalid subscription plans in backup".into());
        }
    }
    pricing_rules::load(database)?;
    let budget_state = budgets::load(database)?;
    let mut identifiers = BTreeSet::new();
    for budget in &budget_state.budgets {
        if budget.id.trim().is_empty()
            || !identifiers.insert(&budget.id)
            || !matches!(budget.period.as_str(), "day" | "month")
            || !matches!(budget.metric.as_str(), "tokens" | "usd")
            || !budget.limit.is_finite()
            || budget.limit <= 0.0
            || budget.agent.as_ref().is_some_and(|agent| agent.trim().is_empty())
        {
            return Err("Invalid budget in backup".into());
        }
    }
    Ok(())
}

pub fn has_user_data(database: &Connection) -> Result<bool, String> {
    let records: bool = database.query_row(
        "SELECT EXISTS(SELECT 1 FROM entries)", [], |row| row.get(0),
    ).map_err(error)?;
    if records {
        return Ok(true);
    }
    validate_user_state(database)?;
    let subscriptions = subscriptions::get(database)?
        .is_some_and(|state| state.plans.as_array().is_some_and(|plans| !plans.is_empty()));
    let budget_state = budgets::load(database)?;
    Ok(subscriptions
        || !pricing_rules::load(database)?.is_empty()
        || !budget_state.budgets.is_empty()
        || !budget_state.notices.is_empty())
}

pub fn can_restore(database: &Connection) -> Result<bool, String> {
    Ok(!has_user_data(database)?
        && stored(database, RESTORED_KEY)?.is_none()
        && stored(database, JOURNAL_KEY)?.is_none())
}

fn summarize(database: &Connection) -> Result<Summary, String> {
    validate_user_state(database)?;
    let (records, first_timestamp_ms, last_timestamp_ms) = database.query_row(
        "SELECT COUNT(*), MIN(timestamp_ms), MAX(timestamp_ms) FROM entries",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(error)?;
    let mut statement = database.prepare(
        "SELECT agent, COUNT(*), SUM(request_count) FROM entries GROUP BY agent ORDER BY agent",
    ).map_err(error)?;
    let sources = statement.query_map([], |row| Ok(SourceSummary {
        agent: row.get(0)?,
        records: row.get(1)?,
        requests: row.get(2)?,
    })).map_err(error)?.collect::<Result<Vec<_>, _>>().map_err(error)?;
    Ok(Summary {
        records,
        first_timestamp_ms,
        last_timestamp_ms,
        sources,
        subscriptions: subscriptions::get(database)?
            .and_then(|state| state.plans.as_array().map(Vec::len)).unwrap_or(0),
        price_rules: pricing_rules::load(database)?.len(),
        budgets: budgets::load(database)?.budgets.len(),
    })
}

fn digest_reader(mut input: impl Read) -> Result<String, String> {
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer).map_err(error)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn digest_file(path: &Path) -> Result<String, String> {
    digest_reader(File::open(path).map_err(error)?)
}

fn portable_path(path: &str) -> String {
    if path.strip_prefix("restored:").is_some_and(|suffix|
        suffix.len() == 64 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return path.to_string();
    }
    format!("restored:{:x}", Sha256::digest(path.as_bytes()))
}

fn machine_identity(value: &str) -> bool {
    value.starts_with('/') || value.contains('\\') || value.contains(":/")
}

fn portable_key(value: &str) -> String {
    format!("restored-key:{:x}", Sha256::digest(value.as_bytes()))
}

pub(crate) fn reconnect_restored_key(database: &Connection, key: &str) -> Result<(), String> {
    if machine_identity(key) {
        database.execute(
            "UPDATE entries SET dedup_key = ?1 WHERE dedup_key = ?2
             AND NOT EXISTS(SELECT 1 FROM entries WHERE dedup_key = ?1)",
            params![key, portable_key(key)],
        ).map_err(error)?;
    }
    Ok(())
}

fn portable_project(project: &str) -> String {
    let absolute = project.starts_with('/')
        || project.starts_with("\\\\")
        || project.starts_with("file:")
        || project.as_bytes().get(1) == Some(&b':');
    if absolute {
        project.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()
            .unwrap_or_default().to_string()
    } else {
        project.to_string()
    }
}

fn columns(database: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut statement = database.prepare(&format!("PRAGMA table_info(\"{table}\")")).map_err(error)?;
    let names = statement.query_map([], |row| row.get(1)).map_err(error)?
        .collect::<Result<Vec<_>, _>>().map_err(error)?;
    Ok(names)
}

fn copy_table(
    source: &Connection,
    destination: &Connection,
    table: &str,
    sanitize: bool,
) -> Result<(), String> {
    let names = columns(destination, table)?;
    let selected = names.iter().map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>().join(",");
    let placeholders = (1..=names.len()).map(|index| format!("?{index}"))
        .collect::<Vec<_>>().join(",");
    let mut source_statement = source.prepare(&format!("SELECT {selected} FROM \"{table}\""))
        .map_err(error)?;
    let mut destination_statement = destination.prepare(
        &format!("INSERT INTO \"{table}\" ({selected}) VALUES ({placeholders})"),
    ).map_err(error)?;
    let mut rows = source_statement.query([]).map_err(error)?;
    while let Some(row) = rows.next().map_err(error)? {
        let mut values = (0..names.len()).map(|index| row.get::<_, Value>(index))
            .collect::<Result<Vec<_>, _>>().map_err(error)?;
        if sanitize {
            for (name, value) in names.iter().zip(&mut values) {
                if let Value::Text(text) = value {
                    if name == "file_path" {
                        *text = portable_path(text);
                    } else if name == "project" {
                        *text = portable_project(text);
                    } else if name == "dedup_key" && machine_identity(text) {
                        *text = portable_key(text);
                    } else if name == "session_id" && machine_identity(text) {
                        *text = portable_path(text);
                    }
                }
            }
        }
        destination_statement.execute(rusqlite::params_from_iter(values)).map_err(error)?;
    }
    Ok(())
}

fn copy_user_data(source: &Connection, destination: &Connection, sanitize: bool) -> Result<(), String> {
    for table in DATA_TABLES {
        copy_table(source, destination, table, sanitize)?;
    }
    for key in META_KEYS {
        if let Some(value) = stored(source, key)? {
            set_meta(destination, key, &value)?;
        }
    }
    Ok(())
}

fn schema(database: &Connection) -> Result<BTreeMap<String, (String, String)>, String> {
    let mut statement = database.prepare(
        "SELECT name, type, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name",
    ).map_err(error)?;
    let objects = statement.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))
        .map_err(error)?.collect::<Result<BTreeMap<_, _>, _>>().map_err(error)?;
    Ok(objects)
}

fn validate_database(database: &Connection, reference: &Connection) -> Result<(), String> {
    if version(database)? != version(reference)? || schema(database)? != schema(reference)? {
        return Err("Unsupported backup database schema".into());
    }
    let integrity: String = database.query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(error)?;
    if integrity != "ok" {
        return Err("Backup database integrity check failed".into());
    }
    let invalid: bool = database.query_row(
        "SELECT EXISTS(SELECT 1 FROM entries WHERE dedup_key IS NULL
         OR input_tokens < 0 OR output_tokens < 0 OR cache_creation_5m < 0
         OR cache_creation_1h < 0 OR cache_read_tokens < 0 OR total_tokens < 0
         OR request_count < 0 OR calculated_cost < 0
         OR file_path NOT GLOB 'restored:*' OR length(file_path) != 73
         OR substr(file_path, 10) GLOB '*[^0-9a-f]*')",
        [], |row| row.get(0),
    ).map_err(error)?;
    if invalid {
        return Err("Invalid usage records in backup".into());
    }
    for table in ["scanned_files", "codex_copies", "pending_rescans", "cache_metadata_rescans", "source_diagnostics"] {
        let count: i64 = database.query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |row| row.get(0))
            .map_err(error)?;
        if count != 0 {
            return Err("Backup contains machine-specific scan state".into());
        }
    }
    let mut statement = database.prepare("SELECT key FROM meta").map_err(error)?;
    for key in statement.query_map([], |row| row.get::<_, String>(0)).map_err(error)? {
        if !META_KEYS.contains(&key.map_err(error)?.as_str()) {
            return Err("Backup contains unsupported metadata".into());
        }
    }
    validate_user_state(database)
}

#[cfg(test)]
pub(crate) fn create(
    source: &Connection,
    preferences: &Preferences,
    destination: &Path,
) -> Result<Preview, String> {
    create_with_catalog(source, preferences, destination, None)
}

pub(crate) fn create_with_catalog(
    source: &Connection,
    preferences: &Preferences,
    destination: &Path,
    pricing_catalog: Option<&str>,
) -> Result<Preview, String> {
    preferences.validate()?;
    if destination.try_exists().map_err(error)? {
        return Err("Backup destination already exists".into());
    }
    let directory = tempfile::tempdir().map_err(error)?;
    let snapshot_path = directory.path().join("snapshot.sqlite");
    let mut snapshot = Connection::open(&snapshot_path).map_err(error)?;
    {
        let backup = rusqlite::backup::Backup::new(source, &mut snapshot).map_err(error)?;
        backup.run_to_completion(128, Duration::from_millis(1), None).map_err(error)?;
    }
    let database_path = directory.path().join(DATABASE_NAME);
    let mut database = db::open(&database_path)?;
    {
        let transaction = database.transaction().map_err(error)?;
        copy_user_data(&snapshot, &transaction, true)?;
        if let Some(catalog) = pricing_catalog {
            set_meta(&transaction, CATALOG_KEY, &public_catalog(catalog)?)?;
        }
        transaction.commit().map_err(error)?;
    }
    verify_pricing(&database, directory.path())?;
    let summary = summarize(&database)?;
    let database_version = version(&database)?;
    database.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE; VACUUM;")
        .map_err(error)?;
    drop(database);
    let database_size = std::fs::metadata(&database_path).map_err(error)?.len();
    if database_size > MAX_DATABASE_BYTES {
        return Err("Backup database exceeds the supported 4 GiB size".into());
    }
    let preferences_bytes = serde_json::to_vec(preferences).map_err(error)?;
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        database_version,
        created_at_ms: chrono::Utc::now().timestamp_millis(),
        database_sha256: digest_file(&database_path)?,
        preferences_sha256: digest_reader(preferences_bytes.as_slice())?,
        summary,
    };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(error)?;
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
    {
        let mut archive = zip::ZipWriter::new(output.as_file_mut());
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        archive.start_file(MANIFEST_NAME, options).map_err(error)?;
        archive.write_all(&manifest_bytes).map_err(error)?;
        archive.start_file(PREFERENCES_NAME, options).map_err(error)?;
        archive.write_all(&preferences_bytes).map_err(error)?;
        archive.start_file(DATABASE_NAME, options).map_err(error)?;
        std::io::copy(&mut File::open(&database_path).map_err(error)?, &mut archive).map_err(error)?;
        archive.finish().map_err(error)?;
    }
    output.as_file().sync_all().map_err(error)?;
    let preview = preview(&manifest, digest_file(output.path())?);
    output.persist_noclobber(destination).map_err(error)?;
    Ok(preview)
}

fn preview(manifest: &Manifest, backup_id: String) -> Preview {
    Preview {
        backup_id,
        format_version: manifest.format_version,
        app_version: manifest.app_version.clone(),
        database_version: manifest.database_version,
        created_at_ms: manifest.created_at_ms,
        summary: manifest.summary.clone(),
    }
}

fn read_json_entry<T: for<'de> Deserialize<'de>>(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
) -> Result<(T, Vec<u8>), String> {
    let mut bytes = Vec::new();
    archive.by_name(name).map_err(error)?.take(MAX_JSON_BYTES + 1)
        .read_to_end(&mut bytes).map_err(error)?;
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err("Backup metadata is too large".into());
    }
    let value = serde_json::from_slice(&bytes).map_err(error)?;
    Ok((value, bytes))
}

pub fn prepare(path: &Path) -> Result<Prepared, String> {
    let mut file = File::open(path).map_err(error)?;
    if file.metadata().map_err(error)?.len() > MAX_DATABASE_BYTES + 2 * MAX_JSON_BYTES + 1024 * 1024 {
        return Err("Backup archive is too large".into());
    }
    let backup_id = digest_reader(&mut file)?;
    file.seek(SeekFrom::Start(0)).map_err(error)?;
    let mut archive = zip::ZipArchive::new(file).map_err(error)?;
    if archive.len() != 3 {
        return Err("Backup must contain exactly three files".into());
    }
    let mut names = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(error)?;
        let name = entry.name().map_err(error)?;
        let allowed = [MANIFEST_NAME, PREFERENCES_NAME, DATABASE_NAME].contains(&name.as_ref());
        if !allowed || !names.insert(name.into_owned())
            || entry.enclosed_name().is_none() || entry.is_dir()
            || entry.compression() != zip::CompressionMethod::Stored
            || entry.unix_mode().is_some_and(|mode| mode & 0o170000 == 0o120000)
            || entry.size() > MAX_DATABASE_BYTES
        {
            return Err("Unsafe or unsupported backup archive entry".into());
        }
    }
    let (manifest, _): (Manifest, _) = read_json_entry(&mut archive, MANIFEST_NAME)?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(format!("Unsupported backup format version {}", manifest.format_version));
    }
    let (preferences, preferences_bytes): (Preferences, _) = read_json_entry(&mut archive, PREFERENCES_NAME)?;
    preferences.validate()?;
    if digest_reader(preferences_bytes.as_slice())? != manifest.preferences_sha256 {
        return Err("Backup preferences checksum does not match".into());
    }
    let directory = tempfile::tempdir().map_err(error)?;
    let database_path = directory.path().join(DATABASE_NAME);
    let mut output = File::create(&database_path).map_err(error)?;
    std::io::copy(&mut archive.by_name(DATABASE_NAME).map_err(error)?.take(MAX_DATABASE_BYTES + 1), &mut output)
        .map_err(error)?;
    output.sync_all().map_err(error)?;
    drop(output);
    if digest_file(&database_path)? != manifest.database_sha256 {
        return Err("Backup database checksum does not match".into());
    }
    let reference = db::open(&directory.path().join("reference.sqlite"))?;
    if manifest.database_version != version(&reference)? {
        return Err(format!("Unsupported backup database version {}", manifest.database_version));
    }
    let database = Connection::open_with_flags(
        &database_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ).map_err(error)?;
    database.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;").map_err(error)?;
    validate_database(&database, &reference)?;
    let pricing = verify_pricing(&database, directory.path())?;
    if summarize(&database)? != manifest.summary {
        return Err("Backup summary does not match its database".into());
    }
    let mut file = archive.into_inner();
    file.seek(SeekFrom::Start(0)).map_err(error)?;
    if digest_reader(file)? != backup_id {
        return Err("The backup changed while it was being verified".into());
    }
    Ok(Prepared {
        _directory: directory,
        database,
        preview: preview(&manifest, backup_id),
        preferences,
        pricing,
    })
}

fn atomic_write(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(error)?;
    temporary.write_all(bytes).map_err(error)?;
    temporary.as_file().sync_all().map_err(error)?;
    temporary.persist(directory.join(name)).map_err(error)?;
    Ok(())
}

pub(crate) fn write_settings(directory: &Path, settings: &Settings) -> Result<(), String> {
    atomic_write(directory, "settings.json", &serde_json::to_vec_pretty(settings).map_err(error)?)
}

pub(crate) fn complete_pending(database: &mut Connection, directory: &Path) -> Result<Option<Preferences>, String> {
    let Some(encoded) = stored(database, JOURNAL_KEY)? else {
        return Ok(None);
    };
    let journal: RestoreJournal = serde_json::from_str(&encoded).map_err(error)?;
    journal.preferences.validate()?;
    if let Some(catalog) = &journal.pricing_catalog {
        atomic_write(directory, CATALOG_FILE, catalog.as_bytes())?;
    }
    write_settings(directory, &journal.settings)?;
    let transaction = database.transaction().map_err(error)?;
    set_meta(&transaction, RESTORED_KEY, &journal.backup_id)?;
    set_meta(&transaction, RESTORED_PREFERENCES_KEY, &serde_json::to_string(&journal.preferences).map_err(error)?)?;
    transaction.execute("DELETE FROM meta WHERE key = ?1", [JOURNAL_KEY]).map_err(error)?;
    transaction.commit().map_err(error)?;
    Ok(Some(journal.preferences))
}

pub(crate) fn restore(
    database: &mut Connection,
    directory: &Path,
    local_settings: &Settings,
    prepared: &Prepared,
    expected_id: &str,
) -> Result<Preferences, String> {
    if prepared.preview.backup_id != expected_id {
        return Err("The selected backup changed. Preview it again before restoring.".into());
    }
    if let Some(encoded) = stored(database, JOURNAL_KEY)? {
        let journal: RestoreJournal = serde_json::from_str(&encoded).map_err(error)?;
        if journal.backup_id != expected_id {
            return Err("A different backup restore is pending. Restart Willow to finish it.".into());
        }
        return complete_pending(database, directory)?
            .ok_or_else(|| "Restore journal disappeared".to_string());
    }
    let restored_settings = prepared.preferences.apply(local_settings);
    let pricing_catalog = if let Some(source_catalog) = stored(&prepared.database, CATALOG_KEY)? {
        let local_catalog = read_catalog(directory)?.unwrap_or_else(|| "{}".into());
        let mut merged: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&local_catalog).map_err(error)?;
        let source_catalog: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&source_catalog).map_err(error)?;
        merged.extend(source_catalog);
        Some(serde_json::to_string(&merged).map_err(error)?)
    } else {
        None
    };
    let journal = RestoreJournal {
        backup_id: expected_id.to_string(),
        settings: restored_settings,
        preferences: prepared.preferences.clone(),
        pricing_catalog,
    };
    let journal_bytes = serde_json::to_string(&journal).map_err(error)?;
    let transaction = database.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(error)?;
    if has_user_data(&transaction)? || stored(&transaction, RESTORED_KEY)?.is_some() {
        return Err("Restore requires an empty database. Existing usage, subscriptions, price rules and budgets are protected.".into());
    }
    for key in META_KEYS {
        transaction.execute("DELETE FROM meta WHERE key = ?1", [key]).map_err(error)?;
    }
    transaction.execute("DELETE FROM meta WHERE key = 'pricing_fingerprint'", []).map_err(error)?;
    for table in ["copilot_shutdown_coverage", "scanned_files", "codex_copies", "pending_rescans", "cache_metadata_rescans", "source_diagnostics"] {
        transaction.execute(&format!("DELETE FROM \"{table}\""), []).map_err(error)?;
    }
    copy_user_data(&prepared.database, &transaction, false)?;
    set_meta(&transaction, JOURNAL_KEY, &journal_bytes)?;
    set_meta(&transaction, WAITING_KEY, "1")?;
    transaction.commit().map_err(error)?;
    complete_pending(database, directory)
        .map_err(|failure| format!("Usage was restored and settings recovery is pending. Retry or restart Willow to finish. {failure}"))?
        .ok_or_else(|| "Restore journal disappeared".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters;
    use crate::pricing::PricingMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    #[test]
    fn primary_metric_backup_preferences_restore_and_default_for_older_backups() {
        use crate::primary_metric::PrimaryMetric;
        let mut settings = Settings::default();
        settings.primary_metric = PrimaryMetric::Cost;
        let captured = Preferences::capture(&settings, Appearance { theme: "dark".into(), accent: "emerald".into() }).unwrap();
        let mut encoded = serde_json::to_value(&captured).unwrap();
        let round_trip: Preferences = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(round_trip.apply(&Settings::default()).primary_metric, PrimaryMetric::Cost);
        encoded.as_object_mut().unwrap().remove("primaryMetric");
        let legacy: Preferences = serde_json::from_value(encoded).unwrap();
        assert_eq!(legacy.primary_metric, PrimaryMetric::Tokens);
        assert_eq!(legacy.apply(&settings).primary_metric, PrimaryMetric::Tokens);
        assert_eq!(legacy.apply(&settings).tray_mode, settings.tray_mode);
    }

    #[test]
    fn model_display_names_backup_round_trip_and_legacy_default() {
        let mut settings = Settings::default();
        settings.model_display_names.insert(
            "qoder".into(),
            BTreeMap::from([
                ("shared-model".into(), "hungerG".into()),
                ("qoder-model".into(), "hungerG".into()),
            ]),
        );
        let captured = Preferences::capture(
            &settings,
            Appearance { theme: "dark".into(), accent: "emerald".into() },
        ).unwrap();
        let restored = captured.apply(&Settings::default());
        assert_eq!(
            restored.model_display_names,
            settings.model_display_names,
        );
        let mut encoded = serde_json::to_value(captured).unwrap();
        encoded.as_object_mut().unwrap().remove("modelDisplayNames");
        let legacy: Preferences = serde_json::from_value(encoded).unwrap();
        assert!(legacy.model_display_names.is_empty());
        assert!(legacy.apply(&settings).model_display_names.is_empty());
    }

    fn preferences() -> Preferences {
        Preferences::capture(&Settings::default(), Appearance {
            theme: "dark".into(),
            accent: "emerald".into(),
        }).unwrap()
    }

    fn fixture(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = |id: Option<&str>, tokens: u64| {
            serde_json::json!({
                "sessionId": "portable-session",
                "cwd": "E:\\private\\work\\Willow",
                "timestamp": "2026-11-20T12:00:00Z",
                "requestId": id,
                "message": {
                    "id": id,
                    "model": "claude-sonnet-4-5-20250929",
                    "usage": {
                        "input_tokens": tokens,
                        "output_tokens": 10,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 0,
                        "cache_creation": {
                            "ephemeral_5m_input_tokens": 0,
                            "ephemeral_1h_input_tokens": 0
                        }
                    }
                }
            }).to_string()
        };
        std::fs::write(path, format!("{}\n{}\n", line(Some("portable-message"), 100), line(None, 200))).unwrap();
    }

    fn scan(database: &Mutex<Connection>, paths: Vec<PathBuf>) {
        let adapter = &adapters::ALL[0];
        db::scan_sources(
            database,
            &PricingMap::load(None),
            paths.into_iter().map(|path| (adapter, path)),
            |_, _| {},
        ).unwrap();
    }

    fn source(directory: &Path) -> (Mutex<Connection>, PathBuf) {
        let log = directory.join("old-machine/session.jsonl");
        fixture(&log);
        let database = Mutex::new(db::open(&directory.join("source.sqlite")).unwrap());
        scan(&database, vec![log.clone()]);
        (database, log)
    }

    fn package(directory: &Path, database: &Connection) -> PathBuf {
        let path = directory.join("history.willowbackup");
        create(database, &preferences(), &path).unwrap();
        path
    }

    fn rewrite(path: &Path, change: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) {
        let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut files = BTreeMap::new();
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).unwrap();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            files.insert(file.name().unwrap().into_owned(), bytes);
        }
        drop(archive);
        change(&mut files);
        let mut archive = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in files {
            archive.start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
            archive.write_all(&bytes).unwrap();
        }
        archive.finish().unwrap();
    }

    #[test]
    fn wal_snapshot_is_complete_and_export_never_replaces_a_file() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        assert!(std::fs::metadata(directory.path().join("source.sqlite-wal")).unwrap().len() > 0);
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        assert_eq!(prepared.preview.summary.records, 2);
        assert_eq!(prepared.preview.summary.sources[0].requests, 2);
        assert!(prepared.preview.summary.first_timestamp_ms.is_some());
        let original = std::fs::read(&path).unwrap();
        assert!(create(&db::lock(&database), &preferences(), &path).unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read(path).unwrap(), original);
    }

    #[test]
    fn portable_snapshot_excludes_local_paths_and_parser_state() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        db::lock(&database).execute(
            "INSERT INTO meta VALUES ('legacy_preferences', '{\"secret\":\"unexported\"}')", [],
        ).unwrap();
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        let (path, project): (String, String) = prepared.database.query_row(
            "SELECT file_path, project FROM entries LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert!(path.starts_with("restored:"));
        assert_eq!(project, "Willow");
        assert_eq!(stored(&prepared.database, "legacy_preferences").unwrap(), None);
        assert_eq!(prepared.database.query_row("SELECT COUNT(*) FROM scanned_files", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        let database_bytes = std::fs::read(prepared._directory.path().join(DATABASE_NAME)).unwrap();
        assert!(!database_bytes.windows(b"private".len()).any(|bytes| bytes == b"private"));
        assert!(!database_bytes.windows(b"unexported".len()).any(|bytes| bytes == b"unexported"));
    }

    #[test]
    fn restore_survives_missing_logs_and_repeated_scans_under_a_new_directory() {
        let directory = tempfile::tempdir().unwrap();
        let (database, log) = source(directory.path());
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        let target_directory = directory.path().join("new-machine");
        std::fs::create_dir(&target_directory).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        assert!(!has_user_data(&target).unwrap());
        restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).unwrap();
        std::fs::remove_file(&log).unwrap();
        let target = Mutex::new(target);
        scan(&target, vec![]);
        assert_eq!(summarize(&db::lock(&target)).unwrap().records, 2);
        let relocated = target_directory.join("reselected/session.jsonl");
        fixture(&relocated);
        scan(&target, vec![relocated.clone()]);
        scan(&target, vec![relocated]);
        assert_eq!(summarize(&db::lock(&target)).unwrap().records, 2);
        assert!(waiting_for_collection(&db::lock(&target)).unwrap());
        assert!(restore(&mut db::lock(&target), &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).is_err());
        assert_eq!(summarize(&db::lock(&target)).unwrap().records, 2);
    }

    #[test]
    fn restoration_protects_usage_subscriptions_prices_and_budgets() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        let rules = vec![pricing_rules::PriceRule {
            id: "rule".into(),
            model: "fixture-model".into(),
            agent: None,
            effective_from_ms: 0,
            pricing: pricing_rules::RulePricing::Custom {
                input_per_million: 1.0,
                output_per_million: 1.0,
                cache_read_per_million: 0.0,
                cache_write_5m_per_million: 0.0,
                cache_write_1h_per_million: 0.0,
            },
        }];
        let occupied = [
            ("subscriptions_v2", r#"{"schemaVersion":2,"revision":1,"plans":[{"id":"plan"}]}"#.to_string()),
            ("custom_pricing_rules", serde_json::to_string(&rules).unwrap()),
            ("budgets_v1", r#"{"budgets":[{"id":"budget","agent":null,"period":"day","metric":"tokens","limit":100,"enabled":true}],"notices":[]}"#.to_string()),
        ];
        for (index, (key, value)) in occupied.iter().enumerate() {
            let target_directory = directory.path().join(index.to_string());
            std::fs::create_dir(&target_directory).unwrap();
            let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
            set_meta(&target, key, value).unwrap();
            assert!(restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).unwrap_err().contains("empty database"));
            assert_eq!(stored(&target, key).unwrap().as_deref(), Some(value.as_str()));
            assert_eq!(summarize(&target).unwrap().records, 0);
        }
        let target = &mut db::lock(&database);
        let before = summarize(target).unwrap();
        assert!(restore(target, directory.path(), &Settings::default(), &prepared, &prepared.preview.backup_id).is_err());
        assert_eq!(summarize(target).unwrap(), before);
    }

    #[test]
    fn empty_initialized_state_is_restorable_and_local_settings_are_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        let guard = db::lock(&database);
        set_meta(&guard, "subscriptions_v2", r#"{"schemaVersion":2,"revision":4,"plans":[{"id":"history-plan"}]}"#).unwrap();
        set_meta(&guard, "custom_pricing_rules", "[]").unwrap();
        set_meta(&guard, "budgets_v1", r#"{"budgets":[{"id":"budget","agent":null,"period":"month","metric":"usd","limit":10,"enabled":true}],"notices":[]}"#).unwrap();
        let path = package(directory.path(), &guard);
        drop(guard);
        let prepared = prepare(&path).unwrap();
        let target_directory = directory.path().join("target");
        std::fs::create_dir(&target_directory).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        set_meta(&target, "subscriptions_v2", r#"{"schemaVersion":2,"revision":1,"plans":[]}"#).unwrap();
        set_meta(&target, "custom_pricing_rules", "[]").unwrap();
        set_meta(&target, "budgets_v1", r#"{"budgets":[],"notices":[]}"#).unwrap();
        assert!(can_restore(&target).unwrap());
        let mut local = Settings::default();
        local.qoder_cn_env_owned = true;
        local.qoder_cn_previous_env = Some("local-owner".into());
        local.source_dirs.insert("claude-code".into(), vec![PathBuf::from("E:\\local\\logs")]);
        restore(&mut target, &target_directory, &local, &prepared, &prepared.preview.backup_id).unwrap();
        let restored = crate::load_settings(&target_directory);
        assert_eq!(restored.source_dirs, local.source_dirs);
        assert!(restored.qoder_cn_env_owned);
        assert_eq!(restored.qoder_cn_previous_env, local.qoder_cn_previous_env);
        assert!(!restored.collection_initialized);
        assert_eq!(summarize(&target).unwrap().subscriptions, 1);
        assert_eq!(summarize(&target).unwrap().budgets, 1);
        assert!(!can_restore(&target).unwrap());
        assert!(stored(&target, JOURNAL_KEY).unwrap().is_none());
    }

    #[test]
    fn interrupted_settings_restore_retries_from_the_committed_journal() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        let target_directory = directory.path().join("target");
        std::fs::create_dir(&target_directory).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        std::fs::create_dir(target_directory.join("settings.json")).unwrap();
        let failure = restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).unwrap_err();
        assert!(failure.contains("settings recovery is pending"));
        assert_eq!(summarize(&target).unwrap().records, 2);
        assert!(stored(&target, JOURNAL_KEY).unwrap().is_some());
        drop(target);
        std::fs::remove_dir(target_directory.join("settings.json")).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        assert!(complete_pending(&mut target, &target_directory).unwrap().is_some());
        assert!(complete_pending(&mut target, &target_directory).unwrap().is_none());
        assert_eq!(summarize(&target).unwrap().records, 2);
        assert!(stored(&target, JOURNAL_KEY).unwrap().is_none());
        assert_eq!(crate::load_settings(&target_directory).token_unit, preferences().token_unit);
    }

    #[test]
    fn import_failure_rolls_back_all_database_changes() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        let target_directory = directory.path().join("target");
        std::fs::create_dir(&target_directory).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        set_meta(&target, "subscriptions_v2", r#"{"schemaVersion":2,"revision":99,"plans":[]}"#).unwrap();
        target.execute_batch("CREATE TRIGGER fail_restore BEFORE INSERT ON meta WHEN NEW.key = 'backup_restore_journal' BEGIN SELECT RAISE(ABORT, 'restore failure'); END;").unwrap();
        assert!(restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).is_err());
        assert_eq!(summarize(&target).unwrap().records, 0);
        assert!(stored(&target, "subscriptions_v2").unwrap().unwrap().contains("99"));
        assert!(stored(&target, JOURNAL_KEY).unwrap().is_none());
        assert!(!target_directory.join("settings.json").exists());
    }

    #[test]
    fn checksum_future_version_and_zip_traversal_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        let path = package(directory.path(), &db::lock(&database));
        let original = std::fs::read(&path).unwrap();
        rewrite(&path, |files| {
            files.get_mut(PREFERENCES_NAME).unwrap().push(b' ');
        });
        assert!(prepare(&path).err().unwrap().contains("checksum"));
        std::fs::write(&path, &original).unwrap();
        rewrite(&path, |files| {
            let mut manifest: serde_json::Value = serde_json::from_slice(&files[MANIFEST_NAME]).unwrap();
            manifest["formatVersion"] = 999.into();
            files.insert(MANIFEST_NAME.into(), serde_json::to_vec(&manifest).unwrap());
        });
        assert!(prepare(&path).err().unwrap().contains("format version"));
        std::fs::write(&path, &original).unwrap();
        rewrite(&path, |files| {
            let mut manifest: serde_json::Value = serde_json::from_slice(&files[MANIFEST_NAME]).unwrap();
            manifest["databaseVersion"] = 999.into();
            files.insert(MANIFEST_NAME.into(), serde_json::to_vec(&manifest).unwrap());
        });
        assert!(prepare(&path).err().unwrap().contains("database version"));
        std::fs::write(&path, &original).unwrap();
        rewrite(&path, |files| {
            let bytes = files.remove(DATABASE_NAME).unwrap();
            files.insert("../escaped.sqlite".into(), bytes);
        });
        assert!(prepare(&path).err().unwrap().contains("Unsafe"));
        assert!(!directory.path().parent().unwrap().join("escaped.sqlite").exists());
    }

    #[test]
    fn preview_identity_prevents_replacing_a_backup_between_preview_and_restore() {
        let directory = tempfile::tempdir().unwrap();
        let (database, _) = source(directory.path());
        let path = package(directory.path(), &db::lock(&database));
        let prepared = prepare(&path).unwrap();
        let mut target = db::open(&directory.path().join("target.sqlite")).unwrap();
        assert!(restore(&mut target, directory.path(), &Settings::default(), &prepared, "wrong-id").unwrap_err().contains("changed"));
        assert_eq!(summarize(&target).unwrap().records, 0);
    }

    #[test]
    fn absolute_ids_are_private_and_reconnect_after_moving_the_same_log() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old/session.jsonl");
        std::fs::create_dir(old.parent().unwrap()).unwrap();
        let content = serde_json::json!({
            "sessionId": "C:\\private-user\\session",
            "cwd": "C:\\private-user\\Willow",
            "timestamp": "2026-11-20T12:00:00Z",
            "requestId": "request-1",
            "message": {
                "id": "C:\\private-user\\message-1",
                "model": "claude-sonnet-4-5-20250929",
                "usage": { "input_tokens": 100, "output_tokens": 10 }
            }
        }).to_string() + "\n";
        std::fs::write(&old, &content).unwrap();
        let source = Mutex::new(db::open(&directory.path().join("source.sqlite")).unwrap());
        scan(&source, vec![old.clone()]);
        db::lock(&source).execute("UPDATE entries SET project = 'file:///C:/private-user/Willow'", []).unwrap();
        let path = package(directory.path(), &db::lock(&source));
        let prepared = prepare(&path).unwrap();
        let bytes = std::fs::read(prepared._directory.path().join(DATABASE_NAME)).unwrap();
        assert!(!bytes.windows(b"private-user".len()).any(|bytes| bytes == b"private-user"));
        assert_eq!(prepared.database.query_row("SELECT project FROM entries", [], |row| row.get::<_, String>(0)).unwrap(), "Willow");
        let target_directory = directory.path().join("target");
        std::fs::create_dir(&target_directory).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).unwrap();
        std::fs::remove_file(old).unwrap();
        let relocated = target_directory.join("another-root/session.jsonl");
        std::fs::create_dir(relocated.parent().unwrap()).unwrap();
        std::fs::write(&relocated, content).unwrap();
        let target = Mutex::new(target);
        scan(&target, vec![relocated.clone()]);
        scan(&target, vec![relocated]);
        assert_eq!(summarize(&db::lock(&target)).unwrap().records, 1);
        let path = target_directory.join("export-again.willowbackup");
        create(&db::lock(&target), &preferences(), &path).unwrap();
        let prepared_again = prepare(&path).unwrap();
        let bytes = std::fs::read(prepared_again._directory.path().join(DATABASE_NAME)).unwrap();
        assert!(!bytes.windows(b"private-user".len()).any(|bytes| bytes == b"private-user"));
    }

    #[test]
    fn restored_copilot_coverage_suppresses_old_spans_and_keeps_new_requests() {
        let directory = tempfile::tempdir().unwrap();
        let shutdown = directory.path().join("original/session-state/s/events.jsonl");
        std::fs::create_dir_all(shutdown.parent().unwrap()).unwrap();
        std::fs::write(&shutdown, serde_json::json!({
            "type": "session.shutdown",
            "id": "shutdown-1",
            "timestamp": "2026-01-01T01:00:00Z",
            "data": { "modelMetrics": { "test-model": {
                "usage": { "inputTokens": 100 },
                "requests": { "count": 20 }
            }}}
        }).to_string()).unwrap();
        let source = Mutex::new(db::open(&directory.path().join("source.sqlite")).unwrap());
        let adapter = adapters::by_agent(adapters::copilot::AGENT).unwrap();
        db::scan_sources(&source, &PricingMap::load(None), vec![(adapter, shutdown.clone())], |_, _| {}).unwrap();
        let path = package(directory.path(), &db::lock(&source));
        let prepared = prepare(&path).unwrap();
        let target_directory = directory.path().join("target");
        std::fs::create_dir(&target_directory).unwrap();
        let mut target = db::open(&target_directory.join("target.sqlite")).unwrap();
        restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).unwrap();
        std::fs::remove_file(shutdown).unwrap();
        let span = |id: &str, day: u64, input: u64| serde_json::json!({
            "type": "span",
            "traceId": id,
            "spanId": "span",
            "name": "chat test-model",
            "endTime": [1_767_225_600_u64 + (day - 1) * 86400, 0],
            "attributes": {
                "gen_ai.operation.name": "chat",
                "gen_ai.response.model": "test-model",
                "gen_ai.conversation.id": "s",
                "gen_ai.usage.input_tokens": input
            }
        }).to_string();
        let otel = target_directory.join("moved-otel.jsonl");
        std::fs::write(&otel, format!("{}\n{}\n", span("old", 1, 100), span("new", 3, 5))).unwrap();
        static OTEL: adapters::AdapterDef = adapters::AdapterDef {
            agent: adapters::copilot::AGENT,
            data_dirs: Vec::new,
            collect_files: Vec::new,
            parse_file: parse_copilot_otel,
            parse_append: None,
        };
        let target = Mutex::new(target);
        for _ in 0..2 {
            db::scan_sources(&target, &PricingMap::load(None), vec![(&OTEL, otel.clone())], |_, _| {}).unwrap();
            let totals: (i64, i64) = db::lock(&target).query_row(
                "SELECT SUM(request_count), SUM(total_tokens) FROM entries",
                [], |row| Ok((row.get(0)?, row.get(1)?)),
            ).unwrap();
            assert_eq!(totals, (21, 105));
        }
    }

    fn parse_copilot_otel(path: &Path) -> adapters::ParseResult<Vec<crate::types::UsageRecord>> {
        adapters::copilot::parse_otel_file(path, None)
    }

    #[test]
    fn online_only_alias_restores_offline_restarts_and_keeps_prices_and_history() {
        let directory = tempfile::tempdir().unwrap();
        let (source, _) = source(directory.path());
        let catalog = serde_json::json!({
            "online-only-model": {
                "input_cost_per_token": 0.000004,
                "output_cost_per_token": 0.000008,
                "cache_read_input_token_cost": 0.000001,
                "private_metadata": "sensitive-fixture",
                "api_key": "sensitive-fixture"
            }
        }).to_string();
        std::fs::write(directory.path().join(CATALOG_FILE), &catalog).unwrap();
        let rules = vec![pricing_rules::PriceRule {
            id: "online-alias".into(),
            model: "offline-alias".into(),
            agent: None,
            effective_from_ms: 0,
            pricing: pricing_rules::RulePricing::Alias { target_model: "online-only-model".into() },
        }];
        assert!(PricingMap::load(None).with_rules(rules.clone()).is_err());
        let prices = PricingMap::load(Some(directory.path().to_path_buf())).with_rules(rules).unwrap();
        let mut guard = db::lock(&source);
        guard.execute("UPDATE entries SET model = 'offline-alias'", []).unwrap();
        pricing_rules::save(&mut guard, &prices).unwrap();
        let before: f64 = guard.query_row("SELECT SUM(calculated_cost) FROM entries", [], |row| row.get(0)).unwrap();
        assert!((before - 0.00136).abs() < 1e-12);
        let path = directory.path().join("online-alias.willowbackup");
        create_with_catalog(&guard, &preferences(), &path, Some(&catalog)).unwrap();
        drop(guard);
        let prepared = prepare(&path).unwrap();
        let saved_catalog = stored(&prepared.database, CATALOG_KEY).unwrap().unwrap();
        assert!(!saved_catalog.contains("sensitive-fixture"));
        assert!(!saved_catalog.contains("api_key"));
        let target_directory = directory.path().join("offline-target");
        std::fs::create_dir(&target_directory).unwrap();
        let database_path = target_directory.join("target.sqlite");
        let mut target = db::open(&database_path).unwrap();
        std::fs::create_dir(target_directory.join("settings.json")).unwrap();
        assert!(restore(&mut target, &target_directory, &Settings::default(), &prepared, &prepared.preview.backup_id).is_err());
        assert!(target_directory.join(CATALOG_FILE).is_file());
        assert!(recovery_pending(&target).unwrap());
        std::fs::remove_dir(target_directory.join("settings.json")).unwrap();
        drop(target);
        let mut target = db::open(&database_path).unwrap();
        complete_pending(&mut target, &target_directory).unwrap();
        let restored_prices = PricingMap::load(Some(target_directory.clone()))
            .with_rules(pricing_rules::load(&target).unwrap()).unwrap();
        assert_eq!(restored_prices.resolve_for("claude-code", "offline-alias", 1_795_176_000_000).unwrap().base.input, Some(0.000004));
        let target = Mutex::new(target);
        db::reprice_if_needed(&target, &restored_prices).unwrap();
        let after: f64 = db::lock(&target).query_row("SELECT SUM(calculated_cost) FROM entries", [], |row| row.get(0)).unwrap();
        assert!((after - before).abs() < 1e-12);
        assert!(restored_preferences(&db::lock(&target)).unwrap().is_some());
        acknowledge_preferences(&db::lock(&target)).unwrap();
        assert!(restored_preferences(&db::lock(&target)).unwrap().is_none());
    }
}
