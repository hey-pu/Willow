use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::pricing::PricingMap;

const KEY: &str = "budgets_v1";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub id: String,
    pub agent: Option<String>,
    pub period: String,
    pub metric: String,
    pub limit: f64,
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub budget_id: String,
    #[serde(default)]
    pub rule_revision: u64,
    pub agent: Option<String>,
    pub metric: String,
    pub period: String,
    pub period_start: String,
    pub threshold: u32,
    pub value: f64,
    pub limit: f64,
    pub created_at_ms: i64,
    pub read: bool,
    #[serde(default)]
    pub unpriced_records: Option<i64>,
    #[serde(default)]
    pub notification_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub budgets: Vec<Budget>,
    pub notices: Vec<Notice>,
    #[serde(default)]
    pub revisions: std::collections::BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub budget_id: String,
    pub value: f64,
    pub priced_requests: i64,
    pub unknown_requests: i64,
    pub unpriced_records: i64,
}

pub fn load(conn: &Connection) -> Result<State, String> {
    let raw: Option<String> = conn.query_row(
        "SELECT value FROM meta WHERE key = ?1", [KEY], |row| row.get(0),
    ).optional().map_err(|error| error.to_string())?;
    raw.map(|raw| serde_json::from_str(&raw).map_err(|error| error.to_string()))
        .unwrap_or_else(|| Ok(State::default()))
}

fn persist(conn: &Connection, state: &State) -> Result<(), String> {
    let value = serde_json::to_string(state).map_err(|error| error.to_string())?;
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, value],
    ).map_err(|error| error.to_string())?;
    Ok(())
}

fn validate(budgets: &[Budget]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for budget in budgets {
        if budget.id.trim().is_empty() || !ids.insert(&budget.id)
            || !matches!(budget.period.as_str(), "day" | "month")
            || !matches!(budget.metric.as_str(), "tokens" | "usd")
            || !budget.limit.is_finite() || budget.limit <= 0.0
            || budget.agent.as_ref().is_some_and(|agent| agent.trim().is_empty())
        {
            return Err("Invalid budget".into());
        }
    }
    Ok(())
}

fn bounds(now: DateTime<Local>, period: &str) -> Result<(NaiveDate, i64, i64), String> {
    let today = now.date_naive();
    let start = if period == "month" {
        today.with_day(1).ok_or("Invalid month")?
    } else {
        today
    };
    let end = if period == "month" {
        if start.month() == 12 {
            NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
        }
    } else {
        start.succ_opt()
    }.ok_or("Invalid period")?;
    let midnight = |date: NaiveDate| -> Result<i64, String> {
        let time = date.and_hms_opt(0, 0, 0).ok_or("Invalid date")?;
        Local.from_local_datetime(&time).earliest()
            .map(|value| value.timestamp_millis())
            .ok_or_else(|| "Local midnight does not exist".to_string())
    };
    Ok((start, midnight(start)?, midnight(end)?))
}

fn usage(conn: &Connection, pricing: &PricingMap, budget: &Budget, now: DateTime<Local>) -> Result<(NaiveDate, Usage), String> {
    let (start, since, until) = bounds(now, &budget.period)?;
    let mut statement = conn.prepare(
        "SELECT agent, model, timestamp_ms, total_tokens, calculated_cost, request_count
         FROM entries WHERE timestamp_ms >= ?1 AND timestamp_ms < ?2
         AND (?3 IS NULL OR agent = ?3)"
    ).map_err(|error| error.to_string())?;
    let mut rows = statement.query(params![since, until, budget.agent])
        .map_err(|error| error.to_string())?;
    let mut result = Usage { budget_id: budget.id.clone(), value: 0.0, priced_requests: 0, unknown_requests: 0, unpriced_records: 0 };
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let agent: String = row.get(0).map_err(|error| error.to_string())?;
        let model: String = row.get(1).map_err(|error| error.to_string())?;
        let timestamp: i64 = row.get(2).map_err(|error| error.to_string())?;
        let tokens: i64 = row.get(3).map_err(|error| error.to_string())?;
        let cost: f64 = row.get(4).map_err(|error| error.to_string())?;
        let requests: i64 = row.get(5).map_err(|error| error.to_string())?;
        if budget.metric == "tokens" {
            result.value += tokens as f64;
        } else if pricing.resolve_for(&agent, &model, timestamp).is_some() {
            result.value += cost;
            result.priced_requests += requests;
        } else {
            result.unknown_requests += requests;
            result.unpriced_records += 1;
        }
    }
    Ok((start, result))
}

pub fn evaluate(conn: &mut Connection, pricing: &PricingMap, now: DateTime<Local>, budgets: Option<Vec<Budget>>) -> Result<(Vec<Usage>, Vec<Notice>), String> {
    if let Some(budgets) = &budgets {
        validate(budgets)?;
    }
    let tx = conn.transaction().map_err(|error| error.to_string())?;
    let mut state = load(&tx)?;
    if let Some(budgets) = budgets {
        for previous in &state.budgets {
            state.revisions.entry(previous.id.clone()).or_insert(0);
        }
        for budget in &budgets {
            let previous = state.budgets.iter().find(|previous| previous.id == budget.id);
            let changed = previous.map_or_else(
                || state.revisions.contains_key(&budget.id),
                |previous| previous.agent != budget.agent || previous.period != budget.period
                    || previous.metric != budget.metric || previous.limit != budget.limit,
            );
            let revision = state.revisions.entry(budget.id.clone()).or_insert(0);
            if changed {
                *revision = revision.checked_add(1).ok_or("Budget revision exhausted")?;
            }
        }
        state.budgets = budgets;
    }
    let mut values = Vec::new();
    let mut created = Vec::new();
    for budget in &state.budgets {
        if !budget.enabled {
            continue;
        }
        let revision = state.revisions.get(&budget.id).copied().unwrap_or_default();
        let (start, value) = usage(&tx, pricing, budget, now)?;
        let period_start = start.to_string();
        let threshold = if value.value >= budget.limit { 100 } else if value.value >= budget.limit * 0.8 { 80 } else { 0 };
        if threshold > 0 && !state.notices.iter().any(|notice|
            notice.budget_id == budget.id && notice.rule_revision == revision
                && notice.period == budget.period && notice.period_start == period_start && notice.threshold >= threshold
        ) {
            let notice = Notice { budget_id: budget.id.clone(), rule_revision: revision,
                agent: budget.agent.clone(), metric: budget.metric.clone(),
                period: budget.period.clone(), period_start, threshold, value: value.value,
                limit: budget.limit, created_at_ms: now.timestamp_millis(), read: false,
                unpriced_records: Some(value.unpriced_records), notification_error: None };
            state.notices.push(notice.clone());
            created.push(notice);
        }
        values.push(value);
    }
    persist(&tx, &state)?;
    tx.commit().map_err(|error| error.to_string())?;
    Ok((values, created))
}

pub fn mark_read(conn: &mut Connection) -> Result<(), String> {
    let tx = conn.transaction().map_err(|error| error.to_string())?;
    let mut state = load(&tx)?;
    for notice in &mut state.notices {
        notice.read = true;
    }
    persist(&tx, &state)?;
    tx.commit().map_err(|error| error.to_string())?;
    Ok(())
}

pub fn deliver_notices(notices: &[Notice], mut send: impl FnMut(&Notice) -> Result<(), String>) -> Vec<(Notice, String)> {
    let mut failures = Vec::new();
    for notice in notices {
        if let Err(error) = send(notice) {
            eprintln!("Could not send budget notification: {error}");
            failures.push((notice.clone(), error));
        }
    }
    failures
}

pub fn record_notification_errors(conn: &mut Connection, failures: &[(Notice, String)]) -> Result<(), String> {
    if failures.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction().map_err(|error| error.to_string())?;
    let mut state = load(&tx)?;
    for (failed, error) in failures {
        if let Some(notice) = state.notices.iter_mut().find(|notice|
            notice.budget_id == failed.budget_id && notice.rule_revision == failed.rule_revision
                && notice.period == failed.period && notice.period_start == failed.period_start && notice.threshold == failed.threshold)
        {
            notice.notification_error = Some(error.clone());
        }
    }
    persist(&tx, &state)?;
    tx.commit().map_err(|error| error.to_string())
}

pub fn notification_message(notice: &Notice, language: &str) -> (&'static str, String) {
    let fallback = if language == "zh" { "全部来源" } else { "All agents" };
    let source = notice.agent.as_deref().and_then(|agent| agent.rsplit(['/', '\\']).next())
        .filter(|agent| !agent.is_empty()).unwrap_or(fallback);
    let period = match (language, notice.period.as_str()) {
        ("zh", "day") => "每日",
        ("zh", _) => "每月",
        (_, "day") => "Daily",
        _ => "Monthly",
    };
    let metric = if notice.metric == "usd" { "USD" } else { "Token" };
    let title = if language == "zh" { "Willow 预算提醒" } else { "Willow budget alert" };
    let coverage = if notice.metric == "usd" && notice.unpriced_records != Some(0) {
        if language == "zh" { " · 已定价部分" } else { " · Priced portion" }
    } else {
        ""
    };
    let body = format!("{source} · {period} · {metric}{coverage}\n{}% · {:.2} / {:.2}", notice.threshold, notice.value, notice.limit);
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing_rules::{PriceRule, RulePricing};

    fn now(year: i32, month: u32, day: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(year, month, day, 12, 0, 0).single().unwrap()
    }

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE entries (agent TEXT, model TEXT, timestamp_ms INTEGER, total_tokens INTEGER,
                calculated_cost REAL, request_count INTEGER);").unwrap();
        conn
    }

    fn budget() -> Budget {
        Budget { id: "one".into(), agent: Some("codex".into()), period: "month".into(),
            metric: "tokens".into(), limit: 100.0, enabled: true }
    }

    #[test]
    fn thresholds_persist_across_evaluation_and_months() {
        let mut conn = fixture();
        let pricing = PricingMap::load(None);
        let march = now(2026, 3, 15);
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "missing-model", march.timestamp_millis(), 110, 0.0]).unwrap();
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["other", "missing-model", march.timestamp_millis(), 1000, 0.0]).unwrap();
        let (usage, notices) = evaluate(&mut conn, &pricing, march, Some(vec![budget()])).unwrap();
        assert_eq!(usage[0].value, 110.0);
        assert_eq!(notices[0].threshold, 100);
        assert!(evaluate(&mut conn, &pricing, march, None).unwrap().1.is_empty());
        let april = now(2026, 4, 1);
        assert_eq!(evaluate(&mut conn, &pricing, april, None).unwrap().0[0].value, 0.0);
        assert_eq!(load(&conn).unwrap().notices.len(), 1);
        mark_read(&mut conn).unwrap();
        assert!(load(&conn).unwrap().notices[0].read);
    }

    #[test]
    fn free_pricing_is_distinct_from_unknown() {
        let mut conn = fixture();
        let pricing = PricingMap::load(None).with_rules(vec![PriceRule {
            id: "free".into(), model: "test-free".into(), agent: None, effective_from_ms: 0,
            pricing: RulePricing::Custom { input_per_million: 0.0, output_per_million: 0.0,
                cache_read_per_million: 0.0, cache_write_5m_per_million: 0.0, cache_write_1h_per_million: 0.0 },
        }]).unwrap();
        let current = now(2026, 3, 15);
        for (model, requests) in [("test-free", 1), ("test-unknown-model-xyz", 0)] {
            conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params!["codex", model, current.timestamp_millis(), 100, 0.0, requests]).unwrap();
        }
        let mut rule = budget();
        rule.metric = "usd".into();
        let (values, _) = evaluate(&mut conn, &pricing, current, Some(vec![rule])).unwrap();
        assert_eq!(values[0].value, 0.0);
        assert_eq!(values[0].priced_requests, 1);
        assert_eq!(values[0].unknown_requests, 0);
        assert_eq!(values[0].unpriced_records, 1);
    }

    #[test]
    fn rejects_invalid_limits_without_changing_state() {
        let mut conn = fixture();
        let pricing = PricingMap::load(None);
        let mut rule = budget();
        rule.limit = f64::NAN;
        assert!(evaluate(&mut conn, &pricing, now(2026, 3, 15), Some(vec![rule])).is_err());
        assert!(load(&conn).unwrap().budgets.is_empty());
    }

    #[test]
    fn notices_survive_reopening_and_advance_thresholds() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("budget.sqlite");
        let current = now(2026, 11, 29);
        let pricing = PricingMap::load(None);
        {
            let mut conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE entries (agent TEXT, model TEXT, timestamp_ms INTEGER, total_tokens INTEGER,
                    calculated_cost REAL, request_count INTEGER);").unwrap();
            conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                params!["codex", "unknown", current.timestamp_millis(), 80, 0.0]).unwrap();
            assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![budget()])).unwrap().1[0].threshold, 80);
        }
        let mut conn = Connection::open(&path).unwrap();
        assert!(evaluate(&mut conn, &pricing, current, None).unwrap().1.is_empty());
        conn.execute("UPDATE entries SET total_tokens = 100", []).unwrap();
        assert_eq!(evaluate(&mut conn, &pricing, current, None).unwrap().1[0].threshold, 100);
        assert_eq!(load(&conn).unwrap().notices.len(), 2);
    }

    #[test]
    fn notification_failure_preserves_notice_and_deduplication() {
        let mut conn = fixture();
        let pricing = PricingMap::load(None);
        let current = now(2026, 11, 29);
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "unknown", current.timestamp_millis(), 100, 0.0]).unwrap();
        let (_, notices) = evaluate(&mut conn, &pricing, current, Some(vec![budget()])).unwrap();
        let mut private_notice = notices[0].clone();
        private_notice.agent = Some(r"C:\Users\Example\secret\codex".into());
        let (_, body) = notification_message(&private_notice, "en");
        assert!(body.contains("codex"));
        assert!(!body.contains(r"C:\Users\Example\secret"));
        let failures = deliver_notices(&notices, |_| Err("notifications disabled".into()));
        record_notification_errors(&mut conn, &failures).unwrap();
        assert_eq!(load(&conn).unwrap().notices.len(), 1);
        assert_eq!(load(&conn).unwrap().notices[0].notification_error.as_deref(), Some("notifications disabled"));
        assert!(evaluate(&mut conn, &pricing, current, None).unwrap().1.is_empty());
    }

    #[test]
    fn concurrent_evaluations_create_only_one_notice() {
        let conn = fixture();
        let current = now(2026, 11, 29);
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "unknown", current.timestamp_millis(), 100, 0.0]).unwrap();
        let conn = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let pricing = PricingMap::load(None);
        evaluate(&mut conn.lock().unwrap(), &pricing, current, Some(vec![Budget { enabled: false, ..budget() }])).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let threads: Vec<_> = (0..2).map(|_| {
            let conn = conn.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let pricing = PricingMap::load(None);
                barrier.wait();
                evaluate(&mut conn.lock().unwrap(), &pricing, current, Some(vec![budget()])).unwrap().1.len()
            })
        }).collect();
        let created: usize = threads.into_iter().map(|thread| thread.join().unwrap()).sum();
        assert_eq!(created, 1);
        assert_eq!(load(&conn.lock().unwrap()).unwrap().notices.len(), 1);
    }

    #[test]
    fn disabled_budget_never_reads_its_invalid_usage() {
        let mut conn = fixture();
        let current = now(2026, 11, 29);
        let pricing = PricingMap::load(None);
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["disabled", Option::<String>::None, current.timestamp_millis(), 100, 0.0]).unwrap();
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "unknown", current.timestamp_millis(), 100, 0.0]).unwrap();
        let disabled = Budget { id: "disabled".into(), agent: Some("disabled".into()), enabled: false, ..budget() };
        let (values, notices) = evaluate(&mut conn, &pricing, current, Some(vec![disabled, budget()])).unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].budget_id, "one");
    }

    #[test]
    fn highest_threshold_never_regresses_after_usage_falls() {
        let mut conn = fixture();
        let current = now(2026, 11, 29);
        let pricing = PricingMap::load(None);
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "unknown", current.timestamp_millis(), 110, 0.0]).unwrap();
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![budget()])).unwrap().1[0].threshold, 100);
        conn.execute("UPDATE entries SET total_tokens = 85", []).unwrap();
        assert!(evaluate(&mut conn, &pricing, current, None).unwrap().1.is_empty());
        assert_eq!(load(&conn).unwrap().notices.len(), 1);
    }

    #[test]
    fn changed_rules_get_new_revisions_without_deleting_history() {
        let mut conn = fixture();
        let current = now(2026, 11, 29);
        let pricing = PricingMap::load(None).with_rules(vec![PriceRule {
            id: "free".into(), model: "test-free".into(), agent: None, effective_from_ms: 0,
            pricing: RulePricing::Custom { input_per_million: 0.0, output_per_million: 0.0,
                cache_read_per_million: 0.0, cache_write_5m_per_million: 0.0, cache_write_1h_per_million: 0.0 },
        }]).unwrap();
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "test-free", current.timestamp_millis(), 200, 2.0]).unwrap();
        let mut rule = Budget { period: "day".into(), ..budget() };
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.len(), 1);
        rule.metric = "usd".into();
        rule.limit = 1.0;
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.len(), 1);
        rule.limit = 2.0;
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.len(), 1);
        rule.agent = None;
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.len(), 1);
        rule.period = "month".into();
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.len(), 1);
        assert!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.is_empty());
        rule.enabled = false;
        evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap();
        rule.enabled = true;
        assert!(evaluate(&mut conn, &pricing, current, Some(vec![rule.clone()])).unwrap().1.is_empty());
        evaluate(&mut conn, &pricing, current, Some(vec![])).unwrap();
        assert_eq!(evaluate(&mut conn, &pricing, current, Some(vec![rule])).unwrap().1.len(), 1);
        let state = load(&conn).unwrap();
        assert_eq!(state.notices.len(), 6);
        assert_eq!(state.notices.iter().map(|notice| notice.rule_revision).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn older_state_keeps_its_deduplication_on_upgrade() {
        let mut conn = fixture();
        let current = now(2026, 11, 29);
        let pricing = PricingMap::load(None);
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params!["codex", "unknown", current.timestamp_millis(), 100, 0.0]).unwrap();
        evaluate(&mut conn, &pricing, current, Some(vec![budget()])).unwrap();
        let mut old = serde_json::to_value(load(&conn).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("revisions");
        old["notices"][0].as_object_mut().unwrap().remove("ruleRevision");
        old["notices"][0].as_object_mut().unwrap().remove("unpricedRecords");
        old["notices"][0].as_object_mut().unwrap().remove("notificationError");
        conn.execute("UPDATE meta SET value = ?2 WHERE key = ?1",
            params![KEY, old.to_string()]).unwrap();
        assert!(evaluate(&mut conn, &pricing, current, Some(vec![budget()])).unwrap().1.is_empty());
        assert_eq!(load(&conn).unwrap().notices.len(), 1);
        assert_eq!(load(&conn).unwrap().notices[0].unpriced_records, None);
    }

    #[test]
    fn zero_request_unpriced_usage_marks_amounts_and_notifications_partial() {
        let mut conn = fixture();
        let current = now(2026, 11, 29);
        let pricing = PricingMap::load(None).with_rules(vec![PriceRule {
            id: "paid".into(), model: "test-paid".into(), agent: None, effective_from_ms: 0,
            pricing: RulePricing::Custom { input_per_million: 1.0, output_per_million: 1.0,
                cache_read_per_million: 1.0, cache_write_5m_per_million: 1.0, cache_write_1h_per_million: 1.0 },
        }]).unwrap();
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["codex", "test-paid", current.timestamp_millis(), 85_000_000, 85.0, 1]).unwrap();
        conn.execute("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["codex", "unknown-model", current.timestamp_millis(), 500, 0.0, 0]).unwrap();
        let rule = Budget { metric: "usd".into(), ..budget() };
        let (values, notices) = evaluate(&mut conn, &pricing, current, Some(vec![rule])).unwrap();
        assert_eq!(values[0].value, 85.0);
        assert_eq!(values[0].unknown_requests, 0);
        assert_eq!(values[0].unpriced_records, 1);
        assert_eq!(notices[0].threshold, 80);
        assert_eq!(notices[0].unpriced_records, Some(1));
        assert!(notification_message(&notices[0], "zh").1.contains("已定价部分"));
        assert!(notification_message(&notices[0], "en").1.contains("Priced portion"));
    }
}
