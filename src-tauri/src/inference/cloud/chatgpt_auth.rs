//! Sign in with ChatGPT: lets the user spend their ChatGPT plan (Plus or Pro) on Loors'
//! requests, through OpenAI's official OAuth flow for open-source and locally run tools
//! (https://developers.openai.com/siwc/token-sharing-open-source).
//!
//! The first sign-in registers Loors with `client_id=dynamic_agent_client`; OpenAI returns the
//! client id issued to this user and host, which is kept and reused. The refresh token lives in
//! the system credential store; the access token (one hour) is only kept in memory.

#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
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
    }
    url.into()
}

#[derive(Debug, PartialEq)]
pub(crate) struct Callback {
    pub code: String,
    pub scope: String,
    pub client_id: Option<String>,
}

/// Reads the browser's request line (`GET /auth/callback?... HTTP/1.1`). `Ok(None)` means it
/// was some other request (a favicon), to answer and keep waiting.
pub(crate) fn parse_callback(
    request_line: &str,
    expected_state: &str,
) -> Result<Option<Callback>, String> {
    let target = request_line
        .strip_prefix("GET ")
        .and_then(|rest| rest.split(' ').next())
        .ok_or("The browser sent an unexpected request.")?;
    let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|_| "The browser sent an unexpected request.")?;
    if url.path() != CALLBACK_PATH {
        return Ok(None);
    }
    let get = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    // The state is checked first: anything else could come from another page.
    if get("state").as_deref() != Some(expected_state) {
        return Err("The sign-in answer did not match this attempt; try again.".into());
    }
    if let Some(error) = get("error") {
        return Err(if error == "access_denied" {
            "Sign-in was cancelled in the browser.".into()
        } else {
            let detail = get("error_description").unwrap_or_default();
            format!("OpenAI refused the sign-in ({error}). {detail}")
                .trim()
                .to_string()
        });
    }
    let code = get("code")
        .filter(|c| !c.is_empty())
        .ok_or("OpenAI sent no authorization code.")?;
    Ok(Some(Callback {
        code,
        scope: get("scope").unwrap_or_default(),
        client_id: get("client_id").filter(|c| !c.is_empty()),
    }))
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
}

#[derive(Debug, PartialEq)]
pub(crate) struct Identity {
    pub subject: String,
    pub email: String,
}

/// Checks the ID token's claims. Its signature is not checked: it comes straight from the
/// token endpoint over TLS, which OpenID Connect Core (3.1.3.7) accepts in place of it.
pub(crate) fn check_id_token(
    id_token: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Identity, String> {
    let payload = id_token
        .split('.')
        .nth(1)
        .ok_or("OpenAI sent an invalid ID token.")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| "OpenAI sent an invalid ID token.")?;
    let claims: Value =
        serde_json::from_slice(&bytes).map_err(|_| "OpenAI sent an invalid ID token.")?;
    if claims.get("iss").and_then(Value::as_str) != Some(ISSUER) {
        return Err("The ID token was not issued by OpenAI.".into());
    }
    let audience_ok = match claims.get("aud") {
        Some(Value::String(aud)) => aud == client_id,
        Some(Value::Array(list)) => list.iter().any(|a| a.as_str() == Some(client_id)),
        _ => false,
    };
    if !audience_ok {
        return Err("The ID token is for another application.".into());
    }
    if claims
        .get("exp")
        .and_then(Value::as_u64)
        .is_none_or(|exp| exp + 60 < now)
    {
        return Err("The ID token has expired; try again.".into());
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err("The ID token does not belong to this sign-in; try again.".into());
    }
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("The ID token has no subject.")?
        .to_string();
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok(Identity { subject, email })
}

fn auth_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))
}

/// The OAuth error code of a failed token request (`invalid_grant`...), if it has one.
async fn token_error(response: reqwest::Response) -> (u16, String) {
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
    (status, code)
}

async fn post_token(form: &[(&str, &str)]) -> Result<TokenResponse, (u16, String)> {
    let client = auth_client().map_err(|e| (0, e))?;
    let response = client
        .post(TOKEN_URL)
        .form(form)
        .send()
        .await
        .map_err(|e| (0, format!("Could not reach OpenAI: {e}")))?;
    if !response.status().is_success() {
        return Err(token_error(response).await);
    }
    let value = bounded_provider_json(response, 256 * 1024)
        .await
        .map_err(|e| (0, e))?;
    serde_json::from_value(value).map_err(|_| (0, "OpenAI sent an invalid token response.".into()))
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

fn cache_access(token: &TokenResponse) {
    if let Ok(mut cached) = ACCESS.lock() {
        *cached = Some(CachedToken {
            access_token: token.access_token.clone(),
            expires_at: now_secs() + token.expires_in.unwrap_or(3600),
        });
    }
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

async fn bind_callback() -> Result<tokio::net::TcpListener, String> {
    match tokio::net::TcpListener::bind(("127.0.0.1", PREFERRED_PORT)).await {
        Ok(listener) => Ok(listener),
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("Could not open a local port for the sign-in: {e}")),
    }
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Loors</title><body style=\"font-family:sans-serif;padding:3em\"><h2>Loors</h2><p>You can close this tab and go back to Loors.</p><p>Puedes cerrar esta pestaña y volver a Loors.</p>";

async fn answer(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Waits for the browser to come back to the loopback address with the answer.
async fn wait_for_callback(
    listener: &tokio::net::TcpListener,
    state: &str,
) -> Result<Callback, String> {
    let deadline = tokio::time::Instant::now() + SIGN_IN_TIMEOUT;
    loop {
        if SIGN_IN_CANCEL.load(Ordering::SeqCst) {
            return Err("Sign-in cancelled.".into());
        }
        let accepted = tokio::time::timeout(Duration::from_millis(250), listener.accept()).await;
        if tokio::time::Instant::now() > deadline {
            return Err("The sign-in took too long (5 minutes); try again.".into());
        }
        let Ok(Ok((mut stream, _))) = accepted else {
            continue;
        };
        let mut buf = vec![0u8; 8192];
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(0);
        let text = String::from_utf8_lossy(&buf[..read]);
        let line = text.lines().next().unwrap_or_default();
        match parse_callback(line, state) {
            Ok(Some(callback)) => {
                answer(&mut stream, "200 OK", DONE_PAGE).await;
                return Ok(callback);
            }
            Ok(None) => answer(&mut stream, "404 Not Found", "").await,
            Err(err) if err.starts_with("The browser sent") => {
                answer(&mut stream, "400 Bad Request", "").await
            }
            Err(err) => {
                answer(&mut stream, "200 OK", DONE_PAGE).await;
                return Err(err);
            }
        }
    }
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
    });
    open_url(&url)?;
    let callback = wait_for_callback(&listener, &state).await?;
    drop(listener);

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
        ("code_verifier", &verifier),
        ("redirect_uri", &redirect_uri),
        ("resource", RESOURCE),
    ])
    .await
    .map_err(|(status, code)| {
        if code.starts_with("Could not") || code.starts_with("OpenAI sent") {
            code
        } else {
            format!("OpenAI did not accept the sign-in (HTTP {status} {code}); try again.")
        }
    })?;
    let id_token = token
        .id_token
        .as_deref()
        .ok_or("OpenAI sent no ID token.")?;
    let identity = check_id_token(id_token, &client_id, &nonce, now_secs())?;
    if registered && !account.subject.is_empty() && account.subject != identity.subject {
        // Another ChatGPT account on the same client: start its registration afresh.
        account.client_id.clear();
        forget_refresh_token(&account.refresh_ref);
        account.refresh_ref.clear();
        save_account(&account)?;
        return Err("That is a different ChatGPT account than the one Loors registered. Sign in again to register it.".into());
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
    account.scopes = token.scope.clone().unwrap_or(callback.scope);
    save_account(&account)?;
    if old_ref != account.refresh_ref {
        forget_refresh_token(&old_ref);
    }
    cache_access(&token);
    Ok(chatgpt_status())
}

/// A valid access token, refreshed when it is about to expire.
pub async fn chatgpt_access_token() -> Result<String, String> {
    let fresh = |cached: &Option<CachedToken>| {
        cached
            .as_ref()
            .filter(|t| t.expires_at > now_secs() + REFRESH_MARGIN_SECS)
            .map(|t| t.access_token.clone())
    };
    if let Some(token) = ACCESS.lock().ok().and_then(|c| fresh(&c)) {
        return Ok(token);
    }
    let _serial = REFRESH_LOCK.lock().await;
    if let Some(token) = ACCESS.lock().ok().and_then(|c| fresh(&c)) {
        return Ok(token);
    }
    let mut account = load_account().unwrap_or_default();
    if account.refresh_ref.is_empty() || account.client_id.is_empty() {
        return Err(
            "Not signed in to ChatGPT. Sign in under Models -> APIs / Cloud -> ChatGPT.".into(),
        );
    }
    if !has_scope(&account.scopes, PLAN_SCOPE) {
        return Err("Your ChatGPT sign-in does not allow Loors to use your plan. Sign in again and allow plan usage.".into());
    }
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
        Err((_, code)) if is_dead_refresh(&code) => {
            // The user disconnected Loors in ChatGPT, or the sign-in expired.
            forget_refresh_token(&account.refresh_ref);
            account.refresh_ref.clear();
            let _ = save_account(&account);
            clear_access();
            return Err("The ChatGPT sign-in is no longer valid (expired or disconnected in ChatGPT). Sign in again under Models -> APIs / Cloud -> ChatGPT.".into());
        }
        Err((status, code)) if code.starts_with("Could not") || code.starts_with("OpenAI sent") => {
            let _ = status;
            return Err(code);
        }
        Err((status, code)) => {
            return Err(format!(
                "Could not renew the ChatGPT sign-in (HTTP {status} {code})."
            ))
        }
    };
    if let Some(new_refresh) = token.refresh_token.as_deref().filter(|r| *r != refresh) {
        let new_ref = store_refresh_token(&account.client_id, new_refresh)?;
        let old_ref = std::mem::replace(&mut account.refresh_ref, new_ref);
        if let Some(scope) = &token.scope {
            account.scopes = scope.clone();
        }
        save_account(&account)?;
        forget_refresh_token(&old_ref);
    }
    cache_access(&token);
    Ok(token.access_token)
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
    save_account(&account)?;
    if !revoked {
        return Err("Signed out of ChatGPT in Loors, but OpenAI did not confirm it. You can disconnect Loors in ChatGPT: Settings -> Security and login -> Login connections.".into());
    }
    Ok(chatgpt_status())
}

async fn revoke(client_id: &str, refresh: &str) -> Result<(), String> {
    let client = auth_client()?;
    let discovery: Value = client
        .get(DISCOVERY_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let endpoint = discovery
        .get("revocation_endpoint")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("https://auth.openai.com/"))
        .ok_or("No revocation endpoint")?;
    let response = client
        .post(endpoint)
        .form(&[
            ("token", refresh),
            ("token_type_hint", "refresh_token"),
            ("client_id", client_id),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {}", response.status()))
    }
}
