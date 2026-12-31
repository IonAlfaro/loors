//! A long-lived, browser-level observer. Agent calls open a short CDP connection per action, so
//! anything that happens between or during them (a JavaScript dialog, a popup tab, a download,
//! console and network errors) would be lost. The watcher stays connected, attaches to every page,
//! and keeps a bounded record the agent calls read from.

use super::http_client;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

const MAX_ERRORS: usize = 30;
const MAX_REQUESTS: usize = 300;
const MAX_POPUPS: usize = 40;
const MAX_DOWNLOADS: usize = 40;

/// Returned by a CDP call that was cut short because a modal dialog blocks the page.
pub(super) const DIALOG_OPEN: &str = "__dialog_open__";

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DialogInfo {
    pub kind: String,
    pub message: String,
    pub default_prompt: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PopupInfo {
    pub target_id: String,
    pub opener_id: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DownloadInfo {
    pub guid: String,
    pub url: String,
    pub suggested: String,
    /// `inProgress`, `completed` or `canceled`.
    pub state: String,
    pub bytes: u64,
}

#[derive(Default)]
struct Shared {
    seq: u64,
    alive: bool,
    /// Page target id -> CDP session id (flat session on the watcher connection).
    sessions: HashMap<String, String>,
    dialogs: HashMap<String, DialogInfo>,
    console_errors: HashMap<String, VecDeque<String>>,
    network_errors: HashMap<String, VecDeque<String>>,
    requests: HashMap<String, String>,
    request_order: VecDeque<String>,
    popups: Vec<(u64, PopupInfo)>,
    downloads: Vec<(u64, DownloadInfo)>,
}

struct WatchCmd {
    method: String,
    params: Value,
    session: Option<String>,
    reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
}

/// What the agent calls read from the watcher. Cheap to clone, so a CDP connection can hold one.
#[derive(Clone)]
pub(super) struct WatchView {
    shared: Arc<Mutex<Shared>>,
    cmd_tx: tokio::sync::mpsc::Sender<WatchCmd>,
    download_dir: PathBuf,
}

/// Owns the observer task; dropping it disconnects.
pub(super) struct Watcher {
    view: WatchView,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl std::ops::Deref for Watcher {
    type Target = WatchView;
    fn deref(&self) -> &WatchView {
        &self.view
    }
}

fn push_capped(list: &mut VecDeque<String>, text: String) {
    if list.back() == Some(&text) {
        return;
    }
    list.push_back(text);
    while list.len() > MAX_ERRORS {
        list.pop_front();
    }
}

fn short(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

pub(super) fn validate_browser_endpoint(raw: &str, expected_port: u16) -> Result<(), String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid browser endpoint")?;
    if url.scheme() != "ws"
        || url.host_str() != Some("127.0.0.1")
        || url.port() != Some(expected_port)
        || expected_port == 0
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().starts_with("/devtools/browser/")
    {
        return Err("Untrusted browser endpoint".into());
    }
    Ok(())
}

fn downloads_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join("loors").join("browser-downloads");
    let _ = fs::create_dir_all(&dir);
    // Files are named after their download id and copied into the workspace, so old ones are just litter.
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|age| age > Duration::from_secs(24 * 3600))
                .unwrap_or(false);
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    dir
}

impl Watcher {
    pub(super) async fn start(port: u16) -> Result<Self, String> {
        let version: Value = http_client()
            .get(format!("http://127.0.0.1:{port}/json/version"))
            .send()
            .await
            .map_err(|e| format!("Browser not reachable: {e}"))?
            .json()
            .await
            .map_err(|e| format!("Invalid browser version reply: {e}"))?;
        let ws_url = version
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .ok_or("The browser reported no debugger endpoint")?
            .to_string();
        validate_browser_endpoint(&ws_url, port)?;
        // Headless Chromium announces itself as "HeadlessChrome", which many sites turn away outright.
        let user_agent = version
            .get("User-Agent")
            .and_then(Value::as_str)
            .filter(|ua| ua.contains("HeadlessChrome"))
            .map(|ua| ua.replace("HeadlessChrome", "Chrome"));
        let (ws, _) = connect_async(&ws_url)
            .await
            .map_err(|e| format!("Watcher connection failed: {e}"))?;
        let download_dir = downloads_dir();
        let shared = Arc::new(Mutex::new(Shared {
            alive: true,
            ..Shared::default()
        }));
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel::<WatchCmd>(32);
        let handle = tokio::spawn(run(
            ws,
            cmd_rx,
            shared.clone(),
            download_dir.clone(),
            user_agent,
        ));
        Ok(Self {
            view: WatchView {
                shared,
                cmd_tx,
                download_dir,
            },
            handle,
        })
    }

    pub(super) fn is_alive(&self) -> bool {
        !self.handle.is_finished() && self.view.shared.lock().map(|s| s.alive).unwrap_or(false)
    }

    pub(super) fn view(&self) -> WatchView {
        self.view.clone()
    }
}

impl WatchView {
    /// A position in the event record; events after it belong to what happens next.
    pub(super) fn mark(&self) -> u64 {
        self.shared.lock().map(|s| s.seq).unwrap_or(0)
    }

    pub(super) fn pending_dialog(&self, target_id: &str) -> Option<DialogInfo> {
        self.shared.lock().ok()?.dialogs.get(target_id).cloned()
    }

    pub(super) fn console_errors(&self, target_id: &str) -> Vec<String> {
        self.shared
            .lock()
            .ok()
            .and_then(|s| {
                s.console_errors
                    .get(target_id)
                    .map(|l| l.iter().cloned().collect())
            })
            .unwrap_or_default()
    }

    pub(super) fn network_errors(&self, target_id: &str) -> Vec<String> {
        self.shared
            .lock()
            .ok()
            .and_then(|s| {
                s.network_errors
                    .get(target_id)
                    .map(|l| l.iter().cloned().collect())
            })
            .unwrap_or_default()
    }

    /// Tabs opened by `opener` (a page of this browser) after `mark`.
    pub(super) fn popups_since(&self, mark: u64, opener: &str) -> Vec<PopupInfo> {
        self.shared
            .lock()
            .map(|s| {
                s.popups
                    .iter()
                    .filter(|(seq, p)| *seq > mark && p.opener_id == opener)
                    .map(|(_, p)| p.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn downloads_since(&self, mark: u64) -> Vec<DownloadInfo> {
        self.shared
            .lock()
            .map(|s| {
                s.downloads
                    .iter()
                    .filter(|(seq, _)| *seq > mark)
                    .map(|(_, d)| d.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn download_path(&self, guid: &str) -> PathBuf {
        self.download_dir.join(guid)
    }

    /// Waits until the watcher is attached to a page, so its errors and dialogs are recorded.
    pub(super) async fn wait_attached(&self, target_id: &str) {
        for _ in 0..40 {
            if self
                .shared
                .lock()
                .map(|s| s.sessions.contains_key(target_id))
                .unwrap_or(false)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn send(
        &self,
        method: &str,
        params: Value,
        session: Option<String>,
    ) -> Result<Value, String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.cmd_tx
            .send(WatchCmd {
                method: method.to_string(),
                params,
                session,
                reply,
            })
            .await
            .map_err(|_| "The browser observer is not running".to_string())?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| format!("Timed out waiting for '{method}'"))?
            .map_err(|_| "The browser observer stopped".to_string())?
    }

    /// Accepts or dismisses the dialog that blocks `target_id`.
    pub(super) async fn handle_dialog(
        &self,
        target_id: &str,
        accept: bool,
        prompt_text: Option<&str>,
    ) -> Result<(), String> {
        let session = self
            .shared
            .lock()
            .ok()
            .and_then(|s| s.sessions.get(target_id).cloned())
            .ok_or("The page is not observed")?;
        let mut params = json!({ "accept": accept });
        if let Some(text) = prompt_text {
            params["promptText"] = json!(text);
        }
        self.send("Page.handleJavaScriptDialog", params, Some(session))
            .await?;
        if let Ok(mut s) = self.shared.lock() {
            s.dialogs.remove(target_id);
        }
        Ok(())
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send_raw(
    ws: &mut Ws,
    next_id: &mut u64,
    method: &str,
    params: Value,
    session: Option<&str>,
) -> Result<u64, String> {
    let id = *next_id;
    *next_id += 1;
    let mut msg = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
        msg["sessionId"] = json!(session);
    }
    ws.send(Message::Text(msg.to_string()))
        .await
        .map_err(|e| format!("Watcher send failed: {e}"))?;
    Ok(id)
}

async fn run(
    mut ws: Ws,
    mut rx: tokio::sync::mpsc::Receiver<WatchCmd>,
    shared: Arc<Mutex<Shared>>,
    download_dir: PathBuf,
    user_agent: Option<String>,
) {
    let mut next_id = 1u64;
    let mut pending: HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, String>>> =
        HashMap::new();
    let boot = [
        (
            "Browser.setDownloadBehavior",
            json!({ "behavior": "allowAndName", "downloadPath": download_dir.to_string_lossy(), "eventsEnabled": true }),
        ),
        ("Target.setDiscoverTargets", json!({ "discover": true })),
    ];
    for (method, params) in boot {
        if send_raw(&mut ws, &mut next_id, method, params, None)
            .await
            .is_err()
        {
            break;
        }
    }
    loop {
        tokio::select! {
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { break };
                match send_raw(&mut ws, &mut next_id, &cmd.method, cmd.params, cmd.session.as_deref()).await {
                    Ok(id) => { pending.insert(id, cmd.reply); }
                    Err(e) => { let _ = cmd.reply.send(Err(e)); break; }
                }
            }
            msg = ws.next() => {
                let Some(Ok(Message::Text(text))) = msg else {
                    if matches!(msg, Some(Ok(_))) { continue; }
                    break;
                };
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(id) = value.get("id").and_then(Value::as_u64) {
                    if let Some(reply) = pending.remove(&id) {
                        let _ = reply.send(match value.get("error") {
                            Some(err) => Err(format!("CDP error: {err}")),
                            None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
                        });
                    }
                    continue;
                }
                // Pages are attached after they exist, never during their creation: an automatic
                // attach makes `window.open` wait for the observer and hangs the opening page.
                if value.get("method").and_then(Value::as_str) == Some("Target.targetCreated")
                    && value.pointer("/params/targetInfo/type").and_then(Value::as_str) == Some("page")
                {
                    if let Some(target) = value.pointer("/params/targetInfo/targetId").and_then(Value::as_str) {
                        let _ = send_raw(&mut ws, &mut next_id, "Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).await;
                    }
                }
                let attach = handle_event(&shared, &value);
                if let Some(session) = attach {
                    for method in ["Page.enable", "Runtime.enable", "Network.enable"] {
                        let _ = send_raw(&mut ws, &mut next_id, method, json!({}), Some(&session)).await;
                    }
                    if let Some(ua) = &user_agent {
                        let _ = send_raw(&mut ws, &mut next_id, "Emulation.setUserAgentOverride", json!({ "userAgent": ua }), Some(&session)).await;
                    }
                }
            }
        }
    }
    if let Ok(mut s) = shared.lock() {
        s.alive = false;
    }
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err("The browser observer stopped".to_string()));
    }
}

/// Records one browser event. Returns the session to initialise when a page was attached.
fn handle_event(shared: &Arc<Mutex<Shared>>, value: &Value) -> Option<String> {
    let method = value.get("method").and_then(Value::as_str)?;
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let session = value.get("sessionId").and_then(Value::as_str);
    let mut s = shared.lock().ok()?;
    let target_of = |s: &Shared, session: Option<&str>| -> Option<String> {
        let session = session?;
        s.sessions
            .iter()
            .find(|(_, sid)| sid.as_str() == session)
            .map(|(t, _)| t.clone())
    };
    match method {
        "Target.attachedToTarget" => {
            let info = params.get("targetInfo")?;
            if info.get("type").and_then(Value::as_str) != Some("page") {
                return None;
            }
            let target = info.get("targetId").and_then(Value::as_str)?.to_string();
            let sid = params.get("sessionId").and_then(Value::as_str)?.to_string();
            s.sessions.insert(target, sid.clone());
            return Some(sid);
        }
        "Target.detachedFromTarget" => {
            let sid = params.get("sessionId").and_then(Value::as_str)?;
            s.sessions.retain(|_, v| v != sid);
        }
        "Target.targetCreated" => {
            let info = params.get("targetInfo")?;
            let opener = info.get("openerId").and_then(Value::as_str);
            if info.get("type").and_then(Value::as_str) == Some("page") {
                if let Some(opener) = opener {
                    s.seq += 1;
                    let seq = s.seq;
                    s.popups.push((
                        seq,
                        PopupInfo {
                            target_id: info.get("targetId").and_then(Value::as_str)?.to_string(),
                            opener_id: opener.to_string(),
                            url: info
                                .get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        },
                    ));
                    if s.popups.len() > MAX_POPUPS {
                        s.popups.remove(0);
                    }
                }
            }
        }
        "Target.targetInfoChanged" => {
            let info = params.get("targetInfo")?;
            let id = info.get("targetId").and_then(Value::as_str)?;
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            for (_, popup) in s.popups.iter_mut() {
                if popup.target_id == id {
                    popup.url = url.to_string();
                }
            }
        }
        "Target.targetDestroyed" => {
            let id = params.get("targetId").and_then(Value::as_str)?.to_string();
            s.sessions.remove(&id);
            s.dialogs.remove(&id);
            s.console_errors.remove(&id);
            s.network_errors.remove(&id);
        }
        "Page.javascriptDialogOpening" => {
            let target = target_of(&s, session)?;
            let text = |key: &str| {
                params
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            s.dialogs.insert(
                target,
                DialogInfo {
                    kind: text("type"),
                    message: short(&text("message"), 300),
                    default_prompt: short(&text("defaultPrompt"), 200),
                },
            );
        }
        "Page.javascriptDialogClosed" => {
            let target = target_of(&s, session)?;
            s.dialogs.remove(&target);
        }
        "Page.frameNavigated" => {
            // A new document starts with a clean record of errors.
            if params.pointer("/frame/parentId").is_none() {
                let target = target_of(&s, session)?;
                s.console_errors.remove(&target);
                s.network_errors.remove(&target);
            }
        }
        "Runtime.consoleAPICalled" => {
            let kind = params.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "error" || kind == "assert" {
                let target = target_of(&s, session)?;
                let text = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .map(|a| {
                                a.get("value")
                                    .map(|v| {
                                        v.as_str()
                                            .map(str::to_string)
                                            .unwrap_or_else(|| v.to_string())
                                    })
                                    .or_else(|| {
                                        a.get("description")
                                            .and_then(Value::as_str)
                                            .map(str::to_string)
                                    })
                                    .unwrap_or_default()
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                push_capped(
                    s.console_errors.entry(target).or_default(),
                    short(&text, 240),
                );
            }
        }
        "Runtime.exceptionThrown" => {
            let target = target_of(&s, session)?;
            let details = params.get("exceptionDetails")?;
            let text = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("JS Error");
            let first = text.lines().next().unwrap_or(text);
            let place = details.get("url").and_then(Value::as_str).unwrap_or("");
            let line = details
                .get("lineNumber")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let entry = if place.is_empty() {
                short(first, 240)
            } else {
                short(&format!("{first} @{place}:{line}"), 240)
            };
            push_capped(s.console_errors.entry(target).or_default(), entry);
        }
        "Network.requestWillBeSent" => {
            let id = params.get("requestId").and_then(Value::as_str)?.to_string();
            let url = params
                .pointer("/request/url")
                .and_then(Value::as_str)?
                .to_string();
            if s.requests.insert(id.clone(), url).is_none() {
                s.request_order.push_back(id);
            }
            while s.request_order.len() > MAX_REQUESTS {
                if let Some(old) = s.request_order.pop_front() {
                    s.requests.remove(&old);
                }
            }
        }
        "Network.responseReceived" => {
            let status = params
                .pointer("/response/status")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let url = params
                .pointer("/response/url")
                .and_then(Value::as_str)
                .unwrap_or("");
            if status >= 400 && !url.ends_with("/favicon.ico") {
                let target = target_of(&s, session)?;
                push_capped(
                    s.network_errors.entry(target).or_default(),
                    short(&format!("HTTP {status} {url}"), 200),
                );
            }
        }
        "Network.loadingFailed" => {
            let canceled = params
                .get("canceled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let error = params
                .get("errorText")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !canceled && !error.contains("ERR_ABORTED") {
                let target = target_of(&s, session)?;
                let id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let url = s.requests.get(id).cloned().unwrap_or_default();
                if !url.ends_with("/favicon.ico") {
                    push_capped(
                        s.network_errors.entry(target).or_default(),
                        short(&format!("FETCH FAIL {url}: {error}"), 200),
                    );
                }
            }
        }
        "Browser.downloadWillBegin" => {
            let guid = params.get("guid").and_then(Value::as_str)?.to_string();
            s.seq += 1;
            let seq = s.seq;
            s.downloads.push((
                seq,
                DownloadInfo {
                    guid,
                    url: params
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    suggested: params
                        .get("suggestedFilename")
                        .and_then(Value::as_str)
                        .unwrap_or("download")
                        .to_string(),
                    state: "inProgress".to_string(),
                    bytes: 0,
                },
            ));
            if s.downloads.len() > MAX_DOWNLOADS {
                s.downloads.remove(0);
            }
        }
        "Browser.downloadProgress" => {
            let guid = params.get("guid").and_then(Value::as_str)?;
            let state = params
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("inProgress")
                .to_string();
            let received = params
                .get("receivedBytes")
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as u64;
            for (_, d) in s.downloads.iter_mut() {
                if d.guid == guid {
                    d.state = state.clone();
                    d.bytes = received;
                }
            }
        }
        _ => {}
    }
    None
}
