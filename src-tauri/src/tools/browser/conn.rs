//! One exclusive CDP connection of an agent call, with its message counter.
//!
//! Unlike a bare request/response helper it keeps the events that arrive while it waits (frame loads,
//! attached frames...) and stops waiting when a modal JavaScript dialog opens, because a page with an
//! open dialog answers nothing until the dialog is closed.

use super::watcher::{DialogInfo, WatchView, DIALOG_OPEN};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

pub(super) type CdpWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const MAX_EVENTS: usize = 800;
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_SLICE: Duration = Duration::from_millis(120);

/// Commands a page answers even while a dialog is open.
fn answers_during_dialog(method: &str) -> bool {
    method.starts_with("Target.")
        || method.starts_with("Browser.")
        || method == "Page.handleJavaScriptDialog"
}

pub(super) struct Cdp {
    pub(super) ws: CdpWs,
    pub(super) next_id: u64,
    /// The Loors conversation this connection works for (used to route live frames).
    pub(super) session_id: String,
    /// Where dialogs are reported, and the page this connection drives.
    watch: Option<(WatchView, String)>,
    pub(super) events: VecDeque<Value>,
}

impl Cdp {
    pub(super) fn new(ws: CdpWs, session_id: &str, watch: Option<(WatchView, String)>) -> Self {
        Self {
            ws,
            next_id: 1,
            session_id: session_id.to_owned(),
            watch,
            events: VecDeque::new(),
        }
    }

    pub(super) fn open_dialog(&self) -> Option<DialogInfo> {
        let (view, target) = self.watch.as_ref()?;
        view.pending_dialog(target)
    }

    pub(super) async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.call_on(None, method, params).await
    }

    /// Sends a command to the page, or to an attached frame target when `session` is given.
    pub(super) async fn call_on(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let guarded = !answers_during_dialog(method);
        if guarded && self.open_dialog().is_some() {
            return Err(DIALOG_OPEN.to_string());
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut payload = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            payload["sessionId"] = json!(session);
        }
        tokio::time::timeout(
            Duration::from_secs(5),
            self.ws.send(Message::Text(payload.to_string())),
        )
        .await
        .map_err(|_| "CDP send timeout".to_string())?
        .map_err(|e| format!("Could not send CDP '{method}': {e}"))?;

        let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(format!("Timed out waiting for CDP response '{method}'."));
            }
            let slice = POLL_SLICE.min(deadline - now);
            match tokio::time::timeout(slice, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(err) = value.get("error") {
                            return Err(format!("Error CDP '{method}': {err}"));
                        }
                        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                    }
                    if value.get("method").is_some() {
                        self.push_event(value);
                    }
                }
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(e))) => return Err(format!("Could not read from CDP: {e}")),
                Ok(None) => return Err("CDP connection closed unexpectedly.".to_string()),
                Err(_) => {
                    if guarded && self.open_dialog().is_some() {
                        return Err(DIALOG_OPEN.to_string());
                    }
                }
            }
        }
    }

    /// Reads incoming events for a little while, so that ones sent just after a reply are not missed.
    pub(super) async fn pump(&mut self, duration: Duration) {
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return;
            }
            match tokio::time::timeout(deadline - now, self.ws.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        if value.get("method").is_some() {
                            self.push_event(value);
                        }
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => return,
            }
        }
    }

    fn push_event(&mut self, value: Value) {
        self.events.push_back(value);
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    /// Evaluates an expression and returns its value as text (strings as they are, the rest as JSON).
    pub(super) async fn eval(&mut self, expression: &str) -> Result<String, String> {
        let res = self
            .call(
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true }),
            )
            .await?;
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| Some(v.to_string()))
            })
            .unwrap_or_default())
    }
}

impl Cdp {
    /// Waits for the document that a navigation started to finish loading (bounded). `loader` is the
    /// id `Page.navigate` returned: until the page shows it, an old document may still be on screen.
    pub(super) async fn wait_loaded(&mut self, loader: Option<&str>, max: Duration) {
        let deadline = tokio::time::Instant::now() + max;
        while tokio::time::Instant::now() < deadline {
            let current = match self.call("Page.getFrameTree", json!({})).await {
                Ok(tree) => tree
                    .pointer("/frameTree/frame/loaderId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                Err(_) => None,
            };
            let ours = loader
                .map(|l| current.as_deref() == Some(l))
                .unwrap_or(true);
            if ours {
                if let Ok(state) = self.eval("document.readyState").await {
                    if state.trim_matches('"') == "complete" {
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.settle(Duration::from_millis(600)).await;
    }

    /// Lets the page react to something that was just done: returns once it has looked the same for
    /// a short while (nothing loading, nothing being added or removed), or after `max`.
    pub(super) async fn settle(&mut self, max: Duration) {
        const SIGNATURE: &str = "(() => document.readyState + '|' + location.href + '|' + (document.body ? document.body.getElementsByTagName('*').length + ':' + document.body.innerText.length : 0))()";
        let deadline = tokio::time::Instant::now() + max;
        let mut last = String::new();
        let mut steady = 0;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let Ok(now) = self.eval(SIGNATURE).await else {
                return;
            };
            if now == last && now.starts_with("complete") {
                steady += 1;
                if steady >= 2 {
                    return;
                }
            } else {
                steady = 0;
                last = now;
            }
        }
    }
}
