//! The page of this computer where the browser comes back after signing in.

use super::*;

#[derive(Debug, PartialEq)]
pub(crate) struct Callback {
    pub code: String,
    pub scope: String,
    pub client_id: Option<String>,
}

/// Why a request to the callback brings no authorization code.
#[derive(Debug, PartialEq)]
pub(crate) enum CallbackError {
    /// It is not the answer to this attempt (an old tab, another page).
    Stray,
    /// It is, and OpenAI or the person said no.
    Refused(String),
}

/// Reads the browser's request line (`GET /auth/callback?... HTTP/1.1`). `Ok(None)` means it
/// was some other request (a favicon), to answer and keep waiting.
pub(crate) fn parse_callback(
    request_line: &str,
    expected_state: &str,
) -> Result<Option<Callback>, CallbackError> {
    let target = request_line
        .strip_prefix("GET ")
        .and_then(|rest| rest.split(' ').next())
        .ok_or(CallbackError::Stray)?;
    let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|_| CallbackError::Stray)?;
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
        return Err(CallbackError::Stray);
    }
    if let Some(error) = get("error") {
        return Err(CallbackError::Refused(if error == "access_denied" {
            "Sign-in was cancelled in the browser.".into()
        } else {
            let detail = get("error_description").unwrap_or_default();
            format!("OpenAI refused the sign-in ({error}). {detail}")
                .trim()
                .to_string()
        }));
    }
    let code = get("code")
        .filter(|c| !c.is_empty())
        .ok_or_else(|| CallbackError::Refused("OpenAI sent no authorization code.".into()))?;
    Ok(Some(Callback {
        code,
        scope: get("scope").unwrap_or_default(),
        client_id: get("client_id").filter(|c| !c.is_empty()),
    }))
}

pub(super) async fn bind_callback() -> Result<tokio::net::TcpListener, String> {
    match tokio::net::TcpListener::bind(("127.0.0.1", PREFERRED_PORT)).await {
        Ok(listener) => Ok(listener),
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("Could not open a local port for the sign-in: {e}")),
    }
}

/// Escapes text for HTML.
pub(super) fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// The app icon on the result page. Only the desktop app signs in, and the server image does not
/// ship the icons folder.
#[cfg(feature = "desktop")]
pub(super) const LOGO_PNG: &[u8] = include_bytes!("../../../../icons/128x128.png");
#[cfg(not(feature = "desktop"))]
pub(super) const LOGO_PNG: &[u8] = &[];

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
:root{{--bg:#171519;--card:#222025;--border:rgba(235,231,241,.11);--text:#ebe8f0;--muted:#aba8b0;--ok:#7cd591;--err:#fa94ad;color-scheme:dark}}
@media (prefers-color-scheme:light){{:root{{--bg:#fcfbfe;--card:#edeaf3;--border:rgba(68,65,72,.14);--text:#27252b;--muted:#5f5c64;--ok:#176933;--err:#ac064f;color-scheme:light}}}}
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

pub(super) async fn answer(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Waits for the browser to come back to the loopback address with the answer.
/// The browser's connection stays open, to show the result once the sign-in has finished.
pub(super) async fn wait_for_callback(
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
            Err(CallbackError::Stray) => answer(&mut stream, "400 Bad Request", "").await,
            Err(CallbackError::Refused(err)) => {
                answer(&mut stream, "200 OK", &result_page(Err(&err))).await;
                return Err(err);
            }
        }
    }
}
