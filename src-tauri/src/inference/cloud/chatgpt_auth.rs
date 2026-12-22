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

#[derive(Debug, PartialEq)]
pub(crate) struct Callback {
    pub code: String,
    pub scope: String,
    pub client_id: Option<String>,
}

/// A request to the callback that is not the answer to this attempt (an old tab, another page).
pub(crate) const STRAY_CALLBACK: &str = "The sign-in answer did not match this attempt; try again.";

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
        return Err(STRAY_CALLBACK.into());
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
    #[serde(default)]
    pub earliest_refresh_at: Option<Value>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Identity {
    pub subject: String,
    pub email: String,
}

/// Checks the ID token's claims (its signature is checked by `verify_id_token_signature`).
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

/// Checks the ID token's RS256 signature against OpenAI's published keys (JWKS).
pub(crate) fn verify_id_token_signature(id_token: &str, jwks: &Value) -> Result<(), String> {
    let invalid = || "OpenAI sent an ID token whose signature could not be verified.".to_string();
    let mut parts = id_token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let header: Value = URL_SAFE_NO_PAD
        .decode(header)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(invalid)?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(invalid());
    }
    let kid = header.get("kid").and_then(Value::as_str);
    let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| invalid())?;
    let signed = format!(
        "{}.{payload}",
        id_token.split('.').next().unwrap_or_default()
    );
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let verified = keys
        .iter()
        .filter(|k| k.get("kty").and_then(Value::as_str) == Some("RSA"))
        .filter(|k| {
            k.get("use")
                .and_then(Value::as_str)
                .is_none_or(|u| u == "sig")
        })
        .filter(|k| kid.is_none() || k.get("kid").and_then(Value::as_str) == kid)
        .any(|k| {
            let part = |name: &str| {
                k.get(name)
                    .and_then(Value::as_str)
                    .and_then(|v| URL_SAFE_NO_PAD.decode(v).ok())
            };
            let (Some(n), Some(e)) = (part("n"), part("e")) else {
                return false;
            };
            ring::signature::RsaPublicKeyComponents { n, e }
                .verify(
                    &ring::signature::RSA_PKCS1_2048_8192_SHA256,
                    signed.as_bytes(),
                    &signature,
                )
                .is_ok()
        });
    if verified {
        Ok(())
    } else {
        Err(invalid())
    }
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

async fn bind_callback() -> Result<tokio::net::TcpListener, String> {
    match tokio::net::TcpListener::bind(("127.0.0.1", PREFERRED_PORT)).await {
        Ok(listener) => Ok(listener),
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("Could not open a local port for the sign-in: {e}")),
    }
}

/// Escapes text for HTML.
fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The app icon on the result page. Only the desktop app signs in, and the server image does not
/// ship the icons folder.
#[cfg(feature = "desktop")]
const LOGO_PNG: &[u8] = include_bytes!("../../../icons/128x128.png");
#[cfg(not(feature = "desktop"))]
const LOGO_PNG: &[u8] = &[];

/// The page the browser shows once the sign-in has finished: `Ok(email)` or `Err(message)`.
/// In English and Spanish, following the browser's language; colours follow Loors' themes.
pub(crate) fn result_page(outcome: Result<&str, &str>) -> String {
    use base64::engine::general_purpose::STANDARD;
    let logo = STANDARD.encode(LOGO_PNG);
    let (state, icon, en_title, es_title, detail) = match outcome {
        Ok(email) => (
            "ok",
            r#"<path d="M5 12.5l4.5 4.5L19 7.5"/>"#,
            "You're signed in",
            "Sesión iniciada",
            if email.is_empty() {
                String::new()
            } else {
                format!(r#"<p class="who">{}</p>"#, html_escape(email))
            },
        ),
        Err(message) => (
            "err",
            r#"<path d="M7 7l10 10M17 7L7 17"/>"#,
            "Sign-in failed",
            "No se pudo iniciar sesión",
            format!(r#"<p class="msg">{}</p>"#, html_escape(message)),
        ),
    };
    let (en_hint, es_hint) = if state == "ok" {
        (
            "Loors can now use your ChatGPT plan. You can close this tab and go back to Loors.",
            "Loors ya puede usar tu plan de ChatGPT. Puedes cerrar esta pestaña y volver a Loors.",
        )
    } else {
        (
            "Close this tab and try again from Loors.",
            "Cierra esta pestaña y vuelve a intentarlo desde Loors.",
        )
    };
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Loors · ChatGPT</title>
<link rel="icon" href="data:image/png;base64,{logo}">
<style>
:root{{--bg:#070b09;--card:#0e1512;--border:rgba(216,228,220,.11);--text:#d8e4dc;--muted:#8fa197;--ok:#62f2a8;--err:#ff5d73;color-scheme:dark}}
@media (prefers-color-scheme:light){{:root{{--bg:#e4e6e1;--card:#f4f5f2;--border:rgba(22,32,26,.12);--text:#16201a;--muted:#5b6a61;--ok:#16a34a;--err:#dc2626;color-scheme:light}}}}
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:grid;place-items:center;padding:24px;background:radial-gradient(60rem 30rem at 50% -10%,color-mix(in srgb,var(--ok) 10%,transparent),transparent 70%),var(--bg);color:var(--text);font:15px/1.55 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif}}
main{{width:min(440px,100%);background:var(--card);border:1px solid var(--border);border-radius:18px;padding:36px 32px 28px;text-align:center;box-shadow:0 24px 60px rgba(0,0,0,.25);animation:in .35s ease-out}}
@keyframes in{{from{{transform:translateY(6px)}}}}
.brand{{display:flex;align-items:center;justify-content:center;gap:10px;margin-bottom:28px;color:var(--muted);font-size:13px;letter-spacing:.02em}}
.brand img{{width:28px;height:28px;border-radius:7px}}
.brand b{{color:var(--text);font-weight:600}}
.badge{{width:64px;height:64px;margin:0 auto 18px;border-radius:50%;display:grid;place-items:center;background:color-mix(in srgb,var(--c) 14%,transparent);box-shadow:0 0 0 6px color-mix(in srgb,var(--c) 6%,transparent)}}
.badge svg{{width:30px;height:30px;fill:none;stroke:var(--c);stroke-width:2.4;stroke-linecap:round;stroke-linejoin:round}}
.ok{{--c:var(--ok)}}.err{{--c:var(--err)}}
h1{{margin:0 0 6px;font-size:22px;font-weight:650;letter-spacing:-.01em}}
.who{{margin:0 0 14px;font-weight:600;color:var(--c)}}
.msg{{margin:12px 0 14px;padding:10px 12px;border-radius:10px;background:color-mix(in srgb,var(--err) 9%,transparent);border:1px solid color-mix(in srgb,var(--err) 25%,transparent);font-size:13.5px;text-align:left;overflow-wrap:anywhere}}
.hint{{margin:0;color:var(--muted);font-size:14px}}
html.es .en,html:not(.es) .es{{display:none}}
</style>
<script>if((navigator.language||"").toLowerCase().startsWith("es"))document.documentElement.className="es",document.documentElement.lang="es";</script>
</head><body>
<main class="{state}">
<div class="brand"><img src="data:image/png;base64,{logo}" alt=""><span><b>Loors</b> · ChatGPT</span></div>
<div class="badge"><svg viewBox="0 0 24 24">{icon}</svg></div>
<h1><span class="en">{en_title}</span><span class="es">{es_title}</span></h1>
{detail}
<p class="hint"><span class="en">{en_hint}</span><span class="es">{es_hint}</span></p>
</main>
</body></html>"#
    )
}

async fn answer(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Waits for the browser to come back to the loopback address with the answer.
/// The browser's connection stays open, to show the result once the sign-in has finished.
async fn wait_for_callback(
    listener: &tokio::net::TcpListener,
    state: &str,
) -> Result<(tokio::net::TcpStream, Callback), String> {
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
            Ok(Some(callback)) => return Ok((stream, callback)),
            Ok(None) => answer(&mut stream, "404 Not Found", "").await,
            // Not this attempt's answer: refuse it and keep waiting for the real one.
            Err(err) if err.starts_with("The browser sent") || err == STRAY_CALLBACK => {
                answer(&mut stream, "400 Bad Request", "").await
            }
            Err(err) => {
                answer(&mut stream, "200 OK", &result_page(Err(&err))).await;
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
pub async fn chatgpt_access_token() -> Result<String, String> {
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
        Err((_, code)) if is_dead_refresh(&code) => {
            // The user disconnected Loors in ChatGPT, or the sign-in expired. The registration
            // (client id and host id) is kept for the next sign-in.
            forget_refresh_token(&account.refresh_ref);
            account.refresh_ref.clear();
            account.id_token.clear();
            let _ = save_account(&account);
            clear_access();
            return Err("The ChatGPT sign-in is no longer valid (expired or disconnected in ChatGPT). Sign in again under Models -> APIs / Cloud -> ChatGPT.".into());
        }
        Err((_, code)) if code.starts_with("Could not") || code.starts_with("OpenAI sent") => {
            return Err(code);
        }
        Err((status, code)) => {
            return Err(format!(
                "Could not renew the ChatGPT sign-in (HTTP {status} {code})."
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
