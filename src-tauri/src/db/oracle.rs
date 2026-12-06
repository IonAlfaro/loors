//! Oracle driver for the `database` node, through ODPI-C (the `oracle` crate).
//!
//! The Oracle client libraries (Instant Client) are loaded at run time, so Loors
//! starts and works normally without them; only Oracle nodes need them installed.

use super::policy::{redact, strip_statement};
use super::{DbRequest, DbResult, MAX_OUTPUT_BYTES, MAX_ROWS_HARD};
use oracle::sql_type::{OracleType, ToSql};
use reqwest::Url;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub user: String,
    pub password: String,
    /// EZConnect string: `[tcps://]host:port/service`.
    pub connect: String,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `oracle://user:pass@host:1521/SERVICE_NAME[?tls=true]`
pub(super) fn target_from_url(url: &Url) -> Result<Target, String> {
    let user = percent_decode(url.username());
    if user.is_empty() {
        return Err(
            "La URL de Oracle necesita un usuario: oracle://usuario:clave@host:1521/SERVICIO"
                .into(),
        );
    }
    let service = url.path().trim_start_matches('/').to_string();
    if service.is_empty()
        || !service
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$' | '#' | '-'))
    {
        return Err(
            "The Oracle URL needs the service name: …/SERVICE (letters, digits and _ . $ # -)."
                .into(),
        );
    }
    let host = url.host_str().unwrap_or("");
    let port = url.port().unwrap_or(1521);
    let tls = url
        .query_pairs()
        .any(|(k, v)| k == "tls" && matches!(v.to_ascii_lowercase().as_str(), "true" | "1"));
    Ok(Target {
        user,
        password: percent_decode(url.password().unwrap_or("")),
        connect: format!(
            "{}{host}:{port}/{service}",
            if tls { "tcps://" } else { "" }
        ),
    })
}

/// NUMBER comes back as text; keep exact values exact and never invent precision.
pub(super) fn number_json(s: &str) -> Value {
    let t = s.trim();
    if let Ok(i) = t.parse::<i64>() {
        return Value::from(i);
    }
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    if digits <= 15 {
        if let Some(n) = t.parse::<f64>().ok().and_then(serde_json::Number::from_f64) {
            return Value::Number(n);
        }
    }
    Value::String(t.to_string())
}

fn to_params(values: &[Value]) -> Vec<Box<dyn ToSql>> {
    values
        .iter()
        .map(|v| -> Box<dyn ToSql> {
            match v {
                Value::Null => Box::new(Option::<String>::None),
                Value::Bool(b) => Box::new(i64::from(*b)),
                Value::Number(n) => match n.as_i64() {
                    Some(i) => Box::new(i),
                    None => Box::new(n.as_f64().unwrap_or(0.0)),
                },
                Value::String(s) => Box::new(s.clone()),
                other => Box::new(other.to_string()),
            }
        })
        .collect()
}

fn friendly(e: &oracle::Error, url: &Url) -> String {
    let text = e.to_string();
    if text.contains("DPI-1047") || text.contains("DPI-1072") || text.contains("DPI-1050") {
        return "Oracle Instant Client was not found on this machine. Install it (Basic or Basic Light) and add it to PATH on Windows or LD_LIBRARY_PATH on Linux.".to_string();
    }
    redact(&text, url)
}

fn cell(row: &oracle::Row, i: usize, ty: &OracleType) -> Value {
    match ty {
        OracleType::Number(..)
        | OracleType::Float(_)
        | OracleType::BinaryFloat
        | OracleType::BinaryDouble
        | OracleType::Int64
        | OracleType::UInt64 => match row.get::<usize, Option<String>>(i) {
            Ok(Some(s)) => number_json(&s),
            _ => Value::Null,
        },
        OracleType::Date
        | OracleType::Timestamp(_)
        | OracleType::TimestampTZ(_)
        | OracleType::TimestampLTZ(_) => {
            match row.get::<usize, Option<oracle::sql_type::Timestamp>>(i) {
                Ok(Some(t)) => Value::String(t.to_string()),
                _ => Value::Null,
            }
        }
        OracleType::Boolean => match row.get::<usize, Option<bool>>(i) {
            Ok(Some(b)) => Value::Bool(b),
            _ => Value::Null,
        },
        OracleType::Raw(_) | OracleType::LongRaw | OracleType::BLOB | OracleType::BFILE => {
            Value::String("<binario>".to_string())
        }
        _ => match row.get::<usize, Option<String>>(i) {
            Ok(Some(s)) => Value::String(s),
            _ => Value::Null,
        },
    }
}

/// Blocking: call from `spawn_blocking`.
pub fn run(req: &DbRequest, url: &Url) -> Result<DbResult, String> {
    // A read-only transaction reads as of its start SCN, so a table created or altered
    // in the last second or two is rejected with ORA-01466. Retrying shortly fixes it.
    let mut attempt = 0;
    loop {
        match run_once(req, url) {
            Err(e) if !req.write && e.contains("ORA-01466") && attempt < 5 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(1000));
            }
            other => return other,
        }
    }
}

fn run_once(req: &DbRequest, url: &Url) -> Result<DbResult, String> {
    let sql = strip_statement(&req.query)?;
    let max_rows = req.max_rows.clamp(1, MAX_ROWS_HARD);
    let target = target_from_url(url)?;
    let err = |what: &str, e: oracle::Error| format!("{what}: {}", friendly(&e, url));

    let conn = oracle::Connector::new(&target.user, &target.password, &target.connect)
        .connect()
        .map_err(|e| err("No se pudo conectar a Oracle", e))?;
    // Needs client 18.1+; older clients simply keep the overall timeout.
    let _ = conn.set_call_timeout(Some(req.timeout));
    if !req.write {
        // First statement of the transaction: the server then refuses every write.
        conn.execute("SET TRANSACTION READ ONLY", &[])
            .map_err(|e| err("No se pudo activar el modo solo lectura", e))?;
    }

    let params = to_params(&req.params);
    let refs: Vec<&dyn ToSql> = params.iter().map(|p| &**p).collect();

    let plain = conn
        .statement(&sql)
        .build()
        .map_err(|e| err("Invalid SQL", e))?;
    if !plain.is_query() {
        if !req.write {
            return Err(
                "En modo lectura solo se permiten consultas que devuelven filas (usa SELECT)."
                    .into(),
            );
        }
        let mut stmt = plain;
        stmt.execute(&refs)
            .map_err(|e| err("Error ejecutando SQL", e))?;
        let affected = stmt
            .row_count()
            .map_err(|e| err("Error ejecutando SQL", e))? as usize;
        conn.commit().map_err(|e| err("No se pudo confirmar", e))?;
        return Ok(DbResult {
            affected_rows: Some(affected),
            ..DbResult::default()
        });
    }
    drop(plain);

    // Embedding the query also guarantees it is a plain SELECT.
    let wrapped = format!("SELECT * FROM (\n{sql}\n) WHERE ROWNUM <= {}", max_rows + 1);
    let mut stmt = conn
        .statement(&wrapped)
        .build()
        .map_err(|e| err("Invalid SQL", e))?;
    let rows = stmt
        .query(&refs)
        .map_err(|e| err("Error ejecutando SQL", e))?;
    let columns: Vec<String> = rows
        .column_info()
        .iter()
        .map(|c| c.name().to_string())
        .collect();
    let types: Vec<OracleType> = rows
        .column_info()
        .iter()
        .map(|c| c.oracle_type().clone())
        .collect();

    let mut out: Vec<Value> = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    for row in rows {
        let row = row.map_err(|e| err("Error leyendo filas", e))?;
        if out.len() >= max_rows {
            truncated = true;
            break;
        }
        let mut obj = serde_json::Map::new();
        for (i, name) in columns.iter().enumerate() {
            obj.insert(name.clone(), cell(&row, i, &types[i]));
        }
        let item = Value::Object(obj);
        bytes += item.to_string().len();
        if bytes > MAX_OUTPUT_BYTES {
            truncated = true;
            break;
        }
        out.push(item);
    }
    if req.write {
        conn.commit().map_err(|e| err("No se pudo confirmar", e))?;
    } else {
        let _ = conn.rollback();
    }
    Ok(DbResult {
        columns,
        rows: out,
        truncated,
        affected_rows: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn builds_the_connect_string_and_decodes_credentials() {
        let t = target_from_url(&url("oracle://app:p%40ss%3Aw@db.corp:1522/ORCLPDB1")).unwrap();
        assert_eq!(t.user, "app");
        assert_eq!(t.password, "p@ss:w");
        assert_eq!(t.connect, "db.corp:1522/ORCLPDB1");
        let t = target_from_url(&url("oracle://app:x@db.corp/SVC.corp?tls=true")).unwrap();
        assert_eq!(t.connect, "tcps://db.corp:1521/SVC.corp");
    }

    #[test]
    fn rejects_urls_without_user_or_service() {
        assert!(target_from_url(&url("oracle://db.corp:1521/SVC")).is_err());
        assert!(target_from_url(&url("oracle://u:p@db.corp:1521")).is_err());
        assert!(target_from_url(&url("oracle://u:p@db.corp:1521/SVC;DROP")).is_err());
    }

    #[test]
    fn numbers_stay_exact() {
        assert_eq!(number_json("42"), json!(42));
        assert_eq!(number_json("-7"), json!(-7));
        assert_eq!(number_json(".5"), json!(0.5));
        assert_eq!(number_json("12.50"), json!(12.5));
        // Too many digits for a double: keep the exact text.
        assert_eq!(
            number_json("12345678901234567890.123"),
            json!("12345678901234567890.123")
        );
    }

    #[test]
    fn missing_client_or_server_gives_an_error_without_the_password() {
        let u = url("oracle://app:hunter2secret@127.0.0.1:1/SVC");
        let req = DbRequest {
            engine: super::super::Engine::Oracle,
            query: "SELECT 1 FROM dual".into(),
            timeout: std::time::Duration::from_secs(3),
            ..DbRequest::default()
        };
        let e = run(&req, &u).unwrap_err();
        assert!(!e.contains("hunter2secret"), "{e}");
    }
}
