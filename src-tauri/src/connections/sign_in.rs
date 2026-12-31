//! Sign-in in the person's browser: the OAuth authorization-code grant with PKCE, answered on a
//! loopback address that exists only while the sign-in is waiting.

use super::{
    access_token, apply_token, base_form, find, invalidate, remember_account, slot, token_request,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const WAIT: Duration = Duration::from_secs(180);

/// Raised by `cancel`, and by every new sign-in, to end the one that was waiting.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn cancel() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("No randomness available: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The address the signed-in person goes by, from the id token the provider sent with the tokens.
/// It only labels the account in the interface; nothing is decided on it.
fn account_of(body: &Value) -> String {
    let claims = body
        .get("id_token")
        .and_then(Value::as_str)
        .and_then(|token| token.split('.').nth(1))
        .and_then(|part| URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok())
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
    claims
        .and_then(|c| {
            ["preferred_username", "email"]
                .iter()
                .find_map(|key| c.get(key).and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_default()
}

/// Signs a person in: `open` shows the provider's page, and the call returns their address once
/// the provider sends the browser back.
pub async fn sign_in(
    id: &str,
    open: impl FnOnce(&str) -> Result<(), String>,
) -> Result<String, String> {
    let connection = find(id)?;
    if connection.grant != "authorization_code" {
        return Err("This connection is not one a person signs in to in the browser".into());
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("Could not wait for the sign-in: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    // Microsoft registers `localhost` for desktop apps, Google the loopback address.
    let host = if connection.preset == "ms365" {
        "localhost"
    } else {
        "127.0.0.1"
    };
    let redirect = format!("http://{host}:{port}");
    let verifier = random()?;
    let state = random()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

    let mut url = Url::parse(&connection.auth_url).map_err(|_| "Invalid authUrl")?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &connection.client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("scope", &connection.scope)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        match connection.preset.as_str() {
            "google" => {
                // Without these Google gives no refresh token.
                query
                    .append_pair("access_type", "offline")
                    .append_pair("prompt", "consent");
            }
            "ms365" => {
                query.append_pair("prompt", "select_account");
            }
            _ => {}
        }
    }
    open(url.as_str())?;

    let deadline = tokio::time::Instant::now() + WAIT;
    let code = loop {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return Err("Sign-in cancelled".into());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Nobody finished signing in within three minutes".into());
        }
        let accepted = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
        let Ok(Ok((stream, _))) = accepted else {
            continue;
        };
        if let Some(answer) = answer(stream, &state).await {
            break answer?;
        }
    };

    let mut form = base_form(&connection);
    form.push(("grant_type", "authorization_code".into()));
    form.push(("code", code));
    form.push(("redirect_uri", redirect));
    form.push(("code_verifier", verifier));
    let body = token_request(&connection.token_url, &form)
        .await
        .map_err(|e| format!("Sign-in failed: {e}"))?;
    let account = account_of(&body);
    {
        let slot = slot(id);
        let mut state = slot.state.lock().await;
        state.restored = true;
        apply_token(&mut state, id, &body);
    }
    remember_account(id, &account)?;
    Ok(account)
}

/// Reads one request to the loopback address. `None` for anything that is not this sign-in's
/// answer (a favicon, or another program knocking).
async fn answer(mut stream: tokio::net::TcpStream, state: &str) -> Option<Result<String, String>> {
    let mut request = Vec::new();
    let read = async {
        let mut chunk = [0u8; 2048];
        while request.len() < 16 * 1024 && !request.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => request.extend_from_slice(&chunk[..n]),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .ok()?;
    let request = String::from_utf8_lossy(&request);
    let target = request.split_whitespace().nth(1)?;
    let url = Url::parse(&format!("http://localhost{target}")).ok()?;
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    let result = (param("state").as_deref() == Some(state)).then(|| match param("code") {
        Some(code) => Ok(code),
        None => Err(format!(
            "The provider refused the sign-in: {}",
            param("error_description")
                .or_else(|| param("error"))
                .unwrap_or_else(|| "no code".into())
        )),
    });
    let page = match &result {
        Some(Ok(_)) => "Signed in. You can close this window and go back to Loors.",
        Some(Err(_)) => "The sign-in did not finish. Go back to Loors for the details.",
        None => "Nothing to see here.",
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    result
}

/// Proves the account still works by getting a fresh token, and says who it belongs to.
pub async fn test(id: &str) -> Result<String, String> {
    let connection = find(id)?;
    invalidate(id).await;
    access_token(&connection).await?;
    Ok(connection.account)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connections::{save_connection, Connection};

    /// A token endpoint that answers one exchange and returns the form it was sent.
    async fn token_server() -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            let mut chunk = [0u8; 4096];
            while !request.contains("code_verifier=") {
                let n = stream.read(&mut chunk).await.unwrap();
                request.push_str(&String::from_utf8_lossy(&chunk[..n]));
            }
            let claims = URL_SAFE_NO_PAD.encode(r#"{"preferred_username":"ana@example.com"}"#);
            let body = format!(
                r#"{{"access_token":"at","refresh_token":"rt","id_token":"h.{claims}.s"}}"#
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            request
        });
        (url, task)
    }

    #[tokio::test]
    async fn a_browser_sign_in_exchanges_the_code_with_its_verifier() {
        let _env = crate::connections::tests::authorization::ENV_LOCK
            .lock()
            .await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("LOORS_DATA_DIR", dir.path());
        let (token_url, server) = token_server().await;
        save_connection(Connection {
            id: "browser".into(),
            grant: "authorization_code".into(),
            auth_url: "https://login.example.com/authorize".into(),
            token_url,
            client_id: "app".into(),
            scope: "openid".into(),
            allowed_hosts: vec!["api.example.com".into()],
            ..Default::default()
        })
        .unwrap();

        // The "browser": a forged answer first, then the provider sending the person back.
        let account = sign_in("browser", |page| {
            let page = Url::parse(page).unwrap();
            let get = |name: &str| {
                page.query_pairs()
                    .find(|(k, _)| k == name)
                    .unwrap()
                    .1
                    .into_owned()
            };
            assert_eq!(get("code_challenge_method"), "S256");
            let (back, state) = (get("redirect_uri"), get("state"));
            tokio::spawn(async move {
                let client = reqwest::Client::new();
                let _ = client
                    .get(format!("{back}/?code=forged&state=no"))
                    .send()
                    .await;
                let _ = client
                    .get(format!("{back}/?code=real&state={state}"))
                    .send()
                    .await;
            });
            Ok(())
        })
        .await
        .unwrap();

        assert_eq!(account, "ana@example.com");
        assert!(server.await.unwrap().contains("code=real"));
        std::env::remove_var("LOORS_DATA_DIR");
    }

    #[test]
    fn a_mail_account_is_allowed_on_the_mail_servers() {
        let account = Connection {
            id: "mail".into(),
            preset: "ms365".into(),
            grant: "authorization_code".into(),
            service: "mail".into(),
            client_id: "app".into(),
            ..Default::default()
        }
        .resolved()
        .unwrap();
        assert!(account.scope.contains("SMTP.Send"));
        assert!(account
            .allowed_hosts
            .contains(&"smtp.office365.com".to_string()));
    }
}
