//! Microsoft SQL Server driver for the `database` node (TDS through `tiberius`).
//!
//! URL: `mssql://user:password@host:1433/database?encrypt=required&trust_server_certificate=false`.
//! Placeholders are `@P1`, `@P2`, ... SQL Server has no read-only session, so read mode runs
//! inside a transaction that is always rolled back and accepts a lone `SELECT`/`WITH`; give
//! the login only the permissions the workflow needs.

use super::policy::{redact, strip_statement};
use super::request::unique_columns;
use super::{DbRequest, DbResult, MAX_OUTPUT_BYTES, MAX_ROWS_HARD};
use futures_util::TryStreamExt;
use reqwest::Url;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, Query, Row};
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncWriteCompatExt;

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&raw[i + 1..i + 3], 16) {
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

/// Encrypted unless the URL explicitly says `encrypt=off` (or the host is the local machine).
pub(super) fn encryption_for(url: &Url) -> EncryptionLevel {
    let setting = url
        .query_pairs()
        .find(|(k, _)| k == "encrypt")
        .map(|(_, v)| v.to_ascii_lowercase());
    match setting.as_deref() {
        Some("off" | "false" | "no") => EncryptionLevel::Off,
        Some("strict") => EncryptionLevel::Strict,
        Some("required" | "true" | "yes" | "on") => EncryptionLevel::Required,
        _ => EncryptionLevel::Required,
    }
}

fn config_from_url(url: &Url) -> Result<Config, String> {
    let mut config = Config::new();
    config.host(url.host_str().unwrap_or_default());
    config.port(url.port().unwrap_or(1433));
    let database = url.path().trim_start_matches('/');
    if !database.is_empty() {
        config.database(percent_decode(database));
    }
    config.application_name("Loors");
    let user = percent_decode(url.username());
    if user.is_empty() {
        return Err("The SQL Server URL needs a user and a password (SQL authentication).".into());
    }
    config.authentication(AuthMethod::sql_server(
        user,
        percent_decode(url.password().unwrap_or("")),
    ));
    config.encryption(encryption_for(url));
    let trust = url.query_pairs().any(|(k, v)| {
        k == "trust_server_certificate"
            && matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes")
    });
    if trust {
        config.trust_cert();
    }
    Ok(config)
}

/// Read mode only lets a plain query through.
pub(super) fn is_read_statement(sql: &str) -> bool {
    let mut rest = sql.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("--") {
            rest = after
                .split_once('\n')
                .map_or("", |(_, tail)| tail)
                .trim_start();
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after
                .split_once("*/")
                .map_or("", |(_, tail)| tail)
                .trim_start();
        } else {
            break;
        }
    }
    let word: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    matches!(word.to_ascii_lowercase().as_str(), "select" | "with")
}

/// What follows the text, quoted name or comment that `sql` starts with, if it starts with one.
fn after_quoted(sql: &str) -> Option<&str> {
    if let Some(comment) = sql.strip_prefix("--") {
        return Some(comment.split_once('\n').map_or("", |(_, tail)| tail));
    }
    if sql.starts_with("/*") {
        // SQL Server nests comments.
        let (mut depth, mut rest) = (0usize, sql);
        while !rest.is_empty() {
            if let Some(tail) = rest.strip_prefix("/*") {
                (depth, rest) = (depth + 1, tail);
            } else if let Some(tail) = rest.strip_prefix("*/") {
                (depth, rest) = (depth - 1, tail);
                if depth == 0 {
                    break;
                }
            } else {
                rest = &rest[rest.chars().next().map_or(1, char::len_utf8)..];
            }
        }
        return Some(rest);
    }
    let close = match sql.chars().next()? {
        '[' => ']',
        quote @ ('\'' | '"') => quote,
        _ => return None,
    };
    let mut rest = &sql[1..];
    loop {
        rest = rest.split_once(close).map_or("", |(_, tail)| tail);
        // Doubled, it is part of the text.
        match rest.strip_prefix(close) {
            Some(tail) => rest = tail,
            None => return Some(rest),
        }
    }
}

/// T-SQL needs no `;` between statements, so `SELECT 1 DELETE FROM t COMMIT` would start like a
/// query and still write. Returns the first word a query cannot have. These are reserved words: a
/// column with such a name has to be written `[like this]`, which is not looked at.
pub(super) fn forbidden_word(sql: &str) -> Option<String> {
    const FORBIDDEN: &[&str] = &[
        "alter", "backup", "begin", "commit", "create", "dbcc", "delete", "deny", "drop", "exec",
        "execute", "grant", "insert", "into", "kill", "restore", "revoke", "rollback", "save",
        "shutdown", "truncate", "update",
    ];
    let mut rest = sql;
    while let Some(first) = rest.chars().next() {
        if let Some(tail) = after_quoted(rest) {
            rest = tail;
            continue;
        }
        let word_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$');
        if !word_char(first) {
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let end = rest.find(|c| !word_char(c)).unwrap_or(rest.len());
        let word = rest[..end].to_ascii_lowercase();
        if FORBIDDEN.contains(&word.as_str()) {
            return Some(word.to_uppercase());
        }
        rest = &rest[end..];
    }
    None
}

fn describe(e: &tiberius::error::Error, url: &Url) -> String {
    redact(&e.to_string(), url)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(2 + bytes.len() * 2);
    out.push_str("0x");
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn float(f: f64) -> Value {
    serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number)
}

/// Types that do not need the row (everything but dates and times).
pub(super) fn plain_value(data: &ColumnData<'_>) -> Option<Value> {
    Some(match data {
        ColumnData::U8(v) => json!(v),
        ColumnData::I16(v) => json!(v),
        ColumnData::I32(v) => json!(v),
        ColumnData::I64(v) => json!(v),
        ColumnData::F32(v) => v.map_or(Value::Null, |f| float(f64::from(f))),
        ColumnData::F64(v) => v.map_or(Value::Null, float),
        ColumnData::Bit(v) => json!(v),
        ColumnData::String(v) => json!(v.as_deref()),
        ColumnData::Guid(v) => json!(v.map(|g| g.to_string())),
        ColumnData::Binary(v) => json!(v.as_deref().map(hex)),
        // A decimal as text keeps every digit.
        ColumnData::Numeric(v) => json!(v.map(|n| n.to_string())),
        ColumnData::Xml(v) => json!(v.as_ref().map(|x| x.to_string())),
        _ => return None,
    })
}

fn cell(row: &Row, index: usize) -> Result<Value, String> {
    let data = row.get_column_data(index).map_err(|e| e.to_string())?;
    if let Some(value) = plain_value(data) {
        return Ok(value);
    }
    let text = |r: tiberius::Result<Option<String>>| {
        r.map(|v| v.map_or(Value::Null, Value::String))
            .map_err(|e| e.to_string())
    };
    match data {
        ColumnData::Date(_) => text(
            row.try_get::<chrono::NaiveDate, _>(index)
                .map(|v| v.map(|d| d.to_string())),
        ),
        ColumnData::Time(_) => text(
            row.try_get::<chrono::NaiveTime, _>(index)
                .map(|v| v.map(|t| t.to_string())),
        ),
        ColumnData::DateTimeOffset(_) => text(
            row.try_get::<chrono::DateTime<chrono::FixedOffset>, _>(index)
                .map(|v| v.map(|d| d.to_rfc3339())),
        ),
        _ => text(
            row.try_get::<chrono::NaiveDateTime, _>(index)
                .map(|v| v.map(|d| d.format("%Y-%m-%dT%H:%M:%S%.f").to_string())),
        ),
    }
}

fn bind_params<'a>(query: &mut Query<'a>, params: &'a [Value]) {
    for value in params {
        match value {
            Value::Null => query.bind(Option::<&str>::None),
            Value::Bool(b) => query.bind(*b),
            Value::Number(n) => match n.as_i64() {
                Some(i) => query.bind(i),
                None => query.bind(n.as_f64().unwrap_or(0.0)),
            },
            Value::String(s) => query.bind(s.as_str()),
            other => query.bind(other.to_string()),
        }
    }
}

pub async fn run(req: &DbRequest, url: &Url) -> Result<DbResult, String> {
    let sql = strip_statement(&req.query)?;
    if !req.write && !is_read_statement(&sql) {
        return Err("Read-only mode only allows SELECT or WITH queries.".into());
    }
    if let Some(word) = forbidden_word(&sql).filter(|_| !req.write) {
        return Err(format!(
            "Read-only mode allows one query and nothing else: {word} is not allowed (write a column with that name as [{word}])."
        ));
    }
    let max_rows = req.max_rows.clamp(1, MAX_ROWS_HARD);
    let config = config_from_url(url)?;
    let host = url.host_str().unwrap_or_default().to_string();
    let port = url.port().unwrap_or(1433);
    let tcp = tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "Timed out connecting to SQL Server.".to_string())?
    .map_err(|e| {
        format!(
            "Could not connect to SQL Server: {}",
            redact(&e.to_string(), url)
        )
    })?;
    let _ = tcp.set_nodelay(true);
    let mut client = tokio::time::timeout(
        Duration::from_secs(15),
        Client::connect(config, tcp.compat_write()),
    )
    .await
    .map_err(|_| "SQL Server login timed out.".to_string())?
    .map_err(|e| format!("Could not connect to SQL Server: {}", describe(&e, url)))?;

    let err = |what: &str, e: tiberius::error::Error| format!("{what}: {}", describe(&e, url));
    let lock_ms = req.timeout.as_millis().max(1000);
    // Without a row limit, leaving a large result halfway means reading the rest of it first.
    let row_limit = match req.write {
        true => String::new(),
        false => format!("; SET ROWCOUNT {}", max_rows + 1),
    };
    client
        .simple_query(format!("SET LOCK_TIMEOUT {lock_ms}{row_limit}"))
        .await
        .map_err(|e| err("Could not configure the session", e))?
        .into_results()
        .await
        .map_err(|e| err("Could not configure the session", e))?;
    client
        .simple_query("BEGIN TRANSACTION")
        .await
        .map_err(|e| err("Could not open the transaction", e))?
        .into_results()
        .await
        .map_err(|e| err("Could not open the transaction", e))?;

    let outcome = run_query(&mut client, req, url, &sql, max_rows).await;
    // Read mode never keeps anything; write mode keeps it only when the statement succeeded.
    let end = if req.write && outcome.is_ok() {
        "COMMIT"
    } else {
        "ROLLBACK"
    };
    let ended = match client.simple_query(end).await {
        Ok(stream) => stream.into_results().await.map(|_| ()),
        Err(e) => Err(e),
    };
    let result = outcome?;
    if req.write {
        ended.map_err(|e| err("Could not commit", e))?;
    }
    Ok(result)
}

async fn run_query(
    client: &mut Client<tokio_util::compat::Compat<TcpStream>>,
    req: &DbRequest,
    url: &Url,
    sql: &str,
    max_rows: usize,
) -> Result<DbResult, String> {
    let err = |what: &str, e: tiberius::error::Error| format!("{what}: {}", describe(&e, url));
    let mut query = Query::new(sql.to_string());
    bind_params(&mut query, &req.params);
    let mut stream = query
        .query(client)
        .await
        .map_err(|e| err("Could not run the SQL", e))?;
    // Asked of the result and not of its first row: a query that finds nothing has columns too.
    let columns = unique_columns(
        stream
            .columns()
            .await
            .map_err(|e| err("Could not run the SQL", e))?
            .unwrap_or_default()
            .iter()
            .map(|c| c.name().to_string())
            .collect(),
    );
    let mut stream = stream.into_row_stream();
    let mut rows: Vec<Value> = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    while let Some(row) = stream
        .try_next()
        .await
        .map_err(|e| err("Could not read the rows", e))?
    {
        if rows.len() >= max_rows {
            truncated = true;
            break;
        }
        let mut object = Map::new();
        for (i, name) in columns.iter().enumerate() {
            object.insert(name.clone(), cell(&row, i)?);
        }
        let value = Value::Object(object);
        bytes += value.to_string().len();
        if bytes > MAX_OUTPUT_BYTES {
            truncated = true;
            break;
        }
        rows.push(value);
    }
    drop(stream);

    // INSERT/UPDATE/DELETE return no rows: report how many were touched.
    let affected_rows = if columns.is_empty() && req.write {
        let counted = client
            .simple_query("SELECT @@ROWCOUNT AS n")
            .await
            .map_err(|e| err("Error reading the result", e))?
            .into_first_result()
            .await
            .map_err(|e| err("Error reading the result", e))?;
        counted
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            .map(|n| n.max(0) as usize)
    } else {
        None
    };
    if columns.is_empty() && !req.write {
        return Err("In read mode only queries that return rows are allowed.".into());
    }
    Ok(DbResult {
        columns,
        rows,
        truncated,
        affected_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_become_connection_settings() {
        let url = Url::parse("mssql://sa:p%40ss@db.corp:1444/Sales?trust_server_certificate=true")
            .unwrap();
        assert_eq!(percent_decode(url.password().unwrap()), "p@ss");
        assert!(config_from_url(&url).is_ok());
        assert!(config_from_url(&Url::parse("mssql://db.corp/Sales").unwrap()).is_err());
    }

    #[test]
    fn encryption_is_on_unless_turned_off() {
        let level = |u: &str| encryption_for(&Url::parse(u).unwrap());
        assert_eq!(level("mssql://u@h/d"), EncryptionLevel::Required);
        assert_eq!(level("mssql://u@h/d?encrypt=off"), EncryptionLevel::Off);
        assert_eq!(
            level("mssql://u@h/d?encrypt=strict"),
            EncryptionLevel::Strict
        );
    }

    #[test]
    fn read_mode_accepts_only_queries() {
        assert!(is_read_statement("SELECT 1"));
        assert!(is_read_statement(
            "  -- latest\n with x as (select 1) select * from x"
        ));
        assert!(is_read_statement("/* c */ select 1"));
        assert!(!is_read_statement("DELETE FROM t"));
        assert!(!is_read_statement("EXEC sp_who"));
        assert!(!is_read_statement("UPDATE t SET a = 1"));
        assert!(!is_read_statement(""));
    }

    #[test]
    fn a_query_cannot_carry_another_statement() {
        for (sql, word) in [
            ("SELECT 1 DELETE FROM t COMMIT", "DELETE"),
            ("select 1 commit", "COMMIT"),
            ("SELECT * INTO copy FROM t", "INTO"),
            ("SELECT 1 /* a */exec sp_who", "EXEC"),
            ("SELECT 'it''s'; UPDATE t SET a = 1", "UPDATE"),
            ("SELECT 1 /* /* */ ' */ DELETE FROM t --'", "DELETE"),
            ("SELECT 1 AS [a]]'] DELETE FROM t --'", "DELETE"),
        ] {
            assert_eq!(forbidden_word(sql).as_deref(), Some(word), "{sql}");
        }
        for sql in [
            "SELECT [update], \"delete\", 'drop' FROM t -- commit",
            "SELECT updated_at, @insert FROM #create /* exec */",
            "SELECT a FROM t INNER MERGE JOIN u ON t.id = u.id",
            "SELECT 'unclosed delete",
        ] {
            assert_eq!(forbidden_word(sql), None, "{sql}");
        }
    }

    #[test]
    fn values_are_rendered_as_json() {
        assert_eq!(plain_value(&ColumnData::I32(Some(7))), Some(json!(7)));
        assert_eq!(plain_value(&ColumnData::I32(None)), Some(Value::Null));
        assert_eq!(plain_value(&ColumnData::Bit(Some(true))), Some(json!(true)));
        assert_eq!(
            plain_value(&ColumnData::String(Some("hola".into()))),
            Some(json!("hola"))
        );
        assert_eq!(
            plain_value(&ColumnData::Binary(Some(vec![0xAB, 0x01].into()))),
            Some(json!("0xab01"))
        );
        assert_eq!(
            plain_value(&ColumnData::F64(Some(f64::NAN))),
            Some(Value::Null)
        );
        assert_eq!(plain_value(&ColumnData::Date(None)), None);
    }

    #[test]
    fn percent_escapes_are_decoded() {
        assert_eq!(percent_decode("a%2Fb%20c"), "a/b c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }
}
