//! Sign in with ChatGPT: lets the user spend their ChatGPT plan (Plus or Pro) on Loors'
//! requests, through OpenAI's official OAuth flow for open-source and locally run tools
//! (https://developers.openai.com/siwc/token-sharing-open-source).
//!
//! The first sign-in registers Loors with `client_id=dynamic_agent_client`; OpenAI returns the
//! client id issued to this user and host, which is kept and reused. The refresh token lives in
//! the system credential store; the access token (one hour) is only kept in memory.

#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

use super::*;
use crate::inference::ModelError;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

mod callback;
mod id_token;
pub(crate) use self::callback::*;
pub(crate) use self::id_token::*;

pub(crate) const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
/// Endpoints read from the discovery document must stay on OpenAI's sign-in host.
const ISSUER_PREFIX: &str = "https://auth.openai.com/";
pub(crate) const RESOURCE: &str = "https://api.openai.com/v1";
const REGISTRATION_CLIENT: &str = "dynamic_agent_client";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub(crate) const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const CALLBACK_PATH: &str = "/auth/callback";
/// The port of OpenAI's examples; any free one works (only the port may change).
const PREFERRED_PORT: u16 = 1455;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
/// Refresh this long before the access token expires.
const REFRESH_MARGIN_SECS: u64 = 300;

/// What is kept on disk (no secret: the refresh token is in the credential store).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Account {
    /// Stable id of this computer for OpenAI (`ext_agent_host_id`), kept after signing out.
    pub host_id: String,
    /// The client id OpenAI issued at registration, kept after signing out.
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub scopes: String,
    /// The last validated ID token, sent back as `id_token_hint` to skip the account picker;
    /// cleared on sign-out.
    #[serde(default)]
    pub id_token: String,
    /// Credential-store reference of the refresh token; empty when signed out.
    #[serde(default)]
    pub refresh_ref: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatGptStatus {
    pub signed_in: bool,
    pub email: String,
    /// The user allowed Loors to use their plan (the plan-usage scope was granted).
    pub plan_usage: bool,
}

struct CachedToken {
    access_token: String,
    expires_at: u64,
    /// OpenAI's `earliest_refresh_at`: the token is kept until then.
    earliest_refresh_at: u64,
}

impl CachedToken {
    /// Still good to use without refreshing first.
    fn usable(&self, now: u64) -> bool {
        let refresh_at = self.expires_at.saturating_sub(REFRESH_MARGIN_SECS).max(
            self.earliest_refresh_at
                .min(self.expires_at.saturating_sub(30)),
        );
        now < refresh_at
    }
}

static ACCESS: std::sync::Mutex<Option<CachedToken>> = std::sync::Mutex::new(None);
/// Serializes refreshes: the refresh token rotates, so two at once would burn it.
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static SIGN_IN_CANCEL: AtomicBool = AtomicBool::new(false);

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn account_path() -> PathBuf {
    providers_config_path().with_file_name("chatgpt_account.json")
}

pub(crate) fn load_account_from(path: &Path) -> Option<Account> {
    let raw = read_provider_config(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn load_account() -> Option<Account> {
    load_account_from(&account_path())
}

pub(crate) fn save_account_to(path: &Path, account: &Account) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create the data folder: {e}"))?;
    }
    let text = serde_json::to_string_pretty(account).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    let _ = fs::remove_file(&temp);
    {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .map_err(|e| format!("Could not save the ChatGPT account: {e}"))?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("Could not save the ChatGPT account: {e}"))?;
    }
    fs::rename(&temp, path).map_err(|e| format!("Could not save the ChatGPT account: {e}"))
}

fn save_account(account: &Account) -> Result<(), String> {
    let _guard = PROVIDER_CONFIG_WRITE_LOCK
        .lock()
        .map_err(|_| "Configuration lock unavailable")?;
    save_account_to(&account_path(), account)
}

/// Binds the refresh token to the issued client, so it is never read for another one.
fn credential_binding(client_id: &str) -> String {
    hex::encode(Sha256::digest(format!(
        "chatgpt-plan\n{ISSUER}\n{client_id}"
    )))
}

pub fn chatgpt_status() -> ChatGptStatus {
    let account = load_account().unwrap_or_default();
    ChatGptStatus {
        signed_in: !account.refresh_ref.is_empty(),
        email: account.email.clone(),
        plan_usage: has_scope(&account.scopes, PLAN_SCOPE),
    }
}

pub(crate) fn has_scope(scopes: &str, wanted: &str) -> bool {
    scopes.split_whitespace().any(|s| s == wanted)
}

fn random_token(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|_| "Could not generate a random value")?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn new_host_id() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "Could not generate a random value")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// PKCE S256: base64url (no padding) of the SHA-256 of the verifier.
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub(crate) struct AuthorizeParams<'a> {
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub state: &'a str,
    pub nonce: &'a str,
    pub challenge: &'a str,
    pub host_id: &'a str,
    pub login_hint: &'a str,
    pub id_token_hint: &'a str,
}

pub(crate) fn authorize_url(p: &AuthorizeParams) -> String {
    let mut url = reqwest::Url::parse(AUTHORIZE_URL).expect("static URL");
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", p.client_id);
        if p.client_id == REGISTRATION_CLIENT {
            q.append_pair("agent_name_hint", "Loors");
        }
        q.append_pair("ext_agent_host_id", p.host_id)
            .append_pair("redirect_uri", p.redirect_uri)
            .append_pair("scope", SCOPES)
            .append_pair("resource", RESOURCE)
            .append_pair("state", p.state)
            .append_pair("nonce", p.nonce)
            .append_pair("code_challenge", p.challenge)
            .append_pair("code_challenge_method", "S256");
        if !p.login_hint.is_empty() {
            q.append_pair("login_hint", p.login_hint);
        }
        if !p.id_token_hint.is_empty() && p.client_id != REGISTRATION_CLIENT {
            q.append_pair("id_token_hint", p.id_token_hint);
        }
    }
    url.into()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub earliest_refresh_at: Option<Value>,
}

/// OpenAI's discovery document, read over TLS from the issuer.
async fn discovery(client: &reqwest::Client) -> Result<Value, String> {
    let response = client
        .get(DISCOVERY_URL)
        .send()
        .await
        .map_err(|e| format!("Could not reach OpenAI: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "OpenAI's sign-in configuration answered HTTP {}",
            response.status()
        ));
    }
    bounded_provider_json(response, 256 * 1024).await
}

/// An endpoint from the discovery document, only if it stays on OpenAI's sign-in host.
fn issuer_endpoint(discovery: &Value, key: &str) -> Result<String, String> {
    discovery
        .get(key)
        .and_then(Value::as_str)
        .filter(|u| u.starts_with(ISSUER_PREFIX))
        .map(str::to_string)
        .ok_or_else(|| format!("OpenAI's sign-in configuration has no usable {key}."))
}

async fn fetch_jwks() -> Result<Value, String> {
    let client = auth_client()?;
    let jwks_uri = issuer_endpoint(&discovery(&client).await?, "jwks_uri")?;
    let response = client
        .get(&jwks_uri)
        .send()
        .await
        .map_err(|e| format!("Could not reach OpenAI: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "OpenAI's signing keys answered HTTP {}",
            response.status()
        ));
    }
    bounded_provider_json(response, 256 * 1024).await
}

fn auth_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))
}

/// Why a token request gave no token.
enum TokenFailure {
    /// OpenAI could not be reached.
    Unreachable(String),
    /// OpenAI said no: the HTTP status and its OAuth error code (`invalid_grant`...), if any.
    Refused { status: u16, code: String },
    /// The answer could not be used.
    Failed(String),
}

impl From<String> for TokenFailure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

async fn token_error(response: reqwest::Response) -> TokenFailure {
    let status = response.status().as_u16();
    let body = bounded_provider_json(response, 64 * 1024).await.ok();
    let code = body
        .as_ref()
        .and_then(|b| b.get("error"))
        .and_then(|e| {
            e.as_str()
                .map(str::to_string)
                .or_else(|| e.get("code").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_default();
    TokenFailure::Refused { status, code }
}

async fn post_token(form: &[(&str, &str)]) -> Result<TokenResponse, TokenFailure> {
    let client = auth_client()?;
    let response = client
        .post(TOKEN_URL)
        .form(form)
        .send()
        .await
        .map_err(|e| TokenFailure::Unreachable(format!("Could not reach OpenAI: {e}")))?;
    if !response.status().is_success() {
        return Err(token_error(response).await);
    }
    let value = bounded_provider_json(response, 256 * 1024).await?;
    serde_json::from_value(value)
        .map_err(|_| "OpenAI sent an invalid token response.".to_string().into())
}

fn store_refresh_token(client_id: &str, token: &str) -> Result<String, String> {
    store_bound_native_credential(&credential_binding(client_id), token).map_err(|e| {
        format!("Could not keep the ChatGPT sign-in in the system credential store: {e}")
    })
}

fn forget_refresh_token(reference: &str) {
    if !reference.is_empty() && remove_native_credential(reference).is_err() {
        eprintln!("Loors: could not remove an old ChatGPT credential from the system store");
    }
}

/// `earliest_refresh_at` as Unix seconds (OpenAI may send a number or an RFC 3339 time).
pub(crate) fn earliest_refresh_secs(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .map(|v| if v > 100_000_000_000 { v / 1000 } else { v })
            .unwrap_or(0),
        Some(Value::String(text)) => chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .and_then(|t| u64::try_from(t.timestamp()).ok())
            .unwrap_or(0),
        _ => 0,
    }
}

fn cache_access(token: &TokenResponse) {
    if let Ok(mut cached) = ACCESS.lock() {
        *cached = Some(CachedToken {
            access_token: token.access_token.clone(),
            expires_at: now_secs() + token.expires_in.unwrap_or(3600),
            earliest_refresh_at: earliest_refresh_secs(token.earliest_refresh_at.as_ref()),
        });
    }
}

/// Drops the access token in memory, so the next request refreshes it (after a 401).
pub(crate) fn forget_access_token() {
    clear_access();
}

fn clear_access() {
    if let Ok(mut cached) = ACCESS.lock() {
        *cached = None;
    }
}

/// Stops a sign-in that is waiting for the browser.
pub fn cancel_chatgpt_sign_in() {
    SIGN_IN_CANCEL.store(true, Ordering::SeqCst);
}

/// Runs the whole sign-in: opens the browser with `open_url`, waits for the answer, exchanges
/// the code and keeps the account. A previous sign-in is replaced only once this one succeeds.
pub async fn chatgpt_sign_in<O>(open_url: O) -> Result<ChatGptStatus, String>
where
    O: FnOnce(&str) -> Result<(), String>,
{
    SIGN_IN_CANCEL.store(false, Ordering::SeqCst);
    let mut account = load_account().unwrap_or_default();
    if account.host_id.is_empty() {
        account.host_id = new_host_id()?;
        save_account(&account)?;
    }
    // Start the listener before opening the browser.
    let listener = bind_callback().await?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Could not open a local port for the sign-in: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let state = random_token(32)?;
    let nonce = random_token(32)?;
    let verifier = random_token(48)?;
    let registered = !account.client_id.is_empty();
    let client_for_request = if registered {
        account.client_id.clone()
    } else {
        REGISTRATION_CLIENT.to_string()
    };
    let url = authorize_url(&AuthorizeParams {
        client_id: &client_for_request,
        redirect_uri: &redirect_uri,
        state: &state,
        nonce: &nonce,
        challenge: &pkce_challenge(&verifier),
        host_id: &account.host_id,
        login_hint: if registered { &account.email } else { "" },
        id_token_hint: if registered { &account.id_token } else { "" },
    });
    open_url(&url)?;
    let (mut browser, callback) = wait_for_callback(&listener, &state).await?;
    drop(listener);
    let result = finish_sign_in(
        account,
        registered,
        callback,
        Pkce {
            verifier: &verifier,
            nonce: &nonce,
            redirect_uri: &redirect_uri,
        },
    )
    .await;
    let page = match &result {
        Ok(status) => result_page(Ok(&status.email)),
        Err(err) => result_page(Err(err)),
    };
    answer(&mut browser, "200 OK", &page).await;
    result
}

/// What this attempt must send back to OpenAI with the code.
struct Pkce<'a> {
    verifier: &'a str,
    nonce: &'a str,
    redirect_uri: &'a str,
}

/// Exchanges the code and keeps the account.
async fn finish_sign_in(
    account: Account,
    registered: bool,
    callback: Callback,
    attempt: Pkce<'_>,
) -> Result<ChatGptStatus, String> {
    let Pkce {
        verifier,
        nonce,
        redirect_uri,
    } = attempt;
    let client_id = match (registered, callback.client_id) {
        (true, Some(issued)) if issued != account.client_id => {
            return Err("OpenAI answered for a different client; try again.".into())
        }
        (true, _) => account.client_id.clone(),
        (false, Some(issued)) if issued != REGISTRATION_CLIENT => issued,
        (false, _) => {
            return Err("OpenAI did not finish registering Loors; try again.".into());
        }
    };
    let token = post_token(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client_id),
        ("code", &callback.code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("resource", RESOURCE),
    ])
    .await
    .map_err(|failure| match failure {
        TokenFailure::Unreachable(message) | TokenFailure::Failed(message) => message,
        TokenFailure::Refused { status, code } => {
            format!("OpenAI did not accept the sign-in (HTTP {status} {code}); try again.")
        }
    })?;
    let id_token = token
        .id_token
        .as_deref()
        .ok_or("OpenAI sent no ID token.")?;
    verify_id_token_signature(id_token, &fetch_jwks().await?)?;
    let identity = check_id_token(id_token, &client_id, nonce, now_secs())?;

    // From here the saved sign-in changes: no refresh may run with it at the same time.
    let _serial = REFRESH_LOCK.lock().await;
    let mut account = load_account().unwrap_or(account);
    if registered && !account.subject.is_empty() && account.subject != identity.subject {
        // This client is registered to another ChatGPT account: never mix the two.
        if !account.refresh_ref.is_empty() {
            return Err(format!(
                "You signed in as {}, but Loors is connected to {}. Sign out first to switch accounts.",
                if identity.email.is_empty() { "another account" } else { &identity.email },
                if account.email.is_empty() { "another ChatGPT account" } else { &account.email },
            ));
        }
        // Signed out: forget that registration (it holds no tokens) and register this account.
        account.client_id.clear();
        account.subject.clear();
        account.email.clear();
        account.id_token.clear();
        account.scopes.clear();
        save_account(&account)?;
        return Err("That ChatGPT account is not the one Loors was registered with. Sign in again to register it.".into());
    }
    let refresh = token
        .refresh_token
        .as_deref()
        .ok_or("OpenAI sent no refresh token, so the sign-in could not be kept.")?;
    let refresh_ref = store_refresh_token(&client_id, refresh)?;
    let old_ref = std::mem::replace(&mut account.refresh_ref, refresh_ref);
    account.client_id = client_id;
    account.subject = identity.subject;
    account.email = identity.email;
    account.id_token = id_token.to_string();
    account.scopes = token.scope.clone().unwrap_or(callback.scope);
    save_account(&account)?;
    if old_ref != account.refresh_ref {
        forget_refresh_token(&old_ref);
    }
    cache_access(&token);
    Ok(chatgpt_status())
}

/// A valid access token, refreshed when it is about to expire.
pub async fn chatgpt_access_token() -> Result<String, ModelError> {
    let fresh = |cached: &Option<CachedToken>| {
        cached
            .as_ref()
            .filter(|t| t.usable(now_secs()))
            .map(|t| t.access_token.clone())
    };
    let plan_allowed = || {
        let account = load_account().unwrap_or_default();
        if account.refresh_ref.is_empty() || account.client_id.is_empty() {
            return Err(
                "Not signed in to ChatGPT. Sign in under Models -> APIs / Cloud -> ChatGPT."
                    .to_string(),
            );
        }
        if !has_scope(&account.scopes, PLAN_SCOPE) {
            return Err("Your ChatGPT sign-in does not allow Loors to use your plan. Sign in again and allow plan usage.".to_string());
        }
        Ok(account)
    };
    if let Some(token) = ACCESS.lock().ok().and_then(|c| fresh(&c)) {
        plan_allowed()?;
        return Ok(token);
    }
    let _serial = REFRESH_LOCK.lock().await;
    if let Some(token) = ACCESS.lock().ok().and_then(|c| fresh(&c)) {
        plan_allowed()?;
        return Ok(token);
    }
    // The app and the CLI share the sign-in: one renews at a time, and the next reads the
    // account again, so it sends the refresh token that renewal left and not the used one.
    let _renewing = lock_renewal().await?;
    let mut account = plan_allowed()?;
    let binding = credential_binding(&account.client_id);
    let refresh = {
        let reference = account.refresh_ref.clone();
        tokio::task::spawn_blocking(move || read_bound_native_credential(&binding, &reference))
            .await
            .map_err(|_| "Credential worker failed")??
    };
    let token = match post_token(&[
        ("grant_type", "refresh_token"),
        ("client_id", &account.client_id),
        ("refresh_token", &refresh),
        ("resource", RESOURCE),
    ])
    .await
    {
        Ok(token) => token,
        Err(TokenFailure::Refused { code, .. }) if is_dead_refresh(&code) => {
            // The user disconnected Loors in ChatGPT, or the sign-in expired. The registration
            // (client id and host id) is kept for the next sign-in.
            forget_refresh_token(&account.refresh_ref);
            account.refresh_ref.clear();
            account.id_token.clear();
            let _ = save_account(&account);
            clear_access();
            return Err("The ChatGPT sign-in is no longer valid (expired or disconnected in ChatGPT). Sign in again under Models -> APIs / Cloud -> ChatGPT.".into());
        }
        Err(TokenFailure::Unreachable(message)) => return Err(ModelError::Unavailable(message)),
        Err(TokenFailure::Failed(message)) => return Err(message.into()),
        Err(TokenFailure::Refused { status, code }) => {
            return Err(ModelError::from_status(
                status,
                format!("Could not renew the ChatGPT sign-in (HTTP {status} {code})."),
                None,
            ))
        }
    };
    // The access token, expiry, scopes and rotated refresh token are replaced together.
    cache_access(&token);
    let mut old_ref = String::new();
    if let Some(new_refresh) = token.refresh_token.as_deref().filter(|r| *r != refresh) {
        let new_ref = store_refresh_token(&account.client_id, new_refresh)?;
        old_ref = std::mem::replace(&mut account.refresh_ref, new_ref);
    }
    if let Some(scope) = &token.scope {
        account.scopes = scope.clone();
    }
    if let Some(id_token) = &token.id_token {
        account.id_token = id_token.clone();
    }
    match save_account(&account) {
        Ok(()) => forget_refresh_token(&old_ref),
        // The old token is kept in the store: it is the only one the file still names.
        Err(err) => eprintln!("Loors: could not save the renewed ChatGPT sign-in: {err}"),
    }
    if !has_scope(&account.scopes, PLAN_SCOPE) {
        return Err("Your ChatGPT sign-in no longer allows Loors to use your plan. Sign in again and allow plan usage.".into());
    }
    Ok(token.access_token)
}

/// Held while the sign-in is renewed, across processes. OpenAI ends a sign-in whose refresh
/// token is sent twice, so two processes renewing at once would sign the person out.
async fn lock_renewal() -> Result<fs::File, String> {
    let path = account_path().with_extension("json.lock");
    tokio::task::spawn_blocking(move || {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("Could not lock the ChatGPT sign-in: {e}"))?;
        file.lock()
            .map_err(|e| format!("Could not lock the ChatGPT sign-in: {e}"))?;
        Ok(file)
    })
    .await
    .map_err(|_| "Credential worker failed".to_string())?
}

pub(crate) fn is_dead_refresh(code: &str) -> bool {
    matches!(
        code,
        "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused"
    )
}

/// Signs out: revokes the session at OpenAI and forgets the tokens. The registration (client
/// id and host id) is kept, so signing in again reuses it.
pub async fn chatgpt_sign_out() -> Result<ChatGptStatus, String> {
    let _serial = REFRESH_LOCK.lock().await;
    let mut account = load_account().unwrap_or_default();
    clear_access();
    if account.refresh_ref.is_empty() {
        return Ok(chatgpt_status());
    }
    let mut revoked = false;
    let binding = credential_binding(&account.client_id);
    let reference = account.refresh_ref.clone();
    if let Ok(Ok(refresh)) =
        tokio::task::spawn_blocking(move || read_bound_native_credential(&binding, &reference))
            .await
    {
        revoked = revoke(&account.client_id, &refresh).await.is_ok();
    }
    forget_refresh_token(&account.refresh_ref);
    account.refresh_ref.clear();
    account.scopes.clear();
    account.id_token.clear();
    save_account(&account)?;
    if !revoked {
        return Err("Signed out of ChatGPT in Loors, but OpenAI did not confirm it. You can disconnect Loors in ChatGPT: Settings -> Security and login -> Login connections.".into());
    }
    Ok(chatgpt_status())
}

/// Revokes the refresh token; network failures and 5xx are retried with backoff.
async fn revoke(client_id: &str, refresh: &str) -> Result<(), String> {
    let client = auth_client()?;
    let mut last = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
        }
        let endpoint = match discovery(&client)
            .await
            .and_then(|d| issuer_endpoint(&d, "revocation_endpoint"))
        {
            Ok(endpoint) => endpoint,
            Err(err) => {
                last = err;
                continue;
            }
        };
        match client
            .post(&endpoint)
            .form(&[
                ("token", refresh),
                ("token_type_hint", "refresh_token"),
                ("client_id", client_id),
            ])
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(response) if response.status().is_server_error() => {
                last = format!("HTTP {}", response.status());
            }
            Ok(response) => return Err(format!("HTTP {}", response.status())),
            Err(err) => last = err.to_string(),
        }
    }
    Err(last)
}

#[cfg(test)]
#[tokio::test]
async fn one_renewal_at_a_time_even_from_another_process() {
    let first = lock_renewal().await.unwrap();
    let second = tokio::spawn(async { lock_renewal().await.map(|_| ()) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !second.is_finished(),
        "a second renewal must wait for the first"
    );
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("the second renewal goes on once the first ends")
        .unwrap()
        .unwrap();
}
