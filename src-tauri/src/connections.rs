//! OAuth 2.0 connections: a named identity that workflow nodes can use without ever holding its token.
//!
//! A connection is configuration (`connections.json`, no secrets in it: the client secret is an
//! `${ENV_VAR}` reference) plus a token the server obtains and refreshes on its own. A node names
//! the connection (`connection: "ms365"`) and the server adds the `Authorization` header, but only
//! for the hosts the connection is allowed to talk to, so a workflow cannot send the token to
//! another server.
//!
//! Grants: `client_credentials` (service identity) and `device_code` (a person authorizes once on
//! another device; the refresh token then keeps the connection alive). Refresh tokens are kept in
//! the operating system credential store when there is one; there is no plaintext fallback, so on
//! platforms without a store they live in memory and the person authorizes again after a restart.
//! Refreshing is single-flight per connection, which matters because providers rotate refresh
//! tokens: two simultaneous refreshes would invalidate each other.

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const REFRESH_MARGIN_SECS: u64 = 60;
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    pub id: String,
    /// `ms365` or `google` fill in endpoints, scope and allowed hosts.
    pub preset: String,
    /// `client_credentials` or `device_code`.
    pub grant: String,
    /// Microsoft tenant (id, domain, `organizations` or `common`); `ms365` only.
    pub tenant: String,
    pub token_url: String,
    pub device_url: String,
    pub client_id: String,
    /// `${ENV_VAR}` reference; a literal secret is refused.
    pub client_secret: String,
    pub scope: String,
    /// Hosts the token may be sent to: `graph.microsoft.com` or `*.googleapis.com`.
    pub allowed_hosts: Vec<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("LOORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
}

fn config_path() -> PathBuf {
    data_dir().join("connections.json")
}

fn is_env_reference(value: &str) -> bool {
    let inner = value.strip_prefix("${").and_then(|v| v.strip_suffix('}'));
    inner.is_some_and(|name| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

fn host_matches(pattern: &str, host: &str) -> bool {
    let (pattern, host) = (
        pattern.trim().to_ascii_lowercase(),
        host.to_ascii_lowercase(),
    );
    match pattern.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(&format!(".{suffix}")),
        None => pattern == host,
    }
}

impl Connection {
    /// Fills endpoints and defaults from the preset and checks everything that can be checked offline.
    pub fn resolved(mut self) -> Result<Self, String> {
        let id_ok = !self.id.is_empty()
            && self.id.len() <= 40
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !id_ok {
            return Err("Connection id must be 1-40 characters of a-z, 0-9, '-' or '_'".into());
        }
        match self.preset.trim().to_ascii_lowercase().as_str() {
            "" => {}
            "ms365" => {
                let tenant = if self.tenant.trim().is_empty() {
                    "organizations".to_string()
                } else {
                    self.tenant.trim().to_string()
                };
                if !tenant
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                {
                    return Err("Invalid Microsoft tenant".into());
                }
                let base = format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0");
                if self.token_url.is_empty() {
                    self.token_url = format!("{base}/token");
                }
                if self.device_url.is_empty() {
                    self.device_url = format!("{base}/devicecode");
                }
                if self.scope.is_empty() {
                    self.scope = if self.grant == "device_code" {
                        "offline_access https://graph.microsoft.com/.default".into()
                    } else {
                        "https://graph.microsoft.com/.default".into()
                    };
                }
                if self.allowed_hosts.is_empty() {
                    self.allowed_hosts = vec!["graph.microsoft.com".into()];
                }
            }
            "google" => {
                if self.token_url.is_empty() {
                    self.token_url = "https://oauth2.googleapis.com/token".into();
                }
                if self.device_url.is_empty() {
                    self.device_url = "https://oauth2.googleapis.com/device/code".into();
                }
                if self.allowed_hosts.is_empty() {
                    self.allowed_hosts = vec!["*.googleapis.com".into()];
                }
            }
            other => return Err(format!("Unknown preset '{other}' (ms365, google)")),
        }
        if self.grant.is_empty() {
            self.grant = "client_credentials".into();
        }
        if !matches!(self.grant.as_str(), "client_credentials" | "device_code") {
            return Err("grant must be client_credentials or device_code".into());
        }
        if self.client_id.trim().is_empty() {
            return Err("A connection needs a clientId".into());
        }
        if !self.client_secret.is_empty() && !is_env_reference(&self.client_secret) {
            return Err(
                "clientSecret must be an ${ENV_VAR} reference, never the secret itself".into(),
            );
        }
        if self.grant == "client_credentials" && self.client_secret.is_empty() {
            return Err("client_credentials needs a clientSecret (${ENV_VAR})".into());
        }
        let url_ok = |raw: &str| {
            Url::parse(raw).is_ok_and(|u| {
                u.scheme() == "https"
                    || (u.scheme() == "http"
                        && crate::email::is_loopback_host(u.host_str().unwrap_or("")))
            })
        };
        if !url_ok(&self.token_url) {
            return Err("tokenUrl must be an https URL".into());
        }
        if self.grant == "device_code" && !url_ok(&self.device_url) {
            return Err("deviceUrl must be an https URL for the device_code grant".into());
        }
        if self.allowed_hosts.is_empty()
            || self
                .allowed_hosts
                .iter()
                .any(|h| h.trim().is_empty() || h.contains('/') || h.trim() == "*")
        {
            return Err(
                "allowedHosts must list the hosts the token may be sent to (no bare '*')".into(),
            );
        }
        Ok(self)
    }

    fn allows(&self, url: &Url) -> bool {
        url.host_str()
            .is_some_and(|host| self.allowed_hosts.iter().any(|p| host_matches(p, host)))
    }

    fn secret(&self) -> String {
        if self.client_secret.is_empty() {
            String::new()
        } else {
            crate::engine::executor::expand_env_vars(&self.client_secret)
        }
    }
}

pub fn load_connections() -> Result<Vec<Connection>, String> {
    let raw = match std::fs::read_to_string(config_path()) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Cannot read connections.json: {e}")),
    };
    serde_json::from_str(&raw).map_err(|e| format!("connections.json is not valid: {e}"))
}

static CONFIG_LOCK: Mutex<()> = Mutex::new(());

fn write_connections(list: &[Connection]) -> Result<(), String> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

pub fn save_connection(connection: Connection) -> Result<Connection, String> {
    let connection = connection.resolved()?;
    let _guard = CONFIG_LOCK
        .lock()
        .map_err(|_| "connections lock unavailable")?;
    let mut list = load_connections()?;
    list.retain(|c| c.id != connection.id);
    list.push(connection.clone());
    list.sort_by(|a, b| a.id.cmp(&b.id));
    write_connections(&list)?;
    forget(&connection.id);
    Ok(connection)
}

pub fn delete_connection(id: &str) -> Result<bool, String> {
    let _guard = CONFIG_LOCK
        .lock()
        .map_err(|_| "connections lock unavailable")?;
    let mut list = load_connections()?;
    let before = list.len();
    list.retain(|c| c.id != id);
    if list.len() == before {
        return Ok(false);
    }
    write_connections(&list)?;
    forget(id);
    persist::remove(id);
    Ok(true)
}

#[derive(Default)]
struct TokenState {
    access_token: String,
    expires_at: u64,
    refresh_token: Option<String>,
    /// Loaded the saved refresh token from the credential store already.
    restored: bool,
}

struct Slot {
    state: tokio::sync::Mutex<TokenState>,
}

static SLOTS: Mutex<Option<HashMap<String, Arc<Slot>>>> = Mutex::new(None);
static PENDING_DEVICE: Mutex<Option<HashMap<String, PendingDevice>>> = Mutex::new(None);

fn slot(id: &str) -> Arc<Slot> {
    let mut guard = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(HashMap::new)
        .entry(id.to_string())
        .or_insert_with(|| {
            Arc::new(Slot {
                state: tokio::sync::Mutex::new(TokenState::default()),
            })
        })
        .clone()
}

fn forget(id: &str) {
    if let Ok(mut guard) = SLOTS.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(id);
        }
    }
    if let Ok(mut guard) = PENDING_DEVICE.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(id);
        }
    }
}

/// Refresh tokens in the OS credential store (never a plaintext file).
mod persist {
    #[cfg(all(not(test), windows))]
    pub fn write(id: &str, token: &str) {
        let _ = crate::native_credentials::windows::write(
            &format!("loors-connection:{id}"),
            token.as_bytes(),
        );
    }
    #[cfg(all(not(test), windows))]
    pub fn read(id: &str) -> Option<String> {
        crate::native_credentials::windows::read(&format!("loors-connection:{id}"))
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
    }
    #[cfg(all(not(test), windows))]
    pub fn remove(id: &str) {
        let _ = crate::native_credentials::windows::remove(&format!("loors-connection:{id}"));
    }
    #[cfg(all(not(test), target_os = "macos"))]
    pub fn write(id: &str, token: &str) {
        let _ = crate::native_credentials::macos::write("loors-connections", id, token.as_bytes());
    }
    #[cfg(all(not(test), target_os = "macos"))]
    pub fn read(id: &str) -> Option<String> {
        crate::native_credentials::macos::read("loors-connections", id)
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
    }
    #[cfg(all(not(test), target_os = "macos"))]
    pub fn remove(id: &str) {
        let _ = crate::native_credentials::macos::remove("loors-connections", id);
    }
    #[cfg(any(test, not(any(windows, target_os = "macos"))))]
    pub fn write(_id: &str, _token: &str) {}
    #[cfg(any(test, not(any(windows, target_os = "macos"))))]
    pub fn read(_id: &str) -> Option<String> {
        None
    }
    #[cfg(any(test, not(any(windows, target_os = "macos"))))]
    pub fn remove(_id: &str) {}
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .user_agent("loors-studio/0.1")
        .build()
        .map_err(|e| e.to_string())
}

/// Posts a form to a token endpoint and returns the JSON answer. Errors never echo the form.
async fn token_request(url: &str, form: &[(&str, String)]) -> Result<Value, String> {
    let response = http_client()?
        .post(url)
        .form(form)
        .send()
        .await
        .map_err(|e| format!("Token endpoint unreachable: {e}"))?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if status.is_success() && body.get("access_token").is_some() {
        return Ok(body);
    }
    let error = body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("request failed");
    let detail = body
        .get("error_description")
        .and_then(Value::as_str)
        .unwrap_or("");
    Err(format!(
        "{error}{}{}",
        if detail.is_empty() { "" } else { ": " },
        detail.lines().next().unwrap_or("")
    ))
}

fn apply_token(state: &mut TokenState, id: &str, body: &Value) {
    state.access_token = body
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let lifetime = body
        .get("expires_in")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(3600);
    state.expires_at = now_secs() + lifetime;
    if let Some(refresh) = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    {
        state.refresh_token = Some(refresh.to_string());
        persist::write(id, refresh);
    }
}

fn base_form(connection: &Connection) -> Vec<(&'static str, String)> {
    let mut form = vec![("client_id", connection.client_id.clone())];
    let secret = connection.secret();
    if !secret.is_empty() {
        form.push(("client_secret", secret));
    }
    form
}

async fn obtain(connection: &Connection, state: &mut TokenState) -> Result<(), String> {
    if !state.restored {
        state.restored = true;
        if connection.grant == "device_code" && state.refresh_token.is_none() {
            state.refresh_token = persist::read(&connection.id);
        }
    }
    let mut form = base_form(connection);
    if let Some(refresh) = state.refresh_token.clone() {
        form.push(("grant_type", "refresh_token".into()));
        form.push(("refresh_token", refresh));
        if !connection.scope.is_empty() {
            form.push(("scope", connection.scope.clone()));
        }
        match token_request(&connection.token_url, &form).await {
            Ok(body) => {
                apply_token(state, &connection.id, &body);
                return Ok(());
            }
            Err(err) if connection.grant == "device_code" => {
                // The refresh token was revoked or expired: only a new authorization helps.
                state.refresh_token = None;
                persist::remove(&connection.id);
                return Err(format!(
                    "Connection '{}' needs to be authorized again ({err})",
                    connection.id
                ));
            }
            Err(_) => form.truncate(base_form(connection).len()),
        }
    }
    if connection.grant == "device_code" {
        return Err(format!(
            "Connection '{}' has not been authorized yet",
            connection.id
        ));
    }
    form.push(("grant_type", "client_credentials".into()));
    if !connection.scope.is_empty() {
        form.push(("scope", connection.scope.clone()));
    }
    let body = token_request(&connection.token_url, &form)
        .await
        .map_err(|e| format!("Connection '{}' could not get a token: {e}", connection.id))?;
    apply_token(state, &connection.id, &body);
    Ok(())
}

/// The `Authorization` header value for a request to `url`, refreshing the token if needed.
/// `Ok(None)` when the connection is not allowed to talk to that host.
pub async fn authorization_for(id: &str, url: &Url) -> Result<Option<String>, String> {
    let connection = load_connections()?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("No connection named '{id}'"))?;
    if !connection.allows(url) {
        return Ok(None);
    }
    Ok(Some(format!("Bearer {}", access_token(&connection).await?)))
}

/// A valid access token for a mail server (XOAUTH2). The connection must list `host`
/// in `allowedHosts`, exactly like it must for an HTTP host.
pub async fn access_token_for_host(id: &str, host: &str) -> Result<String, String> {
    let connection = load_connections()?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("No connection named '{id}'"))?;
    let url =
        Url::parse(&format!("https://{host}/")).map_err(|_| format!("Invalid host '{host}'"))?;
    if !connection.allows(&url) {
        return Err(format!(
            "Connection '{id}' is not allowed to send its token to {host}; add it to allowedHosts"
        ));
    }
    access_token(&connection).await
}

async fn access_token(connection: &Connection) -> Result<String, String> {
    let slot = slot(&connection.id);
    // One caller at a time per connection: the others wait and then find a fresh token.
    let mut state = slot.state.lock().await;
    if state.access_token.is_empty() || state.expires_at <= now_secs() + REFRESH_MARGIN_SECS {
        obtain(connection, &mut state).await?;
    }
    Ok(state.access_token.clone())
}

/// Drops the cached access token (the provider answered 401), keeping the refresh token.
pub async fn invalidate(id: &str) {
    let slot = slot(id);
    let mut state = slot.state.lock().await;
    state.access_token.clear();
    state.expires_at = 0;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    #[serde(flatten)]
    pub connection: Connection,
    /// `ready`, `needs_authorization` or `error`.
    pub status: String,
}

pub async fn list_status() -> Result<Vec<ConnectionStatus>, String> {
    let mut out = Vec::new();
    for connection in load_connections()? {
        let slot = slot(&connection.id);
        let mut state = slot.state.lock().await;
        if connection.grant == "device_code" && !state.restored {
            state.restored = true;
            state.refresh_token = persist::read(&connection.id);
        }
        let status = match connection.grant.as_str() {
            "device_code" if state.refresh_token.is_none() && state.access_token.is_empty() => {
                "needs_authorization"
            }
            _ => "ready",
        };
        out.push(ConnectionStatus {
            connection,
            status: status.into(),
        });
    }
    Ok(out)
}

struct PendingDevice {
    device_code: String,
    expires_at: u64,
    interval: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAuthorization {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

/// Step 1 of the device-code grant: returns the code the person types at the verification page.
pub async fn authorize_start(id: &str) -> Result<DeviceAuthorization, String> {
    let connection = load_connections()?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("No connection named '{id}'"))?;
    if connection.grant != "device_code" {
        return Err("Only device_code connections are authorized by a person".into());
    }
    let mut form = vec![("client_id", connection.client_id.clone())];
    if !connection.scope.is_empty() {
        form.push(("scope", connection.scope.clone()));
    }
    let response = http_client()?
        .post(&connection.device_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("Device endpoint unreachable: {e}"))?;
    let body: Value = response
        .json()
        .await
        .map_err(|e| format!("Device endpoint answered with something unexpected: {e}"))?;
    let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_string);
    let (Some(device_code), Some(user_code)) = (text("device_code"), text("user_code")) else {
        return Err(format!(
            "Device authorization refused: {}",
            body.get("error")
                .and_then(Value::as_str)
                .unwrap_or("no device code in the answer")
        ));
    };
    let verification_uri = text("verification_uri")
        .or_else(|| text("verification_url"))
        .unwrap_or_default();
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(900);
    let interval = body
        .get("interval")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 60);
    let mut guard = PENDING_DEVICE
        .lock()
        .map_err(|_| "pending lock unavailable")?;
    guard.get_or_insert_with(HashMap::new).insert(
        id.to_string(),
        PendingDevice {
            device_code,
            expires_at: now_secs() + expires_in,
            interval,
        },
    );
    Ok(DeviceAuthorization {
        user_code,
        verification_uri,
        expires_in,
        interval,
    })
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePoll {
    Pending { interval: u64 },
    Authorized,
}

/// Step 2: asks the provider whether the person has approved. Call it every `interval` seconds.
pub async fn authorize_poll(id: &str) -> Result<DevicePoll, String> {
    let connection = load_connections()?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("No connection named '{id}'"))?;
    let (device_code, interval) = {
        let guard = PENDING_DEVICE
            .lock()
            .map_err(|_| "pending lock unavailable")?;
        let pending = guard
            .as_ref()
            .and_then(|m| m.get(id))
            .ok_or("No authorization in progress: start one first")?;
        if pending.expires_at <= now_secs() {
            return Err("The code expired: start the authorization again".into());
        }
        (pending.device_code.clone(), pending.interval)
    };
    let mut form = base_form(&connection);
    form.push(("grant_type", DEVICE_CODE_GRANT.to_string()));
    form.push(("device_code", device_code));
    match token_request(&connection.token_url, &form).await {
        Ok(body) => {
            let slot = slot(id);
            let mut state = slot.state.lock().await;
            state.restored = true;
            apply_token(&mut state, id, &body);
            if let Ok(mut guard) = PENDING_DEVICE.lock() {
                if let Some(map) = guard.as_mut() {
                    map.remove(id);
                }
            }
            Ok(DevicePoll::Authorized)
        }
        Err(err) if err.starts_with("authorization_pending") => {
            Ok(DevicePoll::Pending { interval })
        }
        Err(err) if err.starts_with("slow_down") => {
            if let Ok(mut guard) = PENDING_DEVICE.lock() {
                if let Some(pending) = guard.as_mut().and_then(|m| m.get_mut(id)) {
                    pending.interval = (pending.interval + 5).min(60);
                }
            }
            Ok(DevicePoll::Pending {
                interval: interval + 5,
            })
        }
        Err(err) => Err(format!("Authorization failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type Script = Arc<dyn Fn(&str, &str, usize) -> (u16, Value) + Send + Sync>;

    /// A token endpoint answering from a script `(path, form body, request number)`.
    async fn token_server(script: Script) -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (counter, log) = (count.clone(), seen.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (counter, log, script) = (counter.clone(), log.clone(), script.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let mut read = 0;
                    loop {
                        let n = socket.read(&mut buf[read..]).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        read += n;
                        let text = String::from_utf8_lossy(&buf[..read]).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let length = text[..split]
                                .to_ascii_lowercase()
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if read >= split + 4 + length {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buf[..read]).to_string();
                    let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                    log.lock().unwrap().push(format!("{path} {body}"));
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    let (status, json) = script(&path, &body, n);
                    let payload = json.to_string();
                    let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base, count, seen)
    }

    fn connection(base: &str, grant: &str) -> Connection {
        Connection {
            id: "test-conn".into(),
            grant: grant.into(),
            token_url: format!("{base}/token"),
            device_url: format!("{base}/device"),
            client_id: "client-1".into(),
            client_secret: "${LOORS_TEST_CONN_SECRET}".into(),
            scope: "read".into(),
            allowed_hosts: vec!["127.0.0.1".into(), "*.example.com".into()],
            ..Connection::default()
        }
    }

    /// Connections live in LOORS_DATA_DIR, so tests that use it run one at a time.
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn with_connection<F, Fut>(conn: Connection, body: F)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let _serial = ENV_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("LOORS_DATA_DIR", dir.path());
        std::env::set_var("LOORS_TEST_CONN_SECRET", "s3cret-value");
        forget(&conn.id);
        save_connection(conn).unwrap();
        body().await;
        std::env::remove_var("LOORS_DATA_DIR");
    }

    #[test]
    fn a_connection_is_checked_before_it_is_saved() {
        let ok = Connection {
            id: "crm".into(),
            grant: "client_credentials".into(),
            token_url: "https://idp.example.com/token".into(),
            client_id: "c".into(),
            client_secret: "${CRM_SECRET}".into(),
            allowed_hosts: vec!["api.example.com".into()],
            ..Connection::default()
        };
        assert!(ok.clone().resolved().is_ok());
        let literal = Connection {
            client_secret: "hunter2-hunter2".into(),
            ..ok.clone()
        };
        assert!(literal.resolved().unwrap_err().contains("${ENV_VAR}"));
        assert!(Connection {
            allowed_hosts: vec!["*".into()],
            ..ok.clone()
        }
        .resolved()
        .is_err());
        assert!(Connection {
            allowed_hosts: vec![],
            ..ok.clone()
        }
        .resolved()
        .is_err());
        assert!(
            Connection {
                token_url: "http://idp.example.com/token".into(),
                ..ok.clone()
            }
            .resolved()
            .is_err(),
            "plain http only for loopback"
        );
        assert!(Connection {
            id: "Bad Id".into(),
            ..ok.clone()
        }
        .resolved()
        .is_err());
        let ms = Connection {
            id: "ms365".into(),
            preset: "ms365".into(),
            tenant: "contoso.onmicrosoft.com".into(),
            client_id: "c".into(),
            client_secret: "${MS_SECRET}".into(),
            ..Connection::default()
        }
        .resolved()
        .unwrap();
        assert_eq!(
            ms.token_url,
            "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/token"
        );
        assert_eq!(ms.allowed_hosts, ["graph.microsoft.com"]);
        assert_eq!(ms.scope, "https://graph.microsoft.com/.default");
    }

    #[test]
    fn a_token_only_goes_to_the_hosts_the_connection_names() {
        assert!(host_matches("graph.microsoft.com", "GRAPH.microsoft.com"));
        assert!(host_matches("*.googleapis.com", "gmail.googleapis.com"));
        assert!(!host_matches("*.googleapis.com", "googleapis.com"));
        assert!(!host_matches("*.googleapis.com", "evilgoogleapis.com"));
        assert!(!host_matches(
            "graph.microsoft.com",
            "graph.microsoft.com.evil.net"
        ));
    }

    #[tokio::test]
    async fn client_credentials_are_fetched_once_cached_and_renewed_when_they_expire() {
        let script: Script = Arc::new(|path, body, n| {
            assert_eq!(path, "/token");
            assert!(
                body.contains("grant_type=client_credentials")
                    && body.contains("client_secret=s3cret-value")
                    && body.contains("scope=read"),
                "{body}"
            );
            (
                200,
                json!({"access_token": format!("token-{n}"), "expires_in": if n == 0 { 3600 } else { 1 }}),
            )
        });
        let (base, count, _) = token_server(script).await;
        with_connection(connection(&base, "client_credentials"), || async {
            let url = Url::parse("https://api.example.com/v1/x").unwrap();
            // Ten simultaneous callers share one token request.
            let calls: Vec<_> = (0..10)
                .map(|_| authorization_for("test-conn", &url))
                .collect();
            for result in futures_util::future::join_all(calls).await {
                assert_eq!(result.unwrap().as_deref(), Some("Bearer token-0"));
            }
            assert_eq!(count.load(Ordering::SeqCst), 1, "single flight");
            assert_eq!(
                authorization_for("test-conn", &url)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("Bearer token-0")
            );
            assert_eq!(count.load(Ordering::SeqCst), 1, "cached");
            // A host outside the list never gets the token.
            assert_eq!(
                authorization_for("test-conn", &Url::parse("https://evil.net/").unwrap())
                    .await
                    .unwrap(),
                None
            );
            // A 401 from the API drops the cache and the next call gets a new token.
            invalidate("test-conn").await;
            assert_eq!(
                authorization_for("test-conn", &url)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("Bearer token-1")
            );
            assert!(authorization_for("missing", &url).await.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn a_person_authorizes_once_and_the_rotating_refresh_token_keeps_the_connection_alive() {
        let script: Script = Arc::new(|path, body, _| match path {
            "/device" => (
                200,
                json!({"device_code": "dev-1", "user_code": "ABCD-EFGH", "verification_uri": "https://example.com/device", "expires_in": 600, "interval": 1}),
            ),
            "/token" if body.contains("device_code=dev-1") => {
                if body.contains("client_secret") {
                    (
                        200,
                        json!({"access_token": "access-1", "expires_in": 1, "refresh_token": "refresh-1"}),
                    )
                } else {
                    (400, json!({"error": "bad"}))
                }
            }
            "/token" if body.contains("refresh_token=refresh-1") => (
                200,
                json!({"access_token": "access-2", "expires_in": 3600, "refresh_token": "refresh-2"}),
            ),
            "/token" if body.contains("refresh_token=refresh-2") => {
                (200, json!({"access_token": "access-3", "expires_in": 3600}))
            }
            _ => (
                400,
                json!({"error": "invalid_grant", "error_description": "unexpected request"}),
            ),
        });
        let (base, _, seen) = token_server(script).await;
        with_connection(connection(&base, "device_code"), || async {
            let url = Url::parse("https://api.example.com/").unwrap();
            let before = authorization_for("test-conn", &url).await.unwrap_err();
            assert!(before.contains("not been authorized"), "{before}");
            assert_eq!(
                list_status().await.unwrap()[0].status,
                "needs_authorization"
            );

            let started = authorize_start("test-conn").await.unwrap();
            assert_eq!(
                (started.user_code.as_str(), started.interval),
                ("ABCD-EFGH", 1)
            );
            assert_eq!(
                authorize_poll("test-conn").await.unwrap(),
                DevicePoll::Authorized
            );
            assert_eq!(list_status().await.unwrap()[0].status, "ready");
            // access-1 lives 1 s: inside the refresh margin, so the next call refreshes with refresh-1 ...
            assert_eq!(
                authorization_for("test-conn", &url)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("Bearer access-2")
            );
            invalidate("test-conn").await;
            // ... and the rotated refresh-2 is the one used from then on.
            assert_eq!(
                authorization_for("test-conn", &url)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("Bearer access-3")
            );
            let log = seen.lock().unwrap().join("\n");
            assert!(
                log.contains("refresh_token=refresh-2"),
                "the rotated token is used: {log}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_provider_saying_wait_keeps_the_authorization_pending() {
        let script: Script = Arc::new(|path, _, n| match (path, n) {
            ("/device", _) => (
                200,
                json!({"device_code": "d", "user_code": "U", "verification_uri": "https://example.com/d", "interval": 2}),
            ),
            ("/token", 1) => (400, json!({"error": "authorization_pending"})),
            ("/token", 2) => (400, json!({"error": "slow_down"})),
            _ => (
                400,
                json!({"error": "access_denied", "error_description": "The user said no"}),
            ),
        });
        let (base, _, _) = token_server(script).await;
        with_connection(connection(&base, "device_code"), || async {
            assert!(
                authorize_poll("test-conn").await.is_err(),
                "poll before start"
            );
            authorize_start("test-conn").await.unwrap();
            assert_eq!(
                authorize_poll("test-conn").await.unwrap(),
                DevicePoll::Pending { interval: 2 }
            );
            assert_eq!(
                authorize_poll("test-conn").await.unwrap(),
                DevicePoll::Pending { interval: 7 }
            );
            let denied = authorize_poll("test-conn").await.unwrap_err();
            assert!(
                denied.contains("access_denied") && !denied.contains("s3cret"),
                "{denied}"
            );
        })
        .await;
    }

    /// An API that accepts only the second token and records every Authorization header.
    async fn api_server() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let auth = text
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                        .map(|l| l[14..].trim().to_string())
                        .unwrap_or_default();
                    log.lock().unwrap().push(auth.clone());
                    let status = if auth == "Bearer token-2" { 200 } else { 401 };
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base, seen)
    }

    async fn run_http_node(url: &str) -> String {
        use crate::engine::executor::{execute_graph, EventEmitter};
        let ws = tempfile::tempdir().unwrap();
        let graph: crate::engine::types::WorkflowGraph = serde_json::from_value(json!({
            "name": "conn",
            "nodes": [
                {"id":"in","data":{"kind":"task_input","title":"In","config":{"workspace":ws.path(),"prompt":"x"}}},
                {"id":"call","data":{"kind":"http_request","title":"Call","config":{"url":url,"allowPrivateNetwork":true,"connection":"test-conn"}}},
                {"id":"out","data":{"kind":"output","title":"Out","config":{}}}
            ],
            "edges":[
                {"id":"e1","source":"in","sourceHandle":"exec","target":"call","targetHandle":"exec"},
                {"id":"e2","source":"call","sourceHandle":"ok","target":"out","targetHandle":"exec"},
                {"id":"e3","source":"call","sourceHandle":"error","target":"out","targetHandle":"exec"}
            ]
        })).unwrap();
        let ports = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = ports.clone();
        let emitter: EventEmitter = Arc::new(move |ev| {
            if let crate::engine::types::EngineEvent::NodeResult {
                node_id,
                out_port: Some(p),
                ..
            } = ev
            {
                if node_id == "call" {
                    sink.lock().unwrap().push(p);
                }
            }
        });
        execute_graph(
            "conn-test".into(),
            graph,
            crate::hardware::RuntimeBackendKind::Cpu,
            crate::inference::llama_cpp::LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            emitter,
        )
        .await;
        let joined = ports.lock().unwrap().join(",");
        joined
    }

    #[tokio::test]
    async fn the_http_node_signs_with_the_connection_and_retries_once_after_a_401() {
        let (idp, _count, _seen) = token_server(Arc::new(|_path, _body, n| {
            (
                200,
                json!({"access_token": format!("token-{}", n + 1), "expires_in": 3600}),
            )
        }))
        .await;
        let (api, seen) = api_server().await;
        with_connection(connection(&idp, "client_credentials"), || async {
            assert_eq!(run_http_node(&format!("{api}/data")).await, "ok");
            let sent = seen.lock().unwrap().clone();
            assert_eq!(
                sent,
                ["Bearer token-1", "Bearer token-2"],
                "first token rejected, refreshed once"
            );
            let before = seen.lock().unwrap().len();
            assert_eq!(
                run_http_node(&api.replace("127.0.0.1", "localhost")).await,
                "error"
            );
            assert_eq!(
                seen.lock().unwrap().len(),
                before,
                "nothing was sent to a host the connection does not allow"
            );
        })
        .await;
    }

    /// A scripted mail server: every line the client sends is passed to `reply`,
    /// which returns what to write back (empty = nothing). Lines seen are recorded.
    async fn mail_server(
        greeting: &'static str,
        reply: fn(&str) -> String,
    ) -> (u16, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    reader
                        .get_mut()
                        .write_all(greeting.as_bytes())
                        .await
                        .unwrap();
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let trimmed = line.trim_end().to_string();
                        log.lock().unwrap().push(trimmed.clone());
                        let out = reply(&trimmed);
                        if !out.is_empty() {
                            reader.get_mut().write_all(out.as_bytes()).await.unwrap();
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    fn decode_xoauth2(b64: &str) -> String {
        use base64::Engine;
        String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn imap_authenticates_with_xoauth2_and_reports_a_refused_token() {
        let (idp, _count, _seen) = token_server(Arc::new(|_p, _b, _n| {
            (200, json!({"access_token": "token-1", "expires_in": 3600}))
        }))
        .await;
        let imap = |port: u16| crate::email::ImapConfig {
            host: "127.0.0.1".into(),
            port,
            tls: false,
            username: "ana@example.com".into(),
            password: String::new(),
            connection: "test-conn".into(),
        };
        with_connection(connection(&idp, "client_credentials"), || async {
            let (port, seen) = mail_server("* OK ready\r\n", |line| {
                let tag = line.split_whitespace().next().unwrap_or("A");
                if line.contains("AUTHENTICATE XOAUTH2") {
                    format!("{tag} OK authenticated\r\n")
                } else {
                    format!("{tag} OK done\r\n")
                }
            })
            .await;
            let dir = tempfile::tempdir().unwrap();
            let got = crate::email::fetch_imap_messages(
                &imap(port),
                "INBOX",
                "UNSEEN",
                5,
                false,
                dir.path(),
                dir.path(),
                None,
                |_, _| true,
            )
            .await
            .unwrap();
            assert!(got.is_empty());
            let auth = seen
                .lock()
                .unwrap()
                .iter()
                .find(|l| l.contains("AUTHENTICATE"))
                .cloned()
                .unwrap();
            assert!(!auth.contains("LOGIN"));
            assert_eq!(
                decode_xoauth2(auth.rsplit(' ').next().unwrap()),
                "user=ana@example.com\u{1}auth=Bearer token-1\u{1}\u{1}"
            );

            // A refused token: the server sends a challenge, the client answers with an empty line.
            let (port, seen) = mail_server("* OK ready\r\n", |line| {
                if line.contains("AUTHENTICATE") {
                    "+ eyJzdGF0dXMiOiI0MDEifQ==\r\n".into()
                } else if line.is_empty() {
                    "A0001 NO AUTHENTICATE failed\r\n".into()
                } else {
                    String::new()
                }
            })
            .await;
            let err = crate::email::fetch_imap_messages(
                &imap(port),
                "INBOX",
                "UNSEEN",
                5,
                false,
                dir.path(),
                dir.path(),
                None,
                |_, _| true,
            )
            .await
            .unwrap_err();
            assert!(err.contains("XOAUTH2 failed"), "{err}");
            assert!(
                seen.lock().unwrap().iter().any(|l| l.is_empty()),
                "the client must answer the challenge"
            );

            // A host the connection may not talk to never gets the token.
            let err = access_token_for_host("test-conn", "mail.other.test")
                .await
                .unwrap_err();
            assert!(err.contains("not allowed"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn smtp_authenticates_with_xoauth2() {
        let (idp, _count, _seen) = token_server(Arc::new(|_p, _b, _n| {
            (200, json!({"access_token": "token-1", "expires_in": 3600}))
        }))
        .await;
        with_connection(connection(&idp, "client_credentials"), || async {
            let (port, seen) = mail_server("220 ready\r\n", |line| {
                if line.starts_with("EHLO") {
                    "250 ok\r\n".into()
                } else if line.starts_with("AUTH XOAUTH2") {
                    "235 authenticated\r\n".into()
                } else if line.starts_with("MAIL FROM") {
                    "550 stop here\r\n".into()
                } else {
                    String::new()
                }
            })
            .await;
            let cfg = crate::email::SmtpConfig {
                host: "127.0.0.1".into(),
                port,
                tls_mode: "none".into(),
                username: "ana@example.com".into(),
                password: String::new(),
                connection: "test-conn".into(),
            };
            let outbound = crate::email::OutboundEmail {
                from: "ana@example.com".into(),
                to: vec!["b@example.com".into()],
                cc: vec![],
                subject: "s".into(),
                body: "b".into(),
                html: false,
                in_reply_to: None,
                attachment_paths: vec![],
            };
            let raw = crate::email::build_rfc5322_email(&outbound).unwrap();
            let err = crate::email::send_smtp_email(&cfg, &outbound, &raw)
                .await
                .unwrap_err();
            assert!(
                err.contains("550"),
                "authentication passed and the mock refuses the sender: {err}"
            );
            let auth = seen
                .lock()
                .unwrap()
                .iter()
                .find(|l| l.starts_with("AUTH"))
                .cloned()
                .unwrap();
            assert_eq!(
                decode_xoauth2(auth.rsplit(' ').next().unwrap()),
                "user=ana@example.com\u{1}auth=Bearer token-1\u{1}\u{1}"
            );
        })
        .await;
    }

    /// A Streamable HTTP MCP server. `mode` decides how `tools/call` answers: "json" or "sse".
    /// It requires `Bearer token-2` (token-1 is refused with 401) and records what it saw.
    async fn mcp_server(mode: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let mut read = 0;
                    loop {
                        let n = socket.read(&mut buf[read..]).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        read += n;
                        let text = String::from_utf8_lossy(&buf[..read]).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let length = text[..split]
                                .to_ascii_lowercase()
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if read >= split + 4 + length {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buf[..read]).to_string();
                    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                    let header = |name: &str| {
                        head.lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .starts_with(&format!("{name}:"))
                                    .then(|| l[name.len() + 1..].trim().to_string())
                            })
                            .unwrap_or_default()
                    };
                    let method = body
                        .split("\"method\":\"")
                        .nth(1)
                        .and_then(|r| r.split('"').next())
                        .unwrap_or("")
                        .to_string();
                    let id = body
                        .split("\"id\":")
                        .nth(1)
                        .and_then(|r| r.split([',', '}']).next())
                        .unwrap_or("0")
                        .trim()
                        .to_string();
                    log.lock().unwrap().push(format!(
                        "{} auth={} session={} version={} extra={}",
                        if head.starts_with("DELETE") {
                            "DELETE"
                        } else {
                            &method
                        },
                        header("authorization"),
                        header("mcp-session-id"),
                        header("mcp-protocol-version"),
                        header("x-team")
                    ));
                    let reply = |status: &str, extra: &str, ctype: &str, payload: &str| {
                        format!("HTTP/1.1 {status}\r\n{extra}Content-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len())
                    };
                    let out = if header("authorization") != "Bearer token-2" {
                        reply("401 Unauthorized", "", "application/json", "{}")
                    } else if head.starts_with("DELETE") {
                        reply("204 No Content", "", "text/plain", "")
                    } else {
                        match method.as_str() {
                            "initialize" => reply("200 OK", "Mcp-Session-Id: sess-1\r\n", "application/json", &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{{}},\"serverInfo\":{{\"name\":\"t\",\"version\":\"1\"}}}}}}")),
                            "notifications/initialized" => reply("202 Accepted", "", "text/plain", ""),
                            "tools/list" => reply("200 OK", "", "application/json", &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"echo\",\"description\":\"d\",\"inputSchema\":{{\"type\":\"object\"}}}}]}}}}")),
                            "tools/call" if mode == "sse" => reply("200 OK", "", "text/event-stream", &format!("event: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{}}}}\r\n\r\nevent: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"id\":{id},\r\ndata: \"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"pong\"}}]}}}}\r\n\r\n")),
                            "tools/call" => reply("200 OK", "", "application/json", &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"pong\"}}]}}}}")),
                            _ => reply("400 Bad Request", "", "text/plain", "?"),
                        }
                    };
                    let _ = socket.write_all(out.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base, seen)
    }

    #[tokio::test]
    async fn an_mcp_server_over_http_authenticates_keeps_its_session_and_reads_json_and_sse() {
        std::env::set_var("LOORS_TEST_TEAM", "ops");
        for mode in ["json", "sse"] {
            let (idp, _count, _seen) = token_server(Arc::new(|_p, _b, n| {
                (
                    200,
                    json!({"access_token": format!("token-{}", n + 1), "expires_in": 3600}),
                )
            }))
            .await;
            let (mcp, seen) = mcp_server(mode).await;
            with_connection(connection(&idp, "client_credentials"), || async {
                let config = crate::mcp::McpServerConfig {
                    name: "remote".into(),
                    url: format!("{mcp}/mcp"),
                    connection: "test-conn".into(),
                    allow_private_network: true,
                    headers: std::collections::HashMap::from([(
                        "X-Team".to_string(),
                        "${LOORS_TEST_TEAM}".to_string(),
                    )]),
                    ..Default::default()
                };
                let mut session = crate::mcp::McpSession::connect(&config, ".").await.unwrap();
                let tools = session.list_tools(&[]).await.unwrap();
                assert_eq!(tools.len(), 1);
                assert_eq!(
                    session
                        .call_tool("echo", json!({"text": "ping"}))
                        .await
                        .unwrap(),
                    "pong",
                    "{mode}"
                );
                session.abort();
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                let log = seen.lock().unwrap().clone();
                assert!(
                    log[0].starts_with("initialize auth=Bearer token-1"),
                    "first token refused: {log:?}"
                );
                assert!(
                    log[1].starts_with("initialize auth=Bearer token-2"),
                    "renewed once: {log:?}"
                );
                assert!(
                    log.iter().any(|l| l.starts_with("tools/call")
                        && l.contains("session=sess-1")
                        && l.contains("version=2025-03-26")
                        && l.contains("extra=ops")),
                    "{log:?}"
                );
                assert!(
                    log.iter()
                        .any(|l| l.starts_with("DELETE") && l.contains("session=sess-1")),
                    "session closed: {log:?}"
                );
            })
            .await;
        }
    }

    #[tokio::test]
    async fn an_mcp_server_over_http_is_guarded() {
        let _serial = ENV_LOCK.lock().await;
        let base = crate::mcp::McpServerConfig {
            name: "remote".into(),
            ..Default::default()
        };
        let connect = |config: crate::mcp::McpServerConfig| async move {
            crate::mcp::McpSession::connect(&config, ".")
                .await
                .err()
                .unwrap_or_default()
        };
        // Private and loopback targets are blocked unless that server is explicitly allowed.
        let err = connect(crate::mcp::McpServerConfig {
            url: "https://localhost:9/mcp".into(),
            ..base.clone()
        })
        .await;
        assert!(err.contains("SSRF"), "{err}");
        let err = connect(crate::mcp::McpServerConfig {
            url: "http://10.1.2.3/mcp".into(),
            ..base.clone()
        })
        .await;
        assert!(err.contains("SSRF"), "{err}");
        // A private server over plain http never gets an OAuth token.
        let err = connect(crate::mcp::McpServerConfig {
            url: "http://10.1.2.3/mcp".into(),
            allow_private_network: true,
            connection: "c".into(),
            ..base.clone()
        })
        .await;
        assert!(err.contains("plain http"), "{err}");
        // Credentials in headers must come from the environment, and managed headers are refused.
        let err = connect(crate::mcp::McpServerConfig {
            url: "https://mcp.example.com/".into(),
            headers: [("X-Api-Key".to_string(), "hunter2".to_string())].into(),
            ..base.clone()
        })
        .await;
        assert!(err.contains("ENV_VAR"), "{err}");
        let err = connect(crate::mcp::McpServerConfig {
            url: "https://mcp.example.com/".into(),
            headers: [("Mcp-Session-Id".to_string(), "x".to_string())].into(),
            ..base.clone()
        })
        .await;
        assert!(err.contains("managed by Loors"), "{err}");
    }
}
