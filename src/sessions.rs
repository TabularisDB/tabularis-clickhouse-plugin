//! ClickHouse server session inspection and query cancellation/termination
//! (`list_server_sessions`, `cancel_server_session`, and
//! `terminate_server_session`).
//!
//! ClickHouse exposes currently executing queries in `system.processes` and
//! cancels them with `KILL QUERY WHERE query_id = '...' SYNC`.

use clickhouse::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

use crate::{execute_statement, query_json_rows};

/// Active ClickHouse queries from `system.processes`, excluding the observer
/// query itself via ClickHouse's built-in `queryID()`.
pub(crate) const LIST_SESSIONS_SQL: &str = "\
SELECT \
    query_id, \
    user, \
    if(port > 0, concat(replaceRegexpOne(toString(address), '^::ffff:', ''), ':', toString(port)), replaceRegexpOne(toString(address), '^::ffff:', '')) AS host, \
    current_database, \
    if(is_cancelled != 0, 'cancelling', 'running') AS state, \
    toUInt64(greatest(0, floor(elapsed * 1000))) AS duration_ms, \
    query \
FROM system.processes \
WHERE query_id != queryID() \
ORDER BY elapsed DESC, query_id ASC";

/// Active ClickHouse query mapped to the Tabularis host `ServerSession` contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSession {
    pub id: String,
    pub user: String,
    pub host: Option<String>,
    pub database: Option<String>,
    pub command: Option<String>,
    pub duration_ms: Option<u64>,
    pub state: Option<String>,
    pub query: Option<String>,
    #[serde(default)]
    pub is_current: bool,
}

/// Strictly validate a ClickHouse `query_id` without normalizing or trimming:
/// 1–128 ASCII alphanumeric, `-`, `_`, `.`, or `:` characters.
pub(crate) fn parse_clickhouse_query_id(session_id: &str) -> Result<String, String> {
    if session_id.is_empty()
        || session_id.len() > 128
        || !session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(format!("Invalid ClickHouse query ID: '{session_id}'"));
    }
    Ok(session_id.to_string())
}

/// Build `KILL QUERY WHERE query_id = '...' SYNC` from a validated `query_id`.
pub(crate) fn build_kill_query_sql(validated_query_id: &str) -> String {
    format!("KILL QUERY WHERE query_id = '{validated_query_id}' SYNC")
}

/// Preserve the exact server string without trimming so distinct IDs such as
/// `"a"` and `" a "` never collapse into the same RPC identifier.
fn opt_exact_non_empty(value: Option<&JsonValue>) -> Option<String> {
    match value? {
        JsonValue::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn opt_non_empty(value: Option<&JsonValue>) -> Option<String> {
    let raw = match value? {
        JsonValue::Null => return None,
        JsonValue::String(s) => s.as_str(),
        _ => return None,
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn opt_u64(value: Option<&JsonValue>) -> Option<u64> {
    match value? {
        JsonValue::Number(n) => n
            .as_u64()
            .or_else(|| n.as_i64().and_then(|v| u64::try_from(v).ok()))
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64)),
        JsonValue::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub(crate) fn extract_session_id_param(params: &JsonValue) -> Result<String, String> {
    let raw = params
        .get("session_id")
        .or_else(|| params.get("sessionId"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "Missing required parameter 'session_id'".to_string())?;
    parse_clickhouse_query_id(raw)
}

pub(crate) fn map_process_rows(columns: &[String], rows: &[Vec<JsonValue>]) -> Vec<ServerSession> {
    let col_idx = |name: &str| columns.iter().position(|c| c == name);
    let id_i = col_idx("query_id").unwrap_or(0);
    let user_i = col_idx("user").unwrap_or(1);
    let host_i = col_idx("host").unwrap_or(2);
    let db_i = col_idx("current_database").unwrap_or(3);
    let state_i = col_idx("state").unwrap_or(4);
    let dur_i = col_idx("duration_ms").unwrap_or(5);
    let query_i = col_idx("query").unwrap_or(6);

    rows.iter()
        .filter_map(|row| {
            let id = opt_exact_non_empty(row.get(id_i))?;
            let user = opt_non_empty(row.get(user_i)).unwrap_or_default();
            let host = opt_non_empty(row.get(host_i));
            let database = opt_non_empty(row.get(db_i));
            let state = opt_non_empty(row.get(state_i));
            let duration_ms = opt_u64(row.get(dur_i));
            let query = opt_non_empty(row.get(query_i));

            Some(ServerSession {
                id,
                user,
                host,
                database,
                command: Some("Query".to_string()),
                duration_ms,
                state,
                query,
                is_current: false,
            })
        })
        .collect()
}

pub async fn list_server_sessions(client: &Client) -> Result<JsonValue, String> {
    let (columns, rows) = query_json_rows(client, LIST_SESSIONS_SQL).await?;
    let sessions = map_process_rows(&columns, &rows);
    serde_json::to_value(sessions).map_err(|e| format!("Failed to serialize sessions: {e}"))
}

pub async fn kill_server_session(
    client: &Client,
    validated_query_id: &str,
) -> Result<JsonValue, String> {
    let sql = build_kill_query_sql(validated_query_id);
    execute_statement(client, &sql).await?;
    Ok(json!(null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_clickhouse_query_ids() {
        assert_eq!(
            parse_clickhouse_query_id("550e8400-e29b-41d4-a716-446655440000").unwrap(),
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(
            parse_clickhouse_query_id("query_1.node:01").unwrap(),
            "query_1.node:01"
        );
        assert_eq!(parse_clickhouse_query_id("a").unwrap(), "a");
    }

    #[test]
    fn rejects_invalid_or_injected_clickhouse_query_ids() {
        for bad in [
            "",
            "   ",
            " a ",
            " a",
            "a ",
            "  query_1.node:01  ",
            "abc' OR 1=1;--",
            "query with spaces",
            "abc; DROP TABLE x",
            &"a".repeat(129),
        ] {
            assert!(
                parse_clickhouse_query_id(bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn preserves_distinct_server_ids_and_rejects_padded_id_for_actions() {
        let columns: Vec<String> = vec![
            "query_id",
            "user",
            "host",
            "current_database",
            "state",
            "duration_ms",
            "query",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let rows = vec![
            vec![
                json!("a"),
                json!("default"),
                json!("127.0.0.1:50001"),
                json!("default"),
                json!("running"),
                json!("1000"),
                json!("SELECT 1"),
            ],
            vec![
                json!(" a "),
                json!("default"),
                json!("127.0.0.1:50002"),
                json!("default"),
                json!("running"),
                json!("2000"),
                json!("SELECT 2"),
            ],
        ];

        let sessions = map_process_rows(&columns, &rows);
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, "a");
        assert_eq!(sessions[1].id, " a ");

        // Exact ID "a" is accepted for cancel/terminate parameter extraction,
        // while " a " is rejected rather than normalized into "a".
        assert_eq!(
            extract_session_id_param(&json!({ "session_id": "a" })).unwrap(),
            "a"
        );
        assert_eq!(
            extract_session_id_param(&json!({ "sessionId": "a" })).unwrap(),
            "a"
        );
        assert!(extract_session_id_param(&json!({ "session_id": " a " })).is_err());
        assert!(extract_session_id_param(&json!({ "sessionId": " a " })).is_err());
    }

    #[test]
    fn builds_kill_query_sync_sql() {
        assert_eq!(
            build_kill_query_sql("550e8400-e29b-41d4-a716-446655440000"),
            "KILL QUERY WHERE query_id = '550e8400-e29b-41d4-a716-446655440000' SYNC"
        );
    }

    #[test]
    fn list_sessions_sql_excludes_observer_query_id() {
        assert!(LIST_SESSIONS_SQL.contains("FROM system.processes"));
        assert!(LIST_SESSIONS_SQL.contains("WHERE query_id != queryID()"));
    }

    #[test]
    fn maps_process_rows_including_string_encoded_uint64_duration() {
        let columns: Vec<String> = vec![
            "query_id",
            "user",
            "host",
            "current_database",
            "state",
            "duration_ms",
            "query",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let rows = vec![vec![
            json!("550e8400-e29b-41d4-a716-446655440000"),
            json!("default"),
            json!("127.0.0.1:54321"),
            json!("analytics"),
            json!("running"),
            // ClickHouse JSONEachRow encodes UInt64 as a JSON string.
            json!("2345"),
            json!("SELECT count() FROM events"),
        ]];

        let sessions = map_process_rows(&columns, &rows);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(sessions[0].user, "default");
        assert_eq!(sessions[0].host.as_deref(), Some("127.0.0.1:54321"));
        assert_eq!(sessions[0].database.as_deref(), Some("analytics"));
        assert_eq!(sessions[0].command.as_deref(), Some("Query"));
        assert_eq!(sessions[0].state.as_deref(), Some("running"));
        assert_eq!(sessions[0].duration_ms, Some(2345));
        assert_eq!(
            sessions[0].query.as_deref(),
            Some("SELECT count() FROM events")
        );
        assert!(!sessions[0].is_current);
    }

    #[test]
    fn manifest_declares_server_sessions_capability() {
        let manifest: JsonValue =
            serde_json::from_str(include_str!("../.tabularium")).expect("valid .tabularium");
        assert_eq!(manifest["capabilities"]["server_sessions"], json!(true));
    }
}
