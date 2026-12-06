//! Database access for the `database` workflow node.
//!
//! Phase 1 supports SQLite (bundled, no external client needed). Safety rules are
//! enforced by the database engine itself, not by inspecting the SQL text:
//! read-only connections, an authorizer that denies ATTACH/PRAGMA/extensions,
//! bound parameters, a single statement, and row/byte/time limits.

use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::Duration;

mod mssql;
mod mysql;
mod oracle;
mod policy;
mod postgres;

pub use policy::Engine;

pub const MAX_ROWS_HARD: usize = 10_000;
pub const MAX_QUERY_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct DbRequest {
    pub engine: Engine,
    /// Connection URL for PostgreSQL / MySQL / Oracle / SQL Server (already `${ENV}`-expanded). Never logged.
    pub url: String,
    /// SQLite only: absolute path already resolved inside the workspace by the caller.
    pub path: PathBuf,
    pub write: bool,
    pub create_if_missing: bool,
    /// Run once, only when the database file is created by this call.
    pub schema_sql: String,
    pub query: String,
    pub params: Vec<Value>,
    pub max_rows: usize,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct DbResult {
    pub columns: Vec<String>,
    pub rows: Vec<Value>,
    pub truncated: bool,
    pub affected_rows: Option<usize>,
}

impl DbResult {
    pub fn to_json(&self) -> String {
        json!({
            "columns": self.columns,
            "rows": self.rows,
            "rowCount": self.rows.len(),
            "truncated": self.truncated,
            "affectedRows": self.affected_rows,
        })
        .to_string()
    }
}

/// SQL must stay static: values go through `params`, never through `{{templates}}`.
pub fn query_has_template(query: &str) -> bool {
    query.contains("{{")
}

pub async fn execute(req: DbRequest) -> Result<DbResult, String> {
    if req.query.trim().is_empty() {
        return Err("The SQL query is empty.".into());
    }
    if req.query.len() > MAX_QUERY_BYTES {
        return Err("The SQL query exceeds the 64 KiB limit.".into());
    }
    if query_has_template(&req.query) {
        return Err(
            "The query does not accept {{variables}}: use parameters and paramsTemplate.".into(),
        );
    }
    match req.engine {
        Engine::Sqlite => tokio::task::spawn_blocking(move || sqlite::run(&req))
            .await
            .map_err(|e| format!("Database worker failed: {e}"))?,
        Engine::Oracle => {
            let url = policy::validate_connection(req.engine, &req.url)?;
            let overall = req.timeout + Duration::from_secs(15);
            let job = tokio::task::spawn_blocking(move || oracle::run(&req, &url));
            tokio::time::timeout(overall, job)
                .await
                .map_err(|_| "The database did not respond in time.".to_string())?
                .map_err(|e| format!("Database worker failed: {e}"))?
        }
        Engine::Mssql => {
            let url = policy::validate_connection(req.engine, &req.url)?;
            let overall = req.timeout + Duration::from_secs(30);
            tokio::time::timeout(overall, mssql::run(&req, &url))
                .await
                .map_err(|_| "La base de datos no respondió a tiempo.".to_string())?
        }
        Engine::Postgres | Engine::Mysql => {
            let url = policy::validate_connection(req.engine, &req.url)?;
            // The drivers also set server-side limits; this is the last-resort bound.
            let overall = req.timeout + Duration::from_secs(15);
            let fut = async {
                if req.engine == Engine::Postgres {
                    postgres::run(&req, &url).await
                } else {
                    mysql::run(&req, &url).await
                }
            };
            tokio::time::timeout(overall, fut)
                .await
                .map_err(|_| "The database did not respond in time.".to_string())?
        }
    }
}

mod sqlite {
    use super::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use rusqlite::types::{Value as SqlValue, ValueRef};
    use rusqlite::{Connection, OpenFlags};
    use std::time::Instant;

    fn to_sql_value(v: &Value) -> SqlValue {
        match v {
            Value::Null => SqlValue::Null,
            Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
            Value::Number(n) => n
                .as_i64()
                .map(SqlValue::Integer)
                .or_else(|| n.as_f64().map(SqlValue::Real))
                .unwrap_or(SqlValue::Null),
            Value::String(s) => SqlValue::Text(s.clone()),
            other => SqlValue::Text(other.to_string()),
        }
    }

    fn from_ref(v: ValueRef<'_>) -> Value {
        match v {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(i) => json!(i),
            ValueRef::Real(f) => serde_json::Number::from_f64(f)
                .map(Value::Number)
                .unwrap_or_else(|| Value::String(f.to_string())),
            ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Value::String(format!("<blob {} bytes>", b.len())),
        }
    }

    fn authorize(write: bool) -> impl FnMut(AuthContext<'_>) -> Authorization + Send + 'static {
        move |ctx| match ctx.action {
            // Never allowed, in any mode.
            AuthAction::Attach { .. } | AuthAction::Detach { .. } | AuthAction::Pragma { .. } => {
                Authorization::Deny
            }
            AuthAction::Function { function_name }
                if matches!(
                    function_name.to_ascii_lowercase().as_str(),
                    "load_extension" | "readfile" | "writefile" | "edit" | "fts3_tokenizer"
                ) =>
            {
                Authorization::Deny
            }
            AuthAction::Select
            | AuthAction::Read { .. }
            | AuthAction::Function { .. }
            | AuthAction::Recursive
            | AuthAction::Transaction { .. } => Authorization::Allow,
            _ if write => Authorization::Allow,
            // Read mode: everything else (including TEMP tables) is refused.
            _ => Authorization::Deny,
        }
    }

    fn unique_columns(names: Vec<String>) -> Vec<String> {
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        names
            .into_iter()
            .map(|n| {
                let count = seen.entry(n.clone()).or_insert(0);
                *count += 1;
                if *count == 1 {
                    n
                } else {
                    format!("{n}_{count}")
                }
            })
            .collect()
    }

    pub fn run(req: &DbRequest) -> Result<DbResult, String> {
        if req.query.trim().is_empty() {
            return Err("The SQL query is empty.".into());
        }
        if req.query.len() > MAX_QUERY_BYTES {
            return Err("The SQL query exceeds the 64 KiB limit.".into());
        }
        if query_has_template(&req.query) {
            return Err(
                "The query does not accept {{variables}}: use parameters (?) and paramsTemplate."
                    .into(),
            );
        }
        let max_rows = req.max_rows.clamp(1, MAX_ROWS_HARD);
        let existed = req.path.is_file();
        if !existed && !(req.write && req.create_if_missing) {
            return Err(
                "La base de datos SQLite no existe. Activa «crear si no existe» con modo escritura."
                    .into(),
            );
        }
        if !existed {
            if let Some(parent) = req.path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("No se pudo crear la carpeta: {e}"))?;
            }
        }

        let flags = if req.write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
        };
        // A plain path, never a URI built from user text.
        let mut conn = Connection::open_with_flags(&req.path, flags)
            .map_err(|e| format!("No se pudo abrir la base de datos: {e}"))?;
        conn.busy_timeout(Duration::from_secs(5)).ok();

        // If the safety policy cannot be installed, refuse to run rather than run unprotected.
        // It also covers the initial schema, so `schemaSql` cannot ATTACH other files or run forever.
        conn.authorizer(Some(authorize(req.write)))
            .map_err(|e| format!("Could not enable the SQL security policy: {e}"))?;
        let deadline = Instant::now() + req.timeout;
        conn.progress_handler(1000, Some(move || Instant::now() >= deadline))
            .map_err(|e| format!("Could not enable the SQL time limit: {e}"))?;

        if req.write && !existed && !req.schema_sql.trim().is_empty() {
            conn.execute_batch(&req.schema_sql)
                .map_err(|e| format!("Error en el esquema inicial: {e}"))?;
        }

        let mut stmt = conn
            .prepare(&req.query)
            .map_err(|e| format!("Invalid or disallowed SQL: {e}"))?;
        let params: Vec<SqlValue> = req.params.iter().map(to_sql_value).collect();
        let column_count = stmt.column_count();

        if column_count == 0 {
            if !req.write {
                return Err(
                    "En modo lectura solo se permiten consultas que devuelven filas.".into(),
                );
            }
            let affected = stmt
                .execute(rusqlite::params_from_iter(params))
                .map_err(|e| format!("Error ejecutando SQL: {e}"))?;
            return Ok(DbResult {
                affected_rows: Some(affected),
                ..DbResult::default()
            });
        }

        let columns = unique_columns(stmt.column_names().map(str::to_string).collect());
        let mut rows_iter = stmt
            .query(rusqlite::params_from_iter(params))
            .map_err(|e| format!("Error ejecutando SQL: {e}"))?;
        let mut rows: Vec<Value> = Vec::new();
        let mut bytes = 0usize;
        let mut truncated = false;
        while let Some(row) = rows_iter
            .next()
            .map_err(|e| format!("Error leyendo filas: {e}"))?
        {
            if rows.len() >= max_rows {
                truncated = true;
                break;
            }
            let mut obj = Map::new();
            for (i, name) in columns.iter().enumerate() {
                let cell = row.get_ref(i).map(from_ref).unwrap_or(Value::Null);
                obj.insert(name.clone(), cell);
            }
            let item = Value::Object(obj);
            bytes += item.to_string().len();
            if bytes > MAX_OUTPUT_BYTES {
                truncated = true;
                break;
            }
            rows.push(item);
        }
        Ok(DbResult {
            columns,
            rows,
            truncated,
            affected_rows: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(path: &std::path::Path, write: bool, query: &str, params: Vec<Value>) -> DbRequest {
        DbRequest {
            engine: Engine::Sqlite,
            url: String::new(),
            path: path.to_path_buf(),
            write,
            create_if_missing: true,
            schema_sql: "CREATE TABLE tareas (id INTEGER PRIMARY KEY, titulo TEXT, hecha INTEGER);"
                .into(),
            query: query.into(),
            params,
            max_rows: 200,
            timeout: Duration::from_secs(10),
        }
    }

    #[tokio::test]
    async fn initial_schema_runs_under_the_same_safety_policy() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.sqlite");
        let path = dir.path().join("main.sqlite");
        let mut r = req(&path, true, "SELECT 1 AS x", vec![]);
        r.schema_sql = format!(
            "ATTACH DATABASE '{}' AS other; CREATE TABLE other.t (id INTEGER);",
            outside.display().to_string().replace('\\', "/")
        );
        let err = execute(r)
            .await
            .expect_err("ATTACH in schemaSql must be refused");
        assert!(err.contains("esquema"), "{err}");
        assert!(
            !outside.exists(),
            "no file may be created outside the database"
        );
    }

    async fn seeded() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".loors").join("db").join("t.sqlite");
        let r = execute(req(
            &path,
            true,
            "INSERT INTO tareas (titulo, hecha) VALUES (?, ?)",
            vec![json!("revisar PR"), json!(0)],
        ))
        .await
        .unwrap();
        assert_eq!(r.affected_rows, Some(1));
        (dir, path)
    }

    #[tokio::test]
    async fn creates_with_schema_and_reads_back_with_parameters() {
        let (_d, path) = seeded().await;
        let r = execute(req(
            &path,
            false,
            "SELECT id, titulo FROM tareas WHERE hecha = ?",
            vec![json!(0)],
        ))
        .await
        .unwrap();
        assert_eq!(r.columns, vec!["id", "titulo"]);
        assert_eq!(r.rows[0]["titulo"], json!("revisar PR"));
        let v: Value = serde_json::from_str(&r.to_json()).unwrap();
        assert_eq!(v["rowCount"], json!(1));
        assert_eq!(v["truncated"], json!(false));
    }

    #[tokio::test]
    async fn parameters_are_values_never_sql() {
        let (_d, path) = seeded().await;
        let evil = "x'; DROP TABLE tareas; --";
        let r = execute(req(
            &path,
            false,
            "SELECT * FROM tareas WHERE titulo = ?",
            vec![json!(evil)],
        ))
        .await
        .unwrap();
        assert!(r.rows.is_empty());
        // The table is still there.
        assert!(execute(req(
            &path,
            false,
            "SELECT count(*) AS n FROM tareas",
            vec![]
        ))
        .await
        .is_ok());
    }

    #[tokio::test]
    async fn read_mode_blocks_writes_attach_pragma_temp_and_multi_statements() {
        let (_d, path) = seeded().await;
        for q in [
            "INSERT INTO tareas (titulo) VALUES ('x')",
            "DELETE FROM tareas",
            "DROP TABLE tareas",
            "CREATE TEMP TABLE t2 (a)",
            "ATTACH DATABASE ':memory:' AS m",
            "PRAGMA journal_mode = WAL",
            "SELECT load_extension('x')",
            "SELECT 1; DELETE FROM tareas",
        ] {
            assert!(execute(req(&path, false, q, vec![])).await.is_err(), "{q}");
        }
        let r = execute(req(
            &path,
            false,
            "SELECT count(*) AS n FROM tareas",
            vec![],
        ))
        .await
        .unwrap();
        assert_eq!(r.rows[0]["n"], json!(1));
    }

    #[tokio::test]
    async fn write_mode_still_denies_attach_and_pragma() {
        let (_d, path) = seeded().await;
        for q in [
            "ATTACH DATABASE 'otra.db' AS o",
            "PRAGMA writable_schema = 1",
        ] {
            assert!(execute(req(&path, true, q, vec![])).await.is_err(), "{q}");
        }
    }

    #[tokio::test]
    async fn read_mode_never_creates_a_missing_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nuevo.sqlite");
        assert!(execute(req(&path, false, "SELECT 1", vec![]))
            .await
            .is_err());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn rows_are_capped_and_flagged() {
        let (_d, path) = seeded().await;
        let mut r = req(
            &path,
            false,
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 50) SELECT x FROM c",
            vec![],
        );
        r.max_rows = 10;
        let out = execute(r).await.unwrap();
        assert_eq!(out.rows.len(), 10);
        assert!(out.truncated);
    }

    #[tokio::test]
    async fn runaway_queries_are_interrupted_by_the_timeout() {
        let (_d, path) = seeded().await;
        let mut r = req(
            &path,
            false,
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT count(*) FROM c",
            vec![],
        );
        r.timeout = Duration::from_millis(300);
        let started = std::time::Instant::now();
        assert!(execute(r).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn templates_in_sql_and_wrong_parameter_counts_are_rejected() {
        let (_d, path) = seeded().await;
        assert!(execute(req(
            &path,
            false,
            "SELECT * FROM tareas WHERE titulo = '{{agent_output}}'",
            vec![]
        ))
        .await
        .is_err());
        assert!(execute(req(
            &path,
            false,
            "SELECT * FROM tareas WHERE id = ?",
            vec![]
        ))
        .await
        .is_err());
        assert!(query_has_template("a {{x}} b"));
        assert!(!query_has_template("SELECT ?"));
    }
    // ---- Networked engines: need a real server, so they run only when a URL is provided. ----
    // LOORS_TEST_PG_URL=postgres://user:pass@127.0.0.1:PORT/db  /  LOORS_TEST_MYSQL_URL=mysql://...

    fn net_req(
        engine: Engine,
        url: &str,
        write: bool,
        query: &str,
        params: Vec<Value>,
    ) -> DbRequest {
        DbRequest {
            engine,
            url: url.to_string(),
            write,
            query: query.into(),
            params,
            max_rows: 200,
            timeout: Duration::from_secs(10),
            ..DbRequest::default()
        }
    }

    #[tokio::test]
    async fn postgres_end_to_end_when_a_server_is_available() {
        let Ok(url) = std::env::var("LOORS_TEST_PG_URL") else {
            eprintln!("skipped: LOORS_TEST_PG_URL not set");
            return;
        };
        let run = |write: bool, q: &str, p: Vec<Value>| {
            execute(net_req(Engine::Postgres, &url, write, q, p))
        };

        run(true, "DROP TABLE IF EXISTS loors_t", vec![])
            .await
            .unwrap();
        run(
            true,
            "CREATE TABLE loors_t (id int PRIMARY KEY, name text, price numeric(10,2), at timestamptz DEFAULT now(), meta jsonb)",
            vec![],
        )
        .await
        .unwrap();
        // Text that must reach int / numeric / jsonb columns.
        let ins = run(
            true,
            "INSERT INTO loors_t (id, name, price, meta) VALUES ($1, $2, $3::text::numeric, $4)",
            vec![
                json!("7"),
                json!("ana"),
                json!("12.50"),
                json!({"a": [1, 2]}),
            ],
        )
        .await
        .unwrap();
        assert_eq!(ins.affected_rows, Some(1));

        let r = run(
            false,
            "SELECT id, name, price, at, meta FROM loors_t WHERE id = $1 -- comentario final;",
            vec![json!(7)],
        )
        .await
        .unwrap();
        assert_eq!(r.columns, vec!["id", "name", "price", "at", "meta"]);
        assert_eq!(r.rows[0]["id"], json!(7));
        assert_eq!(r.rows[0]["price"], json!(12.50));
        assert_eq!(r.rows[0]["meta"], json!({"a": [1, 2]}));
        assert!(r.rows[0]["at"].is_string());

        // Values are parameters, never SQL.
        let evil = run(
            false,
            "SELECT * FROM loors_t WHERE name = $1",
            vec![json!("x'; DROP TABLE loors_t; --")],
        )
        .await
        .unwrap();
        assert!(evil.rows.is_empty());

        // Read mode: the server itself refuses every write.
        for q in [
            "INSERT INTO loors_t (id) VALUES (99) RETURNING id",
            "DELETE FROM loors_t",
            "DROP TABLE loors_t",
            "CREATE TEMP TABLE x (a int)",
            "SELECT 1; SELECT 2",
        ] {
            assert!(run(false, q, vec![]).await.is_err(), "{q}");
        }
        let still = run(false, "SELECT count(*) AS n FROM loors_t;", vec![])
            .await
            .unwrap();
        assert_eq!(still.rows[0]["n"], json!(1));

        // Row cap and the timeout.
        let mut capped = net_req(
            Engine::Postgres,
            &url,
            false,
            "SELECT g FROM generate_series(1, 50) g",
            vec![],
        );
        capped.max_rows = 10;
        let c = execute(capped).await.unwrap();
        assert_eq!((c.rows.len(), c.truncated), (10, true));
        let mut slow = net_req(Engine::Postgres, &url, false, "SELECT pg_sleep(30)", vec![]);
        slow.timeout = Duration::from_secs(2);
        let started = std::time::Instant::now();
        assert!(execute(slow).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(10));

        // Wrong parameter count / unsupported inferred type give a clear message.
        assert!(run(false, "SELECT * FROM loors_t WHERE id = $1", vec![])
            .await
            .is_err());
        let e = run(
            false,
            "SELECT * FROM loors_t WHERE price = $1",
            vec![json!("12.5")],
        )
        .await
        .unwrap_err();
        assert!(e.contains("::text::numeric"), "{e}");

        // A wrong password is reported without echoing it.
        let bad = url.replacen(
            url.split('@').next().unwrap().rsplit(':').next().unwrap(),
            "hunter2-wrong",
            1,
        );
        let e = execute(net_req(Engine::Postgres, &bad, false, "SELECT 1", vec![]))
            .await
            .unwrap_err();
        assert!(!e.contains("hunter2-wrong"), "{e}");

        run(true, "DROP TABLE loors_t", vec![]).await.unwrap();
    }

    #[tokio::test]
    async fn mysql_end_to_end_when_a_server_is_available() {
        let Ok(url) = std::env::var("LOORS_TEST_MYSQL_URL") else {
            eprintln!("skipped: LOORS_TEST_MYSQL_URL not set");
            return;
        };
        let run = |write: bool, q: &str, p: Vec<Value>| {
            execute(net_req(Engine::Mysql, &url, write, q, p))
        };

        run(true, "DROP TABLE IF EXISTS loors_t", vec![])
            .await
            .unwrap();
        run(true, "CREATE TABLE loors_t (id INT PRIMARY KEY, name VARCHAR(50), price DECIMAL(10,2), at DATETIME, meta JSON)", vec![])
            .await
            .unwrap();
        let ins = run(
            true,
            "INSERT INTO loors_t (id, name, price, at, meta) VALUES (?, ?, ?, ?, ?)",
            vec![
                json!(7),
                json!("ana"),
                json!("12.50"),
                json!("2026-01-02 03:04:05"),
                json!("{\"a\":[1,2]}"),
            ],
        )
        .await
        .unwrap();
        assert_eq!(ins.affected_rows, Some(1));
        let r = run(
            false,
            "SELECT id, name, price, at, meta FROM loors_t WHERE id = ?;",
            vec![json!(7)],
        )
        .await
        .unwrap();
        assert_eq!(r.rows[0]["id"], json!(7));
        assert_eq!(r.rows[0]["price"], json!(12.5));
        assert!(r.rows[0]["at"].is_string());
        assert_eq!(r.rows[0]["meta"], json!({"a": [1, 2]}));

        for q in [
            "DELETE FROM loors_t",
            "DROP TABLE loors_t",
            "SELECT 1; SELECT 2",
        ] {
            assert!(run(false, q, vec![]).await.is_err(), "{q}");
        }
        let evil = run(
            false,
            "SELECT * FROM loors_t WHERE name = ?",
            vec![json!("x'; DROP TABLE loors_t; --")],
        )
        .await
        .unwrap();
        assert!(evil.rows.is_empty());
        assert_eq!(
            run(false, "SELECT count(*) AS n FROM loors_t", vec![])
                .await
                .unwrap()
                .rows[0]["n"],
            json!(1)
        );
        assert!(run(false, "SELECT * FROM loors_t WHERE id = ?", vec![])
            .await
            .is_err());

        let mut slow = net_req(Engine::Mysql, &url, false, "SELECT SLEEP(30) AS s", vec![]);
        slow.timeout = Duration::from_secs(2);
        let started = std::time::Instant::now();
        let _ = execute(slow).await;
        assert!(started.elapsed() < Duration::from_secs(20));
        run(true, "DROP TABLE loors_t", vec![]).await.unwrap();
    }

    #[tokio::test]
    async fn mssql_end_to_end_when_a_server_is_available() {
        // LOORS_TEST_MSSQL_URL=mssql://sa:pass@127.0.0.1:1433/master?trust_server_certificate=true
        let Ok(url) = std::env::var("LOORS_TEST_MSSQL_URL") else {
            eprintln!("skipped: LOORS_TEST_MSSQL_URL not set");
            return;
        };
        let run = |write: bool, q: &str, p: Vec<Value>| {
            execute(net_req(Engine::Mssql, &url, write, q, p))
        };

        run(true, "DROP TABLE IF EXISTS loors_t", vec![])
            .await
            .unwrap();
        run(true, "CREATE TABLE loors_t (id INT PRIMARY KEY, name NVARCHAR(50), price DECIMAL(10,2), at DATETIME2)", vec![])
            .await
            .unwrap();
        let ins = run(
            true,
            "INSERT INTO loors_t (id, name, price, at) VALUES (@P1, @P2, 12.50, '2026-01-02T03:04:05')",
            vec![json!(7), json!("ana")],
        )
        .await
        .unwrap();
        assert_eq!(ins.affected_rows, Some(1));
        let r = run(
            false,
            "SELECT id, name, price, at FROM loors_t WHERE id = @P1;",
            vec![json!(7)],
        )
        .await
        .unwrap();
        assert_eq!(r.rows[0]["id"], json!(7));
        assert_eq!(r.rows[0]["name"], json!("ana"));
        assert_eq!(r.rows[0]["price"], json!("12.50"));
        assert!(r.rows[0]["at"]
            .as_str()
            .unwrap()
            .starts_with("2026-01-02T03:04:05"));
        assert!(run(false, "DELETE FROM loors_t", vec![]).await.is_err());
        let evil = run(
            false,
            "SELECT * FROM loors_t WHERE name = @P1",
            vec![json!("x'; DROP TABLE loors_t; --")],
        )
        .await
        .unwrap();
        assert!(evil.rows.is_empty());
        run(true, "DROP TABLE loors_t", vec![]).await.unwrap();
    }

    #[tokio::test]
    async fn oracle_end_to_end_when_a_server_is_available() {
        let Ok(url) = std::env::var("LOORS_TEST_ORACLE_URL") else {
            eprintln!("skipped: LOORS_TEST_ORACLE_URL not set");
            return;
        };
        let run = |write: bool, q: &str, p: Vec<Value>| {
            execute(net_req(Engine::Oracle, &url, write, q, p))
        };
        let _ = run(true, "DROP TABLE loors_t", vec![]).await;
        run(true, "CREATE TABLE loors_t (id NUMBER(10) PRIMARY KEY, name VARCHAR2(50), price NUMBER(10,2), at TIMESTAMP)", vec![])
            .await
            .unwrap();
        let ins = run(
            true,
            "INSERT INTO loors_t (id, name, price, at) VALUES (:1, :2, :3, SYSTIMESTAMP)",
            vec![json!("7"), json!("ana"), json!("12.50")],
        )
        .await
        .unwrap();
        assert_eq!(ins.affected_rows, Some(1));
        let r = run(
            false,
            "SELECT id, name, price, at FROM loors_t WHERE id = :1",
            vec![json!(7)],
        )
        .await
        .unwrap();
        assert_eq!(r.rows[0]["ID"], json!(7));
        assert_eq!(r.rows[0]["PRICE"], json!(12.5));
        for q in [
            "DELETE FROM loors_t",
            "DROP TABLE loors_t",
            "SELECT 1 FROM dual; SELECT 2 FROM dual",
        ] {
            assert!(run(false, q, vec![]).await.is_err(), "{q}");
        }
        let evil = run(
            false,
            "SELECT * FROM loors_t WHERE name = :1",
            vec![json!("x'; DROP TABLE loors_t; --")],
        )
        .await
        .unwrap();
        assert!(evil.rows.is_empty());
        run(true, "DROP TABLE loors_t", vec![]).await.unwrap();
    }
}
