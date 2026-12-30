//! PostgreSQL driver for the `database` node.
//!
//! Rows come back as JSON built by the server (`row_to_json`), so every column
//! type (numeric, timestamps, uuid, arrays...) is rendered without client decoders.
//! Parameters are typed from what the server infers for each `$n`.

use super::policy::{redact, strip_statement};
use super::request::unique_columns;
use super::{DbRequest, DbResult, MAX_OUTPUT_BYTES, MAX_ROWS_HARD};
use reqwest::Url;
use serde_json::Value;
use std::time::Duration;
use tokio_postgres::types::{ToSql, Type};

type BoxedParam = Box<dyn ToSql + Sync + Send>;

fn num_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                // Beyond this a float is not the whole number that was meant.
                .filter(|f| f.fract() == 0.0 && f.abs() < 9e15)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn num_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

fn as_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|i| i != 0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "t" | "1" | "yes" | "y" | "si" | "sí" => Some(true),
            "false" | "f" | "0" | "no" | "n" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Converts one JSON value to the Rust type matching the server-inferred parameter type.
pub(super) fn to_param(index: usize, ty: &Type, v: &Value) -> Result<BoxedParam, String> {
    let bad = |what: &str| format!("Parameter {} cannot be converted to {what}.", index + 1);
    let null = v.is_null();
    macro_rules! typed {
        ($rust:ty, $conv:expr, $what:expr) => {{
            if null {
                Ok(Box::new(Option::<$rust>::None) as BoxedParam)
            } else {
                let value: $rust = $conv.ok_or_else(|| bad($what))?;
                Ok(Box::new(value) as BoxedParam)
            }
        }};
    }
    if *ty == Type::INT2 {
        typed!(
            i16,
            num_i64(v).and_then(|i| i16::try_from(i).ok()),
            "smallint"
        )
    } else if *ty == Type::INT4 {
        typed!(
            i32,
            num_i64(v).and_then(|i| i32::try_from(i).ok()),
            "integer"
        )
    } else if *ty == Type::INT8 {
        typed!(i64, num_i64(v), "bigint")
    } else if *ty == Type::FLOAT4 {
        typed!(f32, num_f64(v).map(|f| f as f32), "real")
    } else if *ty == Type::FLOAT8 {
        typed!(f64, num_f64(v), "double precision")
    } else if *ty == Type::BOOL {
        typed!(bool, as_bool(v), "boolean")
    } else if *ty == Type::TEXT
        || *ty == Type::VARCHAR
        || *ty == Type::BPCHAR
        || *ty == Type::NAME
        || *ty == Type::UNKNOWN
    {
        typed!(String, Some(as_text(v)), "text")
    } else if *ty == Type::JSON || *ty == Type::JSONB {
        if null {
            Ok(Box::new(Option::<Value>::None))
        } else {
            let parsed = match v {
                Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| v.clone()),
                other => other.clone(),
            };
            Ok(Box::new(parsed))
        }
    } else {
        Err(format!(
            "Parameter {} has type {} and cannot be bound directly. Convert it in the SQL: ${}::text::{} (the value is sent as text).",
            index + 1,
            ty.name(),
            index + 1,
            ty.name()
        ))
    }
}

/// `WITH q("a", ...) AS (<sql>) SELECT row_to_json(q) FROM q LIMIT n`
fn wrap_for_json(sql: &str, columns: &[String], limit: usize) -> String {
    let names: Vec<String> = columns
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect();
    format!(
        "WITH q({}) AS (\n{sql}\n) SELECT row_to_json(q) FROM q LIMIT {limit}",
        names.join(", ")
    )
}

fn describe(e: &tokio_postgres::Error, url: &Url) -> String {
    let text = match e.as_db_error() {
        Some(db) => format!("{}: {}", db.severity(), db.message()),
        None => e.to_string(),
    };
    redact(&text, url)
}

pub async fn run(req: &DbRequest, url: &Url) -> Result<DbResult, String> {
    let sql = strip_statement(&req.query)?;
    let max_rows = req.max_rows.clamp(1, MAX_ROWS_HARD);

    let mut cfg: tokio_postgres::Config = url
        .as_str()
        .parse()
        .map_err(|_| "The PostgreSQL URL is not valid.".to_string())?;
    cfg.connect_timeout(Duration::from_secs(10));
    cfg.application_name("loors");
    let accept_invalid = std::env::var("LOORS_DB_TLS_ACCEPT_INVALID_CERTS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(accept_invalid)
        .build()
        .map_err(|e| format!("Could not prepare TLS: {e}"))?;
    let tls = postgres_native_tls::MakeTlsConnector::new(connector);
    let (mut client, connection) = cfg
        .connect(tls)
        .await
        .map_err(|e| format!("Could not connect to PostgreSQL: {}", describe(&e, url)))?;
    let driver = tokio::spawn(async move {
        let _ = connection.await;
    });
    let outcome = run_on(&mut client, req, url, &sql, max_rows).await;
    drop(client);
    driver.abort();
    outcome
}

async fn run_on(
    client: &mut tokio_postgres::Client,
    req: &DbRequest,
    url: &Url,
    sql: &str,
    max_rows: usize,
) -> Result<DbResult, String> {
    let err = |what: &str, e: tokio_postgres::Error| format!("{what}: {}", describe(&e, url));
    let ms = req.timeout.as_millis().max(1000);
    client
        .batch_execute(&format!(
            "SET statement_timeout = {ms}; SET lock_timeout = {ms}"
        ))
        .await
        .map_err(|e| err("Could not set the time limit", e))?;

    let tx = client
        .transaction()
        .await
        .map_err(|e| err("Could not open the transaction", e))?;
    if !req.write {
        // First statement of the transaction: the server then refuses every write.
        tx.batch_execute("SET TRANSACTION READ ONLY")
            .await
            .map_err(|e| err("Could not enable read-only mode", e))?;
    }

    let plain = tx.prepare(sql).await.map_err(|e| err("Invalid SQL", e))?;
    if plain.columns().is_empty() {
        if !req.write {
            return Err("In read mode only queries that return rows are allowed.".into());
        }
        let params = build_params(plain.params(), &req.params)?;
        let refs: Vec<&(dyn ToSql + Sync)> =
            params.iter().map(|p| &**p as &(dyn ToSql + Sync)).collect();
        let affected = tx
            .execute(&plain, &refs)
            .await
            .map_err(|e| err("Could not run the SQL", e))?;
        tx.commit().await.map_err(|e| err("Could not commit", e))?;
        return Ok(DbResult {
            affected_rows: Some(affected as usize),
            ..DbResult::default()
        });
    }

    let columns = unique_columns(
        plain
            .columns()
            .iter()
            .map(|c| c.name().to_string())
            .collect(),
    );
    // The statement is embedded as a CTE; the newlines keep a trailing `--` comment from
    // swallowing the closing parenthesis.
    let wrapped_sql = wrap_for_json(sql, &columns, max_rows + 1);
    let wrapped = tx
        .prepare(&wrapped_sql)
        .await
        .map_err(|e| err("Invalid SQL", e))?;
    let params = build_params(wrapped.params(), &req.params)?;
    let refs: Vec<&(dyn ToSql + Sync)> =
        params.iter().map(|p| &**p as &(dyn ToSql + Sync)).collect();
    let rows = tx
        .query(&wrapped, &refs)
        .await
        .map_err(|e| err("Could not run the SQL", e))?;

    let mut out: Vec<Value> = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    for row in &rows {
        if out.len() >= max_rows {
            truncated = true;
            break;
        }
        let item: Value = row
            .try_get(0)
            .map_err(|e| format!("Could not read the rows: {e}"))?;
        bytes += item.to_string().len();
        if bytes > MAX_OUTPUT_BYTES {
            truncated = true;
            break;
        }
        out.push(item);
    }
    if req.write {
        tx.commit().await.map_err(|e| err("Could not commit", e))?;
    } else {
        let _ = tx.rollback().await;
    }
    Ok(DbResult {
        columns,
        rows: out,
        truncated,
        affected_rows: None,
    })
}

fn build_params(types: &[Type], values: &[Value]) -> Result<Vec<BoxedParam>, String> {
    if types.len() != values.len() {
        return Err(format!(
            "The query expects {} parameter(s) and paramsTemplate provides {}.",
            types.len(),
            values.len()
        ));
    }
    types
        .iter()
        .zip(values)
        .enumerate()
        .map(|(i, (ty, v))| to_param(i, ty, v))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parameters_follow_the_type_the_server_inferred() {
        assert!(to_param(0, &Type::INT4, &json!("42")).is_ok());
        assert!(to_param(0, &Type::INT4, &json!(42)).is_ok());
        assert!(to_param(0, &Type::INT2, &json!(70000)).is_err());
        assert!(to_param(0, &Type::INT8, &json!("no es un número")).is_err());
        assert!(to_param(0, &Type::FLOAT8, &json!("3.5")).is_ok());
        assert!(to_param(0, &Type::BOOL, &json!("sí")).is_ok());
        assert!(to_param(0, &Type::BOOL, &json!("quizá")).is_err());
        assert!(to_param(0, &Type::TEXT, &json!(5)).is_ok());
        assert!(to_param(0, &Type::JSONB, &json!("{\"a\":1}")).is_ok());
        assert!(to_param(0, &Type::INT4, &Value::Null).is_ok());
    }

    #[test]
    fn unsupported_types_explain_how_to_cast() {
        let msg = to_param(1, &Type::NUMERIC, &json!("1.5")).err().unwrap();
        assert!(msg.contains("$2::text::numeric"), "{msg}");
        let msg = to_param(0, &Type::TIMESTAMPTZ, &json!("2026-01-01"))
            .err()
            .unwrap();
        assert!(msg.contains("$1::text::timestamptz"), "{msg}");
    }

    #[test]
    fn the_wrapper_names_every_column() {
        assert_eq!(
            wrap_for_json("SELECT 1", &["id".into(), "a\"b".into()], 11),
            "WITH q(\"id\", \"a\"\"b\") AS (\nSELECT 1\n) SELECT row_to_json(q) FROM q LIMIT 11"
        );
        assert!(to_param(0, &Type::INT8, &json!(1e300)).is_err());
    }

    #[test]
    fn parameter_count_must_match() {
        assert!(build_params(&[Type::INT4], &[]).is_err());
        assert!(build_params(&[Type::INT4], &[json!(1)]).is_ok());
    }
}
