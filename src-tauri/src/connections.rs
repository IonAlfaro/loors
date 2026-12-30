//! OAuth 2.0 connections: a named identity that workflow nodes can use without ever holding its token.
//!
//! A connection is configuration (`connections.json`, no secrets in it: the client secret is an
//! `${ENV_VAR}` reference) plus a token the server obtains and refreshes on its own. A node names
//! the connection (`connection: "ms365"`) and the server adds the `Authorization` header, but only
//! for the hosts the connection is allowed to talk to, so a workflow cannot send the token to
//! another server.
//!
//! Grants: `client_credentials` (service identity), `authorization_code` (a person signs in in
//! their browser, see `sign_in`) and `device_code` (they type a code on another device). For the
//! last two the refresh token keeps the connection alive. Refresh tokens are kept in
//! the operating system credential store when there is one; there is no plaintext fallback, so on
//! platforms without a store they live in memory and the person authorizes again after a restart.
//! Refreshing is single-flight per connection, which matters because providers rotate refresh
//! tokens: two simultaneous refreshes would invalidate each other.

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const REFRESH_MARGIN_SECS: u64 = 60;
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    pub id: String,
    /// `ms365` or `google` fill in endpoints, scope and allowed hosts.
    pub preset: String,
    /// `client_credentials`, `authorization_code` or `device_code`.
    pub grant: String,
    /// What a preset account is for: `mail` (IMAP and SMTP) or, blank, its web APIs.
    pub service: String,
    pub auth_url: String,
    /// The address of the person who signed in, kept to label the account.
    pub account: String,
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

/// Grants where a person authorized once and a saved refresh token carries on.
fn is_person_grant(grant: &str) -> bool {
    matches!(grant, "authorization_code" | "device_code")
}

fn find(id: &str) -> Result<Connection, String> {
    load_connections()?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("No connection named '{id}'"))
}

/// Which provider an account belongs to: `ms365`, `google` or blank for a custom one.
pub fn preset_of(id: &str) -> Result<String, String> {
    Ok(find(id)?.preset.trim().to_ascii_lowercase())
}

fn remember_account(id: &str, account: &str) -> Result<(), String> {
    let _guard = CONFIG_LOCK
        .lock()
        .map_err(|_| "connections lock unavailable")?;
    let mut list = load_connections()?;
    for connection in list.iter_mut().filter(|c| c.id == id) {
        connection.account = account.to_string();
    }
    write_connections(&list)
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
    if let Some(name) = inner.and_then(|v| v.strip_prefix("secret:")) {
        return crate::secrets::is_name(name);
    }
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
        let mail = self.service == "mail";
        if !matches!(self.service.as_str(), "" | "api" | "mail") {
            return Err("service must be mail or api".into());
        }
        if mail && (self.preset.is_empty() || !is_person_grant(&self.grant)) {
            return Err("A mail account needs a preset and a person signing in".into());
        }
        let person_scope = |resource: &str| format!("offline_access openid email {resource}");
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
                if self.auth_url.is_empty() {
                    self.auth_url = format!("{base}/authorize");
                }
                if mail {
                    // Mail tokens belong to Outlook, not Graph: one token cannot serve both.
                    if self.scope.is_empty() {
                        self.scope = person_scope(
                            "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send",
                        );
                    }
                    if self.allowed_hosts.is_empty() {
                        self.allowed_hosts =
                            vec!["outlook.office365.com".into(), "smtp.office365.com".into()];
                    }
                }
                if self.scope.is_empty() && self.grant == "authorization_code" {
                    self.scope = person_scope("https://graph.microsoft.com/.default");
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
                if self.auth_url.is_empty() {
                    self.auth_url = "https://accounts.google.com/o/oauth2/v2/auth".into();
                }
                if mail {
                    if self.scope.is_empty() {
                        self.scope = "openid email https://mail.google.com/".into();
                    }
                    if self.allowed_hosts.is_empty() {
                        self.allowed_hosts = vec!["imap.gmail.com".into(), "smtp.gmail.com".into()];
                    }
                }
                if self.scope.is_empty() && self.grant == "authorization_code" {
                    self.scope = "openid email https://www.googleapis.com/auth/drive.file".into();
                }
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
        if self.grant != "client_credentials" && !is_person_grant(&self.grant) {
            return Err(
                "grant must be client_credentials, authorization_code or device_code".into(),
            );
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
        if self.grant == "authorization_code" && !url_ok(&self.auth_url) {
            return Err("authUrl must be an https URL for a browser sign-in".into());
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
            crate::secrets::expand_env_vars(&self.client_secret)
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
    let raw = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    crate::safe_write::replace_file(&path, &raw).map_err(|e| e.to_string())
}

pub fn save_connection(connection: Connection) -> Result<Connection, String> {
    store_connection(connection, false)
}

/// What a publisher may add to a server: a new account with no client secret. Changing an
/// existing account could send its credentials somewhere else, and a stored secret would be sent
/// to whatever token address the publisher wrote, where they could read it.
pub fn create_connection(connection: Connection) -> Result<Connection, String> {
    without_secret(&connection)?;
    store_connection(connection, true)
}

fn without_secret(connection: &Connection) -> Result<(), String> {
    if connection.client_secret.trim().is_empty() {
        return Ok(());
    }
    Err(
        "Without the full role an account cannot carry a client secret: ask someone with the \
         full role to add it"
            .into(),
    )
}

/// [`create_connection`] for a publisher, whose sign-in addresses have to be public: the server
/// calls them, and must not reach its own network on behalf of someone who cannot.
pub(crate) async fn create_public_connection(connection: Connection) -> Result<Connection, String> {
    without_secret(&connection)?;
    let resolved = connection.clone().resolved()?;
    let allow_private = crate::outbound::private_network_allowed(false);
    for url in [&resolved.token_url, &resolved.device_url] {
        if !url.is_empty() {
            crate::outbound::validate_outbound_http_url(url, allow_private)
                .await
                .map_err(|e| format!("{e}. Accounts of internal services need the full role"))?;
        }
    }
    create_connection(connection)
}

fn store_connection(connection: Connection, create_only: bool) -> Result<Connection, String> {
    let connection = connection.resolved()?;
    let _guard = CONFIG_LOCK
        .lock()
        .map_err(|_| "connections lock unavailable")?;
    let mut list = load_connections()?;
    if create_only && list.iter().any(|old| old.id == connection.id) {
        return Err(format!(
            "There is already an account '{}': delete it first, or use the full role",
            connection.id
        ));
    }
    // A token granted for other settings must not carry over to these.
    let changed = list.iter().any(|old| {
        old.id == connection.id
            && (old.client_id != connection.client_id
                || old.scope != connection.scope
                || old.token_url != connection.token_url
                || old.grant != connection.grant)
    });
    if changed {
        crate::secrets::store::discard(&connection.id)?;
    }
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
    crate::secrets::store::discard(id)?;
    write_connections(&list)?;
    forget(id);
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

static SLOTS: LazyLock<Mutex<HashMap<String, Arc<Slot>>>> = LazyLock::new(Default::default);
static PENDING_DEVICE: LazyLock<Mutex<HashMap<String, PendingDevice>>> =
    LazyLock::new(Default::default);

fn slot(id: &str) -> Arc<Slot> {
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    slots
        .entry(id.to_string())
        .or_insert_with(|| {
            Arc::new(Slot {
                state: tokio::sync::Mutex::new(TokenState::default()),
            })
        })
        .clone()
}

fn forget(id: &str) {
    if let Ok(mut slots) = SLOTS.lock() {
        slots.remove(id);
    }
    if let Ok(mut pending) = PENDING_DEVICE.lock() {
        pending.remove(id);
    }
}

/// Posts a form to an address of the identity service, named `what` in errors. The service may be
/// on the company's network, but the addresses that hand out a cloud machine's own credentials
/// are always refused.
async fn post_form(
    what: &str,
    url: &str,
    form: &[(&str, String)],
) -> Result<reqwest::Response, String> {
    use crate::outbound::{private_network_allowed, Outbound};
    let outbound = Outbound::new(private_network_allowed(true));
    let url = outbound
        .check(url)
        .await
        .map_err(|e| format!("{what} refused: {e}"))?;
    outbound
        .client(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .user_agent("loors-studio/0.1"),
        )
        .map_err(|e| e.to_string())?
        .post(url)
        .form(form)
        .send()
        .await
        .map_err(|e| format!("{what} unreachable: {e}"))
}

/// Why a token endpoint gave no token.
#[derive(Debug)]
struct TokenError {
    /// The OAuth code of the answer (`invalid_grant`); `None` when there was no answer at all.
    code: Option<String>,
    message: String,
}

impl TokenError {
    fn is(&self, code: &str) -> bool {
        self.code.as_deref() == Some(code)
    }

    /// The refresh token was revoked or has expired: only a new authorization helps.
    fn refresh_token_is_void(&self) -> bool {
        self.is("invalid_grant") || self.is("bad_refresh_token")
    }
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Posts a form to a token endpoint and returns the JSON answer. Errors never echo the form.
async fn token_request(url: &str, form: &[(&str, String)]) -> Result<Value, TokenError> {
    let response = post_form("Token endpoint", url, form)
        .await
        .map_err(|message| TokenError {
            code: None,
            message,
        })?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if status.is_success() && body.get("access_token").is_some() {
        return Ok(body);
    }
    let code = body.get("error").and_then(Value::as_str);
    let detail = body
        .get("error_description")
        .and_then(Value::as_str)
        .unwrap_or("");
    Err(TokenError {
        code: code.map(str::to_owned),
        message: format!(
            "{}{}{}",
            code.unwrap_or("request failed"),
            if detail.is_empty() { "" } else { ": " },
            detail.lines().next().unwrap_or("")
        ),
    })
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
        crate::secrets::store::write(id, refresh);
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
        if is_person_grant(&connection.grant) && state.refresh_token.is_none() {
            state.refresh_token = crate::secrets::store::read(&connection.id);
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
            Err(err) if is_person_grant(&connection.grant) && !err.refresh_token_is_void() => {
                return Err(format!(
                    "Connection '{}' could not renew its access: {err}",
                    connection.id
                ));
            }
            Err(err) if is_person_grant(&connection.grant) => {
                state.refresh_token = None;
                state.access_token.clear();
                if let Err(e) = crate::secrets::store::discard(&connection.id) {
                    log::warn!("{e}");
                }
                return Err(format!(
                    "Connection '{}' needs to be authorized again ({err})",
                    connection.id
                ));
            }
            Err(_) => form.truncate(base_form(connection).len()),
        }
    }
    if is_person_grant(&connection.grant) {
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
        if is_person_grant(&connection.grant) && !state.restored {
            state.restored = true;
            state.refresh_token = crate::secrets::store::read(&connection.id);
        }
        let status = match connection.grant.as_str() {
            grant
                if is_person_grant(grant)
                    && state.refresh_token.is_none()
                    && state.access_token.is_empty() =>
            {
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
    let response = post_form("Device endpoint", &connection.device_url, &form).await?;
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
    guard.insert(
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
            .get(id)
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
            if let Ok(mut pending) = PENDING_DEVICE.lock() {
                pending.remove(id);
            }
            Ok(DevicePoll::Authorized)
        }
        Err(err) if err.is("authorization_pending") => Ok(DevicePoll::Pending { interval }),
        Err(err) if err.is("slow_down") => {
            if let Ok(mut guard) = PENDING_DEVICE.lock() {
                if let Some(pending) = guard.get_mut(id) {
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

// Signing in needs the person's browser, which only the desktop app has.
#[cfg(feature = "desktop")]
mod sign_in;
#[cfg(feature = "desktop")]
pub use sign_in::{cancel as cancel_sign_in, sign_in, test as test_connection};

#[cfg(test)]
pub(crate) mod tests;
