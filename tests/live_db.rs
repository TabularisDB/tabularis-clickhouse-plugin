//! Tests that run the built plugin against a real ClickHouse server, over
//! stdin/stdout like Tabularis does.
//!
//! They are ignored by default because they need a server. With one on
//! `127.0.0.1:8123` (user `default`, password `password`):
//!
//! ```bash
//! cargo test --test live_db -- --ignored --test-threads=1
//! ```
//!
//! Set `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER` and
//! `CLICKHOUSE_PASSWORD` for a different server. Each test drops and
//! recreates its own `tabularis_live_*` database.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn conn_params() -> Value {
    json!({
        "host": env_or("CLICKHOUSE_HOST", "127.0.0.1"),
        "port": env_or("CLICKHOUSE_PORT", "8123").parse::<u16>().expect("CLICKHOUSE_PORT must be a valid port"),
        "username": env_or("CLICKHOUSE_USER", "default"),
        "password": env_or("CLICKHOUSE_PASSWORD", "password"),
        "database": "default",
        "ssl_mode": "disable",
    })
}

/// A running plugin process.
struct Plugin {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Plugin {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tabularis-clickhouse-plugin"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("failed to spawn plugin binary");
        let stdin = child.stdin.take().expect("no stdin");
        let stdout = BufReader::new(child.stdout.take().expect("no stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        }
    }

    /// Send one JSON-RPC request and return the whole response.
    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({ "jsonrpc": "2.0", "method": method, "params": params, "id": id });
        writeln!(self.stdin, "{request}").expect("write to plugin stdin");

        let mut line = String::new();
        self.stdout
            .read_line(&mut line)
            .expect("read from plugin stdout");
        let response: Value = serde_json::from_str(&line).expect("parse JSON-RPC response");
        assert_eq!(response["id"], json!(id), "response is for another request");
        response
    }

    /// Call and return the `result`, failing the test on an `error`.
    fn call_ok(&mut self, method: &str, params: Value) -> Value {
        let response = self.call(method, params);
        assert!(response.get("error").is_none(), "{method}: {response}");
        response["result"].clone()
    }

    fn query(&mut self, sql: &str) -> Value {
        self.call_ok(
            "execute_query",
            json!({ "params": conn_params(), "query": sql }),
        )
    }

    fn recreate_database(&mut self, name: &str) {
        self.query(&format!("DROP DATABASE IF EXISTS {name}"));
        self.query(&format!("CREATE DATABASE {name}"));
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "needs a ClickHouse server"]
fn connects_and_rejects_a_wrong_password() {
    let mut plugin = Plugin::spawn();
    let result = plugin.call_ok("test_connection", json!({ "params": conn_params() }));
    assert_eq!(result, json!({ "success": true }));

    let mut params = conn_params();
    params["password"] = json!("wrong");
    let response = plugin.call("test_connection", json!({ "params": params }));
    assert_eq!(response["error"]["code"], json!(-32000), "{response}");
}

#[test]
#[ignore = "needs a ClickHouse server"]
fn lists_databases_and_tables_without_views() {
    let db = "tabularis_live_tables";
    let mut plugin = Plugin::spawn();
    plugin.recreate_database(db);
    plugin.query(&format!(
        "CREATE TABLE {db}.events (id UInt64) ENGINE = MergeTree ORDER BY id COMMENT 'raw events'"
    ));
    plugin.query(&format!(
        "CREATE VIEW {db}.recent AS SELECT id FROM {db}.events"
    ));

    let databases = plugin.call_ok("get_databases", json!({ "params": conn_params() }));
    assert!(
        databases.as_array().unwrap().contains(&json!(db)),
        "{databases}"
    );

    let tables = plugin.call_ok(
        "get_tables",
        json!({ "params": conn_params(), "schema": db }),
    );
    assert_eq!(
        tables,
        json!([{ "name": "events", "schema": db, "comment": "raw events" }])
    );
}

#[test]
#[ignore = "needs a ClickHouse server"]
fn describes_columns() {
    let db = "tabularis_live_columns";
    let mut plugin = Plugin::spawn();
    plugin.recreate_database(db);
    plugin.query(&format!(
        "CREATE TABLE {db}.events (
            id UInt64,
            note Nullable(String) COMMENT 'free text',
            status LowCardinality(String) DEFAULT 'new'
        ) ENGINE = MergeTree ORDER BY id"
    ));

    let columns = plugin.call_ok(
        "get_columns",
        json!({ "params": conn_params(), "schema": db, "table": "events" }),
    );
    assert_eq!(
        columns,
        json!([
            {
                "name": "id", "data_type": "UInt64", "is_pk": true, "is_nullable": false,
                "is_auto_increment": false, "default_value": null, "comment": null,
            },
            {
                "name": "note", "data_type": "Nullable(String)", "is_pk": false, "is_nullable": true,
                "is_auto_increment": false, "default_value": null, "comment": "free text",
            },
            {
                "name": "status", "data_type": "LowCardinality(String)", "is_pk": false, "is_nullable": false,
                "is_auto_increment": false, "default_value": "'new'", "comment": null,
            },
        ])
    );
}

#[test]
#[ignore = "needs a ClickHouse server"]
fn returns_common_types() {
    let mut plugin = Plugin::spawn();
    let result = plugin.query(
        "SELECT
            toInt64(-9223372036854775808) AS int64,
            toFloat64(1.5) AS float64,
            toDecimal64('12.34', 2) AS decimal,
            'it''s 日本語' AS string,
            CAST(NULL AS Nullable(String)) AS missing,
            true AS bool,
            toDate('2026-01-31') AS date,
            toDateTime64('2026-01-31 12:30:00.123', 3, 'UTC') AS datetime64,
            toUUID('61f0c404-5cb3-11e7-907b-a6006ad3dba0') AS uuid,
            CAST('b' AS Enum8('a' = 1, 'b' = 2)) AS enum8,
            ['x', 'y'] AS array,
            map('k', 1) AS map",
    );
    assert_eq!(
        result["columns"],
        json!([
            "int64",
            "float64",
            "decimal",
            "string",
            "missing",
            "bool",
            "date",
            "datetime64",
            "uuid",
            "enum8",
            "array",
            "map"
        ])
    );
    assert_eq!(
        result["rows"],
        json!([[
            i64::MIN,
            1.5,
            12.34,
            "it's 日本語",
            null,
            true,
            "2026-01-31",
            "2026-01-31 12:30:00.123",
            "61f0c404-5cb3-11e7-907b-a6006ad3dba0",
            "b",
            ["x", "y"],
            { "k": 1 }
        ]])
    );
}

#[test]
#[ignore = "needs a ClickHouse server"]
fn pages_through_a_query() {
    let mut plugin = Plugin::spawn();
    // Four rows in pages of two: the last page is full and still has nothing after it.
    for (page, rows, has_more) in [(1, json!([[3], [2]]), true), (2, json!([[1], [0]]), false)] {
        let result = plugin.call_ok(
            "execute_query",
            json!({
                "params": conn_params(),
                "query": "SELECT number FROM numbers(4) ORDER BY number DESC;",
                "limit": 2,
                "page": page,
            }),
        );
        assert_eq!(result["rows"], rows, "page {page}");
        assert_eq!(
            result["pagination"],
            json!({ "page": page, "page_size": 2, "total_rows": null, "has_more": has_more })
        );
    }
}

#[test]
#[ignore = "needs a ClickHouse server"]
fn reports_a_query_error_and_keeps_running() {
    let mut plugin = Plugin::spawn();
    let response = plugin.call(
        "execute_query",
        json!({ "params": conn_params(), "query": "SELECT * FROM no_such_table", "limit": 10, "page": 1 }),
    );
    assert_eq!(response["error"]["code"], json!(-32012), "{response}");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(message.contains("UNKNOWN_TABLE"), "{message}");

    assert_eq!(plugin.query("SELECT 1 AS one")["rows"], json!([[1]]));
}
