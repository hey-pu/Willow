use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use std::path::Path;

use chrono::{Datelike, Local, TimeZone};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::aggregate;
use crate::cache_metrics::{CacheMetrics, CacheTotals};
use crate::cost::{CostMode, TokenCounts};
use crate::model_names::{self, ModelDisplayNames};
use crate::pricing::PricingMap;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryScope {
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub cost_mode: Option<String>,
    pub agent: Option<String>,
    pub project: Option<String>,
    pub search: Option<String>,
    pub session_id: Option<String>,
    pub projects: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReportKind {
    Trends,
    Models,
    Sessions,
    Projects,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Granularity {
    Hour,
    #[default]
    Day,
    Week,
    Month,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportRequest {
    pub kind: ReportKind,
    pub query: QueryScope,
    #[serde(default)]
    pub granularity: Granularity,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportRow {
    pub period: Option<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub project: Option<String>,
    pub session_id: Option<String>,
    pub first_ts: i64,
    pub last_ts: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_5m: u64,
    pub cache_creation_1h: u64,
    pub cache_read_tokens: u64,
    pub total_tokens: u64,
    pub requests: i64,
    pub sessions: usize,
    pub cost_usd: f64,
    pub priced: bool,
    pub models: Vec<String>,
    pub model_mappings: Vec<ModelMapping>,
    #[serde(flatten)]
    pub cache: CacheMetrics,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelMapping {
    pub agent: String,
    pub raw_model_id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub schema_version: u32,
    pub generated_at_ms: i64,
    pub request: ReportRequest,
    pub unpriced_models: Vec<String>,
    pub rows: Vec<ReportRow>,
}

struct Group {
    row: ReportRow,
    cache: CacheTotals,
    sessions: HashSet<(String, String)>,
    models: BTreeSet<String>,
    model_mappings: BTreeMap<(String, String), ModelMapping>,
}

impl Default for Group {
    fn default() -> Self {
        Self {
            row: ReportRow { first_ts: i64::MAX, last_ts: i64::MIN, priced: true, ..Default::default() },
            cache: CacheTotals::default(),
            sessions: HashSet::new(),
            models: BTreeSet::new(),
            model_mappings: BTreeMap::new(),
        }
    }
}

fn period(timestamp: i64, granularity: Granularity) -> Result<String, String> {
    let date = Local.timestamp_millis_opt(timestamp).single().ok_or("Invalid usage timestamp")?;
    Ok(match granularity {
        Granularity::Hour => date.format("%H:00").to_string(),
        Granularity::Day => date.format("%Y-%m-%d").to_string(),
        Granularity::Month => date.format("%Y-%m").to_string(),
        Granularity::Week => {
            let start = date.date_naive()
                - chrono::Duration::days(i64::from(date.weekday().num_days_from_monday()));
            start.format("%Y-%m-%d").to_string()
        }
    })
}

pub fn generate(
    conn: &Connection,
    prices: &PricingMap,
    request: &ReportRequest,
) -> Result<UsageReport, String> {
    generate_with_model_names(conn, prices, request, &ModelDisplayNames::new())
}

pub fn generate_with_model_names(
    conn: &Connection,
    prices: &PricingMap,
    request: &ReportRequest,
    display_names: &ModelDisplayNames,
) -> Result<UsageReport, String> {
    let query = &request.query;
    if query.since_ms.zip(query.until_ms).is_some_and(|(start, end)| start >= end) {
        return Err("The report end must be after its start".into());
    }
    let cost = aggregate::cost_expr(CostMode::from_str(query.cost_mode.as_deref().unwrap_or("auto")));
    let search = query.search.as_deref().unwrap_or("").trim().to_lowercase();
    let projects = query.projects.as_ref().map(|values| values.iter().collect::<HashSet<_>>());
    let mut statement = conn.prepare(&format!(
        "SELECT e.agent,e.project,e.session_id,e.timestamp_ms,e.model,e.input_tokens,
                e.output_tokens,e.cache_creation_5m,e.cache_creation_1h,e.cache_read_tokens,
                e.total_tokens,e.request_count,{cost},e.cache_usage_known,e.cache_write_tier_known
         FROM entries e WHERE (?1 IS NULL OR e.timestamp_ms >= ?1)
           AND (?2 IS NULL OR e.timestamp_ms < ?2)
           AND (?3 IS NULL OR e.agent = ?3) AND (?4 IS NULL OR e.project = ?4)
           AND (?6 IS NULL OR e.session_id = ?6)
           AND (?5 = '' OR EXISTS (
             SELECT 1 FROM entries matched WHERE matched.agent=e.agent AND matched.session_id=e.session_id
               AND (?1 IS NULL OR matched.timestamp_ms >= ?1)
               AND (?2 IS NULL OR matched.timestamp_ms < ?2)
               AND (?4 IS NULL OR matched.project = ?4)
               AND (instr(willow_fold(matched.project),?5)>0
                    OR instr(willow_fold(matched.model),?5)>0
                    OR instr(willow_fold(matched.session_id),?5)>0)
           ))"
    )).map_err(|error| error.to_string())?;
    let mut entries = statement.query(params![
        query.since_ms, query.until_ms, query.agent, query.project, search, query.session_id,
    ]).map_err(|error| error.to_string())?;
    let mut groups = BTreeMap::<String, Group>::new();
    let mut unpriced = BTreeSet::new();
    while let Some(entry) = entries.next().map_err(|error| error.to_string())? {
        let read = || -> rusqlite::Result<_> {
            Ok((
                entry.get::<_, String>(0)?, entry.get::<_, String>(1)?,
                entry.get::<_, String>(2)?, entry.get::<_, i64>(3)?,
                entry.get::<_, String>(4)?,
                TokenCounts {
                    input: entry.get(5)?, output: entry.get(6)?,
                    cache_write_5m: entry.get(7)?, cache_write_1h: entry.get(8)?,
                    cache_read: entry.get(9)?,
                },
                entry.get::<_, u64>(10)?, entry.get::<_, i64>(11)?,
                entry.get::<_, f64>(12)?, entry.get::<_, bool>(13)?,
                entry.get::<_, bool>(14)?,
            ))
        };
        let (agent, project, session, timestamp, model, tokens, total, requests, cost, known, write_tier_known) =
            read().map_err(|error| error.to_string())?;
        if projects.as_ref().is_some_and(|values| !values.contains(&project)) {
            continue;
        }
        let bucket = match request.kind {
            ReportKind::Trends => period(timestamp, request.granularity)?,
            ReportKind::Models => model.clone(),
            ReportKind::Projects => project.clone(),
            ReportKind::Sessions => serde_json::to_string(&(&agent, &session)).map_err(|error| error.to_string())?,
        };
        let group = groups.entry(bucket.clone()).or_default();
        match request.kind {
            ReportKind::Trends => group.row.period = Some(bucket),
            ReportKind::Models => group.row.model = Some(model.clone()),
            ReportKind::Projects => group.row.project = Some(project.clone()),
            ReportKind::Sessions => {
                group.row.agent = Some(agent.clone());
                group.row.session_id = Some(session.clone());
                if group.row.project.as_ref().is_none_or(|old| project < *old) {
                    group.row.project = Some(project.clone());
                }
            }
        }
        let pricing = prices.resolve_for(&agent, &model, timestamp);
        if pricing.is_none() && total > 0 {
            group.row.priced = false;
            unpriced.insert(model.clone());
        }
        group.cache.add(tokens, known, write_tier_known, pricing.as_ref());
        group.model_mappings
            .entry((agent.clone(), model.clone()))
            .or_insert_with(|| ModelMapping {
                agent: agent.clone(),
                raw_model_id: model.clone(),
                display_name: model_names::get_display_name(display_names, &agent, &model)
                    .map(str::to_string),
            });
        group.sessions.insert((agent, session));
        group.models.insert(model);
        group.row.first_ts = group.row.first_ts.min(timestamp);
        group.row.last_ts = group.row.last_ts.max(timestamp);
        group.row.input_tokens += tokens.input;
        group.row.output_tokens += tokens.output;
        group.row.cache_creation_5m += tokens.cache_write_5m;
        group.row.cache_creation_1h += tokens.cache_write_1h;
        group.row.cache_read_tokens += tokens.cache_read;
        group.row.total_tokens += total;
        group.row.requests += requests;
        group.row.cost_usd += cost;
    }
    let mut rows: Vec<_> = groups.into_values().map(|mut group| {
        group.row.cache = group.cache.finish();
        group.row.sessions = group.sessions.len();
        group.row.models = group.models.into_iter().collect();
        group.row.model_mappings = group.model_mappings.into_values().collect();
        group.row
    }).collect();
    if request.kind == ReportKind::Sessions {
        rows.sort_by(|left, right| right.last_ts.cmp(&left.last_ts)
            .then_with(|| left.agent.cmp(&right.agent))
            .then_with(|| left.session_id.cmp(&right.session_id)));
    }
    Ok(UsageReport {
        schema_version: 1,
        generated_at_ms: chrono::Utc::now().timestamp_millis(),
        request: request.clone(),
        unpriced_models: unpriced.into_iter().collect(),
        rows,
    })
}

pub fn enrich_models(
    conn: &Connection,
    prices: &PricingMap,
    rows: &mut [aggregate::ModelRow],
    query: QueryScope,
    session: Option<(&str, &str)>,
) -> Result<(), String> {
    let mut request = ReportRequest { kind: ReportKind::Models, query, granularity: Granularity::Day };
    if let Some((agent, id)) = session {
        request.query.agent = Some(agent.into());
        request.query.session_id = Some(id.into());
    }
    let report = generate(conn, prices, &request)?;
    for row in rows {
        if let Some(metrics) = report.rows.iter().find(|candidate| candidate.model.as_ref() == Some(&row.model)) {
            row.cache_read_ratio = metrics.cache.cache_read_ratio;
            row.cache_net_savings = metrics.cache.cache_net_savings;
            row.priced = metrics.priced;
        }
    }
    Ok(())
}

pub fn enrich_model_sources(
    conn: &Connection,
    prices: &PricingMap,
    rows: &mut [aggregate::ModelSourceRow],
    query: QueryScope,
) -> Result<(), String> {
    let agents: BTreeSet<_> = rows.iter().map(|row| row.agent.clone()).collect();
    let mut reports = BTreeMap::new();
    for agent in agents {
        let mut scoped_query = query.clone();
        scoped_query.agent = Some(agent.clone());
        let report = generate(
            conn,
            prices,
            &ReportRequest {
                kind: ReportKind::Models,
                query: scoped_query,
                granularity: Granularity::Day,
            },
        )?;
        reports.insert(agent, report);
    }
    for row in rows {
        if let Some(metrics) = reports
            .get(&row.agent)
            .and_then(|report| report.rows.iter().find(|candidate| {
                candidate.model.as_ref() == Some(&row.raw_model_id)
            }))
        {
            row.cache_read_ratio = metrics.cache.cache_read_ratio;
            row.cache_net_savings = metrics.cache.cache_net_savings;
            row.priced = metrics.priced;
        }
    }
    Ok(())
}

fn project_label(project: &str) -> String {
    project.replace('\\', "/").trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string()
}

pub fn encode(mut report: UsageReport, format: &str) -> Result<String, String> {
    for row in &mut report.rows {
        if let Some(project) = &mut row.project {
            *project = project_label(project);
        }
    }
    if let Some(project) = &mut report.request.query.project {
        *project = project_label(project);
    }
    if let Some(projects) = &mut report.request.query.projects {
        for project in projects {
            *project = project_label(project);
        }
    }
    if let Some(search) = &mut report.request.query.search {
        if search.contains(['/', '\\']) {
            *search = project_label(search);
        }
    }
    if format == "json" {
        return serde_json::to_string_pretty(&report).map_err(|error| error.to_string());
    }
    if format != "csv" {
        return Err("Choose CSV or JSON".into());
    }
    let mut csv = String::from("\u{feff}period,model,agent,project,sessionId,firstTs,lastTs,inputTokens,outputTokens,cacheCreation5m,cacheCreation1h,cacheReadTokens,totalTokens,requests,sessions,costUsd,priced,cacheReadRatioPercent,cacheReadRatioStatus,cacheNetSavingsUsd,cacheNetSavingsStatus,models,modelMappings\r\n");
    for row in report.rows {
        let strings = [
            row.period.as_deref().unwrap_or(""), row.model.as_deref().unwrap_or(""),
            row.agent.as_deref().unwrap_or(""), row.project.as_deref().unwrap_or(""),
            row.session_id.as_deref().unwrap_or(""),
        ];
        let mut columns: Vec<String> = strings.iter().map(|value| csv_string(value)).collect();
        columns.extend([
            row.first_ts.to_string(), row.last_ts.to_string(), row.input_tokens.to_string(),
            row.output_tokens.to_string(), row.cache_creation_5m.to_string(),
            row.cache_creation_1h.to_string(), row.cache_read_tokens.to_string(),
            row.total_tokens.to_string(), row.requests.to_string(), row.sessions.to_string(),
            row.cost_usd.to_string(), row.priced.to_string(),
            row.cache.cache_read_ratio.map(|ratio| (ratio * 100.0).to_string()).unwrap_or_default(),
            if row.cache.cache_read_ratio.is_some() { "known" } else { "unknown" }.into(),
            row.cache.cache_net_savings.map(|value| value.to_string()).unwrap_or_default(),
            if row.cache.cache_net_savings.is_some() { "known" } else { "unknown" }.into(),
            csv_string(&row.models.join(" | ")),
            csv_string(&serde_json::to_string(&row.model_mappings).map_err(|error| error.to_string())?),
        ]);
        csv.push_str(&columns.join(","));
        csv.push_str("\r\n");
    }
    Ok(csv)
}

fn csv_string(value: &str) -> String {
    let prefix = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}

pub fn write_file(path: &Path, contents: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("Select a report destination")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    temporary.write_all(contents.as_bytes()).map_err(|error| error.to_string())?;
    temporary.as_file().sync_all().map_err(|error| error.to_string())?;
    temporary.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing_rules::{PriceRule, RulePricing};

    fn prices() -> PricingMap {
        PricingMap::load(None).with_rules(vec![PriceRule {
            id: "fixture".into(),
            model: "fixture-model".into(),
            agent: None,
            effective_from_ms: 0,
            pricing: RulePricing::Custom {
                input_per_million: 4.0, output_per_million: 10.0,
                cache_read_per_million: 1.0,
                cache_write_5m_per_million: 5.0,
                cache_write_1h_per_million: 8.0,
            },
        }]).unwrap()
    }

    fn request(kind: ReportKind) -> ReportRequest {
        ReportRequest { kind, query: QueryScope::default(), granularity: Granularity::Day }
    }

    fn database() -> Connection {
        let conn = crate::db::open(Path::new(":memory:")).unwrap();
        conn.execute_batch(
            "INSERT INTO entries (id,dedup_key,file_path,agent,project,session_id,timestamp_ms,
               date_local,model,input_tokens,output_tokens,cache_creation_5m,cache_creation_1h,
               cache_read_tokens,total_tokens,request_count,cost_usd,calculated_cost,cache_usage_known)
             VALUES
               (1,'r1','removed','codex','project','s',1000,'1970-01-01','fixture-model',60,10,0,0,40,110,1,0,0.00038,1),
               (2,'r2','removed','codex','project','s',2000,'1970-01-01','fixture-other',50,10,30,0,20,110,1,NULL,0,1),
               (3,'r3','removed','claude-code','other','suffix',3000,'1970-01-01','fixture-model',900,0,0,0,0,900,1,NULL,0.0036,0);",
        ).unwrap();
        conn
    }

    #[test]
    fn reports_match_totals_and_keep_session_search_at_session_level() {
        let conn = database();
        let prices = prices();
        for mode in ["auto", "calculate", "display"] {
            let mut query = request(ReportKind::Models);
            query.query.cost_mode = Some(mode.into());
            let report = generate(&conn, &prices, &query).unwrap();
            let overview = aggregate::overview(&conn, None, None, CostMode::from_str(mode)).unwrap();
            assert_eq!(report.rows.iter().map(|row| row.total_tokens).sum::<u64>(), 1120);
            let cost = report.rows.iter().map(|row| row.cost_usd).sum::<f64>();
            assert!((cost - overview.totals.cost).abs() < 1e-12);
        }
        let mut query = request(ReportKind::Sessions);
        query.query.search = Some("fixture-other".into());
        let report = generate(&conn, &prices, &query).unwrap();
        assert_eq!(report.rows.len(), 1);
        let mut projects = request(ReportKind::Projects);
        projects.query.projects = Some(vec!["project".into()]);
        let filtered = generate(&conn, &prices, &projects).unwrap();
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(filtered.rows[0].requests, 2);
        projects.query.projects = Some(Vec::new());
        assert!(generate(&conn, &prices, &projects).unwrap().rows.is_empty());
        assert_eq!(report.rows[0].requests, 2);
        assert_eq!(report.rows[0].total_tokens, 220);
        query.query.search = None;
        query.query.session_id = Some("s".into());
        let report = generate(&conn, &prices, &query).unwrap();
        assert_eq!(report.rows.len(), 1);
    }

    #[test]
    fn cache_metrics_preserve_unknowns_and_cost_mode_independence() {
        let conn = database();
        let prices = prices();
        let mut query = request(ReportKind::Models);
        query.query.agent = Some("codex".into());
        let report = generate(&conn, &prices, &query).unwrap();
        let cached = report.rows.iter().find(|row| row.model.as_deref() == Some("fixture-model")).unwrap();
        assert_eq!(cached.cache.cache_read_ratio, Some(0.4));
        assert!((cached.cache.cache_net_savings.unwrap() - 0.00012).abs() < 1e-12);
        let unknown = report.rows.iter().find(|row| row.model.as_deref() == Some("fixture-other")).unwrap();
        assert!(unknown.cache.cache_net_savings.is_none());
        assert!(!unknown.priced);
        query.query.cost_mode = Some("display".into());
        let display = generate(&conn, &prices, &query).unwrap();
        let cached = display.rows.iter().find(|row| row.model.as_deref() == Some("fixture-model")).unwrap();
        assert!((cached.cache.cache_net_savings.unwrap() - 0.00012).abs() < 1e-12);
        query.query.agent = None;
        let report = generate(&conn, &prices, &query).unwrap();
        assert!(report.rows.iter().find(|row| row.model.as_deref() == Some("fixture-model")).unwrap().cache.cache_read_ratio.is_none());
    }

    #[test]
    fn session_exports_include_rows_beyond_the_ui_page_size() {
        let conn = database();
        conn.execute_batch(
            "DELETE FROM entries;
             WITH RECURSIVE ids(id) AS (
               SELECT 1 UNION ALL SELECT id + 1 FROM ids WHERE id < 300
             )
             INSERT INTO entries (id,dedup_key,file_path,agent,project,session_id,timestamp_ms,
               date_local,model,input_tokens,output_tokens,cache_creation_5m,cache_creation_1h,
               cache_read_tokens,total_tokens,request_count,calculated_cost,cache_usage_known)
             SELECT id,'r:'||id,'removed','codex','project','session:'||id,1000,
               '1970-01-01','fixture-model',10,0,0,0,0,10,1,0,1 FROM ids;",
        ).unwrap();
        let report = generate(&conn, &prices(), &request(ReportKind::Sessions)).unwrap();
        assert_eq!(report.rows.len(), 300);
        assert_eq!(report.rows.iter().map(|row| row.requests).sum::<i64>(), 300);
    }

    #[test]
    fn cache_writes_with_unrecorded_duration_do_not_claim_savings() {
        let conn = database();
        conn.execute(
            "UPDATE entries SET model='fixture-model' WHERE id=2",
            [],
        ).unwrap();
        let mut query = request(ReportKind::Models);
        query.query.agent = Some("codex".into());
        let report = generate(&conn, &prices(), &query).unwrap();
        assert_eq!(report.rows[0].cache.cache_read_ratio, Some(0.3));
        assert!(report.rows[0].cache.cache_net_savings.is_none());
    }

    #[test]
    fn model_reports_keep_raw_ids_and_source_scoped_display_names() {
        let conn = database();
        conn.execute(
            "INSERT INTO entries (dedup_key,file_path,agent,project,session_id,timestamp_ms,
               date_local,model,input_tokens,output_tokens,cache_creation_5m,cache_creation_1h,
               cache_read_tokens,total_tokens,request_count,cost_usd,calculated_cost,cache_usage_known)
             VALUES ('qoder-shared','removed','qoder','project','qoder-session',4000,
               '1970-01-01','fixture-model',25,5,0,0,0,30,1,0.0001,0.0001,1),
               ('qoder-second','removed','qoder','project','qoder-session',5000,
               '1970-01-01','qoder-other',35,5,0,0,0,40,1,0.0002,0.0002,1)",
            [],
        ).unwrap();
        let display_names = BTreeMap::from([(
            "qoder".into(),
            BTreeMap::from([
                ("fixture-model".into(), "hungerG".into()),
                ("qoder-other".into(), "hungerG".into()),
            ]),
        )]);
        let report = generate_with_model_names(
            &conn,
            &prices(),
            &request(ReportKind::Models),
            &display_names,
        ).unwrap();
        let shared = report.rows.iter()
            .find(|row| row.model.as_deref() == Some("fixture-model"))
            .unwrap();
        assert_eq!(shared.total_tokens, 1040);
        assert_eq!(
            shared.model_mappings.iter()
                .map(|mapping| (mapping.agent.as_str(), mapping.raw_model_id.as_str(), mapping.display_name.as_deref()))
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([
                ("claude-code", "fixture-model", None),
                ("codex", "fixture-model", None),
                ("qoder", "fixture-model", Some("hungerG")),
            ]),
        );
        let second = report.rows.iter()
            .find(|row| row.model.as_deref() == Some("qoder-other"))
            .unwrap();
        assert_eq!(second.model_mappings[0].raw_model_id, "qoder-other");
        assert_eq!(second.model_mappings[0].display_name.as_deref(), Some("hungerG"));
        assert_eq!(
            report.rows.iter().map(|row| row.total_tokens).sum::<u64>(),
            aggregate::models(&conn, None, None, CostMode::Auto).unwrap()
                .iter().map(|row| row.total_tokens as u64).sum::<u64>(),
        );
        let json: serde_json::Value = serde_json::from_str(&encode(report, "json").unwrap()).unwrap();
        let shared_json = json["rows"].as_array().unwrap().iter()
            .find(|row| row["model"] == "fixture-model")
            .unwrap();
        assert_eq!(shared_json["model"], "fixture-model");
        assert_eq!(shared_json["modelMappings"].as_array().unwrap().len(), 3);
        let csv = encode(
            generate_with_model_names(
                &conn,
                &prices(),
                &request(ReportKind::Models),
                &display_names,
            ).unwrap(),
            "csv",
        ).unwrap();
        assert!(csv.contains(",modelMappings"));
        assert!(csv.contains("fixture-model"));
        assert!(csv.contains("hungerG"));
    }

    #[test]
    fn csv_and_json_keep_negative_savings_and_hide_project_paths() {
        let mut report = generate(&database(), &prices(), &request(ReportKind::Sessions)).unwrap();
        report.rows[0].project = Some("C:\\work\\客户,\"A\"".into());
        report.rows[0].cache.cache_net_savings = Some(-4.0);
        let csv = encode(report, "csv").unwrap();
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("客户,\"\"A\"\""));
        assert!(!csv.contains("C:\\work"));
        assert!(csv.contains("-4,known"));
        assert_eq!(csv_string("=1+1"), "\"'=1+1\"");
        let report = generate(&database(), &prices(), &request(ReportKind::Models)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&encode(report, "json").unwrap()).unwrap();
        assert_eq!(json["schemaVersion"], 1);
        assert!(json["rows"][0]["cacheReadRatio"].is_null());
        let dir = crate::adapters::util::test_dir("report-file");
        let destination = dir.join("report.csv");
        write_file(&destination, &csv).unwrap();
        write_file(&destination, "replacement").unwrap();
        assert_eq!(std::fs::read_to_string(destination).unwrap(), "replacement");
    }
}
