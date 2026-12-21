mod sessions;

use clickhouse::{Client, Compression};
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};

// ---------------------------------------------------------------------------
// Main loop
// ---------------------------------------------------------------------------

fn main() {
    let rt = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut clients: HashMap<String, Client> = HashMap::new();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Error reading from stdin: {}", e);
                break;
            }
        };

        if line.trim().is_empty() {
            continue;
        }

        let req: JsonValue = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("Failed to parse request: {}", e);
                continue;
            }
        };

        let id = req["id"].clone();
        let method = match req["method"].as_str() {
            Some(m) => m.to_string(),
            None => {
                send_error(&mut stdout, id, -32600, "Method not specified");
                continue;
            }
        };

        let params = &req["params"];
        let conn_params = &params["params"];

        let client = get_or_create_client(&mut clients, conn_params);
        let db = conn_params
            .get("database")
            .and_then(|d| d.as_str())
            .unwrap_or("default")
            .to_string();

        match method.as_str() {
            "test_connection" => match rt.block_on(test_connection(client)) {
                Ok(v) => send_success(&mut stdout, id, v),
                Err(e) => send_error(&mut stdout, id, -32000, &e),
            },
            "get_databases" => match rt.block_on(get_databases(client)) {
                Ok(v) => send_success(&mut stdout, id, v),
                Err(e) => send_error(&mut stdout, id, -32000, &e),
            },
            "get_schemas" => match rt.block_on(get_databases(client)) {
                Ok(v) => send_success(&mut stdout, id, v),
                Err(e) => send_error(&mut stdout, id, -32000, &e),
            },
            "get_tables" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                match rt.block_on(get_tables(client, &schema)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32001, &e),
                }
            }
            "get_columns" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                match rt.block_on(get_columns(client, &schema, table)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32002, &e),
                }
            }
            "get_foreign_keys" => {
                send_success(&mut stdout, id, json!([]));
            }
            "get_indexes" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                match rt.block_on(get_indexes(client, &schema, table)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32004, &e),
                }
            }
            "get_views" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                match rt.block_on(get_views(client, &schema)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32005, &e),
                }
            }
            "get_view_definition" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let view = params
                    .get("view_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match rt.block_on(get_view_definition(client, &schema, view)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32006, &e),
                }
            }
            "get_view_columns" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let view = params
                    .get("view_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match rt.block_on(get_columns(client, &schema, view)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32007, &e),
                }
            }
            "create_view" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let name = params
                    .get("view_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                let definition = params
                    .get("definition")
                    .and_then(|d| d.as_str())
                    .unwrap_or("");
                let sql = format!(
                    "CREATE VIEW `{}`.`{}` AS {}",
                    escape_identifier(&schema),
                    escape_identifier(name),
                    definition
                );
                match rt.block_on(execute_statement(client, &sql)) {
                    Ok(_) => send_success(&mut stdout, id, json!(null)),
                    Err(e) => send_error(&mut stdout, id, -32000, &e),
                }
            }
            "alter_view" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let name = params
                    .get("view_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                let definition = params
                    .get("definition")
                    .and_then(|d| d.as_str())
                    .unwrap_or("");
                let sql = format!(
                    "CREATE OR REPLACE VIEW `{}`.`{}` AS {}",
                    escape_identifier(&schema),
                    escape_identifier(name),
                    definition
                );
                match rt.block_on(execute_statement(client, &sql)) {
                    Ok(_) => send_success(&mut stdout, id, json!(null)),
                    Err(e) => send_error(&mut stdout, id, -32000, &e),
                }
            }
            "drop_view" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let name = params
                    .get("view_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                let sql = format!(
                    "DROP VIEW `{}`.`{}`",
                    escape_identifier(&schema),
                    escape_identifier(name)
                );
                match rt.block_on(execute_statement(client, &sql)) {
                    Ok(_) => send_success(&mut stdout, id, json!(null)),
                    Err(e) => send_error(&mut stdout, id, -32000, &e),
                }
            }
            "get_routines" | "get_routine_parameters" => {
                send_success(&mut stdout, id, json!([]));
            }
            "get_routine_definition" => {
                send_error(
                    &mut stdout,
                    id,
                    -32601,
                    "ClickHouse does not support stored routines",
                );
            }
            "execute_query" => {
                let query = params.get("query").and_then(|q| q.as_str()).unwrap_or("");
                let limit = params
                    .get("limit")
                    .and_then(|l| l.as_u64())
                    .map(|l| l as u32);
                let page = params
                    .get("page")
                    .and_then(|p| p.as_u64())
                    .map(|p| p as u32)
                    .unwrap_or(1);
                match rt.block_on(execute_query(client, &db, query, limit, page)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32012, &e),
                }
            }
            "insert_record" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let data = params
                    .get("data")
                    .and_then(|d| d.as_object())
                    .cloned()
                    .unwrap_or_default();
                match rt.block_on(insert_record(client, &schema, table, &data)) {
                    Ok(n) => send_success(&mut stdout, id, json!(n)),
                    Err(e) => send_error(&mut stdout, id, -32013, &e),
                }
            }
            "update_record" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let pk_col = params.get("pk_col").and_then(|p| p.as_str()).unwrap_or("");
                let pk_val = params.get("pk_val").cloned().unwrap_or(JsonValue::Null);
                let col_name = params
                    .get("col_name")
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                let new_val = params.get("new_val").cloned().unwrap_or(JsonValue::Null);
                match rt.block_on(update_record(
                    client, &schema, table, pk_col, &pk_val, col_name, &new_val,
                )) {
                    Ok(n) => send_success(&mut stdout, id, json!(n)),
                    Err(e) => send_error(&mut stdout, id, -32014, &e),
                }
            }
            "delete_record" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let pk_col = params.get("pk_col").and_then(|p| p.as_str()).unwrap_or("");
                let pk_val = params.get("pk_val").cloned().unwrap_or(JsonValue::Null);
                match rt.block_on(delete_record(client, &schema, table, pk_col, &pk_val)) {
                    Ok(n) => send_success(&mut stdout, id, json!(n)),
                    Err(e) => send_error(&mut stdout, id, -32015, &e),
                }
            }
            "get_schema_snapshot" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                match rt.block_on(get_schema_snapshot(client, &schema)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32016, &e),
                }
            }
            "get_all_columns_batch" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                match rt.block_on(get_all_columns_batch(client, &schema)) {
                    Ok(v) => send_success(&mut stdout, id, v),
                    Err(e) => send_error(&mut stdout, id, -32017, &e),
                }
            }
            "get_all_foreign_keys_batch" => {
                send_success(&mut stdout, id, json!({}));
            }
            "get_create_table_sql" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table_name = params
                    .get("table_name")
                    .and_then(|t| t.as_str())
                    .unwrap_or("");
                let columns = params
                    .get("columns")
                    .and_then(|c| c.as_array())
                    .cloned()
                    .unwrap_or_default();
                let sql = generate_create_table_sql(&schema, table_name, &columns);
                send_success(&mut stdout, id, json!([sql]));
            }
            "get_add_column_sql" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let column = params.get("column").cloned().unwrap_or(json!({}));
                let col_name = column.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let col_type = column
                    .get("data_type")
                    .and_then(|t| t.as_str())
                    .unwrap_or("String");
                let nullable = column
                    .get("is_nullable")
                    .and_then(|n| n.as_bool())
                    .unwrap_or(true);
                let ch_type = if nullable {
                    format!("Nullable({})", col_type)
                } else {
                    col_type.to_string()
                };
                send_success(
                    &mut stdout,
                    id,
                    json!([format!(
                        "ALTER TABLE `{}`.`{}` ADD COLUMN `{}` {}",
                        schema, table, col_name, ch_type
                    )]),
                );
            }
            "get_alter_column_sql" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let old_name = params
                    .get("old_column")
                    .and_then(|c| c.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                let new_col = params.get("new_column").cloned().unwrap_or(json!({}));
                let new_name = new_col
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or(old_name);
                let new_type = new_col.get("data_type").and_then(|t| t.as_str());

                let mut statements = Vec::new();

                if old_name != new_name && !old_name.is_empty() {
                    statements.push(format!(
                        "ALTER TABLE `{}`.`{}` RENAME COLUMN `{}` TO `{}`",
                        schema, table, old_name, new_name
                    ));
                }
                if let Some(t) = new_type {
                    statements.push(format!(
                        "ALTER TABLE `{}`.`{}` MODIFY COLUMN `{}` {}",
                        schema, table, new_name, t
                    ));
                }
                if statements.is_empty() {
                    statements.push("-- No changes needed".to_string());
                }
                send_success(&mut stdout, id, json!(statements));
            }
            "get_create_index_sql" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let index_name = params
                    .get("index_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("idx");
                let columns: Vec<String> = params
                    .get("columns")
                    .and_then(|c| c.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let cols_expr = columns.join(", ");
                send_success(
                    &mut stdout,
                    id,
                    json!([format!(
                        "ALTER TABLE `{}`.`{}` ADD INDEX `{}` ({}) TYPE minmax GRANULARITY 1",
                        schema, table, index_name, cols_expr
                    )]),
                );
            }
            "get_create_foreign_key_sql" => {
                send_success(
                    &mut stdout,
                    id,
                    json!(["-- ClickHouse does not support foreign key constraints"]),
                );
            }
            "drop_index" => {
                let schema = params
                    .get("schema")
                    .and_then(|s| s.as_str())
                    .unwrap_or(&db)
                    .to_string();
                let table = params.get("table").and_then(|t| t.as_str()).unwrap_or("");
                let index_name = params
                    .get("index_name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("");
                match rt.block_on(drop_index(client, &schema, table, index_name)) {
                    Ok(_) => send_success(&mut stdout, id, json!(null)),
                    Err(e) => send_error(&mut stdout, id, -32024, &e),
                }
            }
            "drop_foreign_key" => {
                send_error(
                    &mut stdout,
                    id,
                    -32601,
                    "ClickHouse does not support foreign key constraints",
                );
            }
            "list_server_sessions" => match rt.block_on(sessions::list_server_sessions(client)) {
                Ok(v) => send_success(&mut stdout, id, v),
                Err(e) => send_error(&mut stdout, id, -32000, &e),
            },
            "cancel_server_session" | "terminate_server_session" => {
                match sessions::extract_session_id_param(params) {
                    Ok(query_id) => {
                        match rt.block_on(sessions::kill_server_session(client, &query_id)) {
                            Ok(v) => send_success(&mut stdout, id, v),
                            Err(e) => send_error(&mut stdout, id, -32000, &e),
                        }
                    }
                    Err(e) => send_error(&mut stdout, id, -32602, &e),
                }
            }
            _ => {
                send_error(
                    &mut stdout,
                    id,
                    -32601,
                    &format!("Method '{}' not implemented", method),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Connection management
// ---------------------------------------------------------------------------

/// Decide whether an `ssl_mode` value should enable HTTPS for the ClickHouse
/// HTTP interface. Empty, `"disable"` and `"disabled"` mean plaintext HTTP;
/// any other value (e.g. `"require"`) enables TLS.
fn ssl_mode_enables_https(ssl_mode: &str) -> bool {
    !matches!(ssl_mode, "" | "disable" | "disabled")
}

fn build_client(params: &JsonValue) -> Client {
    let host = params
        .get("host")
        .and_then(|h| h.as_str())
        .unwrap_or("localhost");
    let port = params.get("port").and_then(|p| p.as_u64()).unwrap_or(8123);
    let database = params
        .get("database")
        .and_then(|d| d.as_str())
        .unwrap_or("default");
    let username = params
        .get("username")
        .and_then(|u| u.as_str())
        .unwrap_or("default");
    let password = params
        .get("password")
        .and_then(|p| p.as_str())
        .unwrap_or("");
    // Tabularis forwards SSL configuration as `ssl_mode` (a string), matching the
    // shared ConnectionParams contract — not a boolean `ssl` field. Any mode other
    // than empty / "disable" / "disabled" enables HTTPS.
    let ssl_mode = params
        .get("ssl_mode")
        .and_then(|m| m.as_str())
        .unwrap_or("");
    let use_ssl = ssl_mode_enables_https(ssl_mode);

    // Custom CA / client certificates (ssl_ca, ssl_cert, ssl_key) are not yet wired
    // into the rustls connector, which currently trusts the webpki root bundle
    // (public CAs only). Warn so the behavior is explicit rather than silently
    // ignored when a user provides certificate paths.
    if use_ssl {
        for key in ["ssl_ca", "ssl_cert", "ssl_key"] {
            let provided = params
                .get(key)
                .and_then(|v| v.as_str())
                .is_some_and(|v| !v.is_empty());
            if provided {
                eprintln!(
                    "[clickhouse-plugin] warning: '{key}' is set but custom TLS certificates are not yet supported; using public root certificates only"
                );
            }
        }
    }

    let protocol = if use_ssl { "https" } else { "http" };
    let url = format!("{}://{}:{}", protocol, host, port);

    // ClickHouse 26.9 frames `compress=1` responses with ZSTD (method byte 0x90),
    // but the crate's LZ4 decoder only accepts 0x82 and fails every read with
    // "incorrect magic number" (ClickHouse/clickhouse-rs#468). Disable native
    // compression until a crate release handles it.
    Client::default()
        .with_url(&url)
        .with_user(username)
        .with_password(password)
        .with_database(database)
        .with_compression(Compression::None)
}

fn get_or_create_client<'a>(
    clients: &'a mut HashMap<String, Client>,
    params: &JsonValue,
) -> &'a Client {
    // Include SSL fields in the cache key so toggling SSL (or changing
    // certificate paths) rebuilds the client instead of reusing a stale one.
    let key = format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}",
        params
            .get("host")
            .and_then(|h| h.as_str())
            .unwrap_or("localhost"),
        params.get("port").and_then(|p| p.as_u64()).unwrap_or(8123),
        params
            .get("database")
            .and_then(|d| d.as_str())
            .unwrap_or("default"),
        params
            .get("username")
            .and_then(|u| u.as_str())
            .unwrap_or("default"),
        params
            .get("password")
            .and_then(|p| p.as_str())
            .unwrap_or(""),
        params
            .get("ssl_mode")
            .and_then(|m| m.as_str())
            .unwrap_or(""),
        params.get("ssl_ca").and_then(|m| m.as_str()).unwrap_or(""),
        params
            .get("ssl_cert")
            .and_then(|m| m.as_str())
            .unwrap_or(""),
        params.get("ssl_key").and_then(|m| m.as_str()).unwrap_or(""),
    );

    if !clients.contains_key(&key) {
        let client = build_client(params);
        clients.insert(key.clone(), client);
    }

    clients.get(&key).unwrap()
}

// ---------------------------------------------------------------------------
// JSON-RPC helpers
// ---------------------------------------------------------------------------

fn send_success(stdout: &mut io::Stdout, id: JsonValue, result: JsonValue) {
    let response = json!({
        "jsonrpc": "2.0",
        "result": result,
        "id": id
    });
    let mut res_str = serde_json::to_string(&response).unwrap();
    res_str.push('\n');
    stdout.write_all(res_str.as_bytes()).unwrap();
    stdout.flush().unwrap();
}

fn send_error(stdout: &mut io::Stdout, id: JsonValue, code: i32, message: &str) {
    let response = json!({
        "jsonrpc": "2.0",
        "error": {
            "code": code,
            "message": message
        },
        "id": id
    });
    let mut res_str = serde_json::to_string(&response).unwrap();
    res_str.push('\n');
    stdout.write_all(res_str.as_bytes()).unwrap();
    stdout.flush().unwrap();
}

// ---------------------------------------------------------------------------
// Query helpers
// ---------------------------------------------------------------------------

/// Execute a query using JSONEachRow format and parse the rows.
/// Returns (column_names, rows_as_json_arrays).
async fn query_json_rows(
    client: &Client,
    sql: &str,
) -> Result<(Vec<String>, Vec<Vec<JsonValue>>), String> {
    let mut cursor = client
        .query(sql)
        .fetch_bytes("JSONEachRow")
        .map_err(|e| e.to_string())?;

    let mut all_bytes = Vec::new();
    while let Some(chunk) = cursor.next().await.map_err(|e| e.to_string())? {
        all_bytes.extend_from_slice(&chunk);
    }

    let content = String::from_utf8_lossy(&all_bytes);
    let mut json_rows: Vec<serde_json::Map<String, JsonValue>> = Vec::new();

    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let obj: serde_json::Map<String, JsonValue> =
            serde_json::from_str(line).map_err(|e| format!("Failed to parse row: {}", e))?;
        json_rows.push(obj);
    }

    let column_names: Vec<String> = if let Some(first) = json_rows.first() {
        first.keys().cloned().collect()
    } else {
        vec![]
    };

    let rows: Vec<Vec<JsonValue>> = json_rows
        .iter()
        .map(|row| {
            column_names
                .iter()
                .map(|col| row.get(col).cloned().unwrap_or(JsonValue::Null))
                .collect()
        })
        .collect();

    Ok((column_names, rows))
}

/// Execute a non-SELECT statement.
async fn execute_statement(client: &Client, sql: &str) -> Result<(), String> {
    client.query(sql).execute().await.map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Schema discovery
// ---------------------------------------------------------------------------

async fn test_connection(client: &Client) -> Result<JsonValue, String> {
    let (_, rows) = query_json_rows(client, "SELECT 1 AS ok").await?;
    let _ = rows;
    Ok(json!({ "success": true }))
}

async fn get_databases(client: &Client) -> Result<JsonValue, String> {
    let (_, rows) =
        query_json_rows(client, "SELECT name FROM system.databases ORDER BY name").await?;

    let names: Vec<JsonValue> = rows.iter().filter_map(|row| row.first()).cloned().collect();

    Ok(json!(names))
}

async fn get_tables(client: &Client, database: &str) -> Result<JsonValue, String> {
    let sql = format!(
        "SELECT name, comment \
         FROM system.tables \
         WHERE database = '{}' AND is_temporary = 0 AND engine NOT LIKE '%View%' \
         ORDER BY name",
        escape_string(database)
    );
    let (_, rows) = query_json_rows(client, &sql).await?;

    let result: Vec<JsonValue> = rows
        .iter()
        .map(|row| {
            let name = row
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let comment = row
                .get(1)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            json!({ "name": name, "schema": database, "comment": comment })
        })
        .collect();

    Ok(json!(result))
}

async fn get_columns(client: &Client, database: &str, table: &str) -> Result<JsonValue, String> {
    let sql = format!(
        "SELECT name, type, default_kind, default_expression, comment, is_in_primary_key \
         FROM system.columns \
         WHERE database = '{}' AND table = '{}' \
         ORDER BY position",
        escape_string(database),
        escape_string(table)
    );
    let (_, rows) = query_json_rows(client, &sql).await?;

    let result: Vec<JsonValue> = rows
        .iter()
        .map(|row| {
            let name = row.first().and_then(|v| v.as_str()).unwrap_or("").to_string();
            let data_type = row.get(1).and_then(|v| v.as_str()).unwrap_or("String").to_string();
            let is_nullable = data_type.starts_with("Nullable");
            let default_kind = row.get(2).and_then(|v| v.as_str()).unwrap_or("");
            let default_expr = row.get(3).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
            let is_pk = row.get(5).map(|v| v == &json!(1) || v.as_str() == Some("1")).unwrap_or(false);

            json!({
                "name": name,
                "data_type": data_type,
                "is_pk": is_pk,
                "is_nullable": is_nullable,
                "is_auto_increment": false,
                "default_value": if default_kind.is_empty() { JsonValue::Null } else { default_expr.map(JsonValue::String).unwrap_or(JsonValue::Null) },
                "comment": row.get(4).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
            })
        })
        .collect();

    Ok(json!(result))
}

async fn get_indexes(client: &Client, database: &str, table: &str) -> Result<JsonValue, String> {
    // Data skipping indexes
    let sql = format!(
        "SELECT name, expr, type \
         FROM system.data_skipping_indices \
         WHERE database = '{}' AND table = '{}' \
         ORDER BY name",
        escape_string(database),
        escape_string(table)
    );
    let (_, rows) = query_json_rows(client, &sql).await?;

    let mut indexes: Vec<JsonValue> = rows
        .iter()
        .map(|row| {
            let name = row
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let expr = row
                .get(1)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let idx_type = row
                .get(2)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            json!({
                "name": name,
                "column_name": expr,
                "is_unique": false,
                "is_primary": false,
                "seq_in_index": 1,
                "index_type": idx_type,
            })
        })
        .collect();

    // Add primary key as a synthetic index entry
    let pk_sql = format!(
        "SELECT name FROM system.columns \
         WHERE database = '{}' AND table = '{}' AND is_in_primary_key = 1 \
         ORDER BY position",
        escape_string(database),
        escape_string(table)
    );
    if let Ok((_, pk_rows)) = query_json_rows(client, &pk_sql).await {
        if !pk_rows.is_empty() {
            for (i, row) in pk_rows.iter().enumerate() {
                let col = row
                    .first()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                indexes.insert(
                    i,
                    json!({
                        "name": "PRIMARY",
                        "column_name": col,
                        "is_unique": true,
                        "is_primary": true,
                        "seq_in_index": (i + 1) as i32,
                        "index_type": "primary",
                    }),
                );
            }
        }
    }

    Ok(json!(indexes))
}

async fn get_views(client: &Client, database: &str) -> Result<JsonValue, String> {
    let sql = format!(
        "SELECT name, engine, comment \
         FROM system.tables \
         WHERE database = '{}' AND engine LIKE '%View%' \
         ORDER BY name",
        escape_string(database)
    );
    let (_, rows) = query_json_rows(client, &sql).await?;

    let result: Vec<JsonValue> = rows
        .iter()
        .map(|row| {
            let name = row
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let engine = row
                .get(1)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let comment = row
                .get(2)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            json!({
                "name": name,
                "schema": database,
                "is_materialized": engine.contains("Materialized"),
                "comment": comment,
            })
        })
        .collect();

    Ok(json!(result))
}

async fn get_view_definition(
    client: &Client,
    database: &str,
    view: &str,
) -> Result<JsonValue, String> {
    let sql = format!(
        "SELECT as_select FROM system.tables WHERE database = '{}' AND name = '{}'",
        escape_string(database),
        escape_string(view)
    );
    let (_, rows) = query_json_rows(client, &sql).await?;

    let definition = rows
        .first()
        .and_then(|row| row.first())
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    Ok(json!(definition))
}

// ---------------------------------------------------------------------------
// Query execution
// ---------------------------------------------------------------------------

fn skip_leading_comments(query: &str) -> &str {
    let mut rest = query.trim_start();
    loop {
        let after_comment = if let Some(after) = rest.strip_prefix("--") {
            after.split_once('\n').map_or("", |(_, tail)| tail)
        } else if let Some(after) = rest.strip_prefix("/*") {
            after.split_once("*/").map_or("", |(_, tail)| tail)
        } else {
            break;
        };
        rest = after_comment.trim_start();
    }
    rest
}

fn query_keyword(query: &str) -> String {
    skip_leading_comments(query)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
}

fn is_wrappable_query(query: &str) -> bool {
    matches!(query_keyword(query).as_str(), "SELECT" | "WITH")
}

fn returns_rows(query: &str) -> bool {
    matches!(
        query_keyword(query).as_str(),
        "SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "EXISTS"
    )
}

fn split_format_clause(query: &str) -> Option<(&str, &str)> {
    let body = skip_leading_comments(query);
    // ASCII-only uppercasing keeps byte offsets valid for slicing `body`.
    let pos = body.to_ascii_uppercase().rfind(" FORMAT ")?;
    Some((&body[..pos], body[pos + 8..].trim()))
}

fn paged_query(query: &str, limit: Option<u32>, page: u32) -> (String, Option<u32>) {
    if !is_wrappable_query(query) {
        return (query.to_string(), None);
    }
    match limit {
        Some(size) => {
            let fetch_limit = size.saturating_add(1);
            let offset = page.saturating_sub(1).saturating_mul(size);
            (
                // The newlines stop a trailing `--` comment in the query from hiding the `)`.
                format!(
                    "SELECT * FROM (\n{}\n) LIMIT {} OFFSET {}",
                    query.trim_end_matches(';'),
                    fetch_limit,
                    offset
                ),
                Some(fetch_limit),
            )
        }
        None => (query.to_string(), None),
    }
}

async fn execute_query(
    client: &Client,
    _database: &str,
    query: &str,
    limit: Option<u32>,
    page: u32,
) -> Result<JsonValue, String> {
    let q = query.trim();

    if !returns_rows(q) {
        // DDL / DML — execute and return an empty result set
        execute_statement(client, q).await?;
        return Ok(json!({
            "columns": [],
            "rows": [],
            "affected_rows": 0,
            "truncated": false,
            "has_more": false,
            "pagination": null,
        }));
    }

    if let Some((query_body, fmt)) = split_format_clause(q) {
        // User supplied their own FORMAT — strip it from the query and pass it
        // to fetch_bytes to avoid the double-FORMAT conflict.
        let mut cursor = client
            .query(query_body)
            .fetch_bytes(fmt)
            .map_err(|e| e.to_string())?;
        let mut all_bytes = Vec::new();
        while let Some(chunk) = cursor.next().await.map_err(|e| e.to_string())? {
            all_bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&all_bytes).to_string();
        return Ok(json!({
            "columns": ["result"],
            "rows": [[text]],
            "affected_rows": 0,
            "truncated": false,
            "has_more": false,
            "pagination": null,
        }));
    }

    // Only SELECT and WITH are valid subquery sources. SHOW, DESCRIBE and
    // other result-producing statements must be sent to ClickHouse directly.
    let page = if page == 0 { 1 } else { page };
    let (paged_sql, fetch_limit) = paged_query(q, limit, page);

    let mut cursor = client
        .query(&paged_sql)
        .fetch_bytes("JSONEachRow")
        .map_err(|e| e.to_string())?;

    let mut all_bytes = Vec::new();
    while let Some(chunk) = cursor.next().await.map_err(|e| e.to_string())? {
        all_bytes.extend_from_slice(&chunk);
    }

    let content = String::from_utf8_lossy(&all_bytes);
    let mut json_rows: Vec<serde_json::Map<String, JsonValue>> = Vec::new();

    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<serde_json::Map<String, JsonValue>>(line) {
            Ok(obj) => json_rows.push(obj),
            Err(e) => return Err(format!("Failed to parse result row: {}", e)),
        }
    }

    let has_more = fetch_limit
        .map(|l| json_rows.len() > l as usize - 1)
        .unwrap_or(false);
    if has_more {
        json_rows.truncate(limit.unwrap() as usize);
    }

    let columns: Vec<String> = if let Some(first) = json_rows.first() {
        first.keys().cloned().collect()
    } else {
        vec![]
    };

    let rows: Vec<JsonValue> = json_rows
        .iter()
        .map(|row| {
            let vals: Vec<JsonValue> = columns
                .iter()
                .map(|col| row.get(col).cloned().unwrap_or(JsonValue::Null))
                .collect();
            JsonValue::Array(vals)
        })
        .collect();

    Ok(json!({
        "columns": columns,
        "rows": rows,
        "affected_rows": 0,
        "truncated": has_more,
        "has_more": has_more,
        "pagination": if fetch_limit.is_some() {
            json!({
                "page": page,
                "page_size": limit.unwrap(),
                "total_rows": null,
                "has_more": has_more,
            })
        } else {
            JsonValue::Null
        },
    }))
}

// ---------------------------------------------------------------------------
// CRUD operations
// ---------------------------------------------------------------------------

async fn insert_record(
    client: &Client,
    database: &str,
    table: &str,
    data: &serde_json::Map<String, JsonValue>,
) -> Result<u64, String> {
    if data.is_empty() {
        return Err("No data provided for insert".to_string());
    }

    let columns: Vec<String> = data.keys().map(|k| format!("`{}`", k)).collect();
    let values: Vec<String> = data.values().map(format_value_for_sql).collect();

    let sql = format!(
        "INSERT INTO `{}`.`{}` ({}) VALUES ({})",
        escape_identifier(database),
        escape_identifier(table),
        columns.join(", "),
        values.join(", ")
    );

    execute_statement(client, &sql).await?;
    Ok(1)
}

async fn update_record(
    client: &Client,
    database: &str,
    table: &str,
    pk_col: &str,
    pk_val: &JsonValue,
    col_name: &str,
    new_val: &JsonValue,
) -> Result<u64, String> {
    let sql = format!(
        "ALTER TABLE `{}`.`{}` UPDATE `{}` = {} WHERE `{}` = {}",
        escape_identifier(database),
        escape_identifier(table),
        escape_identifier(col_name),
        format_value_for_sql(new_val),
        escape_identifier(pk_col),
        format_value_for_sql(pk_val),
    );

    execute_statement(client, &sql).await?;
    Ok(1)
}

async fn delete_record(
    client: &Client,
    database: &str,
    table: &str,
    pk_col: &str,
    pk_val: &JsonValue,
) -> Result<u64, String> {
    let sql = format!(
        "DELETE FROM `{}`.`{}` WHERE `{}` = {}",
        escape_identifier(database),
        escape_identifier(table),
        escape_identifier(pk_col),
        format_value_for_sql(pk_val),
    );

    execute_statement(client, &sql).await?;
    Ok(1)
}

async fn drop_index(
    client: &Client,
    database: &str,
    table: &str,
    index_name: &str,
) -> Result<(), String> {
    let sql = format!(
        "ALTER TABLE `{}`.`{}` DROP INDEX `{}`",
        escape_identifier(database),
        escape_identifier(table),
        escape_identifier(index_name),
    );
    execute_statement(client, &sql).await
}

// ---------------------------------------------------------------------------
// Batch / snapshot
// ---------------------------------------------------------------------------

async fn get_schema_snapshot(client: &Client, database: &str) -> Result<JsonValue, String> {
    let tables_val = get_tables(client, database).await?;
    let tables = tables_val.as_array().cloned().unwrap_or_default();

    let mut snapshots = Vec::new();
    for table in &tables {
        let name = table["name"].as_str().unwrap_or("").to_string();
        let columns = get_columns(client, database, &name)
            .await
            .unwrap_or(json!([]));
        snapshots.push(json!({
            "name": name,
            "columns": columns,
            "foreign_keys": [],
        }));
    }

    Ok(json!(snapshots))
}

async fn get_all_columns_batch(client: &Client, database: &str) -> Result<JsonValue, String> {
    let sql = format!(
        "SELECT table, name, type, default_kind, default_expression, comment, is_in_primary_key \
         FROM system.columns \
         WHERE database = '{}' \
         ORDER BY table, position",
        escape_string(database)
    );
    let (_, rows) = query_json_rows(client, &sql).await?;

    let mut result: serde_json::Map<String, JsonValue> = serde_json::Map::new();

    for row in &rows {
        let table = row
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let name = row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let data_type = row
            .get(2)
            .and_then(|v| v.as_str())
            .unwrap_or("String")
            .to_string();
        let is_nullable = data_type.starts_with("Nullable");
        let default_kind = row.get(3).and_then(|v| v.as_str()).unwrap_or("");
        let default_expr = row
            .get(4)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let is_pk = row
            .get(6)
            .map(|v| v == &json!(1) || v.as_str() == Some("1"))
            .unwrap_or(false);

        let col = json!({
            "name": name,
            "data_type": data_type,
            "is_pk": is_pk,
            "is_nullable": is_nullable,
            "is_auto_increment": false,
            "default_value": if default_kind.is_empty() { JsonValue::Null } else { default_expr.map(JsonValue::String).unwrap_or(JsonValue::Null) },
            "comment": row.get(5).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
        });

        result
            .entry(table)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(col);
    }

    Ok(JsonValue::Object(result))
}

fn generate_create_table_sql(schema: &str, table_name: &str, columns: &[JsonValue]) -> String {
    let pk_cols: Vec<String> = columns
        .iter()
        .filter(|c| c.get("is_pk").and_then(|v| v.as_bool()).unwrap_or(false))
        .filter_map(|c| {
            c.get("name")
                .and_then(|v| v.as_str())
                .map(|s| format!("`{}`", escape_identifier(s)))
        })
        .collect();

    let col_defs: Vec<String> = columns
        .iter()
        .map(|c| {
            let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("col");
            let data_type = c
                .get("data_type")
                .and_then(|v| v.as_str())
                .unwrap_or("String");
            let nullable = c
                .get("is_nullable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ch_type = if nullable {
                format!("Nullable({})", data_type)
            } else {
                data_type.to_string()
            };
            let default_part = c
                .get("default_value")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| format!(" DEFAULT {}", s))
                .unwrap_or_default();
            format!(
                "    `{}` {}{}",
                escape_identifier(name),
                ch_type,
                default_part
            )
        })
        .collect();

    let order_by = if pk_cols.is_empty() {
        "tuple()".to_string()
    } else {
        pk_cols.join(", ")
    };

    format!(
        "CREATE TABLE `{}`.`{}` (\n{}\n) ENGINE = MergeTree()\nORDER BY ({});",
        escape_identifier(schema),
        escape_identifier(table_name),
        col_defs.join(",\n"),
        order_by,
    )
}

// ---------------------------------------------------------------------------
// Value helpers
// ---------------------------------------------------------------------------

fn escape_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

fn escape_identifier(s: &str) -> String {
    s.replace('`', "``")
}

fn format_value_for_sql(val: &JsonValue) -> String {
    match val {
        JsonValue::Null => "NULL".to_string(),
        JsonValue::Bool(b) => {
            if *b {
                "1".to_string()
            } else {
                "0".to_string()
            }
        }
        JsonValue::Number(n) => n.to_string(),
        JsonValue::String(s) => format!("'{}'", escape_string(s)),
        JsonValue::Array(arr) => {
            let items: Vec<String> = arr.iter().map(format_value_for_sql).collect();
            format!("[{}]", items.join(", "))
        }
        JsonValue::Object(_) => format!("'{}'", escape_string(&val.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_select_and_with_are_wrapped_for_pagination() {
        assert_eq!(
            paged_query("SELECT n FROM t;", Some(25), 2),
            (
                "SELECT * FROM (\nSELECT n FROM t\n) LIMIT 26 OFFSET 25".to_string(),
                Some(26)
            )
        );
        assert_eq!(
            paged_query("WITH x AS (SELECT 1) SELECT * FROM x", Some(10), 1),
            (
                "SELECT * FROM (\nWITH x AS (SELECT 1) SELECT * FROM x\n) LIMIT 11 OFFSET 0"
                    .to_string(),
                Some(11)
            )
        );
        assert_eq!(
            paged_query("SELECT 1 -- note", Some(10), 1),
            (
                "SELECT * FROM (\nSELECT 1 -- note\n) LIMIT 11 OFFSET 0".to_string(),
                Some(11)
            )
        );
        for sql in [
            "SHOW DATABASES",
            "DESCRIBE TABLE t",
            "EXPLAIN SELECT 1",
            "EXISTS TABLE t",
        ] {
            assert!(returns_rows(sql));
            assert_eq!(paged_query(sql, Some(500), 1), (sql.to_string(), None));
        }
        for sql in ["CREATE TABLE t (n UInt8)", "SYSTEM FLUSH LOGS"] {
            assert!(!returns_rows(sql));
        }
        assert!(!returns_rows("SELECTED"));
    }

    #[test]
    fn leading_comments_are_skipped_when_detecting_the_statement() {
        for sql in [
            "-- note\nSELECT 1",
            "/* note */ SELECT 1",
            "  -- one\n/* two\n   lines */\n-- three\nWITH x AS (SELECT 1) SELECT * FROM x",
        ] {
            assert!(returns_rows(sql), "{sql:?} should return rows");
        }
        for sql in [
            "-- only a note",
            "/* only a note */",
            "-- note\nCREATE TABLE t (n UInt8)",
        ] {
            assert!(!returns_rows(sql), "{sql:?} should not return rows");
        }
    }

    #[test]
    fn format_clause_is_found_after_leading_comments() {
        assert_eq!(
            split_format_clause("SELECT 1 FORMAT CSV"),
            Some(("SELECT 1", "CSV"))
        );
        assert_eq!(
            split_format_clause("-- note\nSELECT 1 FORMAT CSV"),
            Some(("SELECT 1", "CSV"))
        );
        for sql in [
            "-- Note: use format XYZ\nSELECT number FROM numbers(6) ORDER BY number",
            "/* format JSON */ SELECT 1",
        ] {
            assert_eq!(
                split_format_clause(sql),
                None,
                "{sql:?} has no FORMAT clause"
            );
        }
    }

    #[test]
    fn ssl_mode_disabled_values_use_http() {
        for mode in ["", "disable", "disabled"] {
            assert!(
                !ssl_mode_enables_https(mode),
                "mode {mode:?} should not enable HTTPS"
            );
        }
    }

    #[test]
    fn ssl_mode_enabled_values_use_https() {
        for mode in ["require", "required", "prefer", "verify-full", "verify_ca"] {
            assert!(
                ssl_mode_enables_https(mode),
                "mode {mode:?} should enable HTTPS"
            );
        }
    }
}
