use chrono::TimeZone;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::cost::CostMode;

const MILLIS_PER_HOUR: i64 = 3_600_000;
const BLOCK_LOOKBACK_MS: i64 = 14 * 24 * MILLIS_PER_HOUR;
const BILLING_BLOCK_HOURS: f64 = 5.0;

/// SQL expression for the effective cost under a cost mode.
pub fn cost_expr(mode: CostMode) -> &'static str {
    match mode {
        CostMode::Auto => "COALESCE(cost_usd, calculated_cost)",
        CostMode::Calculate => "calculated_cost",
        CostMode::Display => "COALESCE(cost_usd, 0)",
    }
}

fn range_clause(since_ms: Option<i64>, until_ms: Option<i64>) -> String {
    let mut clause = String::from("1=1");
    if let Some(s) = since_ms {
        clause.push_str(&format!(" AND timestamp_ms >= {s}"));
    }
    if let Some(u) = until_ms {
        clause.push_str(&format!(" AND timestamp_ms < {u}"));
    }
    clause
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub cost: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub requests: i64,
    pub sessions: i64,
    pub active_days: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBreakdown {
    pub agent: String,
    pub cost: f64,
    pub total_tokens: i64,
    pub requests: i64,
    pub sessions: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub totals: Totals,
    pub by_agent: Vec<AgentBreakdown>,
}

pub fn overview(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
) -> Result<Overview, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let totals = conn
        .query_row(
            &format!(
                "SELECT COALESCE(SUM({cost}),0), COALESCE(SUM(input_tokens),0),
                        COALESCE(SUM(output_tokens),0),
                        COALESCE(SUM(cache_creation_5m + cache_creation_1h),0),
                        COALESCE(SUM(cache_read_tokens),0), COALESCE(SUM(total_tokens),0),
                        COALESCE(SUM(request_count),0), COUNT(DISTINCT agent || ':' || session_id),
                        COUNT(DISTINCT date_local)
                 FROM entries WHERE {range}"
            ),
            [],
            |row| {
                Ok(Totals {
                    cost: row.get(0)?,
                    input_tokens: row.get(1)?,
                    output_tokens: row.get(2)?,
                    cache_creation_tokens: row.get(3)?,
                    cache_read_tokens: row.get(4)?,
                    total_tokens: row.get(5)?,
                    requests: row.get(6)?,
                    sessions: row.get(7)?,
                    active_days: row.get(8)?,
                })
            },
        )
        .map_err(|e| e.to_string())?;

    let mut stmt = conn
        .prepare(&format!(
            "SELECT agent, COALESCE(SUM({cost}),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0),
                    COUNT(DISTINCT session_id)
             FROM entries WHERE {range} GROUP BY agent ORDER BY 2 DESC"
        ))
        .map_err(|e| e.to_string())?;
    let by_agent = stmt
        .query_map([], |row| {
            Ok(AgentBreakdown {
                agent: row.get(0)?,
                cost: row.get(1)?,
                total_tokens: row.get(2)?,
                requests: row.get(3)?,
                sessions: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();

    Ok(Overview { totals, by_agent })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyRow {
    pub date: String,
    pub agent: String,
    pub cost: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub requests: i64,
}

pub fn daily(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
) -> Result<Vec<DailyRow>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT date_local, agent, COALESCE(SUM({cost}),0),
                    COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cache_creation_5m + cache_creation_1h),0),
                    COALESCE(SUM(cache_read_tokens),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0)
             FROM entries WHERE {range}
             GROUP BY date_local, agent ORDER BY date_local ASC"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DailyRow {
                date: row.get(0)?,
                agent: row.get(1)?,
                cost: row.get(2)?,
                input_tokens: row.get(3)?,
                output_tokens: row.get(4)?,
                cache_creation_tokens: row.get(5)?,
                cache_read_tokens: row.get(6)?,
                total_tokens: row.get(7)?,
                requests: row.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

/// Same row shape as daily, but bucketed by local hour ("HH:00") —
/// used when the UI is showing a single day.
pub fn hourly(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
) -> Result<Vec<DailyRow>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT strftime('%H:00', timestamp_ms/1000, 'unixepoch', 'localtime'), agent,
                    COALESCE(SUM({cost}),0),
                    COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cache_creation_5m + cache_creation_1h),0),
                    COALESCE(SUM(cache_read_tokens),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0)
             FROM entries WHERE {range}
             GROUP BY 1, agent ORDER BY 1 ASC"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DailyRow {
                date: row.get(0)?,
                agent: row.get(1)?,
                cost: row.get(2)?,
                input_tokens: row.get(3)?,
                output_tokens: row.get(4)?,
                cache_creation_tokens: row.get(5)?,
                cache_read_tokens: row.get(6)?,
                total_tokens: row.get(7)?,
                requests: row.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRow {
    pub model: String,
    pub display_name: Option<String>,
    pub sources: Vec<ModelSourceRow>,
    pub cost: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub requests: i64,
    /// False when no price is known for the model (its cost reads $0);
    /// filled in by the command layer, which owns the pricing table.
    pub priced: bool,
    pub cache_read_ratio: Option<f64>,
    pub cache_net_savings: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSourceRow {
    pub agent: String,
    pub raw_model_id: String,
    pub display_name: Option<String>,
    pub cost: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_read_tokens: i64,
    pub total_tokens: i64,
    pub requests: i64,
    pub priced: bool,
    pub cache_read_ratio: Option<f64>,
    pub cache_net_savings: Option<f64>,
}

pub fn models(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
) -> Result<Vec<ModelRow>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT model, COALESCE(SUM({cost}),0),
                    COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cache_creation_5m + cache_creation_1h),0),
                    COALESCE(SUM(cache_read_tokens),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0)
             FROM entries WHERE {range} GROUP BY model ORDER BY 2 DESC"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ModelRow {
                model: row.get(0)?,
                display_name: None,
                sources: Vec::new(),
                cost: row.get(1)?,
                input_tokens: row.get(2)?,
                output_tokens: row.get(3)?,
                cache_creation_tokens: row.get(4)?,
                cache_read_tokens: row.get(5)?,
                total_tokens: row.get(6)?,
                requests: row.get(7)?,
                priced: true,
                cache_read_ratio: None,
                cache_net_savings: None,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

pub fn model_sources(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
) -> Result<Vec<ModelSourceRow>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT agent, model, COALESCE(SUM({cost}),0),
                    COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cache_creation_5m + cache_creation_1h),0),
                    COALESCE(SUM(cache_read_tokens),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0)
             FROM entries WHERE {range} GROUP BY agent, model ORDER BY 3 DESC, agent, model"
        ))
        .map_err(|error| error.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ModelSourceRow {
                agent: row.get(0)?,
                raw_model_id: row.get(1)?,
                display_name: None,
                cost: row.get(2)?,
                input_tokens: row.get(3)?,
                output_tokens: row.get(4)?,
                cache_creation_tokens: row.get(5)?,
                cache_read_tokens: row.get(6)?,
                total_tokens: row.get(7)?,
                requests: row.get(8)?,
                priced: true,
                cache_read_ratio: None,
                cache_net_savings: None,
            })
        })
        .map_err(|error| error.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

/// Per-model breakdown for one session (expandable session detail).
pub fn session_models(
    conn: &Connection,
    agent: &str,
    session_id: &str,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
) -> Result<Vec<ModelRow>, String> {
    let cost = cost_expr(mode);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT model, COALESCE(SUM({cost}),0),
                    COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cache_creation_5m + cache_creation_1h),0),
                    COALESCE(SUM(cache_read_tokens),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0)
             FROM entries WHERE agent = ?1 AND session_id = ?2
               AND (?3 IS NULL OR timestamp_ms >= ?3)
               AND (?4 IS NULL OR timestamp_ms < ?4)
             GROUP BY model ORDER BY 2 DESC"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![agent, session_id, since_ms, until_ms], |row| {
            Ok(ModelRow {
                model: row.get(0)?,
                display_name: None,
                sources: Vec::new(),
                cost: row.get(1)?,
                input_tokens: row.get(2)?,
                output_tokens: row.get(3)?,
                cache_creation_tokens: row.get(4)?,
                cache_read_tokens: row.get(5)?,
                total_tokens: row.get(6)?,
                requests: row.get(7)?,
                priced: true,
                cache_read_ratio: None,
                cache_net_savings: None,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRow {
    pub session_id: String,
    pub agent: String,
    pub project: String,
    pub first_ts: i64,
    pub last_ts: i64,
    pub cost: f64,
    pub total_tokens: i64,
    pub requests: i64,
    pub models: String,
}

pub fn sessions(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
    limit: i64,
) -> Result<Vec<SessionRow>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT session_id, agent, project, MIN(timestamp_ms), MAX(timestamp_ms),
                    COALESCE(SUM({cost}),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0),
                    GROUP_CONCAT(DISTINCT model)
             FROM entries WHERE {range}
             GROUP BY agent, session_id ORDER BY MAX(timestamp_ms) DESC LIMIT ?1"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![limit], session_row)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

fn session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        session_id: row.get(0)?,
        agent: row.get(1)?,
        project: row.get(2)?,
        first_ts: row.get(3)?,
        last_ts: row.get(4)?,
        cost: row.get(5)?,
        total_tokens: row.get(6)?,
        requests: row.get(7)?,
        models: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
    })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCursor {
    pub last_ts: i64,
    pub agent: String,
    pub session_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPage {
    pub rows: Vec<SessionRow>,
    pub total: i64,
    pub next_cursor: Option<SessionCursor>,
    pub agents: Vec<String>,
}

pub fn sessions_page(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
    search: Option<&str>,
    agent: Option<&str>,
    limit: i64,
    cursor: Option<&SessionCursor>,
) -> Result<SessionPage, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let search = search.unwrap_or("").trim().to_lowercase();
    let limit = limit.clamp(1, 200);
    let mut statement = conn
        .prepare(&format!(
            "WITH matching AS (
                SELECT session_id, agent, MIN(project) AS project,
                       MIN(timestamp_ms) AS first_ts, MAX(timestamp_ms) AS last_ts,
                       COALESCE(SUM({cost}),0) AS cost, COALESCE(SUM(total_tokens),0) AS total_tokens,
                       COALESCE(SUM(request_count),0) AS requests, GROUP_CONCAT(DISTINCT model) AS models
                FROM entries WHERE {range} AND (?2 IS NULL OR agent = ?2)
                GROUP BY agent, session_id
                HAVING ?1 = '' OR MAX(instr(willow_fold(project),?1)) > 0
                    OR instr(willow_fold(session_id),?1) > 0
                    OR MAX(instr(willow_fold(model),?1)) > 0
             ), page AS (
                SELECT * FROM matching
                WHERE ?3 IS NULL OR last_ts < ?3
                   OR (last_ts = ?3 AND agent > ?4)
                   OR (last_ts = ?3 AND agent = ?4 AND session_id > ?5)
                ORDER BY last_ts DESC, agent ASC, session_id ASC LIMIT ?6
             )
             SELECT page.*, totals.total FROM (SELECT COUNT(*) AS total FROM matching) AS totals
             LEFT JOIN page ON 1
             ORDER BY page.last_ts DESC, page.agent ASC, page.session_id ASC"
        ))
        .map_err(|error| error.to_string())?;
    let mut result = statement
        .query(params![
            search,
            agent,
            cursor.map(|value| value.last_ts),
            cursor.map(|value| value.agent.as_str()),
            cursor.map(|value| value.session_id.as_str()),
            limit + 1
        ])
        .map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let mut total = 0;
    while let Some(row) = result.next().map_err(|error| error.to_string())? {
        total = row.get(9).map_err(|error| error.to_string())?;
        if row.get_ref(0).map_err(|error| error.to_string())? != rusqlite::types::ValueRef::Null {
            rows.push(session_row(row).map_err(|error| error.to_string())?);
        }
    }
    let next_cursor = if rows.len() > limit as usize {
        rows.truncate(limit as usize);
        rows.last().map(|row| SessionCursor {
            last_ts: row.last_ts,
            agent: row.agent.clone(),
            session_id: row.session_id.clone(),
        })
    } else {
        None
    };
    let mut agent_statement = conn
        .prepare(&format!("SELECT DISTINCT agent FROM entries WHERE {range} ORDER BY agent"))
        .map_err(|error| error.to_string())?;
    let agents = agent_statement
        .query_map([], |row| row.get(0))
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(SessionPage {
        rows,
        total,
        next_cursor,
        agents,
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRow {
    pub project: String,
    pub cost: f64,
    pub total_tokens: i64,
    pub requests: i64,
    pub sessions: i64,
}

pub fn projects(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
    limit: i64,
) -> Result<Vec<ProjectRow>, String> {
    projects_sorted(conn, since_ms, until_ms, mode, limit, crate::primary_metric::PrimaryMetric::Cost)
}

pub fn projects_sorted(
    conn: &Connection,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    mode: CostMode,
    limit: i64,
    sort_by: crate::primary_metric::PrimaryMetric,
) -> Result<Vec<ProjectRow>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, until_ms);
    let order = match sort_by {
        crate::primary_metric::PrimaryMetric::Tokens => "3 DESC, project COLLATE BINARY ASC",
        crate::primary_metric::PrimaryMetric::Cost => "2 DESC, project COLLATE BINARY ASC",
    };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT project, COALESCE(SUM({cost}),0), COALESCE(SUM(total_tokens),0), COALESCE(SUM(request_count),0),
                    COUNT(DISTINCT agent || ':' || session_id)
             FROM entries WHERE {range} GROUP BY project ORDER BY {order} LIMIT ?1"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![limit], |row| {
            Ok(ProjectRow {
                project: row.get(0)?,
                cost: row.get(1)?,
                total_tokens: row.get(2)?,
                requests: row.get(3)?,
                sessions: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    pub id: String,
    /// Blocks are per agent: each tool has its own 5-hour usage window.
    pub agent: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub actual_end_ms: Option<i64>,
    pub is_active: bool,
    pub is_gap: bool,
    pub cost: f64,
    pub total_tokens: i64,
    pub requests: i64,
    pub models: Vec<String>,
    /// tokens per minute over the block's elapsed time (active blocks only)
    pub burn_rate_tpm: Option<f64>,
    pub burn_rate_cost_per_hour: Option<f64>,
}

/// One entry as the block builder sees it: (timestamp, cost, tokens, model, requests).
type BlockEntry = (i64, f64, i64, String, i64);

#[derive(Default)]
pub(crate) struct ActiveBlockCache {
    entries: Vec<CachedBlocks>,
    version: Option<(u64, i64)>,
}

struct CachedBlocks {
    mode: CostMode,
    computed_at: i64,
    expires_at: Option<i64>,
    candidates: Vec<Block>,
}

impl ActiveBlockCache {
    pub(crate) fn get(
        &mut self,
        conn: &Connection,
        mode: CostMode,
        now_ms: i64,
    ) -> Result<Option<Block>, String> {
        let data_version = conn
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .map_err(|error| error.to_string())?;
        let version = (conn.total_changes(), data_version);
        if self.version != Some(version) {
            self.entries.clear();
            self.version = Some(version);
        }
        self.entries.retain(|entry| {
            entry.computed_at <= now_ms && entry.expires_at.is_none_or(|expiry| now_ms < expiry)
        });

        if let Some(entry) = self.entries.iter().find(|entry| entry.mode == mode) {
            return Ok(active_block_at(&entry.candidates, now_ms));
        }

        let since_ms = now_ms.saturating_sub(BLOCK_LOOKBACK_MS);
        let earliest = conn
            .query_row(
                "SELECT MIN(timestamp_ms) FROM entries WHERE timestamp_ms >= ?1",
                [since_ms],
                |row| row.get::<_, Option<i64>>(0),
            )
            .map_err(|error| error.to_string())?;
        let candidates = if earliest.is_some() {
            blocks_at(conn, Some(since_ms), mode, BILLING_BLOCK_HOURS, None, now_ms)?
                .into_iter()
                .filter(|block| block.is_active)
                .collect()
        } else {
            Vec::new()
        };
        let result = active_block_at(&candidates, now_ms);
        self.entries.push(CachedBlocks {
            mode,
            computed_at: now_ms,
            expires_at: earliest.map(|ts| ts.saturating_add(BLOCK_LOOKBACK_MS + 1)),
            candidates,
        });
        Ok(result)
    }
}

fn active_block_at(candidates: &[Block], now_ms: i64) -> Option<Block> {
    let mut best: Option<&Block> = None;
    for candidate in candidates {
        if !candidate.is_gap
            && block_is_active(candidate.start_ms, candidate.end_ms, candidate.actual_end_ms, now_ms)
            && best.is_none_or(|current| candidate.actual_end_ms > current.actual_end_ms)
        {
            best = Some(candidate);
        }
    }
    best.map(|candidate| {
        let mut block = candidate.clone();
        block.is_active = true;
        let (tokens, cost) = burn_rates(block.total_tokens, block.cost, block.start_ms, now_ms);
        block.burn_rate_tpm = Some(tokens);
        block.burn_rate_cost_per_hour = Some(cost);
        block
    })
}

fn block_is_active(start_ms: i64, end_ms: i64, actual_end_ms: Option<i64>, now_ms: i64) -> bool {
    actual_end_ms.is_some_and(|last| now_ms < end_ms && now_ms - last < end_ms - start_ms)
}

fn burn_rates(tokens: i64, cost: f64, start_ms: i64, now_ms: i64) -> (f64, f64) {
    let elapsed_min = ((now_ms - start_ms) as f64 / 60_000.0).max(1.0);
    (tokens as f64 / elapsed_min, cost / (elapsed_min / 60.0))
}

/// 5-hour billing blocks per agent (or for one `agent`), most recent
/// first. Claude's and Codex's usage windows are separate, so mixing
/// their entries into one timeline would misplace both.
pub fn blocks(
    conn: &Connection,
    since_ms: Option<i64>,
    mode: CostMode,
    session_duration_hours: f64,
    agent: Option<&str>,
) -> Result<Vec<Block>, String> {
    blocks_at(
        conn,
        since_ms,
        mode,
        session_duration_hours,
        agent,
        chrono::Utc::now().timestamp_millis(),
    )
}

pub fn blocks_at(
    conn: &Connection,
    since_ms: Option<i64>,
    mode: CostMode,
    session_duration_hours: f64,
    agent: Option<&str>,
    now_ms: i64,
) -> Result<Vec<Block>, String> {
    let cost = cost_expr(mode);
    let range = range_clause(since_ms, None);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT agent, timestamp_ms, {cost}, total_tokens, model, request_count FROM entries
             WHERE {range} AND (?1 IS NULL OR agent = ?1) ORDER BY timestamp_ms ASC"
        ))
        .map_err(|e| e.to_string())?;
    let mut by_agent: std::collections::BTreeMap<String, Vec<BlockEntry>> = Default::default();
    let rows = stmt
        .query_map(params![agent], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?),
            ))
        })
        .map_err(|e| e.to_string())?;
    for (a, entry) in rows.filter_map(Result::ok) {
        by_agent.entry(a).or_default().push(entry);
    }

    let duration_ms = (session_duration_hours * MILLIS_PER_HOUR as f64) as i64;
    let mut all: Vec<Block> = by_agent
        .iter()
        .flat_map(|(a, entries)| blocks_for_agent(a, entries, duration_ms, now_ms))
        .collect();
    all.sort_by(|x, y| y.start_ms.cmp(&x.start_ms).then_with(|| x.agent.cmp(&y.agent)));
    Ok(all)
}

/// Ported from ccusage blocks.rs: sort by time, split when gap-from-start
/// or gap-from-last exceeds the session duration, floor block starts to
/// the hour, insert gap blocks, and mark the trailing block active when
/// still inside its window. Returns oldest first.
fn blocks_for_agent(
    agent: &str,
    entries: &[BlockEntry],
    duration_ms: i64,
    now_ms: i64,
) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Vec<&BlockEntry> = Vec::new();
    let mut current_start: Option<i64> = None;

    let floor_to_hour = |ts: i64| (ts / MILLIS_PER_HOUR) * MILLIS_PER_HOUR;
    let block_id = |ts: i64| {
        chrono::Utc
            .timestamp_millis_opt(ts)
            .single()
            .map(|d| format!("{agent}:{}", d.to_rfc3339()))
            .unwrap_or_default()
    };

    let make_block = |start: i64, entries: &[&BlockEntry]| -> Block {
        let end = start + duration_ms;
        let actual_end = entries.last().map(|e| e.0);
        let is_active = block_is_active(start, end, actual_end, now_ms);
        let cost_sum: f64 = entries.iter().map(|e| e.1).sum();
        let tokens: i64 = entries.iter().map(|e| e.2).sum();
        let mut models: Vec<String> = entries.iter().map(|e| e.3.clone()).collect();
        models.sort();
        models.dedup();
        let (burn_tpm, burn_cph) = if is_active {
            let (tokens_per_minute, cost_per_hour) = burn_rates(tokens, cost_sum, start, now_ms);
            (Some(tokens_per_minute), Some(cost_per_hour))
        } else {
            (None, None)
        };
        Block {
            id: block_id(start),
            agent: agent.to_string(),
            start_ms: start,
            end_ms: end,
            actual_end_ms: actual_end,
            is_active,
            is_gap: false,
            cost: cost_sum,
            total_tokens: tokens,
            requests: entries.iter().map(|entry| entry.4).sum(),
            models,
            burn_rate_tpm: burn_tpm,
            burn_rate_cost_per_hour: burn_cph,
        }
    };

    for entry in entries {
        match current_start {
            None => {
                current_start = Some(floor_to_hour(entry.0));
            }
            Some(start) => {
                let last_ts = current.last().map(|e| e.0).unwrap_or(start);
                let since_start = entry.0 - start;
                let since_last = entry.0 - last_ts;
                if since_start > duration_ms || since_last > duration_ms {
                    blocks.push(make_block(start, &current));
                    if since_last > duration_ms {
                        blocks.push(Block {
                            id: block_id(last_ts),
                            agent: agent.to_string(),
                            start_ms: last_ts,
                            end_ms: entry.0,
                            actual_end_ms: None,
                            is_active: false,
                            is_gap: true,
                            cost: 0.0,
                            total_tokens: 0,
                            requests: 0,
                            models: Vec::new(),
                            burn_rate_tpm: None,
                            burn_rate_cost_per_hour: None,
                        });
                    }
                    current_start = Some(floor_to_hour(entry.0));
                    current.clear();
                }
            }
        }
        current.push(entry);
    }
    if let (Some(start), false) = (current_start, current.is_empty()) {
        blocks.push(make_block(start, &current));
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn test_db() -> Connection {
        crate::db::open(std::path::Path::new(":memory:")).unwrap()
    }

    fn add_usage(
        conn: &Connection,
        agent: &str,
        session: &str,
        project: &str,
        model: &str,
        timestamp_ms: i64,
        requests: i64,
    ) {
        conn.execute(
            "INSERT INTO entries (
                file_path, agent, session_id, project, model, timestamp_ms, date_local,
                input_tokens, output_tokens, cache_creation_5m, cache_creation_1h,
                cache_read_tokens, total_tokens, cost_usd, calculated_cost, request_count
            ) VALUES ('sample', ?1, ?2, ?3, ?4, ?5, '2026-11-27', 100, 0, 0, 0, 0, 100, 2.0, 3.0, ?6)",
            params![agent, session, project, model, timestamp_ms, requests],
        )
        .unwrap();
    }

    #[test]
    fn model_source_rows_keep_agent_and_raw_id_without_changing_summary_totals() {
        let conn = test_db();
        add_usage(&conn, "codex", "codex-session", "project", "shared-model", 1000, 1);
        add_usage(&conn, "qoder", "qoder-session", "project", "shared-model", 2000, 1);
        add_usage(&conn, "qoder", "qoder-session", "project", "qoder-model", 3000, 1);
        let summary = models(&conn, None, None, CostMode::Auto).unwrap();
        let sources = model_sources(&conn, None, None, CostMode::Auto).unwrap();
        let shared = summary.iter().find(|row| row.model == "shared-model").unwrap();
        assert_eq!(shared.total_tokens, 200);
        assert_eq!(shared.cost, 4.0);
        assert_eq!(
            sources.iter().map(|row| row.total_tokens).sum::<i64>(),
            summary.iter().map(|row| row.total_tokens).sum::<i64>(),
        );
        assert_eq!(
            sources.iter().map(|row| row.cost).sum::<f64>(),
            summary.iter().map(|row| row.cost).sum::<f64>(),
        );
        let shared_sources = sources.iter()
            .filter(|row| row.raw_model_id == "shared-model")
            .map(|row| row.agent.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(shared_sources, BTreeSet::from(["codex", "qoder"]));
        assert_eq!(
            sources.iter()
                .filter(|row| row.agent == "qoder" && row.raw_model_id != "shared-model")
                .count(),
            1,
        );
    }

    #[test]
    fn primary_metric_project_ranking_limits_after_sort_and_has_stable_ties() {
        use crate::primary_metric::PrimaryMetric;
        let conn = test_db();
        for index in 1..=7 {
            let project = format!("project-{index}");
            add_usage(&conn, "codex", &project, &project, "unpriced", index * 1000, 1);
            let tokens = if index == 7 { 100_000 } else { 1000 };
            let cost = if index == 7 { 0.01 } else { index as f64 };
            conn.execute("UPDATE entries SET total_tokens=?1, cost_usd=?2, calculated_cost=?2 WHERE project=?3", params![tokens, cost, project]).unwrap();
        }
        let tokens = projects_sorted(&conn, None, None, CostMode::Auto, 6, PrimaryMetric::Tokens).unwrap();
        assert_eq!(tokens.iter().map(|row| row.project.as_str()).collect::<Vec<_>>(), ["project-7", "project-1", "project-2", "project-3", "project-4", "project-5"]);
        let costs = projects(&conn, None, None, CostMode::Auto, 6).unwrap();
        assert_eq!(costs.iter().map(|row| row.project.as_str()).collect::<Vec<_>>(), ["project-6", "project-5", "project-4", "project-3", "project-2", "project-1"]);
        let latest = projects_sorted(&conn, Some(7000), Some(7001), CostMode::Auto, 6, PrimaryMetric::Tokens).unwrap();
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].total_tokens, 100_000);
        assert!(projects_sorted(&conn, Some(8000), None, CostMode::Auto, 6, PrimaryMetric::Tokens).unwrap().is_empty());
        conn.execute("UPDATE entries SET cost_usd=0, calculated_cost=0", []).unwrap();
        assert_eq!(projects_sorted(&conn, None, None, CostMode::Auto, 6, PrimaryMetric::Tokens).unwrap()[0].project, "project-7");
        assert_eq!(projects(&conn, None, None, CostMode::Auto, 6).unwrap()[0].project, "project-1");
        assert!(serde_json::from_str::<PrimaryMetric>(r#""cost DESC; DROP TABLE entries""#).is_err());
    }

    #[test]
    fn sessions_search_entire_range_and_paginate_tied_timestamps() {
        let conn = test_db();
        for index in 1..305 {
            add_usage(
                &conn,
                "codex",
                &format!("new-{index:03}"),
                "project",
                "gpt",
                1_799_999_999_999 + index / 10 + 1,
                1,
            );
        }
        let oldest = 1_799_999_999_000;
        add_usage(&conn, "copilot", "oldest", "Öffice%_", "model-match", oldest, 20);
        add_usage(&conn, "copilot", "oldest", "Öffice%_", "model-other", oldest, 5);
        let mut cursor = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            let page = sessions_page(&conn, None, None, CostMode::Auto, None, None, 23, cursor.as_ref())
                .unwrap();
            assert_eq!(page.total, 305);
            assert_eq!(page.agents, ["codex", "copilot"]);
            for row in page.rows {
                assert!(seen.insert(row.session_id));
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen.len(), 305);
        for search in [Some("oldest"), Some("%_"), Some("öffice"), Some("MODEL-MATCH"), None] {
            let agent = search.is_none().then_some("copilot");
            let page = sessions_page(&conn, None, None, CostMode::Auto, search, agent, 10, None)
                .unwrap();
            assert_eq!(page.total, 1);
            assert_eq!(page.rows[0].session_id, "oldest");
            assert_eq!(page.rows[0].requests, 25);
            assert_eq!(page.rows[0].cost, 4.0);
            assert!(page.next_cursor.is_none());
        }
        let empty = sessions_page(
            &conn, Some(oldest + 1), None, CostMode::Auto, Some("oldest"), None, 10, None,
        )
        .unwrap();
        assert_eq!(empty.total, 0);
        assert!(empty.rows.is_empty());
    }

    #[test]
    fn request_counts_are_summed_across_all_usage_views() {
        let conn = test_db();
        let timestamp = 1_800_000_000_000;
        for (offset, count) in [(0, 20), (1, 5), (2, 0)] {
            add_usage(&conn, "copilot", "sample", "project", "model", timestamp + offset, count);
        }
        let mode = CostMode::Auto;
        let overview = overview(&conn, None, None, mode).unwrap();
        assert_eq!(overview.totals.requests, 25);
        assert_eq!(overview.totals.total_tokens, 300);
        assert_eq!(overview.totals.cost, 6.0);
        assert_eq!(overview.by_agent[0].requests, 25);
        assert_eq!(daily(&conn, None, None, mode).unwrap()[0].requests, 25);
        assert_eq!(hourly(&conn, None, None, mode).unwrap()[0].requests, 25);
        assert_eq!(models(&conn, None, None, mode).unwrap()[0].requests, 25);
        assert_eq!(projects(&conn, None, None, mode, 10).unwrap()[0].requests, 25);
        assert_eq!(sessions(&conn, None, None, mode, 10).unwrap()[0].requests, 25);
        assert_eq!(
            session_models(&conn, "copilot", "sample", None, None, mode).unwrap()[0].requests,
            25
        );
        assert_eq!(
            blocks_at(&conn, None, mode, BILLING_BLOCK_HOURS, None, timestamp + 3)
                .unwrap()[0]
                .requests,
            25
        );
    }

    #[test]
    fn archived_usage_reprices_without_overwriting_logged_cost() {
        let conn = std::sync::Mutex::new(test_db());
        let prices = crate::pricing::PricingMap::load(None);
        {
            let locked = conn.lock().unwrap();
            add_usage(
                &locked,
                "claude-code",
                "archived",
                "project",
                "openrouter/qwen/qwen3-coder-plus",
                1_800_000_000_000,
                1,
            );
            locked
                .execute(
                    "UPDATE entries
                     SET input_tokens = 200000, total_tokens = 200000,
                         file_path = 'missing.jsonl', cost_usd = 0.50, calculated_cost = 0.234",
                    [],
                )
                .unwrap();
            locked
                .execute("INSERT INTO meta VALUES ('pricing_fingerprint', 'previous')", [])
                .unwrap();
        }
        assert_eq!(crate::db::reprice_if_needed(&conn, &prices).unwrap(), 1);
        assert_eq!(crate::db::reprice_if_needed(&conn, &prices).unwrap(), 0);
        let locked = conn.lock().unwrap();
        for (mode, expected) in [
            (CostMode::Auto, 0.50),
            (CostMode::Display, 0.50),
            (CostMode::Calculate, 0.390),
        ] {
            let totals = overview(&locked, None, None, mode).unwrap().totals;
            assert!((totals.cost - expected).abs() < 1e-9);
            assert_eq!(totals.total_tokens, 200_000);
        }
    }

    #[test]
    fn active_block_cache_reuses_aggregation_and_tracks_time_cost_and_writes() {
        let conn = test_db();
        let mode = CostMode::Auto;
        let start = 500_000 * MILLIS_PER_HOUR;
        let now = start + MILLIS_PER_HOUR;
        add_usage(&conn, "z-agent", "one", "p", "model", start + 20, 3);
        add_usage(&conn, "a-agent", "two", "p", "model", start + 20, 4);
        let mut cache = ActiveBlockCache::default();
        let initial = cache.get(&conn, mode, now).unwrap().unwrap();
        assert_eq!(initial.agent, "a-agent");
        assert_eq!(initial.requests, 4);
        assert_eq!(initial.cost, 2.0);
        let later = cache.get(&conn, mode, now + MILLIS_PER_HOUR).unwrap().unwrap();
        assert_eq!(cache.entries[0].computed_at, now);
        assert_eq!(later.burn_rate_tpm, initial.burn_rate_tpm.map(|rate| rate / 2.0));
        assert_eq!(cache.get(&conn, CostMode::Calculate, now).unwrap().unwrap().cost, 3.0);

        add_usage(&conn, "z-agent", "one", "p", "model", now + 100, 5);
        let new_time = now + 200;
        let changed = cache.get(&conn, mode, new_time).unwrap().unwrap();
        let full = blocks_at(
            &conn, Some(new_time - BLOCK_LOOKBACK_MS), mode, BILLING_BLOCK_HOURS, None, new_time,
        )
        .unwrap();
        let expected = active_block_at(&full, new_time).unwrap();
        assert_eq!(serde_json::to_value(&changed).unwrap(), serde_json::to_value(&expected).unwrap());
        assert_eq!((changed.agent.as_str(), changed.requests), ("z-agent", 8));
        conn.execute("UPDATE entries SET calculated_cost = 8.0 WHERE agent = 'z-agent'", [])
            .unwrap();
        assert_eq!(cache.get(&conn, CostMode::Calculate, new_time).unwrap().unwrap().cost, 16.0);
        assert!(cache.get(&conn, mode, start + 5 * MILLIS_PER_HOUR).unwrap().is_none());
    }

    #[test]
    fn active_block_cache_refreshes_at_inclusive_lookback_boundary() {
        let conn = test_db();
        let now = 500_000 * MILLIS_PER_HOUR;
        add_usage(&conn, "codex", "old", "p", "m", now - BLOCK_LOOKBACK_MS, 1);
        add_usage(&conn, "codex", "new", "p", "m", now, 2);
        let mut cache = ActiveBlockCache::default();
        assert_eq!(cache.get(&conn, CostMode::Auto, now).unwrap().unwrap().requests, 2);
        assert_eq!(cache.entries[0].computed_at, now);
        assert_eq!(cache.get(&conn, CostMode::Auto, now + 1).unwrap().unwrap().requests, 2);
        assert_eq!(cache.entries[0].computed_at, now + 1);
    }

    #[test]
    fn blocks_are_built_per_agent() {
        const H: i64 = MILLIS_PER_HOUR;
        let claude: Vec<BlockEntry> = vec![(10 * H, 1.0, 10, "m".into(), 1), (11 * H, 1.0, 10, "m".into(), 1)];
        let codex: Vec<BlockEntry> = vec![(12 * H + 5, 2.0, 5, "g".into(), 1)];
        let a = blocks_for_agent("claude-code", &claude, 5 * H, 100 * H);
        let b = blocks_for_agent("codex", &codex, 5 * H, 100 * H);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].requests, 2);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].start_ms, 12 * H);
        assert_eq!(b[0].agent, "codex");
    }
}
