use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use rusqlite::{params, Connection, OptionalExtension};

use crate::cost::{calculate_cost, TokenCounts};
use crate::pricing::{ModelPricing, PricingMap, Rates};

const STORAGE_KEY: &str = "custom_pricing_rules";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PriceRule {
    pub id: String,
    pub model: String,
    pub agent: Option<String>,
    pub effective_from_ms: i64,
    pub pricing: RulePricing,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RulePricing {
    Alias {
        target_model: String,
    },
    Custom {
        input_per_million: f64,
        output_per_million: f64,
        cache_read_per_million: f64,
        cache_write_5m_per_million: f64,
        cache_write_1h_per_million: f64,
    },
}

impl RulePricing {
    pub fn custom_pricing(&self) -> Option<ModelPricing> {
        let Self::Custom {
            input_per_million,
            output_per_million,
            cache_read_per_million,
            cache_write_5m_per_million,
            cache_write_1h_per_million,
        } = self
        else {
            return None;
        };
        let mut pricing = ModelPricing::default();
        pricing.base = Rates {
            input: Some(input_per_million / 1_000_000.0),
            output: Some(output_per_million / 1_000_000.0),
            cache_read: Some(cache_read_per_million / 1_000_000.0),
            cache_write_5m: Some(cache_write_5m_per_million / 1_000_000.0),
            cache_write_1h: Some(cache_write_1h_per_million / 1_000_000.0),
        };
        Some(pricing)
    }
}

pub fn validate(rules: &[PriceRule]) -> Result<(), String> {
    let mut ids = HashSet::new();
    let mut starts = HashSet::new();
    for rule in rules {
        if rule.id.trim().is_empty()
            || rule.id != rule.id.trim()
            || rule.model.trim().is_empty()
            || rule.model != rule.model.trim()
        {
            return Err("Price rules require an identifier and a model name".into());
        }
        if rule
            .agent
            .as_ref()
            .is_some_and(|agent| agent.trim().is_empty() || agent != agent.trim())
        {
            return Err("Select an agent or apply the rule to all agents".into());
        }
        if !ids.insert(&rule.id) {
            return Err("Price rule identifiers must be unique".into());
        }
        if !starts.insert((&rule.model, &rule.agent, rule.effective_from_ms)) {
            return Err("Two price rules have the same model, agent and effective date".into());
        }
        match &rule.pricing {
            RulePricing::Alias { target_model } => {
                if target_model.trim().is_empty()
                    || target_model != target_model.trim()
                    || target_model == &rule.model
                {
                    return Err("Choose a different, known target model for the alias".into());
                }
            }
            RulePricing::Custom {
                input_per_million,
                output_per_million,
                cache_read_per_million,
                cache_write_5m_per_million,
                cache_write_1h_per_million,
            } => {
                if [
                    input_per_million,
                    output_per_million,
                    cache_read_per_million,
                    cache_write_5m_per_million,
                    cache_write_1h_per_million,
                ]
                .iter()
                .any(|rate| !rate.is_finite() || **rate < 0.0)
                {
                    return Err("Each token price must be finite and non-negative".into());
                }
            }
        }
    }
    Ok(())
}

pub fn select<'a>(
    rules: &'a [PriceRule],
    agent: &str,
    model: &str,
    timestamp_ms: i64,
) -> Option<&'a PriceRule> {
    rules
        .iter()
        .filter(|rule| {
            rule.model == model
                && rule.effective_from_ms <= timestamp_ms
                && rule.agent.as_ref().is_none_or(|scope| scope == agent)
        })
        .max_by_key(|rule| (rule.agent.is_some(), rule.effective_from_ms))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricePreview {
    pub affected_requests: i64,
    pub previous_cost: f64,
    pub calculated_cost: f64,
}

pub fn load(conn: &Connection) -> Result<Vec<PriceRule>, String> {
    let stored: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [STORAGE_KEY], |row| row.get(0))
        .optional()
        .map_err(|error| error.to_string())?;
    let rules: Vec<PriceRule> = stored
        .map(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
        .transpose()?
        .unwrap_or_default();
    validate(&rules)?;
    Ok(rules)
}

struct RepricedRow {
    id: i64,
    cost: f64,
}

fn changes(
    conn: &Connection,
    prices: &PricingMap,
) -> Result<(PricePreview, Vec<RepricedRow>), String> {
    let mut statement = conn
        .prepare(
            "SELECT id, agent, model, timestamp_ms, input_tokens, output_tokens,
                    cache_creation_5m, cache_creation_1h, cache_read_tokens,
                    calculated_cost, request_count FROM entries",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = statement.query([]).map_err(|error| error.to_string())?;
    let mut preview = PricePreview {
        affected_requests: 0,
        previous_cost: 0.0,
        calculated_cost: 0.0,
    };
    let mut updates = Vec::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let read = || -> rusqlite::Result<_> {
            let tokens = TokenCounts {
                input: row.get(4)?,
                output: row.get(5)?,
                cache_write_5m: row.get(6)?,
                cache_write_1h: row.get(7)?,
                cache_read: row.get(8)?,
            };
            let agent: String = row.get(1)?;
            let model: String = row.get(2)?;
            let timestamp = row.get(3)?;
            let previous: f64 = row.get(9)?;
            let cost = prices
                .resolve_for(&agent, &model, timestamp)
                .map_or(0.0, |price| calculate_cost(tokens, &price));
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(10)?, previous, cost))
        };
        let (id, requests, previous, cost) = read().map_err(|error| error.to_string())?;
        preview.previous_cost += previous;
        preview.calculated_cost += cost;
        if (previous - cost).abs() > 1e-12 {
            preview.affected_requests += requests;
            updates.push(RepricedRow { id, cost });
        }
    }
    Ok((preview, updates))
}

pub fn preview(conn: &Connection, prices: &PricingMap) -> Result<PricePreview, String> {
    changes(conn, prices).map(|(preview, _)| preview)
}

pub fn save(conn: &mut Connection, prices: &PricingMap) -> Result<PricePreview, String> {
    let transaction = conn.transaction().map_err(|error| error.to_string())?;
    let (preview, updates) = changes(&transaction, prices)?;
    {
        let mut update = transaction
            .prepare_cached("UPDATE entries SET calculated_cost = ?2 WHERE id = ?1")
            .map_err(|error| error.to_string())?;
        for row in updates {
            update.execute(params![row.id, row.cost]).map_err(|error| error.to_string())?;
        }
    }
    let serialized = serde_json::to_string(prices.rules()).map_err(|error| error.to_string())?;
    transaction
        .execute(
            "INSERT INTO meta(key,value) VALUES (?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![STORAGE_KEY, serialized],
        )
        .map_err(|error| error.to_string())?;
    transaction
        .execute(
            "INSERT INTO meta(key,value) VALUES ('pricing_fingerprint',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [prices.fingerprint()],
        )
        .map_err(|error| error.to_string())?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(preview)
}

pub fn unpriced_for(
    conn: &Connection,
    prices: &PricingMap,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    session: Option<(&str, &str)>,
) -> Result<Vec<String>, String> {
    let mut statement = conn
        .prepare(
            "SELECT DISTINCT agent,model,timestamp_ms FROM entries
             WHERE total_tokens > 0 AND (?1 IS NULL OR timestamp_ms >= ?1)
               AND (?2 IS NULL OR timestamp_ms < ?2)
               AND (?3 IS NULL OR (agent = ?3 AND session_id = ?4))",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query(params![since_ms, until_ms, session.map(|value| value.0), session.map(|value| value.1)])
        .map_err(|error| error.to_string())?;
    let mut names = HashSet::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let agent: String = row.get(0).map_err(|error| error.to_string())?;
        let model: String = row.get(1).map_err(|error| error.to_string())?;
        let timestamp = row.get(2).map_err(|error| error.to_string())?;
        if prices.resolve_for(&agent, &model, timestamp).is_none() {
            names.insert(model);
        }
    }
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, agent: Option<&str>, effective_from_ms: i64) -> PriceRule {
        PriceRule {
            id: id.into(),
            model: "private-model".into(),
            agent: agent.map(str::to_owned),
            effective_from_ms,
            pricing: RulePricing::Custom {
                input_per_million: 4.0,
                output_per_million: 10.0,
                cache_read_per_million: 1.0,
                cache_write_5m_per_million: 5.0,
                cache_write_1h_per_million: 8.0,
            },
        }
    }

    #[test]
    fn selection_respects_scope_then_request_date() {
        let rules = [
            rule("generic-old", None, 100),
            rule("scoped", Some("codex"), 200),
            rule("generic-new", None, 300),
            rule("scoped-new", Some("codex"), 400),
        ];
        validate(&rules).unwrap();
        assert!(select(&rules, "codex", "private-model", 99).is_none());
        assert_eq!(
            select(&rules, "codex", "private-model", 350).unwrap().id,
            "scoped"
        );
        assert_eq!(
            select(&rules, "claude-code", "private-model", 350).unwrap().id,
            "generic-new"
        );
        assert_eq!(
            select(&rules, "codex", "private-model", 400).unwrap().id,
            "scoped-new"
        );
    }

    #[test]
    fn zero_custom_rates_remain_zero() {
        let mut value = rule("free", None, 100);
        value.pricing = RulePricing::Custom {
            input_per_million: 0.0,
            output_per_million: 0.0,
            cache_read_per_million: 0.0,
            cache_write_5m_per_million: 0.0,
            cache_write_1h_per_million: 0.0,
        };
        validate(&[value.clone()]).unwrap();
        let rates = value.pricing.custom_pricing().unwrap().effective(1_000_000);
        assert_eq!(rates.input + rates.output + rates.cache_read, 0.0);
        assert_eq!(rates.cache_write_5m + rates.cache_write_1h, 0.0);
    }

    #[test]
    fn custom_rule_wire_format_round_trips() {
        let value = rule("custom", Some("codex"), 100);
        let encoded = serde_json::to_value(&value).unwrap();
        assert_eq!(encoded["effectiveFromMs"], 100);
        assert_eq!(encoded["pricing"]["kind"], "custom");
        assert_eq!(encoded["pricing"]["cacheWrite5mPerMillion"], 5.0);
        assert_eq!(encoded["pricing"]["cacheWrite1hPerMillion"], 8.0);
        assert_eq!(serde_json::from_value::<PriceRule>(encoded).unwrap(), value);
    }

    #[test]
    fn duplicate_dates_and_invalid_prices_are_rejected() {
        assert!(validate(&[rule("a", None, 100), rule("b", None, 100)]).is_err());
        let mut value = rule("bad", None, 100);
        value.pricing = RulePricing::Custom {
            input_per_million: f64::NAN,
            output_per_million: 0.0,
            cache_read_per_million: 0.0,
            cache_write_5m_per_million: 0.0,
            cache_write_1h_per_million: 0.0,
        };
        assert!(validate(&[value]).is_err());
    }

    #[test]
    fn aliases_keep_context_tiers_and_price_eras() {
        let model = "private-model";
        let alias = PriceRule {
            id: "alias".into(),
            model: model.into(),
            agent: Some("codex".into()),
            effective_from_ms: 0,
            pricing: RulePricing::Alias { target_model: "gpt-5.6-fast".into() },
        };
        let original = PricingMap::load(None);
        let date = 1_790_000_000_000;
        let expected = original.resolve_at("gpt-5.6-fast", date).unwrap();
        let fingerprint = original.fingerprint();
        let prices = original.with_rules(vec![alias.clone()]).unwrap();
        assert_eq!(prices.resolve_for("codex", model, date).unwrap(), expected);
        assert!(prices.resolve_for("claude-code", model, date).is_none());
        let rule_fingerprint = prices.fingerprint();
        let prices = prices.with_rules(vec![alias]).unwrap();
        assert_eq!(prices.fingerprint(), rule_fingerprint);
        let prices = prices.with_rules(Vec::new()).unwrap();
        assert_eq!(prices.fingerprint(), fingerprint);
        assert!(prices.resolve_for("codex", model, date).is_none());
    }

    #[test]
    fn saving_rules_reprices_atomically_and_preserves_logged_zero() {
        let mut conn = crate::db::open(std::path::Path::new(":memory:")).unwrap();
        conn.execute_batch(
            "INSERT INTO entries (id, dedup_key, file_path, agent, project, session_id,
               timestamp_ms, date_local, model, input_tokens, output_tokens,
               cache_creation_5m, cache_creation_1h, cache_read_tokens,
               total_tokens, request_count, cost_usd, calculated_cost)
             VALUES (1,'fixture','removed.jsonl','codex','project','session',200,'1970-01-01',
               'private-model',1000000,0,0,0,0,1000000,1,0,0);",
        ).unwrap();
        let prices = PricingMap::load(None).with_rules(vec![rule("custom", None, 100)]).unwrap();
        let before = preview(&conn, &prices).unwrap();
        assert_eq!(before.affected_requests, 1);
        assert_eq!(before.calculated_cost, 4.0);
        assert!(load(&conn).unwrap().is_empty());
        save(&mut conn, &prices).unwrap();
        assert_eq!(load(&conn).unwrap(), prices.rules());
        assert!(unpriced_for(&conn, &prices, None, None, None).unwrap().is_empty());
        assert_eq!(
            unpriced_for(&conn, &prices.clone().with_rules(Vec::new()).unwrap(), None, None, None)
                .unwrap(),
            vec!["private-model".to_string()]
        );
        for (mode, expected) in [
            (crate::cost::CostMode::Auto, 0.0),
            (crate::cost::CostMode::Display, 0.0),
            (crate::cost::CostMode::Calculate, 4.0),
        ] {
            assert_eq!(crate::aggregate::overview(&conn, None, None, mode).unwrap().totals.cost, expected);
        }
        assert_eq!(preview(&conn, &prices).unwrap().affected_requests, 0);
        let prices = prices.with_rules(Vec::new()).unwrap();
        save(&mut conn, &prices).unwrap();
        assert_eq!(preview(&conn, &prices).unwrap().previous_cost, 0.0);
        let prices = prices.with_rules(vec![rule("custom", None, 100)]).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_rule_save BEFORE INSERT ON meta
             WHEN NEW.key = 'custom_pricing_rules'
             BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
        ).unwrap();
        assert!(save(&mut conn, &prices).is_err());
        assert!(load(&conn).unwrap().is_empty());
        assert_eq!(preview(&conn, &prices).unwrap().previous_cost, 0.0);
    }
}
