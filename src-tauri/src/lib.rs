pub mod adapters;
pub mod aggregate;
pub mod backup;
pub mod budgets;
pub mod cache_metrics;
pub mod cost;
pub mod db;
pub mod discovery;
#[cfg(target_os = "macos")]
pub mod notch;
pub mod pricing;
pub mod pricing_rules;
pub mod reports;
pub mod subscriptions;
pub mod types;
#[cfg(windows)]
mod legacy_web_storage;
#[cfg(any(target_os = "macos", test))]
mod legacy_webkit_storage;
mod migration;
mod token_units;
pub mod primary_metric;
pub mod live_tokens;
pub mod usage_watcher;
pub mod model_names;
mod updates;
#[cfg(windows)]
mod windows_autostart;
#[cfg(windows)]
mod windows_widget;
use token_units::TokenUnit;
use primary_metric::PrimaryMetric;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
#[cfg(not(windows))]
use tauri_plugin_notification::NotificationExt;
#[cfg(target_os = "macos")]
use tauri::utils::config::WindowEffectsConfig;
#[cfg(target_os = "macos")]
use tauri::utils::{WindowEffect, WindowEffectState};
#[cfg(not(windows))]
use tauri_plugin_positioner::{Position, WindowExt};

use crate::cost::CostMode;
use crate::db::lock;
use crate::pricing::PricingMap;

/// macOS menu bar wants a monochrome template icon; Windows/Linux trays
/// render the icon as-is, so ship the colored app icon there.
#[cfg(target_os = "macos")]
const TRAY_ICON: &[u8] = include_bytes!("../icons/tray-icon.png");
#[cfg(not(target_os = "macos"))]
const TRAY_ICON: &[u8] = include_bytes!("../icons/32x32.png");

/// Online prices older than this are refreshed in the background.
const PRICING_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const QUICK_WIDTH: f64 = 360.0;
const QUICK_HEIGHT: f64 = 460.0;

/// User settings persisted to settings.json in the app data dir.
#[derive(Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    /// Menu bar text when the notch bar is not in use: "cost" | "tokens" | "off"
    tray_mode: String,
    /// Notch companion bar (only takes effect on notched MacBooks).
    notch_enabled: bool,
    /// Cost mode shared by every window and the menu bar title.
    cost_mode: String,
    /// UI language ("en" | "zh"), for the tray tooltip.
    language: String,
    token_unit: TokenUnit,
    primary_metric: PrimaryMetric,
    model_display_names: model_names::ModelDisplayNames,
    qoder_cn_recording: bool,
    qoder_cn_env_owned: bool,
    qoder_cn_previous_env: Option<String>,
    source_dirs: std::collections::BTreeMap<String, Vec<PathBuf>>,
    collection_initialized: bool,
    #[cfg(windows)]
    usage_widget_enabled: bool,
    #[cfg(windows)]
    usage_widget_default_applied: bool,
    #[cfg(windows)]
    usage_widget_position: Option<windows_widget::Placement>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            tray_mode: "cost".to_string(),
            notch_enabled: true,
            cost_mode: "auto".to_string(),
            language: "en".to_string(),
            token_unit: TokenUnit::Chinese,
            primary_metric: PrimaryMetric::Tokens,
            model_display_names: model_names::ModelDisplayNames::new(),
            qoder_cn_recording: false,
            qoder_cn_env_owned: false,
            qoder_cn_previous_env: None,
            source_dirs: std::collections::BTreeMap::new(),
            collection_initialized: false,
            #[cfg(windows)]
            usage_widget_enabled: true,
            #[cfg(windows)]
            usage_widget_default_applied: false,
            #[cfg(windows)]
            usage_widget_position: None,
        }
    }
}

/// Geometry of the built-in display's notch, in logical px. All zeros on
/// machines (and platforms) without one.
#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotchInfo {
    pub has_notch: bool,
    pub notch_width: f64,
    pub bar_height: f64,
    pub screen_width: f64,
}

#[derive(Default)]
struct PricingRuntime {
    refreshing: bool,
    last_error: Option<String>,
}

struct AppState {
    conn: Mutex<rusqlite::Connection>,
    active_blocks: Mutex<aggregate::ActiveBlockCache>,
    /// Swapped wholesale on refresh; scans hold their own `Arc`, so
    /// queries never wait for a scan to finish.
    pricing: RwLock<Arc<PricingMap>>,
    pricing_rt: Mutex<PricingRuntime>,
    cache_dir: PathBuf,
    settings: Mutex<Settings>,
    /// Serializes whole scans (manual refresh, file watcher, pricing
    /// refresh) while leaving `conn` free for readers during the slow
    /// parse phase.
    scan_lock: Mutex<()>,
    /// Re-measured periodically on the main thread (displays come and go:
    /// clamshell mode, scaling changes).
    notch_info: Mutex<NotchInfo>,
}

impl AppState {
    fn pricing(&self) -> Arc<PricingMap> {
        self.pricing
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = lock(&self.settings);
        f(&mut s);
        save_settings(&self.cache_dir, &s);
    }

    fn notch_active(&self) -> bool {
        lock(&self.notch_info).has_notch && lock(&self.settings).notch_enabled
    }
}

fn settings_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("settings.json")
}

fn load_settings(cache_dir: &Path) -> Settings {
    let mut settings: Settings = std::fs::read_to_string(settings_path(cache_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if model_names::validate_display_names(&settings.model_display_names).is_err() {
        settings.model_display_names.clear();
    }
    #[cfg(windows)]
    {
        let mut settings = settings;
        if !settings.usage_widget_default_applied {
            settings.usage_widget_enabled = true;
            settings.usage_widget_default_applied = true;
            save_settings(cache_dir, &settings);
        }
        settings
    }
    #[cfg(not(windows))]
    settings
}

fn save_settings(cache_dir: &Path, settings: &Settings) {
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(settings_path(cache_dir), json);
    }
}

fn legacy_collection_profile(cache_dir: &Path, database_existed: bool) -> Result<bool, String> {
    match std::fs::read(settings_path(cache_dir)) {
        Ok(bytes) => {
            let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|failure| failure.to_string())?;
            let object = value.as_object().ok_or("Invalid Willow settings")?;
            Ok(!object.contains_key("collectionInitialized"))
        }
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => Ok(database_existed),
        Err(failure) => Err(failure.to_string()),
    }
}

fn initialize_collection_settings(settings: &mut Settings, conn: &rusqlite::Connection, legacy: bool) -> Result<(), String> {
    if backup::waiting_for_collection(conn)? {
        settings.collection_initialized = false;
    } else if legacy || backup::has_user_data(conn)? {
        settings.collection_initialized = true;
    }
    Ok(())
}

fn parse_mode(mode: Option<String>) -> CostMode {
    CostMode::from_str(mode.as_deref().unwrap_or("auto"))
}

/// Run one incremental scan (re-pricing first if prices changed), then
/// refresh the menu bar and tell every window when data changed.
fn run_scan(app: &AppHandle) -> Result<db::ScanStats, String> {
    let state = app.state::<AppState>();
    let stats = {
        let _scan_guard = lock(&state.scan_lock);
        if !state.settings().collection_initialized
            || backup::waiting_for_collection(&lock(&state.conn))?
        {
            return Ok(db::ScanStats::default());
        }
        let pricing = state.pricing();
        let progress_app = app.clone();
        let settings = state.settings();
        db::scan_with_sources(&state.conn, &pricing, &settings.source_dirs, move |done, total| {
            let _ = progress_app.emit(
                "scan-progress",
                serde_json::json!({ "done": done, "total": total }),
            );
        })
    };
    // Always settle the progress indicator, also after a failed scan.
    let _ = app.emit("scan-progress", serde_json::json!({ "done": 0, "total": 0 }));
    let stats = stats?;
    if stats.changed() {
        let _ = app.emit("usage-updated", ());
    }
    let _ = evaluate_budgets(app);
    let _ = app.emit("sources-updated", ());
    update_tray_title(app);
    Ok(stats)
}

#[tauri::command]
async fn refresh_data(app: AppHandle) -> Result<db::ScanStats, String> {
    tauri::async_runtime::spawn_blocking(move || run_scan(&app))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn get_backup_status(state: tauri::State<AppState>) -> Result<backup::Status, String> {
    let conn = lock(&state.conn);
    Ok(backup::Status {
        collection_ready: state.settings().collection_initialized && !backup::waiting_for_collection(&conn)?,
        can_restore: backup::can_restore(&conn)?,
        restored_pending_collection: backup::waiting_for_collection(&conn)?,
        recovery_pending: backup::recovery_pending(&conn)?,
    })
}

#[tauri::command]
async fn confirm_start_collection(app: AppHandle) -> Result<db::ScanStats, String> {
    tauri::async_runtime::spawn_blocking(move || {
        {
            let state = app.state::<AppState>();
            let _scan_guard = lock(&state.scan_lock);
            let mut conn = lock(&state.conn);
            let recovered = backup::complete_pending(&mut conn, &state.cache_dir)?.is_some();
            let mut settings = lock(&state.settings);
            let mut next = if recovered { load_settings(&state.cache_dir) } else { settings.clone() };
            next.collection_initialized = true;
            backup::write_settings(&state.cache_dir, &next)?;
            backup::confirm_collection(&conn)?;
            *settings = next;
        }
        let _ = app.emit("collection-status-changed", ());
        run_scan(&app)
    }).await.map_err(|failure| failure.to_string())?
}

#[tauri::command(async)]
fn get_restored_backup_preferences(state: tauri::State<AppState>) -> Result<Option<backup::Preferences>, String> {
    backup::restored_preferences(&lock(&state.conn))
}

#[tauri::command(async)]
fn acknowledge_restored_backup_preferences(state: tauri::State<AppState>) -> Result<(), String> {
    backup::acknowledge_preferences(&lock(&state.conn))
}

#[tauri::command(async)]
fn create_usage_backup(
    app: AppHandle,
    state: tauri::State<AppState>,
    appearance: backup::Appearance,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let name = format!("Willow-{}.willowbackup", chrono::Local::now().format("%Y-%m-%d"));
    let destination = app.dialog().file()
        .set_file_name(name)
        .add_filter("Willow backup", &["willowbackup"])
        .blocking_save_file();
    let Some(destination) = destination else {
        return Ok(None);
    };
    let path = destination.into_path().map_err(|failure| failure.to_string())?;
    let _scan_guard = lock(&state.scan_lock);
    let conn = lock(&state.conn);
    let settings = lock(&state.settings);
    if subscriptions::get(&conn)?.is_none() {
        return Err("Subscription migration is still pending. Wait for Settings to finish loading before creating a backup.".into());
    }
    let preferences = backup::Preferences::capture(&settings, appearance)?;
    let catalog = backup::read_catalog(&state.cache_dir)?;
    backup::create_with_catalog(&conn, &preferences, &path, catalog.as_deref())?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

#[tauri::command(async)]
fn preview_usage_backup(app: AppHandle) -> Result<Option<backup::Selection>, String> {
    use tauri_plugin_dialog::DialogExt;
    let source = app.dialog().file()
        .add_filter("Willow backup", &["willowbackup"])
        .blocking_pick_file();
    let Some(source) = source else {
        return Ok(None);
    };
    let path = source.into_path().map_err(|failure| failure.to_string())?;
    let prepared = backup::prepare(&path)?;
    Ok(Some(backup::Selection {
        path: path.to_string_lossy().into_owned(),
        preview: prepared.preview,
    }))
}

#[tauri::command(async)]
fn restore_usage_backup(
    app: AppHandle,
    state: tauri::State<AppState>,
    path: String,
    backup_id: String,
) -> Result<backup::Preferences, String> {
    let prepared = backup::prepare(Path::new(&path))?;
    let result = {
        let _scan_guard = lock(&state.scan_lock);
        let mut conn = lock(&state.conn);
        let mut settings = lock(&state.settings);
        let result = backup::restore(&mut conn, &state.cache_dir, &settings, &prepared, &backup_id);
        if backup::waiting_for_collection(&conn)? {
            settings.collection_initialized = false;
            let prices = PricingMap::load(Some(state.cache_dir.clone()))
                .with_rules(pricing_rules::load(&conn)?)
                .unwrap_or_else(|_| prepared.pricing.clone());
            *state.pricing.write().unwrap_or_else(|failure| failure.into_inner()) = Arc::new(prices);
            *lock(&state.active_blocks) = aggregate::ActiveBlockCache::default();
        }
        if result.is_ok() {
            *settings = load_settings(&state.cache_dir);
        }
        result
    };
    let settings = state.settings();
    update_tray_title(&app);
    let _ = app.emit("usage-updated", ());
    let _ = app.emit("subscriptions-changed", ());
    let _ = app.emit("budget-updated", ());
    let _ = app.emit("sources-updated", ());
    let _ = app.emit("collection-status-changed", ());
    let _ = app.emit("token-unit-changed", settings.token_unit);
    let _ = app.emit("primary-metric-changed", settings.primary_metric);
    let _ = app.emit("model-display-names-changed", ());
    let _ = app.emit("cost-mode-changed", settings.cost_mode);
    if let Ok(status) = pricing_status(&app) {
        let _ = app.emit("pricing-updated", status);
    }
    result
}

/// Render today's usage next to the menu bar icon (macOS), according to
/// the configured tray display mode and cost mode. While the notch bar is
/// showing it carries the number, so the menu bar keeps just the icon.
fn update_tray_title(app: &AppHandle) {
    let state = app.state::<AppState>();
    let settings = state.settings();
    let mode = CostMode::from_str(&settings.cost_mode);
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let (cost, tokens): (f64, i64) = lock(&state.conn)
        .query_row(
            &format!(
                "SELECT COALESCE(SUM({}),0), COALESCE(SUM(total_tokens),0)
                 FROM entries WHERE date_local = ?1",
                aggregate::cost_expr(mode)
            ),
            [&today],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap_or((0.0, 0));

    if let Some(tray) = app.tray_by_id("main") {
        // "off" passes an empty string: set_title(None) does not clear an
        // already-set title on macOS.
        let title = if state.notch_active() {
            String::new()
        } else {
            match settings.tray_mode.as_str() {
                "off" => String::new(),
                "tokens" => settings.token_unit.format(tokens),
                _ => format!("${cost:.2}"),
            }
        };
        let _ = tray.set_title(Some(title));
        let tooltip = if settings.language == "zh" {
            format!("Willow — 今日 ${cost:.2} / {} tokens", settings.token_unit.format(tokens))
        } else {
            format!("Willow — today ${cost:.2} / {} tokens", settings.token_unit.format(tokens))
        };
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

#[tauri::command]
fn set_tray_mode(app: AppHandle, state: tauri::State<AppState>, mode: String) -> Result<(), String> {
    if !matches!(mode.as_str(), "cost" | "tokens" | "off") {
        return Err(format!("invalid tray mode: {mode}"));
    }
    state.update_settings(|s| s.tray_mode = mode);
    update_tray_title(&app);
    Ok(())
}

#[tauri::command]
fn get_tray_mode(state: tauri::State<AppState>) -> String {
    state.settings().tray_mode
}

#[tauri::command]
fn get_token_unit(state: tauri::State<AppState>) -> TokenUnit {
    state.settings().token_unit
}

#[tauri::command]
fn set_token_unit(app: AppHandle, state: tauri::State<AppState>, unit: TokenUnit) -> Result<(), String> {
    {
        let mut settings = lock(&state.settings);
        let mut next = settings.clone();
        next.token_unit = unit;
        let json = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        std::fs::write(settings_path(&state.cache_dir), json).map_err(|e| e.to_string())?;
        *settings = next;
    }
    update_tray_title(&app);
    let _ = app.emit("token-unit-changed", unit);
    Ok(())
}

#[tauri::command]
fn get_primary_metric(state: tauri::State<AppState>) -> PrimaryMetric {
    state.settings().primary_metric
}

fn persist_primary_metric(directory: &Path, settings: &mut Settings, metric: PrimaryMetric) -> Result<(), String> {
    let mut next = settings.clone();
    next.primary_metric = metric;
    let json = serde_json::to_string_pretty(&next).map_err(|error| error.to_string())?;
    std::fs::write(settings_path(directory), json).map_err(|error| error.to_string())?;
    *settings = next;
    Ok(())
}

#[tauri::command]
fn set_primary_metric(app: AppHandle, state: tauri::State<AppState>, metric: PrimaryMetric) -> Result<(), String> {
    persist_primary_metric(&state.cache_dir, &mut lock(&state.settings), metric)?;
    let _ = app.emit("primary-metric-changed", metric);
    Ok(())
}

fn persist_model_display_name(
    directory: &Path,
    settings: &mut Settings,
    agent: &str,
    raw_model_id: &str,
    value: &str,
) -> Result<Option<String>, String> {
    let mut next = settings.clone();
    let normalized = model_names::set_display_name(
        &mut next.model_display_names,
        agent,
        raw_model_id,
        value,
    )?;
    backup::write_settings(directory, &next)?;
    *settings = next;
    Ok(normalized)
}

#[tauri::command]
fn set_model_display_name(
    app: AppHandle,
    state: tauri::State<AppState>,
    agent: String,
    raw_model_id: String,
    display_name: String,
) -> Result<Option<String>, String> {
    let exists = {
        let conn = lock(&state.conn);
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE agent = ?1 AND model = ?2)",
            rusqlite::params![agent, raw_model_id],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|error| error.to_string())?
    };
    if !exists {
        return Err("This source model is no longer available. Refresh the model list.".into());
    }
    let normalized = persist_model_display_name(
        &state.cache_dir,
        &mut lock(&state.settings),
        &agent,
        &raw_model_id,
        &display_name,
    )?;
    let _ = app.emit(
        "model-display-names-changed",
        serde_json::json!({
            "agent": agent,
            "rawModelId": raw_model_id,
            "displayName": normalized,
        }),
    );
    Ok(normalized)
}

#[tauri::command]
fn get_cost_mode(state: tauri::State<AppState>) -> String {
    state.settings().cost_mode
}

#[tauri::command]
fn set_cost_mode(app: AppHandle, state: tauri::State<AppState>, mode: String) -> Result<(), String> {
    if !matches!(mode.as_str(), "auto" | "calculate" | "display") {
        return Err(format!("invalid cost mode: {mode}"));
    }
    state.update_settings(|s| s.cost_mode = mode.clone());
    update_tray_title(&app);
    let _ = app.emit("cost-mode-changed", mode);
    Ok(())
}

#[tauri::command]
fn set_language(app: AppHandle, state: tauri::State<AppState>, lang: String) -> Result<(), String> {
    if !matches!(lang.as_str(), "en" | "zh") {
        return Err(format!("invalid language: {lang}"));
    }
    state.update_settings(|s| s.language = lang);
    update_tray_title(&app);
    Ok(())
}

#[tauri::command]
fn get_notch_info(state: tauri::State<AppState>) -> NotchInfo {
    *lock(&state.notch_info)
}

#[tauri::command]
fn get_notch_enabled(state: tauri::State<AppState>) -> bool {
    state.settings().notch_enabled
}

#[tauri::command]
fn set_notch_enabled(app: AppHandle, state: tauri::State<AppState>, enabled: bool) -> Result<(), String> {
    state.update_settings(|s| s.notch_enabled = enabled);
    sync_notch_window(&app);
    update_tray_title(&app);
    Ok(())
}

/// Create or close the notch window to match the current display and
/// setting (macOS only).
fn sync_notch_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let state = app.state::<AppState>();
        let info = *lock(&state.notch_info);
        if info.has_notch && state.settings().notch_enabled {
            notch::create_window(app, info);
        } else if let Some(w) = app.get_webview_window("notch") {
            let _ = w.close();
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

/// The notch webview drives its own expand/collapse; the native window
/// must resize in lockstep (top-center anchored, growing downward).
#[tauri::command]
fn notch_resize(app: AppHandle, width: f64, height: f64) {
    #[cfg(target_os = "macos")]
    notch::resize(&app, width, height);
    #[cfg(not(target_os = "macos"))]
    let _ = (app, width, height);
}

/// Watch all agent log directories and rescan automatically when
/// anything changes, then notify every window. Directories that appear
/// later (an agent installed after launch) are picked up within a minute.
fn spawn_usage_watcher(handle: AppHandle) {
    use notify::{RecursiveMode, Watcher};
    use std::sync::mpsc::RecvTimeoutError;
    std::thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        let Ok(mut watcher) = notify::recommended_watcher(
            move |res: Result<notify::Event, notify::Error>| {
                let reset = match res {
                    Ok(event) => event.kind.is_remove(),
                    Err(_) => true,
                };
                let _ = tx.send(reset);
            },
        ) else {
            return;
        };
        let mut watched: HashSet<PathBuf> = HashSet::new();
        let mut last_dir_check: Option<Instant> = None;
        let mut last_fallback_scan = Instant::now();
        loop {
            if last_fallback_scan.elapsed() >= Duration::from_secs(60) {
                for directory in watched.drain() {
                    let _ = watcher.unwatch(&directory);
                }
                last_dir_check = None;
                let _ = run_scan(&handle);
                last_fallback_scan = Instant::now();
            }
            if last_dir_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
                let before = watched.len();
                let state = handle.state::<AppState>();
                let settings = state.settings();
                let desired: HashSet<PathBuf> = adapters::ALL.iter().flat_map(|a| (a.data_dirs)())
                    .chain(settings.source_dirs.values().flatten().cloned())
                    .map(|dir| std::fs::canonicalize(&dir).unwrap_or(dir))
                    .collect();
                for dir in watched.difference(&desired).cloned().collect::<Vec<_>>() {
                    let _ = watcher.unwatch(&dir);
                    watched.remove(&dir);
                }
                for dir in desired {
                    if !watched.contains(&dir)
                        && watcher.watch(&dir, RecursiveMode::Recursive).is_ok()
                    {
                        watched.insert(dir);
                    }
                }
                // A source appeared after the initial scan: pick it up.
                if last_dir_check.is_some() && watched.len() > before {
                    let _ = run_scan(&handle);
                }
                last_dir_check = Some(Instant::now());
            }
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(mut reset) => {
                    reset = usage_watcher::merge_events(&rx, reset);
                    if reset {
                        for directory in watched.drain() {
                            let _ = watcher.unwatch(&directory);
                        }
                        last_dir_check = None;
                    }
                    let _ = run_scan(&handle);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

/// Day rollover and display changes: at local midnight the menu bar and
/// every window move on to the new day; when the notch display appears,
/// disappears or changes scale, the notch window follows.
fn spawn_clock_and_display_monitor(handle: AppHandle) {
    std::thread::spawn(move || {
        let mut day = chrono::Local::now().date_naive();
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let today = chrono::Local::now().date_naive();
            if today != day {
                day = today;
                let _ = evaluate_budgets(&handle);
                update_tray_title(&handle);
                let _ = handle.emit("usage-updated", ());
            }
            #[cfg(target_os = "macos")]
            {
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = handle.run_on_main_thread(move || {
                    let info = objc2::MainThreadMarker::new()
                        .map(notch::detect)
                        .unwrap_or_default();
                    let _ = tx.send(info);
                });
                if let Ok(info) = rx.recv_timeout(Duration::from_secs(2)) {
                    let state = handle.state::<AppState>();
                    let changed = {
                        let mut current = lock(&state.notch_info);
                        let changed = *current != info;
                        *current = info;
                        changed
                    };
                    if changed {
                        sync_notch_window(&handle);
                        update_tray_title(&handle);
                        let _ = handle.emit("notch-info-changed", info);
                    }
                }
            }
        }
    });
}

#[tauri::command]
fn show_main_window(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    if let Some(q) = app.get_webview_window("quick") {
        let _ = q.hide();
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PricingStatus {
    /// "online" when a downloaded LiteLLM table is in use, else the
    /// embedded "snapshot".
    source: &'static str,
    snapshot_date: &'static str,
    fetched_at_ms: Option<i64>,
    model_count: usize,
    last_error: Option<String>,
    refreshing: bool,
    /// Models with usage but no known price (counted as $0).
    unpriced_models: Vec<String>,
}

fn pricing_status(app: &AppHandle) -> Result<PricingStatus, String> {
    let state = app.state::<AppState>();
    let (pricing, unpriced_models) = {
        let conn = lock(&state.conn);
        let pricing = state.pricing();
        let unpriced = db::unpriced_models(&conn, &pricing)?;
        (pricing, unpriced)
    };
    let rt = lock(&state.pricing_rt);
    Ok(PricingStatus {
        source: if pricing.fetched_at_ms.is_some() { "online" } else { "snapshot" },
        snapshot_date: pricing::SNAPSHOT_DATE,
        fetched_at_ms: pricing.fetched_at_ms,
        model_count: pricing.model_count(),
        last_error: rt.last_error.clone(),
        refreshing: rt.refreshing,
        unpriced_models,
    })
}

/// Download fresh prices, swap them in, and re-price stored usage. Runs
/// on a background thread; concurrent calls collapse into one.
fn refresh_pricing_blocking(app: &AppHandle) {
    let state = app.state::<AppState>();
    {
        let mut rt = lock(&state.pricing_rt);
        if rt.refreshing {
            return;
        }
        rt.refreshing = true;
    }
    if let Ok(status) = pricing_status(app) {
        let _ = app.emit("pricing-updated", status);
    }
    let result = refresh_pricing_catalog(&state, PricingMap::refresh_online_with_rules);
    {
        let mut rt = lock(&state.pricing_rt);
        rt.refreshing = false;
        rt.last_error = result.err();
    }
    let _ = run_scan(app);
    let _ = app.emit("usage-updated", ());
    if let Ok(status) = pricing_status(app) {
        let _ = app.emit("pricing-updated", status);
    }
}

fn refresh_pricing_catalog(
    state: &AppState,
    fetch: impl FnOnce(&Path, &[pricing_rules::PriceRule]) -> Result<usize, String>,
) -> Result<usize, String> {
    let _scan_guard = lock(&state.scan_lock);
    let rules = {
        let conn = lock(&state.conn);
        pricing_rules::load(&conn)?
    };
    fetch(&state.cache_dir, &rules)?;
    let fresh = PricingMap::load(Some(state.cache_dir.clone())).with_rules(rules)?;
    let count = fresh.model_count();
    let mut conn = lock(&state.conn);
    pricing_rules::save(&mut conn, &fresh)?;
    *state.pricing.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(fresh);
    Ok(count)
}

#[tauri::command(async)]
fn get_pricing_status(app: AppHandle) -> Result<PricingStatus, String> {
    pricing_status(&app)
}

#[tauri::command(async)]
fn get_price_rules(state: tauri::State<AppState>) -> Result<Vec<pricing_rules::PriceRule>, String> {
    pricing_rules::load(&lock(&state.conn))
}

#[tauri::command(async)]
fn preview_price_rules(
    state: tauri::State<AppState>,
    rules: Vec<pricing_rules::PriceRule>,
) -> Result<pricing_rules::PricePreview, String> {
    let _scan_guard = lock(&state.scan_lock);
    let conn = lock(&state.conn);
    let pricing = (*state.pricing()).clone().with_rules(rules)?;
    pricing_rules::preview(&conn, &pricing)
}

#[tauri::command(async)]
fn save_price_rules(
    app: AppHandle,
    state: tauri::State<AppState>,
    rules: Vec<pricing_rules::PriceRule>,
) -> Result<pricing_rules::PricePreview, String> {
    let result = {
        let _scan_guard = lock(&state.scan_lock);
        let pricing = (*state.pricing()).clone().with_rules(rules)?;
        let mut conn = lock(&state.conn);
        let result = pricing_rules::save(&mut conn, &pricing)?;
        *state.pricing.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(pricing);
        drop(conn);
        result
    };
    let _ = evaluate_budgets(&app);
    update_tray_title(&app);
    let _ = app.emit("usage-updated", ());
    if let Ok(status) = pricing_status(&app) {
        let _ = app.emit("pricing-updated", status);
    }
    Ok(result)
}

fn evaluate_budgets(app: &AppHandle) -> Result<Vec<budgets::Usage>, String> {
    evaluate_budget_rules(app, None)
}

fn evaluate_budget_rules(app: &AppHandle, budgets: Option<Vec<budgets::Budget>>) -> Result<Vec<budgets::Usage>, String> {
    let state = app.state::<AppState>();
    let (usage, notices) = {
        let _scan_guard = lock(&state.scan_lock);
        let pricing = state.pricing();
        budgets::evaluate(&mut lock(&state.conn), &pricing, chrono::Local::now(), budgets)?
    };
    if !notices.is_empty() {
        let _ = app.emit("budget-updated", ());
        let language = state.settings().language;
        let failures = budgets::deliver_notices(&notices, |notice| {
            let (title, body) = budgets::notification_message(notice, &language);
            send_budget_notification(app, title, &body)
        });
        if !failures.is_empty() {
            if let Err(error) = budgets::record_notification_errors(&mut lock(&state.conn), &failures) {
                eprintln!("Could not record budget notification failure: {error}");
            }
            let _ = app.emit("budget-updated", ());
        }
    }
    Ok(usage)
}

#[cfg(windows)]
fn send_budget_notification(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    let executable = tauri::utils::platform::current_exe().map_err(|error| error.to_string())?;
    let directory = executable.parent().ok_or("Cannot determine application directory")?;
    let mut notification = notify_rust::Notification::new();
    notification.summary(title).body(body).auto_icon();
    if !directory.ends_with(Path::new("target").join("debug"))
        && !directory.ends_with(Path::new("target").join("release"))
    {
        notification.app_id(&app.config().identifier);
    }
    notification.show().map(|_| ()).map_err(|error| error.to_string())
}

#[cfg(not(windows))]
fn send_budget_notification(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    app.notification().builder().title(title).body(body).show().map_err(|error| error.to_string())
}

#[tauri::command]
fn get_budget_state(app: AppHandle, state: tauri::State<AppState>) -> Result<(budgets::State, Vec<budgets::Usage>), String> {
    let usage = evaluate_budgets(&app)?;
    Ok((budgets::load(&lock(&state.conn))?, usage))
}

#[tauri::command]
fn save_budgets(app: AppHandle, budgets: Vec<budgets::Budget>) -> Result<(), String> {
    evaluate_budget_rules(&app, Some(budgets))?;
    let _ = app.emit("budget-updated", ());
    Ok(())
}

#[tauri::command]
fn mark_budget_notices_read(app: AppHandle, state: tauri::State<AppState>) -> Result<(), String> {
    budgets::mark_read(&mut lock(&state.conn))?;
    let _ = app.emit("budget-updated", ());
    Ok(())
}

#[tauri::command(async)]
fn get_usage_report(
    state: tauri::State<AppState>,
    request: reports::ReportRequest,
) -> Result<reports::UsageReport, String> {
    let display_names = state.settings().model_display_names;
    reports::generate_with_model_names(
        &lock(&state.conn),
        &state.pricing(),
        &request,
        &display_names,
    )
}

#[tauri::command(async)]
fn render_usage_report(
    state: tauri::State<AppState>,
    request: reports::ReportRequest,
    format: String,
) -> Result<String, String> {
    reports::encode(get_usage_report(state, request)?, &format)
}

#[tauri::command(async)]
fn export_usage_report(
    app: AppHandle,
    state: tauri::State<AppState>,
    request: reports::ReportRequest,
    format: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let contents = render_usage_report(state, request, format.clone())?;
    let name = format!("Willow-{}.{}", chrono::Local::now().format("%Y-%m-%d"), format);
    let destination = app.dialog().file()
        .set_file_name(name)
        .add_filter(format.to_uppercase(), &[format.as_str()])
        .blocking_save_file();
    let Some(destination) = destination else {
        return Ok(None);
    };
    let path = destination.into_path().map_err(|error| error.to_string())?;
    reports::write_file(&path, &contents)?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

#[tauri::command]
async fn refresh_pricing(app: AppHandle) -> Result<PricingStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        refresh_pricing_blocking(&app);
        pricing_status(&app)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Background auto-refresh of LiteLLM pricing: on launch when the local
/// cache is older than a day, then re-checked every 6 hours.
fn spawn_pricing_auto_refresh(handle: AppHandle) {
    std::thread::spawn(move || loop {
        let state = handle.state::<AppState>();
        let stale = state
            .pricing()
            .fetched_at_ms
            .is_none_or(|at| {
                let age_ms = chrono::Utc::now().timestamp_millis() - at;
                age_ms < 0 || age_ms as u128 > PRICING_MAX_AGE.as_millis()
            });
        if stale {
            refresh_pricing_blocking(&handle);
        }
        std::thread::sleep(Duration::from_secs(6 * 3600));
    });
}

#[tauri::command(async)]
fn get_subscription_state(state: tauri::State<AppState>) -> Result<Option<subscriptions::SubscriptionState>, String> {
    subscriptions::get(&lock(&state.conn))
}

#[tauri::command(async)]
fn save_subscription_state(
    app: AppHandle,
    state: tauri::State<AppState>,
    expected_revision: Option<u64>,
    plans: serde_json::Value,
) -> Result<subscriptions::SubscriptionState, String> {
    let saved = subscriptions::save(&lock(&state.conn), expected_revision, plans)?;
    let _ = app.emit("subscriptions-changed", ());
    Ok(saved)
}

#[tauri::command(async)]
fn get_live_token_rate(state: tauri::State<AppState>) -> Result<live_tokens::LiveTokenSample, String> {
    let connection = lock(&state.conn);
    live_tokens::sample_at(&connection, chrono::Utc::now().timestamp_millis())
}

#[tauri::command(async)]
fn get_overview(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
) -> Result<aggregate::Overview, String> {
    aggregate::overview(&lock(&state.conn), since_ms, until_ms, parse_mode(cost_mode))
}

#[tauri::command(async)]
fn get_daily(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
) -> Result<Vec<aggregate::DailyRow>, String> {
    aggregate::daily(&lock(&state.conn), since_ms, until_ms, parse_mode(cost_mode))
}

#[tauri::command(async)]
fn get_hourly(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
) -> Result<Vec<aggregate::DailyRow>, String> {
    aggregate::hourly(&lock(&state.conn), since_ms, until_ms, parse_mode(cost_mode))
}

#[tauri::command(async)]
fn get_models(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
) -> Result<Vec<aggregate::ModelRow>, String> {
    let display_names = state.settings().model_display_names;
    let conn = lock(&state.conn);
    let mode = parse_mode(cost_mode);
    let mut rows = aggregate::models(&conn, since_ms, until_ms, mode)?;
    reports::enrich_models(
        &conn, &state.pricing(), &mut rows,
        reports::QueryScope { since_ms, until_ms, ..Default::default() }, None,
    )?;
    let mut sources = aggregate::model_sources(&conn, since_ms, until_ms, mode)?;
    reports::enrich_model_sources(
        &conn,
        &state.pricing(),
        &mut sources,
        reports::QueryScope { since_ms, until_ms, ..Default::default() },
    )?;
    let mut sources_by_model = std::collections::BTreeMap::<String, Vec<aggregate::ModelSourceRow>>::new();
    for mut source in sources {
        source.display_name = model_names::get_display_name(
            &display_names,
            &source.agent,
            &source.raw_model_id,
        )
        .map(str::to_string);
        sources_by_model.entry(source.raw_model_id.clone()).or_default().push(source);
    }
    for row in &mut rows {
        row.sources = sources_by_model.remove(&row.model).unwrap_or_default();
        let Some(shared_name) = row.sources.first().and_then(|source| source.display_name.as_ref()) else {
            continue;
        };
        if row.sources.iter().all(|source| source.display_name.as_ref() == Some(shared_name)) {
            row.display_name = Some(shared_name.clone());
        }
    }
    Ok(rows)
}

#[tauri::command(async)]
fn get_sessions(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<aggregate::SessionRow>, String> {
    aggregate::sessions(
        &lock(&state.conn),
        since_ms,
        until_ms,
        parse_mode(cost_mode),
        limit.unwrap_or(200),
    )
}

#[tauri::command(async)]
fn get_projects(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
    limit: Option<i64>,
    sort_by: Option<PrimaryMetric>,
) -> Result<Vec<aggregate::ProjectRow>, String> {
    aggregate::projects_sorted(
        &lock(&state.conn),
        since_ms,
        until_ms,
        parse_mode(cost_mode),
        limit.unwrap_or(20),
        sort_by.unwrap_or(PrimaryMetric::Cost),
    )
}

#[tauri::command(async)]
fn get_sessions_page(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
    search: Option<String>,
    agent: Option<String>,
    limit: Option<i64>,
    cursor: Option<aggregate::SessionCursor>,
) -> Result<aggregate::SessionPage, String> {
    aggregate::sessions_page(
        &lock(&state.conn),
        since_ms,
        until_ms,
        parse_mode(cost_mode),
        search.as_deref(),
        agent.as_deref(),
        limit.unwrap_or(50),
        cursor.as_ref(),
    )
}

#[tauri::command(async)]
fn get_active_block(
    state: tauri::State<AppState>,
    cost_mode: Option<String>,
) -> Result<Option<aggregate::Block>, String> {
    let conn = lock(&state.conn);
    let mut cache = lock(&state.active_blocks);
    cache.get(
        &conn,
        parse_mode(cost_mode),
        chrono::Utc::now().timestamp_millis(),
    )
}

#[tauri::command]
fn get_autostart(app: AppHandle) -> Result<bool, String> {
    #[cfg(windows)]
    {
        windows_autostart::status(&app.package_info().name)
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch().is_enabled().map_err(|error| error.to_string())
    }
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        windows_autostart::set_enabled(&app.package_info().name, enabled)
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_autostart::ManagerExt;
        let manager = app.autolaunch();
        if enabled {
            manager.enable()
        } else {
            manager.disable()
        }
        .map_err(|error| error.to_string())?;
        manager.is_enabled().map_err(|error| error.to_string())
    }
}

#[tauri::command(async)]
fn get_blocks(
    state: tauri::State<AppState>,
    since_ms: Option<i64>,
    cost_mode: Option<String>,
    agent: Option<String>,
) -> Result<Vec<aggregate::Block>, String> {
    aggregate::blocks(
        &lock(&state.conn),
        since_ms,
        parse_mode(cost_mode),
        5.0,
        agent.as_deref(),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceInfo {
    agent: String,
    label: String,
    dirs: Vec<String>,
    file_count: usize,
    detected: bool,
    has_usage: bool,
    variants: Vec<String>,
    custom_dirs: Vec<String>,
    capability: String,
    last_scan_ms: Option<i64>,
    last_success_ms: Option<i64>,
    record_count: i64,
    reason: Option<String>,
}

#[tauri::command(async)]
fn get_sources(state: tauri::State<AppState>) -> Vec<SourceInfo> {
    let settings = state.settings();
    let records = {
        let conn = lock(&state.conn);
        let collected = match conn.prepare("SELECT DISTINCT agent FROM entries") {
            Ok(mut stmt) => stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map(|rows| rows.filter_map(Result::ok).collect::<HashSet<_>>())
                .unwrap_or_default(),
            Err(_) => HashSet::new(),
        };
        collected
    };
    let mut sources = adapters::ALL
        .iter()
        .map(|adapter| {
            let dirs = (adapter.data_dirs)();
            let custom_dirs = settings.source_dirs.get(adapter.agent).cloned().unwrap_or_default();
            let conn = lock(&state.conn);
            let diagnostic: Option<(i64, Option<i64>, i64, Option<String>)> = conn.query_row(
                "SELECT last_scan_ms,last_success_ms,file_count,reason FROM source_diagnostics WHERE agent=?1",
                [adapter.agent], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).ok();
            let record_count = conn.query_row("SELECT COUNT(*) FROM entries WHERE agent=?1", [adapter.agent], |row| row.get(0)).unwrap_or(0);
            SourceInfo {
                agent: adapter.agent.to_string(),
                label: adapter.agent.to_string(),
                dirs: dirs.iter().chain(settings.source_dirs.get(adapter.agent).into_iter().flatten()).map(|p| p.to_string_lossy().into_owned()).collect(),
                file_count: diagnostic.as_ref().map_or(0, |value| value.2 as usize),
                detected: !dirs.is_empty() || !custom_dirs.is_empty() || records.contains(adapter.agent),
                has_usage: records.contains(adapter.agent),
                variants: Vec::new(),
                custom_dirs: settings.source_dirs.get(adapter.agent).into_iter().flatten().map(|p| p.to_string_lossy().into_owned()).collect(),
                capability: "read".to_string(),
                last_scan_ms: diagnostic.as_ref().map(|value| value.0),
                last_success_ms: diagnostic.as_ref().and_then(|value| value.1),
                record_count,
                reason: diagnostic.and_then(|value| value.3),
            }
        })
        .collect::<Vec<_>>();
    for detected in discovery::scan().into_iter().filter(|source| source.detected) {
        if let Some(source) = sources.iter_mut().find(|source| source.agent == detected.agent) {
            source.detected = true;
            source.variants.extend(detected.variants.iter().map(|s| s.to_string()));
            source.dirs.extend(detected.dirs.iter().map(|p| p.to_string_lossy().into_owned()));
            source.dirs.sort();
            source.dirs.dedup();
        } else {
            sources.push(SourceInfo {
                agent: detected.agent.to_string(),
                label: detected.label.to_string(),
                dirs: detected.dirs.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
                file_count: 0,
                detected: true,
                has_usage: records.contains(detected.agent),
                variants: detected.variants.iter().map(|s| s.to_string()).collect(),
                custom_dirs: Vec::new(),
                capability: "discovery-only".to_string(),
                last_scan_ms: None,
                last_success_ms: None,
                record_count: 0,
                reason: None,
            });
        }
    }
    sources.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
    sources
}

#[tauri::command]
fn add_source_dir(state: tauri::State<AppState>, agent: String, path: String) -> Result<(), String> {
    let adapter = adapters::by_agent(&agent).ok_or("Unknown source")?;
    let candidate = PathBuf::from(path);
    if !candidate.is_dir() { return Err("Choose an existing directory".into()); }
    let canonical = std::fs::canonicalize(candidate).map_err(|e| e.to_string())?;
    let _ = adapter;
    std::fs::read_dir(&canonical).map_err(|e| e.to_string())?;
    let mut settings = lock(&state.settings);
    let mut next = settings.clone();
    let dirs = next.source_dirs.entry(agent).or_default();
    if !dirs.contains(&canonical) { dirs.push(canonical); }
    let json = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
    std::fs::write(settings_path(&state.cache_dir), json).map_err(|e| e.to_string())?;
    *settings = next;
    Ok(())
}

#[tauri::command]
fn remove_source_dir(state: tauri::State<AppState>, agent: String, path: String) -> Result<(), String> {
    let target = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path));
    let mut settings = lock(&state.settings);
    let mut next = settings.clone();
    if let Some(dirs) = next.source_dirs.get_mut(&agent) {
        dirs.retain(|dir| dir != &target);
    }
    let json = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
    std::fs::write(settings_path(&state.cache_dir), json).map_err(|e| e.to_string())?;
    *settings = next;
    Ok(())
}

#[tauri::command]
fn validate_source_dir(agent: String, path: String) -> Result<usize, String> {
    if adapters::by_agent(&agent).is_none() { return Err("Unknown source".into()); }
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !canonical.is_dir() { return Err("Choose a directory".into()); }
    std::fs::read_dir(&canonical).map_err(|e| e.to_string())?;
    Ok(adapters::collect_files_in(&agent, &[canonical]).len())
}

#[tauri::command]
async fn choose_source_dir(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog().file().blocking_pick_folder().map(|p| p.to_string())
}

#[tauri::command]
fn get_legacy_preferences(state: tauri::State<AppState>) -> Result<std::collections::BTreeMap<String, String>, String> {
    let path = state.cache_dir.join("legacy-web-preferences.json");
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
fn acknowledge_legacy_preferences(state: tauri::State<AppState>) -> Result<(), String> {
    match std::fs::remove_file(state.cache_dir.join("legacy-web-preferences.json")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
fn get_qoder_cn_recording(state: tauri::State<AppState>) -> bool {
    state.settings().qoder_cn_recording
}

#[tauri::command]
fn set_qoder_cn_recording(
    app: AppHandle,
    state: tauri::State<AppState>,
    enabled: bool,
) -> Result<(), String> {
    #[cfg(not(windows))]
    if enabled {
        return Err("Qoder CN token recording is only available on Windows".to_string());
    }
    #[cfg(windows)]
    {
        let settings = state.settings();
        let (owned, previous) = set_current_user_qoder_recording(
            enabled,
            settings.qoder_cn_env_owned,
            settings.qoder_cn_previous_env.clone(),
        )?;
        state.update_settings(|s| {
            s.qoder_cn_recording = enabled;
            s.qoder_cn_env_owned = owned;
            s.qoder_cn_previous_env = previous;
        });
    }
    #[cfg(not(windows))]
    state.update_settings(|s| s.qoder_cn_recording = enabled);
    let _ = app.emit("qoder-cn-recording-changed", enabled);
    Ok(())
}

#[cfg(windows)]
fn set_current_user_qoder_recording(
    enabled: bool,
    was_owned: bool,
    previous: Option<String>,
) -> Result<(bool, Option<String>), String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let env = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags("Environment", winreg::enums::KEY_READ | winreg::enums::KEY_WRITE)
        .map_err(|e| e.to_string())?;
    const KEY: &str = "QODERCN_EXPOSE_TOKEN_USAGE";
    if enabled {
        let current: Option<String> = env.get_value(KEY).ok();
        if current.as_deref().is_some_and(|value| is_truthy_env(value)) {
            return Ok((was_owned, previous));
        }
        env.set_value(KEY, &"1").map_err(|e| e.to_string())?;
        broadcast_environment_change();
        Ok((true, current))
    } else {
        if was_owned {
            match env.get_value::<String, _>(KEY) {
                Ok(value) if is_truthy_env(&value) => match previous {
                    Some(value) => env.set_value(KEY, &value).map_err(|e| e.to_string())?,
                    None => env.delete_value(KEY).map_err(|e| e.to_string())?,
                },
                _ => {}
            }
            broadcast_environment_change();
            Ok((false, None))
        } else {
            Ok((false, None))
        }
    }
}

#[cfg(windows)]
fn is_truthy_env(value: &str) -> bool {
    !matches!(value.trim().to_ascii_lowercase().as_str(), "" | "0" | "false" | "no")
}

#[cfg(windows)]
fn broadcast_environment_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let topic: Vec<u16> = "Environment\0".encode_utf16().collect();
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            topic.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            2000,
            std::ptr::null_mut(),
        );
    }
}

#[tauri::command(async)]
fn get_session_models(
    state: tauri::State<AppState>,
    agent: String,
    session_id: String,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cost_mode: Option<String>,
) -> Result<Vec<aggregate::ModelRow>, String> {
    let display_names = state.settings().model_display_names;
    let conn = lock(&state.conn);
    let mut rows = aggregate::session_models(
        &conn, &agent, &session_id, since_ms, until_ms, parse_mode(cost_mode),
    )?;
    reports::enrich_models(
        &conn, &state.pricing(), &mut rows,
        reports::QueryScope { since_ms, until_ms, ..Default::default() },
        Some((&agent, &session_id)),
    )?;
    for row in &mut rows {
        row.display_name = model_names::get_display_name(&display_names, &agent, &row.model)
            .map(str::to_string);
    }
    Ok(rows)
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    // Hidden frameless popover window, shown next to the tray icon on click.
    let quick = WebviewWindowBuilder::new(app, "quick", WebviewUrl::App("index.html".into()))
        .title("Willow")
        .inner_size(QUICK_WIDTH, QUICK_HEIGHT)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false);
    // Transparent window + self-drawn rounded corners is a macOS look;
    // WebView2 transparency on Windows composites poorly (artifacts show
    // through), so the window stays opaque there. The HUD-window vibrancy
    // behind the webview gives the panel its frosted-glass material (the
    // radius matches the panel div's rounded-2xl).
    #[cfg(target_os = "macos")]
    let quick = quick.transparent(true).effects(WindowEffectsConfig {
        effects: vec![WindowEffect::HudWindow],
        state: Some(WindowEffectState::Active),
        radius: Some(16.0),
        color: None,
        interactive: false,
    });
    quick.build()?;

    let show = MenuItem::with_id(app, "show", "打开 Willow / Open Willow", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 / Quit", true, None::<&str>)?;
    #[cfg(windows)]
    let usage_widget = windows_widget::menu_item(app)?;
    #[cfg(windows)]
    let menu = Menu::with_items(app, &[&show, &usage_widget, &quit])?;
    #[cfg(not(windows))]
    let menu = Menu::with_items(app, &[&show, &quit])?;

    TrayIconBuilder::with_id("main")
        .icon(tauri::image::Image::from_bytes(TRAY_ICON)?)
        .icon_as_template(cfg!(target_os = "macos"))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "show" => show_main_window(app.clone()),
            #[cfg(windows)]
            windows_widget::LABEL => windows_widget::toggle(app, &usage_widget),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = &event
            {
                let app = tray.app_handle();
                if let Some(w) = app.get_webview_window("quick") {
                    if w.is_visible().unwrap_or(false) {
                        let _ = w.hide();
                    } else {
                        #[cfg(windows)]
                        if let TrayIconEvent::Click { position, rect, .. } = &event {
                            let _ = windows_widget::show_tray_details(&w, *position, rect);
                        }
                        #[cfg(not(windows))]
                        {
                            let pos = if cfg!(target_os = "macos") {
                                Position::TrayBottomCenter
                            } else {
                                Position::TrayCenter
                            };
                            let _ = w.move_window(pos);
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                }
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg(windows)]
fn show_migration_error(error: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let message: Vec<u16> = format!("Willow 无法打开或升级本地数据。请检查错误后重新启动。\n\nCould not open or upgrade Willow data. Correct the problem and restart.\n\n{error}\0").encode_utf16().collect();
    let title: Vec<u16> = "Willow\0".encode_utf16().collect();
    unsafe { MessageBoxW(std::ptr::null_mut(), message.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR); }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(not(windows))]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        tauri_plugin_autostart::MacosLauncher::LaunchAgent,
        None,
    ));
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_positioner::init())
        .setup(|app| {
            #[cfg(windows)]
            app.handle().plugin(tauri_plugin_updater::Builder::new().build())?;
            #[cfg(all(windows, not(debug_assertions)))]
            if let Err(error) = windows_autostart::repair(&app.package_info().name) {
                eprintln!("Could not repair Willow launch at login: {error}");
            }
            let data_dir = app
                .path()
                .app_data_dir()
                .expect("failed to resolve app data dir");
            if let Some(parent) = data_dir.parent() {
                #[cfg(windows)]
                let legacy_web_storage = dirs::data_local_dir()
                    .map(|dir| dir.join("com.tokbar.app/EBWebView/Default/Local Storage/leveldb"));
                #[cfg(target_os = "macos")]
                let legacy_web_storage = dirs::home_dir()
                    .map(|dir| dir.join("Library/WebKit/com.tokbar.app/WebsiteData"));
                #[cfg(not(any(windows, target_os = "macos")))]
                let legacy_web_storage: Option<std::path::PathBuf> = None;
                migration::migrate(
                    &parent.join("com.tokbar.app"),
                    &data_dir,
                    legacy_web_storage.as_deref(),
                )
                .map_err(|error| {
                    #[cfg(windows)]
                    show_migration_error(&error);
                    std::io::Error::other(format!("Could not import previous data: {error}"))
                })?;
            }
            let database_existed = data_dir.join("tokbar.db").is_file();
            let legacy_collection = legacy_collection_profile(&data_dir, database_existed)
                .map_err(std::io::Error::other)?;
            if !database_existed && !settings_path(&data_dir).exists() {
                backup::write_settings(&data_dir, &Settings::default()).map_err(std::io::Error::other)?;
            }
            let mut conn = db::open(&data_dir.join("tokbar.db")).map_err(|error| {
                #[cfg(windows)]
                show_migration_error(&error);
                std::io::Error::other(error)
            })?;
            backup::complete_pending(&mut conn, &data_dir).map_err(|error| {
                #[cfg(windows)]
                show_migration_error(&error);
                std::io::Error::other(error)
            })?;
            let pricing = PricingMap::load(Some(data_dir.clone()))
                .with_rules(pricing_rules::load(&conn).map_err(std::io::Error::other)?)
                .map_err(std::io::Error::other)?;
            let mut settings = load_settings(&data_dir);
            initialize_collection_settings(&mut settings, &conn, legacy_collection).map_err(std::io::Error::other)?;
            backup::write_settings(&data_dir, &settings).map_err(std::io::Error::other)?;
            #[cfg(target_os = "macos")]
            let notch_info = notch::detect(
                objc2::MainThreadMarker::new()
                    .expect("tauri setup runs on the main thread"),
            );
            #[cfg(not(target_os = "macos"))]
            let notch_info = NotchInfo::default();
            app.manage(AppState {
                conn: Mutex::new(conn),
                active_blocks: Mutex::new(aggregate::ActiveBlockCache::default()),
                pricing: RwLock::new(Arc::new(pricing)),
                pricing_rt: Mutex::new(PricingRuntime::default()),
                cache_dir: data_dir,
                settings: Mutex::new(settings),
                scan_lock: Mutex::new(()),
                notch_info: Mutex::new(notch_info),
            });
            setup_tray(app)?;
            #[cfg(windows)]
            windows_widget::start(app.handle());
            sync_notch_window(app.handle());
            update_tray_title(app.handle());
            spawn_pricing_auto_refresh(app.handle().clone());
            spawn_usage_watcher(app.handle().clone());
            spawn_clock_and_display_monitor(app.handle().clone());
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let _ = run_scan(&handle);
                let _ = evaluate_budgets(&handle);
            });
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Menu-bar app behavior: closing the main window hides it,
            // the app keeps running in the tray (quit via tray menu).
            tauri::WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                api.prevent_close();
                let _ = window.hide();
            }
            // The quick popover hides itself when it loses focus.
            tauri::WindowEvent::Focused(false) if window.label() == "quick" => {
                let _ = window.hide();
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            refresh_data,
            get_backup_status,
            get_restored_backup_preferences,
            acknowledge_restored_backup_preferences,
            confirm_start_collection,
            create_usage_backup,
            preview_usage_backup,
            restore_usage_backup,
            get_legacy_preferences,
            acknowledge_legacy_preferences,
            show_main_window,
            get_primary_metric,
            set_primary_metric,
            set_model_display_name,
            get_token_unit,
            set_token_unit,
            set_tray_mode,
            get_tray_mode,
            get_cost_mode,
            set_cost_mode,
            set_language,
            get_notch_info,
            get_notch_enabled,
            set_notch_enabled,
            notch_resize,
            get_pricing_status,
            refresh_pricing,
            get_price_rules,
            preview_price_rules,
            save_price_rules,
            get_budget_state,
            save_budgets,
            mark_budget_notices_read,
            get_usage_report,
            render_usage_report,
            export_usage_report,
            get_qoder_cn_recording,
            set_qoder_cn_recording,
            get_session_models,
            get_subscription_state,
            save_subscription_state,
            get_live_token_rate,
            get_overview,
            get_daily,
            get_hourly,
            get_models,
            get_sessions,
            get_sessions_page,
            get_active_block,
            get_autostart,
            set_autostart,
            get_projects,
            get_blocks,
            get_sources,
            add_source_dir,
            remove_source_dir,
            validate_source_dir,
            choose_source_dir,
            updates::check_for_app_update,
            updates::get_app_release,
            updates::open_app_release,
            #[cfg(windows)]
            windows_widget::show_widget_details,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod token_setting_tests {
    use super::*;

    fn pricing_refresh_state(directory: &Path) -> AppState {
        AppState {
            conn: Mutex::new(db::open(&directory.join("pricing-refresh.sqlite")).unwrap()),
            active_blocks: Mutex::new(aggregate::ActiveBlockCache::default()),
            pricing: RwLock::new(Arc::new(PricingMap::load(None))),
            pricing_rt: Mutex::new(PricingRuntime::default()),
            cache_dir: directory.to_path_buf(),
            settings: Mutex::new(Settings::default()),
            scan_lock: Mutex::new(()),
            notch_info: Mutex::new(NotchInfo::default()),
        }
    }

    #[test]
    fn pricing_refresh_releases_database_before_fetch_and_reacquires_for_save() {
        let directory = tempfile::tempdir().unwrap();
        let state = pricing_refresh_state(directory.path());
        let count = refresh_pricing_catalog(&state, |_, _| {
            let conn = state.conn.try_lock().expect("price fetch must not hold the database lock");
            assert!(backup::can_restore(&conn).unwrap());
            Ok(0)
        }).unwrap();
        assert!(count > 0);
        let conn = state.conn.try_lock().unwrap();
        let saved: String = conn.query_row(
            "SELECT value FROM meta WHERE key = 'pricing_fingerprint'", [], |row| row.get(0),
        ).unwrap();
        assert_eq!(saved, state.pricing().fingerprint());
    }

    #[test]
    fn pricing_refresh_failed_fetch_keeps_database_and_catalog_available() {
        let directory = tempfile::tempdir().unwrap();
        let state = pricing_refresh_state(directory.path());
        let original = state.pricing();
        let result = refresh_pricing_catalog(&state, |_, _| {
            assert!(state.conn.try_lock().is_ok(), "failed downloads must not block database readers");
            Err("offline fixture".into())
        });
        assert_eq!(result.unwrap_err(), "offline fixture");
        assert!(Arc::ptr_eq(&original, &state.pricing()));
        assert!(backup::can_restore(&state.conn.try_lock().unwrap()).unwrap());
        assert!(state.scan_lock.try_lock().is_ok());
    }

    #[test]
    fn collection_gate_distinguishes_fresh_installation_empty_upgrade_and_restore() {
        let directory = tempfile::tempdir().unwrap();
        assert!(!legacy_collection_profile(directory.path(), false).unwrap());
        assert!(legacy_collection_profile(directory.path(), true).unwrap());
        std::fs::write(settings_path(directory.path()), r#"{"language":"zh"}"#).unwrap();
        assert!(legacy_collection_profile(directory.path(), false).unwrap());
        let conn = db::open(&directory.path().join("empty.sqlite")).unwrap();
        let mut settings = load_settings(directory.path());
        initialize_collection_settings(&mut settings, &conn, true).unwrap();
        assert!(settings.collection_initialized);
        backup::write_settings(directory.path(), &Settings::default()).unwrap();
        assert!(!legacy_collection_profile(directory.path(), true).unwrap());
        let mut fresh = load_settings(directory.path());
        initialize_collection_settings(&mut fresh, &conn, false).unwrap();
        assert!(!fresh.collection_initialized);
        conn.execute("INSERT INTO meta VALUES ('backup_waiting_for_collection','1')", []).unwrap();
        initialize_collection_settings(&mut settings, &conn, true).unwrap();
        assert!(!settings.collection_initialized);
    }
    #[cfg(windows)]
    #[test]
    fn widget_upgrade_enables_once_and_keeps_later_opt_out() {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "willow-widget-default-{}-{timestamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            settings_path(&directory),
            r#"{"usageWidgetEnabled":false,"language":"zh"}"#,
        ).unwrap();
        let mut settings = load_settings(&directory);
        assert!(settings.usage_widget_enabled);
        assert!(settings.usage_widget_default_applied);
        assert_eq!(settings.language, "zh");
        settings.usage_widget_enabled = false;
        save_settings(&directory, &settings);
        assert!(!load_settings(&directory).usage_widget_enabled);
        std::fs::remove_file(settings_path(&directory)).unwrap();
        std::fs::remove_dir(&directory).unwrap();
    }

    #[test]
    fn primary_metric_save_persists_and_preserves_memory_on_write_failure() {
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let directory = std::env::temp_dir().join(format!("willow-primary-metric-{}-{timestamp}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let mut settings = Settings::default();
        persist_primary_metric(&directory, &mut settings, PrimaryMetric::Cost).unwrap();
        let restarted: Settings = serde_json::from_slice(&std::fs::read(settings_path(&directory)).unwrap()).unwrap();
        assert_eq!(restarted.primary_metric, PrimaryMetric::Cost);
        std::fs::remove_file(settings_path(&directory)).unwrap();
        std::fs::create_dir(settings_path(&directory)).unwrap();
        assert!(persist_primary_metric(&directory, &mut settings, PrimaryMetric::Tokens).is_err());
        assert_eq!(settings.primary_metric, PrimaryMetric::Cost);
        std::fs::remove_dir(settings_path(&directory)).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn primary_metric_defaults_for_legacy_settings_and_round_trips_independently() {
        let mut settings: Settings = serde_json::from_str(r#"{"language":"zh","trayMode":"cost","costMode":"display","tokenUnit":"international"}"#).unwrap();
        assert_eq!(settings.primary_metric, PrimaryMetric::Tokens);
        settings.primary_metric = PrimaryMetric::Cost;
        let restored: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored.primary_metric, PrimaryMetric::Cost);
        assert_eq!(restored.cost_mode, "display");
        assert_eq!(restored.tray_mode, "cost");
        assert_eq!(restored.token_unit, TokenUnit::International);
        assert!(serde_json::from_str::<Settings>(r#"{"primaryMetric":"invalid"}"#).is_err());
    }

    #[test]
    fn model_display_name_persistence_round_trips_clears_and_keeps_memory_on_failure() {
        let directory = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        assert_eq!(
            persist_model_display_name(
                directory.path(),
                &mut settings,
                "qoder",
                "raw-model",
                "  hungerG  ",
            ).unwrap(),
            Some("hungerG".into()),
        );
        let restarted: Settings = serde_json::from_slice(
            &std::fs::read(settings_path(directory.path())).unwrap(),
        ).unwrap();
        assert_eq!(
            model_names::get_display_name(&restarted.model_display_names, "qoder", "raw-model"),
            Some("hungerG"),
        );
        assert_eq!(
            persist_model_display_name(
                directory.path(),
                &mut settings,
                "qoder",
                "raw-model",
                " \n ",
            ).unwrap(),
            None,
        );
        assert!(settings.model_display_names.is_empty());
        persist_model_display_name(
            directory.path(),
            &mut settings,
            "qoder",
            "raw-model",
            "saved-name",
        ).unwrap();
        std::fs::remove_file(settings_path(directory.path())).unwrap();
        std::fs::create_dir(settings_path(directory.path())).unwrap();
        assert!(persist_model_display_name(
            directory.path(),
            &mut settings,
            "qoder",
            "raw-model",
            "changed-name",
        ).is_err());
        assert_eq!(
            model_names::get_display_name(&settings.model_display_names, "qoder", "raw-model"),
            Some("saved-name"),
        );
    }

    #[test]
    fn legacy_settings_default_to_chinese_and_round_trip_units() {
        let mut settings: Settings = serde_json::from_str(r#"{"language":"zh","trayMode":"tokens"}"#).unwrap();
        assert_eq!(settings.token_unit, TokenUnit::Chinese);
        settings.token_unit = TokenUnit::International;
        let json = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.token_unit, TokenUnit::International);
        assert_eq!(restored.tray_mode, "tokens");
        assert_eq!(restored.language, "zh");
    }
}
