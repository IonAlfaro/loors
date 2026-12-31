//! What each HTTP endpoint of the server answers. `http.rs` decides which one a request is for.

use super::audit::{append_audit_event, AuditRecord};
use super::auth::AuthenticatedClient;
use super::http::{identify, mime_for_path, respond, respond_json, ResponseOptions};
use super::rpc::{
    approval_link_reply, artifact_download_reply, artifact_path, dispatch_rpc_as, RpcAccess,
};
use super::status::list_workflows_json;
use super::HeadlessState;
use crate::gateway::{ParsedRequest, Reply, ReplyBody};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::broadcast;

pub(super) fn serve_health(out: &mut Reply, state: &HeadlessState, opts: ResponseOptions) {
    let body = json!({
        "ok": true,
        "mode": "headless",
        "version": env!("CARGO_PKG_VERSION"),
        "authRequired": state.auth_enabled(),
        "harnessRunning": state.engine.is_running(),
        "agentRunning": state.agent.is_running(),
    });
    respond_json(out, 200, &body, opts);
}

pub(super) async fn serve_webhook(
    out: &mut Reply,
    peer: &str,
    req: &ParsedRequest,
    started: &Instant,
    state: &HeadlessState,
    service_id: &str,
) {
    let answer = if service_id.is_empty() || service_id.contains('/') {
        None
    } else {
        state.triggers.handle_http(service_id, req).await
    };
    let reply = answer.unwrap_or_else(|| {
        Reply::json(
            404,
            &json!({"ok": false, "error": "No webhook service with that id"}),
        )
    });
    append_audit_event(&AuditRecord {
        principal: "webhook",
        role: "none",
        peer,
        method: &req.method,
        path: &req.path,
        cmd: Some("webhook"),
        status: reply.status,
        duration_ms: started.elapsed().as_millis() as u64,
        ok: reply.status < 400,
    });
    *out = reply;
}

pub(super) async fn serve_approval(
    out: &mut Reply,
    peer: &str,
    req: &ParsedRequest,
    started: &Instant,
    state: &Arc<HeadlessState>,
    token: &str,
) {
    let (reply, principal) = approval_link_reply(state, req, token).await;
    append_audit_event(&AuditRecord {
        principal: &principal,
        role: "approver",
        peer,
        method: &req.method,
        // The token is a credential: it stays out of the log.
        path: "/approve/<token>",
        cmd: Some("approval_link"),
        status: reply.status,
        duration_ms: started.elapsed().as_millis() as u64,
        ok: reply.status < 400,
    });
    *out = reply;
}

/// A request to a protected endpoint, once we know who is asking.
pub(super) struct ApiCall<'a> {
    pub(super) client: &'a AuthenticatedClient,
    /// What the client may do here: its own role, never above the server's ceiling.
    pub(super) role: RpcAccess,
    pub(super) peer: &'a str,
    pub(super) req: &'a ParsedRequest,
    pub(super) started: Instant,
    pub(super) state: &'a Arc<HeadlessState>,
    pub(super) opts: ResponseOptions,
}

impl ApiCall<'_> {
    fn audit(&self, cmd: &str, status: u16) {
        self.audit_path(&self.req.path, cmd, status);
    }

    fn audit_path(&self, path: &str, cmd: &str, status: u16) {
        append_audit_event(&AuditRecord {
            principal: &self.client.principal,
            role: self.role.as_str(),
            peer: self.peer,
            method: &self.req.method,
            path,
            cmd: Some(cmd),
            status,
            duration_ms: self.started.elapsed().as_millis() as u64,
            ok: status < 400,
        });
    }

    fn answer(&self, out: &mut Reply, body: &Value) {
        respond_json(out, 200, body, self.opts);
    }

    pub(super) fn fail(&self, out: &mut Reply, status: u16, error: &str) {
        respond_json(
            out,
            status,
            &json!({"ok": false, "error": error}),
            self.opts,
        );
    }

    /// The JSON object in the body, with who is asking stamped on it.
    fn arguments(&self) -> Option<Value> {
        let mut args = serde_json::from_slice::<Value>(&self.req.body)
            .ok()
            .filter(Value::is_object)?;
        stamp_identity(&mut args, self.client);
        Some(args)
    }

    /// Runs a command and keeps the counters the metrics show.
    async fn dispatch(&self, cmd: &str, args: Value) -> Result<Value, String> {
        let metrics = &self.state.metrics;
        metrics.rpc_calls_total.fetch_add(1, Ordering::Relaxed);
        let result = dispatch_rpc_as(self.state.clone(), self.role, cmd, args).await;
        if result.is_err() {
            metrics.rpc_errors_total.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    pub(super) fn metrics(&self, out: &mut Reply) {
        let state = self.state;
        let body = state.metrics.render_prometheus(
            state.engine.is_running(),
            state.agent.is_running(),
            state.triggers.status().services.len(),
            state.triggers.active_run_count(),
        );
        self.audit("metrics", 200);
        let content_type = "text/plain; version=0.0.4; charset=utf-8";
        respond(out, 200, content_type, body.as_bytes(), self.opts);
    }

    pub(super) fn verify_access(&self, out: &mut Reply) {
        self.audit("auth_verify", 200);
        let body = json!({
            "ok": true,
            "principal": self.client.principal,
            "role": self.role.as_str(),
        });
        self.answer(out, &body);
    }

    pub(super) fn list_workflows(&self, out: &mut Reply) {
        self.audit("list_saved_workflows", 200);
        self.answer(out, &list_workflows_json());
    }

    pub(super) async fn download_artifact(&self, out: &mut Reply) {
        let Some((run_id, name)) = artifact_path(&self.req.path) else {
            return self.fail(out, 404, "API route not found");
        };
        let reply = if self.role.allows("list_run_artifacts") {
            artifact_download_reply(&run_id, &name).await
        } else {
            Reply::json(
                403,
                &json!({"ok": false, "error": "This role cannot download run files"}),
            )
        };
        let path = "/api/runs/<id>/artifacts/<file>";
        self.audit_path(path, "download_run_artifact", reply.status);
        *out = reply;
    }

    /// `POST /api/rpc/<cmd>`: the same commands the desktop app has.
    pub(super) async fn rpc(&self, out: &mut Reply, cmd: &str) {
        if !self.role.allows(cmd) {
            self.audit(cmd, 403);
            return self.fail(out, 403, "RPC method disabled by server policy");
        }
        let args = if self.req.body.is_empty() {
            let mut none = json!({});
            stamp_identity(&mut none, self.client);
            Some(none)
        } else {
            self.arguments()
        };
        let Some(args) = args else {
            self.audit(cmd, 400);
            return self.fail(out, 400, "Invalid JSON object");
        };
        // Record *what* was decided on a Human Gate, not only who called the RPC.
        let decided = (cmd == "resolve_human_gate").then(|| gate_audit_entry(&args));
        match self.dispatch(cmd, args).await {
            Ok(data) => {
                if let Some(entry) = &decided {
                    self.audit(entry, 200);
                }
                self.audit(cmd, 200);
                self.answer(out, &json!({ "ok": true, "data": data }));
            }
            Err(error) => {
                self.audit(cmd, 400);
                self.fail(out, 400, &error);
            }
        }
    }

    /// `POST /api/runs`: starts a workflow, for automation that does not speak RPC.
    pub(super) async fn start_run(&self, out: &mut Reply) {
        const CMD: &str = "start_workflow";
        if !self.role.allows(CMD) {
            self.audit(CMD, 403);
            return self.fail(out, 403, "Workflow execution disabled by server policy");
        }
        let Some(args) = self.arguments() else {
            self.audit(CMD, 400);
            return self.fail(out, 400, "Invalid JSON object");
        };
        match self.dispatch(CMD, args).await {
            Ok(run_id) => {
                self.audit(CMD, 200);
                self.answer(out, &json!({ "ok": true, "runId": run_id }));
            }
            Err(error) => {
                self.audit(CMD, 400);
                self.fail(out, 400, &error);
            }
        }
    }

    /// Sends the client every event of the server until it leaves or loses access.
    pub(super) fn follow_events(&self, out: &mut Reply, close: ResponseOptions) {
        let refuse = |out: &mut Reply, status: u16, error: &str| {
            respond_json(out, status, &json!({"ok": false, "error": error}), close);
        };
        if self.role != RpcAccess::Full {
            self.audit("events", 403);
            return refuse(out, 403, "Event stream disabled by server policy");
        }
        let connections = self.state.event_connections.clone();
        let Ok(_event_permit) = connections.try_acquire_owned() else {
            return refuse(out, 503, "Event stream limit reached");
        };
        self.audit("events", 200);
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
        let mut events = self.state.events_tx.subscribe();
        let (state, request) = (
            self.state.clone(),
            ParsedRequest {
                body: Vec::new(),
                ..self.req.clone()
            },
        );
        tokio::spawn(async move {
            let _event_permit = _event_permit;
            let write_timeout = crate::gateway::STREAM_WRITE_TIMEOUT;
            let send = |chunk: Vec<u8>| {
                let tx = tx.clone();
                async move {
                    tokio::time::timeout(write_timeout, tx.send(chunk))
                        .await
                        .is_ok_and(|r| r.is_ok())
                }
            };
            if !send(b": connected\n\n".to_vec()).await {
                return;
            }
            let lifetime = tokio::time::sleep(Duration::from_secs(3600));
            tokio::pin!(lifetime);
            let mut ping = tokio::time::interval(Duration::from_secs(15));
            loop {
                tokio::select! {
                    _ = &mut lifetime => break,
                    ev = events.recv() => {
                        match event_frame(ev) {
                            Ok(Some(frame)) => {
                                if !send(frame).await { break; }
                            }
                            Ok(None) => continue,
                            Err(()) => break,
                        }
                    }
                    _ = ping.tick() => {
                        // Access taken away meanwhile ends the stream too.
                        if !may_follow_events(&request, &state) { break; }
                        if !send(b": ping\n\n".to_vec()).await { break; }
                    }
                }
            }
        });
        *out = Reply {
            status: 200,
            headers: vec![
                ("content-type".to_string(), "text/event-stream".to_string()),
                ("cache-control".to_string(), "no-cache".to_string()),
                ("referrer-policy".to_string(), "no-referrer".to_string()),
            ],
            body: ReplyBody::Stream(rx),
            close: false,
        };
    }
}

/// How the audit log names a decision on a human gate.
fn gate_audit_entry(args: &Value) -> String {
    let decision = args.get("decision");
    let field = |name: &str| decision.and_then(|d| d.get(name));
    let request_id = field("request_id").and_then(Value::as_str).unwrap_or("?");
    let approved = field("approved").and_then(Value::as_bool).unwrap_or(false);
    let verdict = if approved { "approved" } else { "rejected" };
    format!("human_gate:{verdict}:{request_id}")
}

/// Writes who is calling into the arguments. Always overwritten: a value the client sent must
/// never pass as identity.
fn stamp_identity(args: &mut Value, client: &AuthenticatedClient) {
    if let Some(args) = args.as_object_mut() {
        args.insert("__principal".to_string(), json!(client.principal));
        args.remove("__channel");
    }
}

#[cfg(test)]
#[test]
fn the_identity_a_client_sends_is_replaced() {
    let client = AuthenticatedClient {
        principal: "ops".into(),
        role: RpcAccess::Full,
    };
    let mut args = json!({"__principal": "boss", "__channel": "mail", "backend": "auto"});
    stamp_identity(&mut args, &client);
    assert_eq!(args, json!({"__principal": "ops", "backend": "auto"}));
}

/// Whether the client behind `req` may follow the event stream right now.
pub(super) fn may_follow_events(req: &ParsedRequest, state: &HeadlessState) -> bool {
    identify(req, state).is_some_and(|c| c.role.cap(state.rpc_access) == RpcAccess::Full)
}

/// The files of the built web panel; any other path gets its `index.html`.
pub(super) fn serve_static(
    out: &mut Reply,
    req: &ParsedRequest,
    state: &Arc<HeadlessState>,
    resp_opts: ResponseOptions,
) {
    // Serve static Web UI bundle (dist/)
    let Some(dist_root) = &state.dist_dir else {
        let msg = b"Loors Headless API is running.\nNo frontend dist/ bundle found. Run `npm run build` or pass `--dist <path>` to enable the Web Panel.\n";
        respond(out, 200, "text/plain; charset=utf-8", msg, resp_opts);
        return;
    };

    let rel_raw = req.path.trim_start_matches('/');
    let rel_clean = if rel_raw.is_empty() {
        "index.html"
    } else {
        rel_raw
    };
    if req.method != "GET" {
        respond(out, 405, "text/plain", b"Method Not Allowed", resp_opts);
        return;
    }
    let root = match dist_root.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            respond(out, 404, "text/plain", b"Not Found", resp_opts);
            return;
        }
    };
    let mut safe_path = root.clone();
    let mut invalid_comp = false;
    for comp in Path::new(rel_clean).components() {
        match comp {
            Component::Normal(seg) => safe_path.push(seg),
            _ => {
                invalid_comp = true;
                break;
            }
        }
    }
    if invalid_comp {
        respond(out, 404, "text/plain", b"Not Found", resp_opts);
        return;
    }
    let target = if safe_path.is_file() {
        safe_path
    } else {
        root.join("index.html")
    };
    let bytes = (|| -> std::io::Result<(PathBuf, Vec<u8>)> {
        use std::io::Read;
        let target = target.canonicalize()?;
        if !target.starts_with(&root) || !target.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Invalid static file",
            ));
        }
        let mut bytes = Vec::new();
        fs::File::open(&target)?
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Static file too large",
            ));
        }
        Ok((target, bytes))
    })();
    match bytes {
        Ok((target, bytes)) => {
            respond(out, 200, mime_for_path(&target), &bytes, resp_opts);
        }
        Err(_) => {
            respond(out, 404, "text/plain", b"Not Found", resp_opts);
        }
    }
}

/// What to send a live client for `event`: nothing when it is too large, an error when there will
/// be no more.
fn event_frame(
    event: Result<(String, Value), broadcast::error::RecvError>,
) -> Result<Option<Vec<u8>>, ()> {
    let message = match event {
        Ok((name, payload)) => json!({ "event": name, "payload": payload }),
        // This client was too slow and lost events: tell it to look again.
        Err(broadcast::error::RecvError::Lagged(_)) => json!({ "event": "loors://events-missed" }),
        Err(broadcast::error::RecvError::Closed) => return Err(()),
    };
    let frame = format!("data: {message}\n\n");
    Ok((frame.len() <= 4 * 1024 * 1024).then(|| frame.into_bytes()))
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[tokio::test]
    async fn a_client_that_lost_events_is_told_and_goes_on_receiving() {
        let (tx, mut rx) = broadcast::channel(2);
        for n in 0..5 {
            tx.send(("tick".to_string(), json!(n))).unwrap();
        }
        let first = event_frame(rx.recv().await).unwrap().unwrap();
        assert_eq!(first, b"data: {\"event\":\"loors://events-missed\"}\n\n");
        let next = event_frame(rx.recv().await).unwrap().unwrap();
        assert_eq!(next, b"data: {\"event\":\"tick\",\"payload\":3}\n\n");
        drop(tx);
        let _ = rx.recv().await;
        assert!(event_frame(rx.recv().await).is_err());
    }
}
