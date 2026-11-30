use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const KEY: &str = "subscriptions_v2";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionState {
    pub schema_version: u32,
    pub revision: u64,
    pub plans: serde_json::Value,
}

pub fn get(conn: &Connection) -> Result<Option<SubscriptionState>, String> {
    let value: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [KEY], |row| row.get(0))
        .optional()
        .map_err(|error| error.to_string())?;
    value.map(|value| {
        let state: SubscriptionState = serde_json::from_str(&value).map_err(|error| error.to_string())?;
        if state.schema_version != 2 {
            return Err(format!("Unsupported subscription schema {}", state.schema_version));
        }
        Ok(state)
    }).transpose()
}

pub fn save(
    conn: &Connection,
    expected_revision: Option<u64>,
    plans: serde_json::Value,
) -> Result<SubscriptionState, String> {
    if !plans.is_array() {
        return Err("Subscription plans must be an array".into());
    }
    let next = SubscriptionState {
        schema_version: 2,
        revision: expected_revision.map_or(1, |revision| revision + 1),
        plans,
    };
    let encoded = serde_json::to_string(&next).map_err(|error| error.to_string())?;
    let changed = match expected_revision {
        None => conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
            params![KEY, encoded],
        ),
        Some(revision) => conn.execute(
            "UPDATE meta SET value = ?2 WHERE key = ?1 AND json_extract(value, '$.revision') = ?3",
            params![KEY, encoded, revision],
        ),
    }
    .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err("Subscription state changed in another window".into());
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_and_updates_are_atomic_and_persistent() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)", []).unwrap();
        assert!(get(&conn).unwrap().is_none());
        let first = save(&conn, None, serde_json::json!([])).unwrap();
        assert_eq!(first.revision, 1);
        assert!(save(&conn, None, serde_json::json!([{"id":"legacy"}])).is_err());
        assert!(save(&conn, Some(0), serde_json::json!([])).is_err());
        save(&conn, Some(1), serde_json::json!([{"id":"one"}])).unwrap();
        assert_eq!(get(&conn).unwrap().unwrap().plans[0]["id"], "one");
    }

    #[test]
    fn persisted_state_survives_reopening_database() {
        let path = std::env::temp_dir().join(format!("willow-subscription-test-{}.sqlite", std::process::id()));
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)", []).unwrap();
            conn.execute("DELETE FROM meta WHERE key = ?1", [KEY]).unwrap();
            save(&conn, None, serde_json::json!([{"id":"kept"}])).unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            assert_eq!(get(&conn).unwrap().unwrap().plans[0]["id"], "kept");
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn simultaneous_imports_publish_only_one_state() {
        let path = std::env::temp_dir().join(format!("willow-subscription-race-{}.sqlite", std::process::id()));
        let conn = Connection::open(&path).unwrap();
        conn.execute("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)", []).unwrap();
        conn.execute("DELETE FROM meta WHERE key = ?1", [KEY]).unwrap();
        drop(conn);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let threads: Vec<_> = ["first", "second"].into_iter().map(|id| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let conn = Connection::open(path).unwrap();
                conn.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
                barrier.wait();
                save(&conn, None, serde_json::json!([{"id": id}]))
            })
        }).collect();
        let results: Vec<_> = threads.into_iter().map(|thread| thread.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        let conn = Connection::open(&path).unwrap();
        assert_eq!(get(&conn).unwrap().unwrap().revision, 1);
        drop(conn);
        std::fs::remove_file(path).unwrap();
    }
}
