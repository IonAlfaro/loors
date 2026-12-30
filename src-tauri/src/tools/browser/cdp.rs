//! The connection to Chromium over the DevTools protocol.

use super::events::{emit_browser_screencast, BrowserScreencastEvent};
use super::http_client;
use super::refs::TabRefs;
use super::watcher::Watcher;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Child;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

pub(super) fn validate_cdp_endpoint(raw: &str, expected_port: u16) -> Result<(), String> {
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

pub(super) struct CdpReq {
    pub(super) method: String,
    pub(super) params: Value,
    pub(super) reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
}

pub(super) struct CdpActor {
    pub(super) ws_url: String,
    pub(super) session_key: String,
    pub(super) screencast_dims: Option<(u32, u32)>,
    pub(super) tx: tokio::sync::mpsc::Sender<CdpReq>,
    pub(super) handle: tokio::task::JoinHandle<()>,
}

impl Drop for CdpActor {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl CdpActor {
    pub(super) async fn connect(
        ws_url: String,
        session_key: String,
        port: u16,
    ) -> Result<Self, String> {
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

    pub(super) fn is_alive_for(&self, ws_url: &str, session_key: &str) -> bool {
        self.ws_url == ws_url
            && self.session_key == session_key
            && !self.handle.is_finished()
            && !self.tx.is_closed()
    }

    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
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

    pub(super) async fn eval(&self, expression: &str) -> Result<String, String> {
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

pub(super) struct PersistentBrowser {
    pub(super) child: Child,
    /// The launcher process exited successfully after handing off to a detached
    /// browser (e.g. recent msedge.exe builds); liveness is then probed via CDP.
    pub(super) detached: bool,
    pub(super) port: u16,
    pub(super) headless: bool,
    pub(super) profile_dir: PathBuf,
    pub(super) persistent_profile: bool,
    pub(super) ws_url: String,
    pub(super) active_target_id: String,
    pub(super) current_url: String,
    /// The last real page the tab showed: where to go back to if the tab turns up blank.
    pub(super) last_page_url: String,
    pub(super) viewport_width: u32,
    pub(super) viewport_height: u32,
    pub(super) device_scale_factor: f64,
    pub(super) actor: Option<CdpActor>,
    pub(super) session_tabs: HashMap<String, Vec<String>>,
    pub(super) session_active_tab: HashMap<String, String>,
    /// Observes dialogs, popups, downloads and page errors between and during agent calls.
    pub(super) watcher: Option<Watcher>,
    /// The elements the agent was shown, per tab (by target id).
    pub(super) tab_refs: HashMap<String, Arc<Mutex<TabRefs>>>,
    /// Short names (`t1`, `t2`...) the agent uses for tabs, in the order they were first seen.
    pub(super) tab_labels: HashMap<String, u32>,
    pub(super) next_tab_label: u32,
}

pub(super) async fn ensure_actor<'a>(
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
        return Ok((
            session
                .actor
                .as_mut()
                .expect("CDP actor is connected above"),
            true,
        ));
    }
    Ok((
        session
            .actor
            .as_mut()
            .expect("CDP actor is connected above"),
        false,
    ))
}

impl PersistentBrowser {
    pub(super) async fn is_alive(&mut self) -> bool {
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

    pub(super) async fn terminate(&mut self) {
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
