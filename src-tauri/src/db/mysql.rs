//! MySQL / MariaDB driver for the `database` node.
//!
//! Rows are built as JSON by the server (`JSON_OBJECT`) from the column names the
//! prepared statement reports, so all column types come back in a readable form.

use super::policy::{redact, strip_statement};
use super::{DbRequest, DbResult, MAX_OUTPUT_BYTES, MAX_ROWS_HARD};
use mysql_async::prelude::Queryable;
use reqwest::Url;
use serde_json::Value;
use std::time::Duration;

fn to_value(v: &Value) -> mysql_async::Value {
    match v {
        Value::Null => mysql_async::Value::NULL,
        Value::Bool(b) => mysql_async::Value::Int(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map(mysql_async::Value::Int)
            .or_else(|| n.as_u64().map(mysql_async::Value::UInt))
            .or_else(|| n.as_f64().map(mysql_async::Value::Double))
            .unwrap_or(mysql_async::Value::NULL),
        Value::String(s) => mysql_async::Value::Bytes(s.clone().into_bytes()),
        other => mysql_async::Value::Bytes(other.to_string().into_bytes()),
    }
}

fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

fn quote_literal(name: &str) -> String {
    format!("'{}'", name.replace('\\', "\\\\").replace('\'', "''"))
}

/// `SELECT JSON_OBJECT('a', q.`a`, ...) FROM (<sql>) AS q LIMIT n`
pub(super) fn wrap_for_json(sql: &str, columns: &[String], limit: usize) -> String {
    let pairs: Vec<String> = columns
        .iter()
        .map(|c| format!("{}, q.{}", quote_literal(c), quote_ident(c)))
        .collect();
    format!(
        "SELECT JSON_OBJECT({}) FROM (\n{sql}\n) AS q LIMIT {limit}",
        pairs.join(", ")
    )
}

fn describe(e: &mysql_async::Error, url: &Url) -> String {
    redact(&e.to_string(), url)
}

pub async fn run(req: &DbRequest, url: &Url) -> Result<DbResult, String> {
    let sql = strip_statement(&req.query)?;
    let max_rows = req.max_rows.clamp(1, MAX_ROWS_HARD);
    let opts = mysql_async::Opts::from_url(url.as_str())
        .map_err(|_| "The MySQL URL is not valid.".to_string())?;
    let mut conn = tokio::time::timeout(Duration::from_secs(10), mysql_async::Conn::new(opts))
        .await
        .map_err(|_| "Tiempo agotado conectando a MySQL.".to_string())?
        .map_err(|e| format!("No se pudo conectar a MySQL: {}", describe(&e, url)))?;
    let outcome = run_on(&mut conn, req, url, &sql, max_rows).await;
    let _ = conn.disconnect().await;
    outcome
}

async fn run_on(
    conn: &mut mysql_async::Conn,
    req: &DbRequest,
    url: &Url,
    sql: &str,
    max_rows: usize,
) -> Result<DbResult, String> {
    let err = |what: &str, e: mysql_async::Error| format!("{what}: {}", describe(&e, url));
    let ms = req.timeout.as_millis().max(1000);
    // MySQL uses milliseconds, MariaDB seconds; whichever the server lacks is ignored.
    let _ = conn
        .query_drop(format!("SET SESSION max_execution_time = {ms}"))
        .await;
    let _ = conn
        .query_drop(format!("SET SESSION max_statement_time = {}", ms / 1000))
        .await;
    if !req.write {
        conn.query_drop("SET SESSION TRANSACTION READ ONLY")
            .await
            .map_err(|e| err("No se pudo activar el modo solo lectura", e))?;
    }
    conn.query_drop(if req.write {
        "START TRANSACTION"
    } else {
        "START TRANSACTION READ ONLY"
    })
    .await
    .map_err(|e| err("Could not open the transaction", e))?;

    let params: Vec<mysql_async::Value> = req.params.iter().map(to_value).collect();
    let plain = conn.prep(sql).await.map_err(|e| err("Invalid SQL", e))?;
    if plain.columns().is_empty() {
        if !req.write {
            return Err("En modo lectura solo se permiten consultas que devuelven filas.".into());
        }
        check_param_count(plain.num_params() as usize, params.len())?;
        conn.exec_drop(&plain, params)
            .await
            .map_err(|e| err("Error ejecutando SQL", e))?;
        let affected = conn.affected_rows() as usize;
        conn.query_drop("COMMIT")
            .await
            .map_err(|e| err("No se pudo confirmar", e))?;
        return Ok(DbResult {
            affected_rows: Some(affected),
            ..DbResult::default()
        });
    }

    let columns: Vec<String> = plain
        .columns()
        .iter()
        .map(|c| c.name_str().to_string())
        .collect();
    let wrapped_sql = wrap_for_json(sql, &columns, max_rows + 1);
    let wrapped = conn
        .prep(&wrapped_sql)
        .await
        .map_err(|e| err("Invalid SQL (columns with the same name? use aliases)", e))?;
    check_param_count(wrapped.num_params() as usize, params.len())?;
    let rows: Vec<String> = conn
        .exec(&wrapped, params)
        .await
        .map_err(|e| err("Error ejecutando SQL", e))?;

    let mut out: Vec<Value> = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    for text in rows {
        if out.len() >= max_rows {
            truncated = true;
            break;
        }
        bytes += text.len();
        if bytes > MAX_OUTPUT_BYTES {
            truncated = true;
            break;
        }
        out.push(serde_json::from_str(&text).map_err(|e| format!("Invalid row: {e}"))?);
    }
    if req.write {
        conn.query_drop("COMMIT")
            .await
            .map_err(|e| err("No se pudo confirmar", e))?;
    } else {
        let _ = conn.query_drop("ROLLBACK").await;
    }
    Ok(DbResult {
        columns,
        rows: out,
        truncated,
        affected_rows: None,
    })
}

fn check_param_count(expected: usize, got: usize) -> Result<(), String> {
    if expected == got {
        Ok(())
    } else {
        Err(format!(
            "The query expects {expected} parameter(s) and paramsTemplate provides {got}."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_quotes_hostile_column_names() {
        let sql = wrap_for_json(
            "SELECT 1 AS a",
            &["a".to_string(), "x`y".to_string(), "it's\\".to_string()],
            11,
        );
        assert!(sql.contains("'a', q.`a`"), "{sql}");
        assert!(sql.contains("q.`x``y`"), "{sql}");
        assert!(sql.contains("'it''s\\\\'"), "{sql}");
        assert!(sql.ends_with("LIMIT 11"));
        // Newlines keep a trailing line comment from eating the closing parenthesis.
        assert!(sql.contains("\nSELECT 1 AS a\n)"));
    }

    #[test]
    fn json_values_become_mysql_values() {
        assert_eq!(to_value(&Value::Null), mysql_async::Value::NULL);
        assert_eq!(to_value(&serde_json::json!(5)), mysql_async::Value::Int(5));
        assert_eq!(
            to_value(&serde_json::json!(true)),
            mysql_async::Value::Int(1)
        );
        assert_eq!(
            to_value(&serde_json::json!("x")),
            mysql_async::Value::Bytes(b"x".to_vec())
        );
    }

    #[test]
    fn parameter_count_must_match() {
        assert!(check_param_count(2, 1).is_err());
        assert!(check_param_count(1, 1).is_ok());
    }
}
