use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::Mutex as AsyncMutex;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

mod interact;
pub use interact::browser_interact;
mod drive;
use drive::drive_cdp_action;

#[derive(Debug, Clone, Serialize)]
pub struct BrowserFrameEvent {
    pub session_id: String,
    pub url: String,
    pub title: String,
    pub action: String,
    pub target_label: Option<String>,
    pub cursor_x: Option<f64>,
    pub cursor_y: Option<f64>,
    pub frame_base64: String,
    pub console_errors: Vec<String>,
    pub network_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserScreencastEvent {
    pub session_id: String,
    pub frame_base64: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
}

type FrameCallback = Arc<dyn Fn(BrowserFrameEvent) + Send + Sync>;
type ScreencastCallback = Arc<dyn Fn(BrowserScreencastEvent) + Send + Sync>;

static FRAME_LISTENER: OnceLock<Mutex<Option<FrameCallback>>> = OnceLock::new();
static SCREENCAST_LISTENER: OnceLock<Mutex<Option<ScreencastCallback>>> = OnceLock::new();

pub fn set_browser_frame_listener<F>(cb: F)
where
    F: Fn(BrowserFrameEvent) + Send + Sync + 'static,
{
    let slot = FRAME_LISTENER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(cb));
    }
}

pub fn set_browser_screencast_listener<F>(cb: F)
where
    F: Fn(BrowserScreencastEvent) + Send + Sync + 'static,
{
    let slot = SCREENCAST_LISTENER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(cb));
    }
}

fn emit_browser_frame(ev: BrowserFrameEvent) {
    if let Some(slot) = FRAME_LISTENER.get() {
        if let Ok(guard) = slot.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(ev);
            }
        }
    }
}

fn emit_browser_screencast(ev: BrowserScreencastEvent) {
    if let Some(slot) = SCREENCAST_LISTENER.get() {
        if let Ok(guard) = slot.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(ev);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserTabInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    pub active: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInteractRequest {
    pub action: String,
    pub url: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub button: Option<String>,
    pub click_count: Option<u32>,
    pub delta_x: Option<f64>,
    pub delta_y: Option<f64>,
    pub text: Option<String>,
    pub key: Option<String>,
    pub code: Option<String>,
    pub modifiers: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub device_scale_factor: Option<f64>,
    pub tab_id: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInteractResponse {
    pub active: bool,
    pub url: String,
    pub title: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub frame_base64: Option<String>,
    pub frame_mime: String,
    pub tabs: Vec<BrowserTabInfo>,
}

fn validate_cdp_endpoint(raw: &str, expected_port: u16) -> Result<(), String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid CDP endpoint")?;
    if url.scheme() != "ws"
        || url.host_str() != Some("127.0.0.1")
        || url.port() != Some(expected_port)
        || expected_port == 0
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().starts_with("/devtools/page/")
    {
        return Err("Untrusted CDP endpoint".into());
    }
    Ok(())
}

struct CdpReq {
    method: String,
    params: Value,
    reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
}

struct CdpActor {
    ws_url: String,
    session_key: String,
    screencast_dims: Option<(u32, u32)>,
    tx: tokio::sync::mpsc::Sender<CdpReq>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for CdpActor {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl CdpActor {
    async fn connect(ws_url: String, session_key: String, port: u16) -> Result<Self, String> {
        validate_cdp_endpoint(&ws_url, port)?;
        let (mut ws, _) = connect_async(&ws_url)
            .await
            .map_err(|e| format!("CDP WebSocket error: {e}"))?;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<CdpReq>(64);
        let sk = session_key.clone();

        let handle = tokio::spawn(async move {
            let mut next_id: u64 = 1;
            let mut pending: HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, String>>> =
                HashMap::new();

            loop {
                tokio::select! {
                    maybe_req = rx.recv() => {
                        let Some(req) = maybe_req else { break };
                        let id = next_id;
                        next_id += 1;
                        let payload = json!({
                            "id": id,
                            "method": req.method,
                            "params": req.params
                        });
                        if let Err(e) = ws.send(Message::Text(payload.to_string())).await {
                            let _ = req.reply.send(Err(format!("Could not send CDP '{}': {e}", req.method)));
                            break;
                        }
                        pending.retain(|_, reply| !reply.is_closed());
                        pending.insert(id, req.reply);
                    }
                    maybe_msg = ws.next() => {
                        let Some(Ok(msg)) = maybe_msg else { break };
                        let Message::Text(txt) = msg else { continue };
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else { continue };

                        if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
                            if let Some(reply) = pending.remove(&id) {
                                if let Some(err) = val.get("error") {
                                    let _ = reply.send(Err(format!("Error CDP: {err}")));
                                } else {
                                    let _ = reply.send(Ok(val.get("result").cloned().unwrap_or(Value::Null)));
                                }
                            }
                            continue;
                        }

                        if val.get("method").and_then(|m| m.as_str()) == Some("Page.screencastFrame") {
                            if let Some(params) = val.get("params") {
                                if let (Some(frame_sid), Some(data)) = (
                                    params.get("sessionId").and_then(|v| v.as_i64()),
                                    params.get("data").and_then(|v| v.as_str()),
                                ) {
                                    let ack_id = next_id;
                                    next_id += 1;
                                    let ack = json!({
                                        "id": ack_id,
                                        "method": "Page.screencastFrameAck",
                                        "params": { "sessionId": frame_sid }
                                    });
                                    if ws.send(Message::Text(ack.to_string())).await.is_err() {
                                        break;
                                    }
                                    let meta = params.get("metadata");
                                    let vw = meta
                                        .and_then(|m| m.get("deviceWidth"))
                                        .and_then(|v| v.as_f64())
                                        .map(|v| v.round() as u32)
                                        .unwrap_or(0);
                                    let vh = meta
                                        .and_then(|m| m.get("deviceHeight"))
                                        .and_then(|v| v.as_f64())
                                        .map(|v| v.round() as u32)
                                        .unwrap_or(0);
                                    emit_browser_screencast(BrowserScreencastEvent {
                                        session_id: sk.clone(),
                                        frame_base64: data.to_string(),
                                        viewport_width: vw,
                                        viewport_height: vh,
                                    });
                                }
                            }
                        }
                    }
                }
            }

            for (_, reply) in pending.drain() {
                let _ = reply.send(Err("CDP connection closed unexpectedly.".to_string()));
            }
        });

        Ok(Self {
            ws_url,
            session_key,
            screencast_dims: None,
            tx,
            handle,
        })
    }

    fn is_alive_for(&self, ws_url: &str, session_key: &str) -> bool {
        self.ws_url == ws_url
            && self.session_key == session_key
            && !self.handle.is_finished()
            && !self.tx.is_closed()
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.tx
            .try_send(CdpReq {
                method: method.to_string(),
                params,
                reply: reply_tx,
            })
            .map_err(|_| format!("CDP channel closed while sending '{method}'"))?;
        tokio::time::timeout(Duration::from_secs(15), reply_rx)
            .await
            .map_err(|_| format!("Timed out waiting for CDP response '{method}'."))?
            .map_err(|_| format!("CDP connection closed while waiting for '{method}'."))?
    }

    async fn eval(&self, expression: &str) -> Result<String, String> {
        let res = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true
                }),
            )
            .await?;
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| {
                v.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| Some(v.to_string()))
            })
            .unwrap_or_default())
    }
}

struct PersistentBrowser {
    child: Child,
    /// The launcher process exited successfully after handing off to a detached
    /// browser (e.g. recent msedge.exe builds); liveness is then probed via CDP.
    detached: bool,
    port: u16,
    headless: bool,
    profile_dir: PathBuf,
    persistent_profile: bool,
    ws_url: String,
    active_target_id: String,
    current_url: String,
    viewport_width: u32,
    viewport_height: u32,
    device_scale_factor: f64,
    actor: Option<CdpActor>,
    session_tabs: HashMap<String, Vec<String>>,
    session_active_tab: HashMap<String, String>,
}

async fn ensure_actor<'a>(
    session: &'a mut PersistentBrowser,
    session_key: &str,
) -> Result<(&'a mut CdpActor, bool), String> {
    let alive = session
        .actor
        .as_ref()
        .map(|a| a.is_alive_for(&session.ws_url, session_key))
        .unwrap_or(false);
    if !alive {
        session.actor = None;
        let actor = CdpActor::connect(
            session.ws_url.clone(),
            session_key.to_string(),
            session.port,
        )
        .await?;
        let _ = actor.call("Page.enable", json!({})).await;
        session.actor = Some(actor);
        return Ok((session.actor.as_mut().unwrap(), true));
    }
    Ok((session.actor.as_mut().unwrap(), false))
}

impl PersistentBrowser {
    async fn is_alive(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) if self.detached && status.success() => {
                let url = format!("http://127.0.0.1:{}/json/version", self.port);
                http_client()
                    .get(&url)
                    .timeout(Duration::from_millis(800))
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false)
            }
            _ => false,
        }
    }

    async fn terminate(&mut self) {
        if self.detached {
            let actor = match self.actor.take() {
                Some(a) => Some(a),
                None => CdpActor::connect(self.ws_url.clone(), "shutdown".to_string(), self.port)
                    .await
                    .ok(),
            };
            if let Some(actor) = actor {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    actor.call("Browser.close", json!({})),
                )
                .await;
            }
        }
        self.actor = None;
        let _ = self.child.kill().await;
    }
}

static BROWSER_SESSION: OnceLock<AsyncMutex<Option<PersistentBrowser>>> = OnceLock::new();
static PREFERRED_VIEWPORT: OnceLock<std::sync::Mutex<(u32, u32, f64)>> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_millis(500))
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn set_preferred_viewport(w: u32, h: u32, dpr: f64) {
    let slot = PREFERRED_VIEWPORT.get_or_init(|| std::sync::Mutex::new((1024, 840, 1.0)));
    if let Ok(mut g) = slot.lock() {
        *g = (w.clamp(360, 2400), h.clamp(300, 1600), dpr.clamp(1.0, 1.5));
    }
}

fn get_preferred_viewport() -> (u32, u32, f64) {
    let slot = PREFERRED_VIEWPORT.get_or_init(|| std::sync::Mutex::new((1024, 840, 1.0)));
    slot.lock().map(|g| *g).unwrap_or((1024, 840, 1.0))
}

fn session_mutex() -> &'static AsyncMutex<Option<PersistentBrowser>> {
    BROWSER_SESSION.get_or_init(|| AsyncMutex::new(None))
}

pub async fn shutdown_browser() {
    let mut guard = session_mutex().lock().await;
    if let Some(mut b) = guard.take() {
        b.terminate().await;
        if !b.persistent_profile {
            let _ = fs::remove_dir_all(&b.profile_dir);
        }
    }
}

fn normalize_browser_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "about:blank".to_string();
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("about:")
        || trimmed.starts_with("file://")
    {
        return trimmed.to_string();
    }
    if trimmed.starts_with("localhost")
        || trimmed.starts_with("127.0.0.1")
        || trimmed.starts_with("0.0.0.0")
    {
        return format!("http://{trimmed}");
    }
    if !trimmed.contains(' ') && trimmed.contains('.') {
        return format!("https://{trimmed}");
    }
    let encoded: String = trimmed
        .chars()
        .map(|c| match c {
            ' ' => "+".to_string(),
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            other => format!("%{:02X}", other as u32),
        })
        .collect();
    format!("https://www.google.com/search?q={encoded}")
}

fn choose_profile_dir(port: u16) -> (PathBuf, bool) {
    if cfg!(test) {
        let dir = std::env::temp_dir().join(format!("loors-cdp-{port}"));
        let _ = fs::create_dir_all(&dir);
        return (dir, false);
    }
    if let Some(base) = dirs::data_local_dir() {
        let dir = base.join("loors").join("browser-profile");
        if fs::create_dir_all(&dir).is_ok() {
            return (dir, true);
        }
    }
    let dir = std::env::temp_dir().join(format!("loors-cdp-{port}"));
    let _ = fs::create_dir_all(&dir);
    (dir, false)
}

async fn spawn_browser_with_profile(
    browser_bin: &Path,
    port: u16,
    profile_dir: PathBuf,
    persistent_profile: bool,
    vw: u32,
    vh: u32,
) -> Result<PersistentBrowser, String> {
    let is_headless_shell = browser_bin
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase().contains("headless-shell"))
        .unwrap_or(false);

    let mut cmd = Command::new(browser_bin);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    if !is_headless_shell {
        cmd.arg("--headless=new");
    }
    // Keep Chromium sandbox enabled; fail startup if the host cannot support it.
    cmd.args([
        "--disable-gpu",
        "--disable-extensions",
        "--no-first-run",
        "--no-default-browser-check",
        "--remote-debugging-address=127.0.0.1",
        &format!("--window-size={vw},{vh}"),
        &format!("--remote-debugging-port={port}"),
        &format!("--user-data-dir={}", profile_dir.display()),
        "about:blank",
    ])
    .stdout(Stdio::null())
    .stderr(if cfg!(target_os = "linux") {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start browser ({}): {e}", browser_bin.display()))?;

    #[cfg(target_os = "linux")]
    let stderr = child.stderr.take().map(|mut stream| {
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut prefix = Vec::new();
            let _ = (&mut stream).take(8192).read_to_end(&mut prefix).await;
            // Continue draining while Chrome runs so a full pipe cannot block it.
            let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
            prefix
        })
    });

    let (target_id, ws_url) = match wait_for_page_target_checked(port, Some(&mut child)).await {
        Ok(res) => res,
        Err(err) => {
            let _ = child.kill().await;
            if !persistent_profile {
                let _ = fs::remove_dir_all(&profile_dir);
            }
            #[cfg(target_os = "linux")]
            if let Some(stderr) = stderr {
                if let Ok(Ok(output)) =
                    tokio::time::timeout(std::time::Duration::from_millis(250), stderr).await
                {
                    if let Some(hint) =
                        linux_browser_dependency_hint(&String::from_utf8_lossy(&output))
                    {
                        return Err(format!("{err} {hint}"));
                    }
                }
            }
            return Err(err);
        }
    };

    let detached = matches!(child.try_wait(), Ok(Some(status)) if status.success());
    Ok(PersistentBrowser {
        child,
        detached,
        port,
        headless: true,
        profile_dir,
        persistent_profile,
        ws_url,
        active_target_id: target_id,
        current_url: "about:blank".to_string(),
        viewport_width: vw,
        viewport_height: vh,
        device_scale_factor: 1.0,
        actor: None,
        session_tabs: HashMap::new(),
        session_active_tab: HashMap::new(),
    })
}

#[cfg(any(target_os = "linux", test))]
fn linux_browser_dependency_hint(stderr: &str) -> Option<String> {
    let library = stderr.lines().find_map(|line| {
        let (_, diagnostic) = line.split_once("error while loading shared libraries: ")?;
        let (library, _) = diagnostic.split_once(": cannot open shared object file")?;
        (!library.is_empty()
            && library.len() <= 128
            && library
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte)))
        .then_some(library)
    })?;
    let package = match library {
        "libasound.so.2" => "libasound2t64 (libasound2 on older Ubuntu/Debian)",
        "libnspr4.so" => "libnspr4",
        "libnss3.so" | "libnssutil3.so" => "libnss3",
        _ => return Some(format!("Missing shared library {library}. Install the package that provides it, or use the Loors distribution package.")),
    };
    Some(format!("Missing shared library {library}. On Ubuntu/Debian, install {package} and retry. The Loors .deb declares this dependency."))
}

#[cfg(test)]
#[test]
fn linux_browser_dependency_hint_maps_loader_errors() {
    let diagnostic = |library| {
        format!(
        "chrome: error while loading shared libraries: {library}: cannot open shared object file: No such file or directory"
    )
    };
    assert!(linux_browser_dependency_hint(&diagnostic("libasound.so.2"))
        .unwrap()
        .contains("libasound2t64"));
    assert!(linux_browser_dependency_hint(&diagnostic("libnssutil3.so"))
        .unwrap()
        .contains("libnss3"));
    assert!(linux_browser_dependency_hint(&diagnostic("libother.so"))
        .unwrap()
        .contains("libother.so"));
    assert!(linux_browser_dependency_hint("No usable sandbox").is_none());
    assert!(linux_browser_dependency_hint(&diagnostic("/private/file")).is_none());
}

async fn start_persistent_browser(width: u32, height: u32) -> Result<PersistentBrowser, String> {
    let browser_bin = match find_system_browser() {
        Some(path) => path,
        None => ensure_portable_browser().await?,
    };
    let vw = width.clamp(360, 2400);
    let vh = height.clamp(300, 1600);
    let port = pick_free_port()?;
    let (profile_dir, persistent_profile) = choose_profile_dir(port);

    match spawn_browser_with_profile(&browser_bin, port, profile_dir, persistent_profile, vw, vh)
        .await
    {
        Ok(b) => Ok(b),
        Err(first_err) if persistent_profile => {
            // Persistent profile may be locked by an orphaned browser instance — fall back cleanly to an isolated temp profile
            let fallback_port = pick_free_port()?;
            let temp_dir = std::env::temp_dir().join(format!("loors-cdp-{fallback_port}"));
            let _ = fs::create_dir_all(&temp_dir);
            spawn_browser_with_profile(&browser_bin, fallback_port, temp_dir, false, vw, vh)
                .await
                .map_err(|e| format!("{first_err} (fallback also failed: {e})"))
        }
        Err(err) => Err(err),
    }
}

async fn list_cdp_tabs(port: u16, active_id: &str) -> Vec<BrowserTabInfo> {
    let client = http_client();
    let list_url = format!("http://127.0.0.1:{port}/json/list");
    let Ok(resp) = client.get(&list_url).send().await else {
        return Vec::new();
    };
    let Ok(pages) = resp.json::<Vec<Value>>().await else {
        return Vec::new();
    };
    pages
        .into_iter()
        .filter(|p| p.get("type").and_then(|v| v.as_str()) == Some("page"))
        .filter_map(|p| {
            let id = p.get("id")?.as_str()?.to_string();
            let url = p
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("about:blank")
                .to_string();
            let raw_title = p.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let title = if raw_title.is_empty() || raw_title == "about:blank" {
                if url == "about:blank" {
                    "New Tab".to_string()
                } else {
                    url.clone()
                }
            } else {
                raw_title.to_string()
            };
            Some(BrowserTabInfo {
                active: id == active_id,
                id,
                title,
                url,
            })
        })
        .collect()
}

async fn list_cdp_tabs_for_session(
    session: &mut PersistentBrowser,
    session_key: &str,
) -> Vec<BrowserTabInfo> {
    let all = list_cdp_tabs(session.port, &session.active_target_id).await;
    let live_ids: HashSet<String> = all.iter().map(|t| t.id.clone()).collect();
    if let Some(owned) = session.session_tabs.get_mut(session_key) {
        owned.retain(|id| live_ids.contains(id));
    }
    let allowed: HashSet<String> = session
        .session_tabs
        .get(session_key)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let active_for_sess = session
        .session_active_tab
        .get(session_key)
        .cloned()
        .unwrap_or_else(|| session.active_target_id.clone());
    all.into_iter()
        .filter(|t| allowed.contains(&t.id))
        .map(|mut t| {
            t.active = t.id == active_for_sess;
            t
        })
        .collect()
}

async fn ensure_session_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    create_if_missing: bool,
) -> Result<bool, String> {
    let client = http_client();
    let list_url = format!("http://127.0.0.1:{}/json/list", session.port);
    let pages: Vec<Value> = match client.get(&list_url).send().await {
        Ok(resp) => resp.json::<Vec<Value>>().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };

    let page_map: HashMap<String, (String, String)> = pages
        .into_iter()
        .filter(|p| p.get("type").and_then(|v| v.as_str()) == Some("page"))
        .filter_map(|p| {
            let id = p.get("id")?.as_str()?.to_string();
            let ws = p.get("webSocketDebuggerUrl")?.as_str()?.to_string();
            let url = p
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("about:blank")
                .to_string();
            Some((id, (ws, url)))
        })
        .collect();

    // Prune closed tabs for this session
    if let Some(owned) = session.session_tabs.get_mut(session_key) {
        owned.retain(|id| page_map.contains_key(id));
    }

    // If this session already owns at least one live tab, activate its preferred tab
    if let Some(owned) = session.session_tabs.get(session_key) {
        if !owned.is_empty() {
            let preferred = session
                .session_active_tab
                .get(session_key)
                .filter(|id| owned.contains(id))
                .cloned()
                .unwrap_or_else(|| owned[0].clone());
            if let Some((ws, url)) = page_map.get(&preferred) {
                session.active_target_id = preferred.clone();
                session.ws_url = ws.clone();
                session.current_url = url.clone();
                session
                    .session_active_tab
                    .insert(session_key.to_string(), preferred);
                return Ok(true);
            }
        }
    }

    if !create_if_missing {
        return Ok(false);
    }

    // Claim an unclaimed bootstrap about:blank tab if available; otherwise open a fresh CDP tab
    let all_claimed: HashSet<String> = session
        .session_tabs
        .values()
        .flat_map(|v| v.iter().cloned())
        .collect();

    if let Some((free_id, (free_ws, free_url))) = page_map
        .iter()
        .find(|(id, (_, url))| !all_claimed.contains(*id) && url == "about:blank")
    {
        session
            .session_tabs
            .entry(session_key.to_string())
            .or_default()
            .push(free_id.clone());
        session
            .session_active_tab
            .insert(session_key.to_string(), free_id.clone());
        session.active_target_id = free_id.clone();
        session.ws_url = free_ws.clone();
        session.current_url = free_url.clone();
        return Ok(true);
    }

    let endpoint = format!("http://127.0.0.1:{}/json/new?about:blank", session.port);
    let resp = client
        .put(&endpoint)
        .send()
        .await
        .or(client.get(&endpoint).send().await)
        .map_err(|e| format!("Failed to create conversation tab: {e}"))?;
    let tab_val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid new-tab response: {e}"))?;
    let id = tab_val
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing target id for new tab".to_string())?
        .to_string();
    let ws = tab_val
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing ws url for new tab".to_string())?
        .to_string();

    session
        .session_tabs
        .entry(session_key.to_string())
        .or_default()
        .push(id.clone());
    session
        .session_active_tab
        .insert(session_key.to_string(), id.clone());
    session.active_target_id = id;
    session.ws_url = ws;
    session.current_url = "about:blank".to_string();
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(true)
}

/// Pure-Rust embedded browser driver using Chrome DevTools Protocol (CDP).
/// Zero Node.js or Playwright dependencies: compiles directly into loors.exe
/// and keeps a persistent Edge/Chrome session alive across steps with live mouse cursor overlay.
// Test-only escape hatch so end-to-end tests can drive a loopback fixture.
// It does not exist in non-test builds.
#[cfg(test)]
static ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

async fn validate_agent_navigation(raw: &str) -> Result<(), String> {
    if raw == "about:blank" {
        return Ok(());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid browser URL")?;
    #[cfg(test)]
    if ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.load(std::sync::atomic::Ordering::SeqCst)
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
    {
        return Ok(());
    }
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Agent navigation requires HTTP(S) without embedded credentials".into());
    }
    let host = url.host_str().ok_or("Missing browser host")?;
    let port = url.port_or_known_default().ok_or("Missing browser port")?;
    if !matches!(port, 80 | 443) {
        return Err("Agent navigation requires port 80 or 443".into());
    }
    let host = host.trim_matches(&['[', ']'][..]);
    let addresses = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| "Browser DNS timeout")?
    .map_err(|_| "Browser DNS resolution failed")?
    .collect::<Vec<_>>();
    if addresses.is_empty() || addresses.iter().any(|a| !super::web::public_web_ip(a.ip())) {
        return Err("Agent navigation to non-public destinations is blocked".into());
    }
    Ok(())
}

pub async fn run_browser_action(workspace: &str, args: &Value) -> String {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("snapshot");

    if action == "close" {
        shutdown_browser().await;
        return json!({ "ok": true, "closed": true }).to_string();
    }

    // Always run headless so the browser stays embedded inside Loors's Live Browser panel
    // instead of popping open external Edge/Chrome windows on the desktop.
    let want_headless = true;
    let selector = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
    let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("");
    let script = args.get("script").and_then(|v| v.as_str()).unwrap_or("");
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("down");
    let screenshot_rel = args
        .get("screenshotPath")
        .and_then(Value::as_str)
        .unwrap_or(".loors/screenshot.png");
    let screenshot_path = match super::resolve_safe_path(workspace, screenshot_rel) {
        Ok(path) => path,
        Err(err) => return json!({ "ok": false, "error": err }).to_string(),
    };
    let req_url = args
        .get("url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let state_path = match super::resolve_safe_path(workspace, ".loors/browser_state.json") {
        Ok(path) => path,
        Err(err) => return json!({ "ok": false, "error": err }).to_string(),
    };

    let mut guard = session_mutex().lock().await;

    let needs_restart = match guard.as_mut() {
        None => true,
        Some(b) => !b.is_alive().await || b.headless != want_headless,
    };

    let restored_url = if needs_restart && req_url.is_none() {
        fs::read_to_string(&state_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|state| state.get("lastUrl")?.as_str().map(str::to_owned))
    } else {
        None
    };
    let req_url = req_url.or(restored_url.as_deref());
    if let Some(raw) = req_url {
        if let Err(error) = validate_agent_navigation(raw).await {
            return json!({ "ok": false, "error": error }).to_string();
        }
    }

    if needs_restart {
        if let Some(mut old) = guard.take() {
            old.terminate().await;
            if !old.persistent_profile {
                let _ = fs::remove_dir_all(&old.profile_dir);
            }
        }

        if req_url.is_none() {
            return json!({
                "ok": false,
                "error": "Proporciona 'url' en la primera llamada a browser_action (ej. action='goto', url='https://...')."
            })
            .to_string();
        }

        let (pref_w, pref_h, pref_dpr) = get_preferred_viewport();
        let mut browser = match start_persistent_browser(pref_w, pref_h).await {
            Ok(b) => b,
            Err(err) => return json!({ "ok": false, "error": err }).to_string(),
        };
        browser.device_scale_factor = pref_dpr;

        *guard = Some(browser);
    }

    let session = guard.as_mut().unwrap();
    let agent_session_key = args
        .get("__session_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("default");
    if let Err(err) = ensure_session_tab(session, agent_session_key, true).await {
        return json!({ "ok": false, "error": err }).to_string();
    }
    let res = drive_cdp_action(
        session,
        agent_session_key,
        action,
        req_url,
        selector,
        text,
        key,
        script,
        direction,
        &screenshot_path,
        &state_path,
    )
    .await;

    match res {
        Ok(val) => val.to_string(),
        Err(err) => json!({ "ok": false, "error": err }).to_string(),
    }
}

async fn wait_for_page_target_checked(
    port: u16,
    mut child: Option<&mut Child>,
) -> Result<(String, String), String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_millis(600))
        .build()
        .map_err(|e| format!("CDP client initialization failed: {e}"))?;
    let list_url = format!("http://127.0.0.1:{port}/json/list");

    for _ in 0..35 {
        if let Some(c) = child.as_deref_mut() {
            // A clean exit is a launcher handing off to a detached browser: keep polling the port.
            if let Ok(Some(status)) = c.try_wait().map(|s| s.filter(|st| !st.success())) {
                return Err(format!(
                    "Browser process exited early ({status}) before opening CDP port {port}."
                ));
            }
        }
        if let Ok(resp) = client.get(&list_url).send().await {
            if !resp.status().is_success() {
                continue;
            }
            if let Ok(raw) = super::web::bounded_web_text(resp).await {
                let Ok(pages) = serde_json::from_str::<Vec<Value>>(&raw) else {
                    continue;
                };
                if let Some(found) = pages.iter().find_map(|p| {
                    if p.get("type").and_then(|v| v.as_str()) == Some("page") {
                        let id = p.get("id").and_then(|v| v.as_str())?.to_string();
                        let ws = p
                            .get("webSocketDebuggerUrl")
                            .and_then(|v| v.as_str())?
                            .to_string();
                        validate_cdp_endpoint(&ws, port).ok()?;
                        Some((id, ws))
                    } else {
                        None
                    }
                }) {
                    return Ok(found);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err("Timeout connecting to local browser CDP port.".to_string())
}

const HOOK_SCRIPT: &str = r##"(() => {
    if (window.__loorsHooked) return;
    window.__loorsHooked = true;
    window.__loorsConsoleErrors = window.__loorsConsoleErrors || [];
    window.__loorsNetworkErrors = window.__loorsNetworkErrors || [];
    const origError = console.error;
    console.error = function(...args) {
        try {
            const msg = args.map(a => typeof a === 'string' ? a : JSON.stringify(a)).join(' ').slice(0, 240);
            window.__loorsConsoleErrors.push(msg);
            if (window.__loorsConsoleErrors.length > 30) window.__loorsConsoleErrors.shift();
        } catch {}
        return origError.apply(console, args);
    };
    window.addEventListener('error', (e) => {
        try {
            window.__loorsConsoleErrors.push((e.message || 'JS Error') + ' @' + (e.filename || '') + ':' + (e.lineno || 0));
            if (window.__loorsConsoleErrors.length > 30) window.__loorsConsoleErrors.shift();
        } catch {}
    });
    window.addEventListener('unhandledrejection', (e) => {
        try {
            window.__loorsConsoleErrors.push('UnhandledRejection: ' + String(e.reason || '').slice(0, 200));
            if (window.__loorsConsoleErrors.length > 30) window.__loorsConsoleErrors.shift();
        } catch {}
    });
    if (window.fetch) {
        const origFetch = window.fetch;
        window.fetch = async function(...args) {
            try {
                const resp = await origFetch.apply(this, args);
                if (!resp.ok && resp.status >= 400) {
                    window.__loorsNetworkErrors.push(`HTTP ${resp.status} ${resp.url || ''}`.slice(0, 200));
                    if (window.__loorsNetworkErrors.length > 30) window.__loorsNetworkErrors.shift();
                }
                return resp;
            } catch (err) {
                window.__loorsNetworkErrors.push(`FETCH FAIL ${String(args[0] || '')}: ${String(err)}`.slice(0, 200));
                if (window.__loorsNetworkErrors.length > 30) window.__loorsNetworkErrors.shift();
                throw err;
            }
        };
    }
})()"##;

#[allow(clippy::too_many_arguments)]
async fn emit_live_jpeg<S>(
    session_id: &str,
    ws: &mut S,
    next_id: &mut u64,
    url: &str,
    action: &str,
    target_label: Option<String>,
    cursor_x: Option<f64>,
    cursor_y: Option<f64>,
) where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    if let Ok(shot) = cdp_call(
        ws,
        next_id,
        "Page.captureScreenshot",
        json!({ "format": "jpeg", "quality": 80 }),
    )
    .await
    {
        if let Some(b64) = shot.get("data").and_then(|v| v.as_str()) {
            emit_browser_frame(BrowserFrameEvent {
                session_id: session_id.to_owned(),
                url: url.to_string(),
                title: String::new(),
                action: action.to_string(),
                target_label,
                cursor_x,
                cursor_y,
                frame_base64: b64.to_string(),
                console_errors: Vec::new(),
                network_errors: Vec::new(),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn capture_and_emit<S>(
    session_id: &str,
    ws: &mut S,
    next_id: &mut u64,
    screenshot_path: &Path,
    action: &str,
    target_label: Option<String>,
    cursor_x: Option<f64>,
    cursor_y: Option<f64>,
) -> (Option<String>, Option<String>)
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let Ok(shot) = cdp_call(
        ws,
        next_id,
        "Page.captureScreenshot",
        json!({ "format": "png" }),
    )
    .await
    else {
        return (None, None);
    };

    let Some(b64) = shot.get("data").and_then(|v| v.as_str()) else {
        return (None, None);
    };

    let mut saved_path = None;
    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
        if let Some(parent) = screenshot_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(screenshot_path, bytes).is_ok() {
            saved_path = Some(screenshot_path.to_string_lossy().to_string());
        }
    }

    if cursor_x.is_some() {
        emit_browser_frame(BrowserFrameEvent {
            session_id: session_id.to_owned(),
            url: String::new(),
            title: String::new(),
            action: format!("{action} (cursor)"),
            target_label,
            cursor_x,
            cursor_y,
            frame_base64: b64.to_string(),
            console_errors: Vec::new(),
            network_errors: Vec::new(),
        });
    }

    (saved_path, Some(b64.to_string()))
}

fn check_navigation(result: Value) -> Result<(), String> {
    match result.get("errorText").and_then(Value::as_str) {
        Some(error) => Err(format!("Could not navigate: {error}")),
        None => Ok(()),
    }
}

fn same_url(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

async fn cdp_eval<S>(ws: &mut S, next_id: &mut u64, expression: &str) -> Result<String, String>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let res = cdp_call(
        ws,
        next_id,
        "Runtime.evaluate",
        json!({
            "expression": expression,
            "returnByValue": true
        }),
    )
    .await?;
    Ok(res
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(|v| {
            v.as_str()
                .map(|s| s.to_string())
                .or_else(|| Some(v.to_string()))
        })
        .unwrap_or_default())
}

async fn cdp_call<S>(
    ws: &mut S,
    next_id: &mut u64,
    method: &str,
    params: Value,
) -> Result<Value, String>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let id = *next_id;
    *next_id += 1;

    let payload = json!({
        "id": id,
        "method": method,
        "params": params
    });

    tokio::time::timeout(
        Duration::from_secs(5),
        ws.send(Message::Text(payload.to_string())),
    )
    .await
    .map_err(|_| "CDP send timeout".to_string())?
    .map_err(|e| format!("Could not send CDP '{method}': {e}"))?;

    let fut = async {
        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| format!("Could not read from CDP: {e}"))?;
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = val.get("error") {
                            return Err(format!("Error CDP '{method}': {err}"));
                        }
                        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
            }
        }
        Err("CDP connection closed unexpectedly.".to_string())
    };

    tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .map_err(|_| format!("Timed out waiting for CDP response '{method}'."))?
}

fn portable_browser_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("loors")
        .join("browser")
}

fn find_portable_browser() -> Option<PathBuf> {
    let root = portable_browser_dir().join("complete-v1");
    if !fs::symlink_metadata(&root).ok()?.is_dir() {
        return None;
    }
    let target_name = if cfg!(target_os = "windows") {
        "chrome-headless-shell.exe"
    } else {
        "chrome-headless-shell"
    };
    let binary = find_binary_recursive(&root, target_name, 4)?;
    if !fs::symlink_metadata(&binary).ok()?.is_file() {
        return None;
    }
    if !binary
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    Some(binary)
}

fn find_binary_recursive(dir: &Path, filename: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case(filename))
                .unwrap_or(false)
            {
                return Some(path);
            }
        } else if path.is_dir() {
            if let Some(found) = find_binary_recursive(&path, filename, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

async fn ensure_portable_browser() -> Result<PathBuf, String> {
    if let Some(existing) = find_portable_browser() {
        return Ok(existing);
    }

    let platform = if cfg!(target_os = "windows") {
        "win64"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "mac-arm64"
        } else {
            "mac-x64"
        }
    } else {
        "linux64"
    };

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(300))
        .user_agent("Loors-Desktop/0.1")
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let meta_url = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
    let meta_response = client
        .get(meta_url)
        .send()
        .await
        .map_err(|e| format!("Could not query Chrome for Testing: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Error HTTP consultando Chrome for Testing: {e}"))?;
    let meta: Value = serde_json::from_str(&super::web::bounded_web_text(meta_response).await?)
        .map_err(|e| format!("Invalid Chrome metadata: {e}"))?;

    let download_url = meta
        .pointer("/channels/Stable/downloads/chrome-headless-shell")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("platform").and_then(|p| p.as_str()) == Some(platform))
        })
        .and_then(|item| item.get("url").and_then(|u| u.as_str()))
        .ok_or_else(|| format!("No chrome-headless-shell download found for '{platform}'."))?
        .to_string();

    let parsed = reqwest::Url::parse(&download_url).map_err(|_| "Invalid Chrome download URL")?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("storage.googleapis.com")
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !parsed.path().starts_with("/chrome-for-testing-public/")
    {
        return Err("Untrusted Chrome download URL".into());
    }
    let mut resp = client
        .get(&download_url)
        .send()
        .await
        .map_err(|e| format!("Could not download chrome-headless-shell: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Error HTTP descargando chrome-headless-shell: {e}"))?;

    const MAX_ZIP: usize = 256 * 1024 * 1024;
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if chunk.len() > MAX_ZIP - bytes.len() {
            return Err("Chrome archive exceeds 256 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }

    let target_dir = portable_browser_dir();
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Could not create directory {}: {e}", target_dir.display()))?;

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let staging = tempfile::Builder::new()
            .prefix(".chrome-stage-")
            .tempdir_in(&target_dir)
            .map_err(|e| e.to_string())?;
        let dir_clone = staging.path();
        let cursor = std::io::Cursor::new(bytes);
        let mut archive = zip::ZipArchive::new(cursor)
            .map_err(|e| format!("Invalid chrome-headless-shell ZIP: {e}"))?;
        if archive.len() > 4096 {
            return Err("Too many Chrome archive entries".into());
        }
        let mut remaining = 1024u64 * 1024 * 1024;
        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| format!("Could not read a ZIP entry: {e}"))?;
            let Some(enclosed) = file.enclosed_name().map(|p| p.to_path_buf()) else {
                return Err("Unsafe Chrome archive path".into());
            };
            if file
                .unix_mode()
                .map(|m| m & 0o170000 == 0o120000)
                .unwrap_or(false)
            {
                return Err("Symlink in Chrome archive".into());
            }
            if file.size() > remaining {
                return Err("Chrome extraction limit exceeded".into());
            }
            let out_path = dir_clone.join(enclosed);
            if file.is_dir() {
                fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut outfile = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&out_path)
                    .map_err(|e| format!("Could not create {}: {e}", out_path.display()))?;
                let copied = std::io::copy(
                    &mut std::io::Read::take(&mut file, remaining + 1),
                    &mut outfile,
                )
                .map_err(|e| format!("Could not extract {}: {e}", out_path.display()))?;
                if copied > remaining {
                    return Err("Chrome extraction limit exceeded".into());
                }
                remaining -= copied;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let is_exec = file.unix_mode().map(|m| (m & 0o111) != 0).unwrap_or(false)
                        || out_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(|s| s == "chrome-headless-shell")
                            .unwrap_or(false);
                    if is_exec {
                        fs::set_permissions(&out_path, fs::Permissions::from_mode(0o755))
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        let name = if cfg!(target_os = "windows") {
            "chrome-headless-shell.exe"
        } else {
            "chrome-headless-shell"
        };
        let binary = find_binary_recursive(dir_clone, name, 4)
            .ok_or("Chrome executable missing from archive")?;
        if !fs::symlink_metadata(&binary)
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err("Invalid Chrome executable".into());
        }
        let destination = target_dir.join("complete-v1");
        match fs::rename(dir_clone, &destination) {
            Ok(()) => Ok(()),
            Err(_) if find_portable_browser().is_some() => Ok(()),
            Err(e) => Err(format!("Cannot publish Chrome installation: {e}")),
        }
    })
    .await
    .map_err(|e| format!("Browser extraction error: {e}"))??;

    find_portable_browser().ok_or_else(|| {
        "chrome-headless-shell was downloaded but the executable was not found after extraction."
            .to_string()
    })
}

pub(super) fn find_system_browser() -> Option<PathBuf> {
    let candidates: Vec<&str> = if cfg!(target_os = "windows") {
        vec![
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ]
    } else {
        vec![
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
            "/usr/bin/microsoft-edge",
            "/usr/bin/brave-browser",
            "/usr/bin/brave",
        ]
    };

    candidates
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .or_else(find_portable_browser)
}

fn pick_free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cdp_endpoint_security_tests {
    use super::*;
    #[test]
    fn restricts_debugger_to_expected_local_port() {
        assert!(validate_cdp_endpoint("ws://127.0.0.1:9222/devtools/page/abc", 9222).is_ok());
        for url in [
            "ws://example.com:9222/devtools/page/abc",
            "ws://127.0.0.1:9223/devtools/page/abc",
            "ws://127.0.0.1:9222/other",
        ] {
            assert!(validate_cdp_endpoint(url, 9222).is_err());
        }
    }
}
