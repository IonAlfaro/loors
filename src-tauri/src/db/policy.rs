//! Connection policy for networked databases (PostgreSQL / MySQL).
//! Everything here is pure so it can be unit-tested without a server.

use reqwest::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    #[default]
    Sqlite,
    Postgres,
    Mysql,
    Oracle,
    Mssql,
}

impl Engine {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "sqlite" => Ok(Self::Sqlite),
            "postgres" | "postgresql" | "pg" => Ok(Self::Postgres),
            "mysql" | "mariadb" => Ok(Self::Mysql),
            "oracle" => Ok(Self::Oracle),
            "mssql" | "sqlserver" | "sql_server" => Ok(Self::Mssql),
            other => Err(format!(
                "Motor '{other}' no soportado (sqlite, postgres, mysql, oracle o mssql)."
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Oracle => "oracle",
            Self::Mssql => "mssql",
        }
    }
}

/// Parses the connection URL and checks that its scheme matches the engine.
pub fn parse_url(engine: Engine, raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(
            "The connection URL is missing. Store it in an environment variable: ${DB_URL}.".into(),
        );
    }
    let url = Url::parse(raw).map_err(|_| "The connection URL is not valid.".to_string())?;
    let ok = match engine {
        Engine::Postgres => matches!(url.scheme(), "postgres" | "postgresql"),
        Engine::Mysql => url.scheme() == "mysql",
        Engine::Oracle => url.scheme() == "oracle",
        Engine::Mssql => matches!(url.scheme(), "mssql" | "sqlserver"),
        Engine::Sqlite => false,
    };
    if !ok {
        return Err(format!(
            "El esquema de la URL ('{}') no corresponde al motor {}.",
            url.scheme(),
            engine.label()
        ));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("The connection URL does not specify the server.".into());
    }
    Ok(url)
}

/// `LOORS_DB_ALLOWED_HOSTS` (comma separated). Unset or empty means any host.
pub fn check_host_allowed(url: &Url, allowed: Option<&str>) -> Result<(), String> {
    let list: Vec<String> = allowed
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    if list.is_empty() {
        return Ok(());
    }
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if list.contains(&host) {
        Ok(())
    } else {
        Err(format!(
            "The server '{host}' is not in LOORS_DB_ALLOWED_HOSTS."
        ))
    }
}

/// `LOORS_DB_REQUIRE_TLS=1` refuses plaintext connections to non-loopback hosts.
pub fn check_tls_policy(engine: Engine, url: &Url, require: bool) -> Result<(), String> {
    if !require {
        return Ok(());
    }
    let host = url.host_str().unwrap_or("");
    if crate::email::is_loopback_host(host) {
        return Ok(());
    }
    let query = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.to_ascii_lowercase())
    };
    let secure = match engine {
        Engine::Postgres => matches!(
            query("sslmode").as_deref(),
            Some("require" | "verify-ca" | "verify-full")
        ),
        Engine::Mysql => matches!(query("require_ssl").as_deref(), Some("true" | "1")),
        Engine::Oracle => matches!(query("tls").as_deref(), Some("true" | "1")),
        // Encrypted unless the URL turns it off.
        Engine::Mssql => !matches!(query("encrypt").as_deref(), Some("off" | "false" | "no")),
        Engine::Sqlite => true,
    };
    if secure {
        Ok(())
    } else {
        Err(match engine {
            Engine::Postgres => {
                "LOORS_DB_REQUIRE_TLS: add ?sslmode=require to the URL.".to_string()
            }
            Engine::Oracle => {
                "LOORS_DB_REQUIRE_TLS: add ?tls=true to the URL (use the TCPS port).".to_string()
            }
            Engine::Mssql => "LOORS_DB_REQUIRE_TLS: remove encrypt=off from the URL.".to_string(),
            _ => "LOORS_DB_REQUIRE_TLS: add ?require_ssl=true to the URL.".to_string(),
        })
    }
}

/// Runs the checks that depend on environment variables.
pub fn validate_connection(engine: Engine, raw_url: &str) -> Result<Url, String> {
    let url = parse_url(engine, raw_url)?;
    check_host_allowed(
        &url,
        std::env::var("LOORS_DB_ALLOWED_HOSTS").ok().as_deref(),
    )?;
    let require_tls = std::env::var("LOORS_DB_REQUIRE_TLS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    check_tls_policy(engine, &url, require_tls)?;
    Ok(url)
}

/// Removes a trailing `;` and whitespace so the statement can be embedded in a wrapper.
pub fn strip_statement(sql: &str) -> Result<String, String> {
    let s = sql.trim().trim_end_matches(';').trim_end();
    if s.is_empty() {
        return Err("The SQL query is empty.".into());
    }
    Ok(s.to_string())
}

/// Hides the password if a driver error happens to echo it.
pub fn redact(message: &str, url: &Url) -> String {
    match url.password().filter(|p| !p.is_empty()) {
        Some(p) => message.replace(p, "***"),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_must_match_the_engine() {
        assert!(parse_url(Engine::Postgres, "postgres://u:p@db:5432/x").is_ok());
        assert!(parse_url(Engine::Postgres, "postgresql://db/x").is_ok());
        assert!(parse_url(Engine::Mysql, "mysql://u@db/x").is_ok());
        assert!(parse_url(Engine::Postgres, "mysql://db/x").is_err());
        assert!(parse_url(Engine::Mysql, "postgres://db/x").is_err());
        assert!(parse_url(Engine::Postgres, "").is_err());
        assert!(parse_url(Engine::Postgres, "http://evil/x").is_err());
        assert!(parse_url(Engine::Postgres, "no es una url").is_err());
    }

    #[test]
    fn errors_never_contain_the_connection_url() {
        let e = parse_url(Engine::Postgres, "mysql://user:secret@db/x").unwrap_err();
        assert!(!e.contains("secret"));
    }

    #[test]
    fn host_allowlist() {
        let url = parse_url(Engine::Postgres, "postgres://u@DB.corp/x").unwrap();
        assert!(check_host_allowed(&url, None).is_ok());
        assert!(check_host_allowed(&url, Some("")).is_ok());
        assert!(check_host_allowed(&url, Some("db.corp, other")).is_ok());
        assert!(check_host_allowed(&url, Some("other.corp")).is_err());
    }

    #[test]
    fn tls_policy_only_bites_when_enabled_and_remote() {
        let remote = parse_url(Engine::Postgres, "postgres://u@db.corp/x").unwrap();
        let secure = parse_url(Engine::Postgres, "postgres://u@db.corp/x?sslmode=require").unwrap();
        let local = parse_url(Engine::Postgres, "postgres://u@localhost/x").unwrap();
        assert!(check_tls_policy(Engine::Postgres, &remote, false).is_ok());
        assert!(check_tls_policy(Engine::Postgres, &remote, true).is_err());
        assert!(check_tls_policy(Engine::Postgres, &secure, true).is_ok());
        assert!(check_tls_policy(Engine::Postgres, &local, true).is_ok());
        let my = parse_url(Engine::Mysql, "mysql://u@db.corp/x").unwrap();
        let my_ok = parse_url(Engine::Mysql, "mysql://u@db.corp/x?require_ssl=true").unwrap();
        assert!(check_tls_policy(Engine::Mysql, &my, true).is_err());
        assert!(check_tls_policy(Engine::Mysql, &my_ok, true).is_ok());
    }

    #[test]
    fn statements_are_trimmed_for_wrapping_and_passwords_are_redacted() {
        assert_eq!(strip_statement("  SELECT 1 ;; \n").unwrap(), "SELECT 1");
        assert!(strip_statement(" ; ").is_err());
        let url = parse_url(Engine::Postgres, "postgres://u:hunter2@db/x").unwrap();
        assert_eq!(
            redact("auth failed for hunter2", &url),
            "auth failed for ***"
        );
    }

    #[test]
    fn oracle_urls_and_tls() {
        assert!(parse_url(Engine::Oracle, "oracle://u:p@db:1521/ORCLPDB1").is_ok());
        assert!(parse_url(Engine::Oracle, "postgres://db/x").is_err());
        let plain = parse_url(Engine::Oracle, "oracle://u@db.corp:1521/S").unwrap();
        let tls = parse_url(Engine::Oracle, "oracle://u@db.corp:2484/S?tls=true").unwrap();
        assert!(check_tls_policy(Engine::Oracle, &plain, true).is_err());
        assert!(check_tls_policy(Engine::Oracle, &tls, true).is_ok());
        assert_eq!(Engine::parse("Oracle").unwrap(), Engine::Oracle);
    }

    #[test]
    fn mssql_urls_and_tls() {
        assert!(parse_url(Engine::Mssql, "mssql://u:p@db:1433/Sales").is_ok());
        assert!(parse_url(Engine::Mssql, "sqlserver://u@db/Sales").is_ok());
        assert!(parse_url(Engine::Mssql, "oracle://u@db/S").is_err());
        let default = parse_url(Engine::Mssql, "mssql://u@db.corp/S").unwrap();
        let off = parse_url(Engine::Mssql, "mssql://u@db.corp/S?encrypt=off").unwrap();
        assert!(check_tls_policy(Engine::Mssql, &default, true).is_ok());
        assert!(check_tls_policy(Engine::Mssql, &off, true).is_err());
        assert_eq!(Engine::parse("SQLServer").unwrap(), Engine::Mssql);
    }

    #[test]
    fn engine_names() {
        assert_eq!(Engine::parse("PostgreSQL").unwrap(), Engine::Postgres);
        assert_eq!(Engine::parse("mariadb").unwrap(), Engine::Mysql);
        assert_eq!(Engine::parse("").unwrap(), Engine::Sqlite);
        assert!(Engine::parse("db2").is_err());
    }
}
