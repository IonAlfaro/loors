//! Loors servers this app can work with.
//!
//! `servers.json` holds their names and addresses; each token is in the system credential store
//! and is only ever sent from here, never handed to the interface. A server is reached over
//! https, or over plain http on this machine only (an SSH tunnel, a local container).

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub url: String,
    /// `test` or `production`.
    pub environment: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCheck {
    pub version: String,
    pub same_version: bool,
    pub role: String,
    pub principal: String,
}

fn path() -> PathBuf {
    std::env::var_os("LOORS_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("loors")
        })
        .join("servers.json")
}

static LOCK: Mutex<()> = Mutex::new(());

fn token_key(id: &str) -> String {
    format!("server:{id}")
}

pub fn list() -> Result<Vec<Server>, String> {
    let raw = match std::fs::read_to_string(path()) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Cannot read servers.json: {e}")),
    };
    serde_json::from_str(&raw).map_err(|e| format!("servers.json is not valid: {e}"))
}

fn write(servers: &[Server]) -> Result<(), String> {
    let path = path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_vec_pretty(servers).map_err(|e| e.to_string())?;
    crate::safe_write::replace_file(&path, &raw).map_err(|e| e.to_string())
}

/// The address without a trailing slash, or why it cannot be used.
fn checked_url(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "Write the address as https://host[:port]")?;
    let host = url.host_str().unwrap_or("");
    let allowed =
        url.scheme() == "https" || (url.scheme() == "http" && crate::email::is_loopback_host(host));
    if !allowed {
        return Err("A server on another machine needs an https address".into());
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
        return Err("The address must not carry credentials or parameters".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        // A redirect could carry the token somewhere else.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())
}

pub(crate) async fn probe(url: &str, token: &str) -> Result<ServerCheck, String> {
    let client = client()?;
    let health: Value = client
        .get(format!("{url}/api/health"))
        .send()
        .await
        .map_err(|e| format!("Could not reach the server: {e}"))?
        .json()
        .await
        .map_err(|_| "That address does not answer like a Loors server")?;
    let version = health
        .get("version")
        .and_then(Value::as_str)
        .filter(|_| health.get("mode").and_then(Value::as_str) == Some("headless"))
        .ok_or("That address does not answer like a Loors server")?
        .to_string();
    let response = client
        .post(format!("{url}/api/auth/verify"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Could not reach the server: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "The server did not accept the token ({}): if it expired or was revoked, pair again",
            response.status()
        ));
    }
    let who: Value = response.json().await.map_err(|e| e.to_string())?;
    let text = |key: &str| {
        who.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Ok(ServerCheck {
        same_version: version == env!("CARGO_PKG_VERSION"),
        version,
        role: text("role"),
        principal: text("principal"),
    })
}

/// This computer's name, so the server can tell a person's devices apart.
fn device_name() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Exchanges the code `loors server enroll` printed for a token of this app's own.
pub(crate) async fn redeem(url: &str, code: &str) -> Result<String, String> {
    let answer: Value = client()?
        .post(format!("{url}/api/enroll"))
        .json(&serde_json::json!({ "code": code, "device": device_name() }))
        .send()
        .await
        .map_err(|e| format!("Could not reach the server: {e}"))?
        .json()
        .await
        .map_err(|_| "That address does not answer like a Loors server")?;
    answer
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            "The server did not accept the code: it works once and expires after a few minutes"
                .into()
        })
}

/// Adds or replaces a server once it has accepted the credential: a token, or a pairing code.
pub async fn add(mut server: Server, token: String) -> Result<ServerCheck, String> {
    if !crate::secrets::is_name(&server.id) {
        return Err("A server id is letters, digits, '-' or '_'".into());
    }
    if !matches!(server.environment.as_str(), "test" | "production") {
        return Err("environment must be test or production".into());
    }
    server.url = checked_url(&server.url)?;
    if server.name.trim().is_empty() {
        server.name = server.id.clone();
    }
    let mut token = token.trim().to_string();
    // A token has at least 32 characters; anything shorter is a pairing code.
    if token.len() < 32 {
        token = redeem(&server.url, &token).await?;
    }
    let check = probe(&server.url, &token).await?;
    if !crate::secrets::store::write(&token_key(&server.id), &token) {
        return Err("The system credential store did not accept the token".into());
    }
    let _guard = LOCK.lock().map_err(|_| "servers lock unavailable")?;
    let mut servers = list()?;
    servers.retain(|s| s.id != server.id);
    servers.push(server);
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    write(&servers)?;
    Ok(check)
}

pub async fn test(id: &str) -> Result<ServerCheck, String> {
    let server = list()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("No server named '{id}'"))?;
    let token = crate::secrets::store::read(&token_key(id))
        .ok_or("The token of this server is not in the credential store: add it again")?;
    probe(&server.url, &token).await
}

/// Runs one publishing command on a saved server with its stored token.
pub async fn call(id: &str, command: &str, mut args: Value) -> Result<Value, String> {
    if !matches!(
        command,
        "list_deployments"
            | "publish_deployment"
            | "activate_deployment"
            | "pause_deployment"
            | "delete_deployment"
            | "compare_deployment"
            | "list_runs"
            | "get_run_events"
            | "list_pending_gates"
            | "resolve_human_gate"
            | "list_secrets"
            | "set_secret"
            | "delete_secret"
            | "list_connections"
            | "save_connection"
            | "delete_connection"
            | "authorize_connection_start"
            | "authorize_connection_poll"
    ) {
        return Err("Not a publishing command".into());
    }
    // The server does not have this machine's files: send the sub-workflows inside the graph.
    if command == "publish_deployment" {
        if let Some(graph) = args.get_mut("graph") {
            crate::engine::subflows::embed(graph)?;
        }
    }
    let server = list()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("No server named '{id}'"))?;
    let token = crate::secrets::store::read(&token_key(id))
        .ok_or("The token of this server is not in the credential store: add it again")?;
    let response = client()?
        .post(format!("{}/api/rpc/{command}", server.url))
        .bearer_auth(token)
        .json(&args)
        .send()
        .await
        .map_err(|e| format!("Could not reach the server: {e}"))?;
    let status = response.status();
    let mut answer: Value = response
        .json()
        .await
        .map_err(|_| format!("The server answered {status}"))?;
    if !status.is_success() || answer.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(answer
            .get("error")
            .and_then(Value::as_str)
            .map_or_else(|| format!("The server answered {status}"), str::to_string));
    }
    Ok(answer["data"].take())
}

pub fn delete(id: &str) -> Result<(), String> {
    let _guard = LOCK.lock().map_err(|_| "servers lock unavailable")?;
    let mut servers = list()?;
    servers.retain(|s| s.id != id);
    write(&servers)?;
    crate::secrets::store::remove(&token_key(id));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_machine() {
        assert_eq!(
            checked_url("https://loors.example.com/").unwrap(),
            "https://loors.example.com"
        );
        assert!(checked_url("http://127.0.0.1:7700").is_ok());
        assert!(checked_url("http://10.0.0.5:7700").is_err());
        assert!(checked_url("https://user:pass@example.com").is_err());
        assert!(checked_url("file:///etc/passwd").is_err());
    }
}
