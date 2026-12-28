use super::*;
use std::time::Instant;

/// Outcome of a request step: keep going, or end the one-pass request loop.
pub(super) enum StepFlow<T> {
    Next(T),
    Break,
    Continue,
    /// End the whole request with `Ok(())`.
    Return,
}

impl StepFlow<()> {
    /// Whether a route has answered, so the request is done.
    pub(super) fn ends_request(&self) -> bool {
        !matches!(self, StepFlow::Next(()))
    }
}

pub(super) async fn serve_health(
    can_keep_alive: &bool,
    out: &mut Reply,
    req: &ParsedRequest,
    resp_opts: &ResponseOptions,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "GET" && req.path == "/api/health" {
        write_json_opts(
            out,
            200,
            "OK",
            &json!({
                "ok": true,
                "mode": "headless",
                "version": env!("CARGO_PKG_VERSION"),
                "authRequired": state.auth_enabled(),
                "harnessRunning": state.engine.is_running(),
                "agentRunning": state.agent.is_running(),
            }),
            *resp_opts,
        )
        .await?;
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

pub(super) async fn serve_webhook(
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    started: &Instant,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if let Some(service_id) = req.path.strip_prefix("/webhooks/") {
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
            peer: peer_str,
            method: &req.method,
            path: &req.path,
            cmd: Some("webhook"),
            status: reply.status,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: reply.status < 400,
        });
        *out = reply;
        return Ok(StepFlow::Return);
    }
    Ok(StepFlow::Next(()))
}

pub(super) async fn serve_approval(
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    started: &Instant,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if let Some(token) = req.path.strip_prefix("/approve/") {
        let (reply, principal) = approval_link_reply(state, req, token).await;
        append_audit_event(&AuditRecord {
            principal: &principal,
            role: "approver",
            peer: peer_str,
            method: &req.method,
            path: "/approve/<token>",
            cmd: Some("approval_link"),
            status: reply.status,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: reply.status < 400,
        });
        *out = reply;
        return Ok(StepFlow::Return);
    }
    Ok(StepFlow::Next(()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_metrics(
    can_keep_alive: &bool,
    client: &AuthenticatedClient,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    resp_opts: &ResponseOptions,
    started: &Instant,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "GET" && matches!(req.path.as_str(), "/metrics" | "/api/metrics") {
        let status = state.triggers.status();
        let body = state.metrics.render_prometheus(
            state.engine.is_running(),
            state.agent.is_running(),
            status.services.len(),
            state.triggers.active_run_count(),
        );
        append_audit_event(&AuditRecord {
            principal: &client.principal,
            role: effective_role.as_str(),
            peer: peer_str,
            method: &req.method,
            path: &req.path,
            cmd: Some("metrics"),
            status: 200,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: true,
        });
        write_response_opts(
            out,
            200,
            "OK",
            "text/plain; version=0.0.4; charset=utf-8",
            body.as_bytes(),
            *resp_opts,
        )
        .await?;
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_auth_verify(
    can_keep_alive: &bool,
    client: &AuthenticatedClient,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    resp_opts: &ResponseOptions,
    started: &Instant,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "POST" && req.path == "/api/auth/verify" {
        append_audit_event(&AuditRecord {
            principal: &client.principal,
            role: effective_role.as_str(),
            peer: peer_str,
            method: &req.method,
            path: &req.path,
            cmd: Some("auth_verify"),
            status: 200,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: true,
        });
        write_json_opts(
            out,
            200,
            "OK",
            &json!({
                "ok": true,
                "principal": client.principal,
                "role": effective_role.as_str(),
            }),
            *resp_opts,
        )
        .await?;
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_workflows(
    can_keep_alive: &bool,
    client: &AuthenticatedClient,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    resp_opts: &ResponseOptions,
    started: &Instant,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "GET" && req.path == "/api/workflows" {
        append_audit_event(&AuditRecord {
            principal: &client.principal,
            role: effective_role.as_str(),
            peer: peer_str,
            method: &req.method,
            path: &req.path,
            cmd: Some("list_saved_workflows"),
            status: 200,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: true,
        });
        write_json_opts(out, 200, "OK", &list_workflows_json(), *resp_opts).await?;
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

pub(super) async fn serve_artifact(
    can_keep_alive: &bool,
    client: &AuthenticatedClient,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    started: &Instant,
) -> Result<StepFlow<()>, std::io::Error> {
    if let (true, Some((run_id, name))) = (req.method == "GET", artifact_path(&req.path)) {
        let reply = if effective_role.allows("list_run_artifacts") {
            artifact_download_reply(&run_id, &name).await
        } else {
            Reply::json(
                403,
                &json!({"ok": false, "error": "This role cannot download run files"}),
            )
        };
        append_audit_event(&AuditRecord {
            principal: &client.principal,
            role: effective_role.as_str(),
            peer: peer_str,
            method: &req.method,
            path: "/api/runs/<id>/artifacts/<file>",
            cmd: Some("download_run_artifact"),
            status: reply.status,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: reply.status < 400,
        });
        *out = reply;
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_rpc(
    can_keep_alive: &bool,
    client: &AuthenticatedClient,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    resp_opts: &ResponseOptions,
    started: &Instant,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "POST" && req.path.starts_with("/api/rpc/") {
        let cmd = req.path.trim_start_matches("/api/rpc/").trim();
        if !effective_role.allows(cmd) {
            append_audit_event(&AuditRecord {
                principal: &client.principal,
                role: effective_role.as_str(),
                peer: peer_str,
                method: &req.method,
                path: &req.path,
                cmd: Some(cmd),
                status: 403,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: false,
            });
            write_json_opts(
                out,
                403,
                "Forbidden",
                &json!({"ok":false,"error":"RPC method disabled by server policy"}),
                *resp_opts,
            )
            .await?;
            if !(*can_keep_alive) {
                return Ok(StepFlow::Break);
            }
            return Ok(StepFlow::Continue);
        }
        let mut args: Value = if req.body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice::<Value>(&req.body) {
                Ok(v) if v.is_object() => v,
                _ => {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: peer_str,
                        method: &req.method,
                        path: &req.path,
                        cmd: Some(cmd),
                        status: 400,
                        duration_ms: started.elapsed().as_millis() as u64,
                        ok: false,
                    });
                    write_json_opts(
                        out,
                        400,
                        "Bad Request",
                        &json!({"ok":false,"error":"Invalid JSON object"}),
                        *resp_opts,
                    )
                    .await?;
                    if !(*can_keep_alive) {
                        return Ok(StepFlow::Break);
                    }
                    return Ok(StepFlow::Continue);
                }
            }
        };
        if let Some(obj) = args.as_object_mut() {
            // Always overwrite: a (*client)-sent value must never pass as identity.
            obj.insert("__principal".to_string(), json!(client.principal));
            obj.remove("__channel");
        }
        state
            .metrics
            .rpc_calls_total
            .fetch_add(1, Ordering::Relaxed);
        // Record *what* was decided on a Human Gate, not only who called the RPC.
        let gate_audit = (cmd == "resolve_human_gate").then(|| {
            let d = args.get("decision");
            let rid = d
                .and_then(|d| d.get("request_id"))
                .and_then(Value::as_str)
                .unwrap_or("?");
            let approved = d
                .and_then(|d| d.get("approved"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            format!(
                "human_gate:{}:{rid}",
                if approved { "approved" } else { "rejected" }
            )
        });
        match dispatch_rpc_as(state.clone(), *effective_role, cmd, args).await {
            Ok(data) => {
                if let Some(detail) = gate_audit.as_deref() {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: peer_str,
                        method: &req.method,
                        path: &req.path,
                        cmd: Some(detail),
                        status: 200,
                        duration_ms: started.elapsed().as_millis() as u64,
                        ok: true,
                    });
                }
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some(cmd),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                write_json_opts(
                    out,
                    200,
                    "OK",
                    &json!({ "ok": true, "data": data }),
                    *resp_opts,
                )
                .await?;
            }
            Err(err) => {
                state
                    .metrics
                    .rpc_errors_total
                    .fetch_add(1, Ordering::Relaxed);
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some(cmd),
                    status: 400,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                });
                write_json_opts(
                    out,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": err }),
                    *resp_opts,
                )
                .await?;
            }
        }
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_runs(
    can_keep_alive: &bool,
    client: &AuthenticatedClient,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    resp_opts: &ResponseOptions,
    started: &Instant,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "POST" && req.path == "/api/runs" {
        if !effective_role.allows("start_workflow") {
            append_audit_event(&AuditRecord {
                principal: &client.principal,
                role: effective_role.as_str(),
                peer: peer_str,
                method: &req.method,
                path: &req.path,
                cmd: Some("start_workflow"),
                status: 403,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: false,
            });
            write_json_opts(
                out,
                403,
                "Forbidden",
                &json!({"ok":false,"error":"Workflow execution disabled by server policy"}),
                *resp_opts,
            )
            .await?;
            if !(*can_keep_alive) {
                return Ok(StepFlow::Break);
            }
            return Ok(StepFlow::Continue);
        }
        let body_val: Value = match serde_json::from_slice::<Value>(&req.body) {
            Ok(v) if v.is_object() => v,
            _ => {
                write_json_opts(
                    out,
                    400,
                    "Bad Request",
                    &json!({"ok":false,"error":"Invalid JSON object"}),
                    *resp_opts,
                )
                .await?;
                if !(*can_keep_alive) {
                    return Ok(StepFlow::Break);
                }
                return Ok(StepFlow::Continue);
            }
        };
        state
            .metrics
            .rpc_calls_total
            .fetch_add(1, Ordering::Relaxed);
        match dispatch_rpc_as(state.clone(), *effective_role, "start_workflow", body_val).await {
            Ok(run_id) => {
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("start_workflow"),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                write_json_opts(
                    out,
                    200,
                    "OK",
                    &json!({ "ok": true, "runId": run_id }),
                    *resp_opts,
                )
                .await?;
            }
            Err(err) => {
                state
                    .metrics
                    .rpc_errors_total
                    .fetch_add(1, Ordering::Relaxed);
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("start_workflow"),
                    status: 400,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                });
                write_json_opts(
                    out,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": err }),
                    *resp_opts,
                )
                .await?;
            }
        }
        if !(*can_keep_alive) {
            return Ok(StepFlow::Break);
        }
        return Ok(StepFlow::Continue);
    }
    Ok(StepFlow::Next(()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_events(
    client: &AuthenticatedClient,
    close_opts: &ResponseOptions,
    effective_role: &RpcAccess,
    out: &mut Reply,
    peer_str: &String,
    req: &ParsedRequest,
    started: &Instant,
    state: &Arc<HeadlessState>,
) -> Result<StepFlow<()>, std::io::Error> {
    if req.method == "GET" && req.path == "/api/events" {
        if *effective_role != RpcAccess::Full {
            append_audit_event(&AuditRecord {
                principal: &client.principal,
                role: effective_role.as_str(),
                peer: peer_str,
                method: &req.method,
                path: &req.path,
                cmd: Some("events"),
                status: 403,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: false,
            });
            write_json_opts(
                out,
                403,
                "Forbidden",
                &json!({"ok":false,"error":"Event stream disabled by server policy"}),
                *close_opts,
            )
            .await?;
            return Ok(StepFlow::Return);
        }
        let Ok(_event_permit) = state.event_connections.clone().try_acquire_owned() else {
            write_json_opts(
                out,
                503,
                "Service Unavailable",
                &json!({"ok":false,"error":"Event stream limit reached"}),
                *close_opts,
            )
            .await?;
            return Ok(StepFlow::Return);
        };
        append_audit_event(&AuditRecord {
            principal: &client.principal,
            role: effective_role.as_str(),
            peer: peer_str,
            method: &req.method,
            path: &req.path,
            cmd: Some("events"),
            status: 200,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: true,
        });
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
        let mut events = state.events_tx.subscribe();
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
        return Ok(StepFlow::Return);
    }
    Ok(StepFlow::Next(()))
}

pub(super) async fn serve_static(
    out: &mut Reply,
    req: &ParsedRequest,
    state: &Arc<HeadlessState>,
    resp_opts: ResponseOptions,
) -> std::io::Result<()> {
    // Serve static Web UI bundle (dist/)
    let Some(dist_root) = &state.dist_dir else {
        let msg = b"Loors Headless API is running.\nNo frontend dist/ bundle found. Run `npm run build` or pass `--dist <path>` to enable the Web Panel.\n";
        write_response_opts(out, 200, "OK", "text/plain; charset=utf-8", msg, resp_opts).await?;
        return Ok(());
    };

    let rel_raw = req.path.trim_start_matches('/');
    let rel_clean = if rel_raw.is_empty() {
        "index.html"
    } else {
        rel_raw
    };
    if req.method != "GET" {
        write_response_opts(
            out,
            405,
            "Method Not Allowed",
            "text/plain",
            b"Method Not Allowed",
            resp_opts,
        )
        .await?;
        return Ok(());
    }
    let root = match dist_root.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                .await?;
            return Ok(());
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
        write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts).await?;
        return Ok(());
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
            write_response_opts(out, 200, "OK", mime_for_path(&target), &bytes, resp_opts).await?;
        }
        Err(_) => {
            write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                .await?;
        }
    }
    Ok(())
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
