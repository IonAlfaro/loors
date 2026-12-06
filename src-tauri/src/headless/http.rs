use super::*;

#[derive(Clone, Copy)]
pub(super) struct ResponseOptions {
    pub(super) keep_alive: bool,
    pub(super) hsts: bool,
}

pub(super) type Written = std::future::Ready<std::io::Result<()>>;

/// Fills `out` with a response carrying the security headers every answer shares.
pub(super) fn write_response_opts(
    out: &mut Reply,
    status: u16,
    _reason: &str,
    content_type: &str,
    body: &[u8],
    opts: ResponseOptions,
) -> Written {
    let mut headers = vec![
        ("content-type".to_string(), content_type.to_string()),
        ("cache-control".to_string(), "no-store".to_string()),
        ("referrer-policy".to_string(), "no-referrer".to_string()),
        ("x-content-type-options".to_string(), "nosniff".to_string()),
        ("x-frame-options".to_string(), "DENY".to_string()),
        (
            "content-security-policy".to_string(),
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self' data:; frame-ancestors 'none'".to_string(),
        ),
    ];
    if opts.hsts {
        headers.push((
            "strict-transport-security".to_string(),
            "max-age=31536000; includeSubDomains".to_string(),
        ));
    }
    if opts.keep_alive {
        headers.push(("connection".to_string(), "keep-alive".to_string()));
        headers.push(("keep-alive".to_string(), "timeout=15, max=64".to_string()));
    }
    *out = Reply {
        status,
        headers,
        body: ReplyBody::Full(body.to_vec()),
        close: !opts.keep_alive,
    };
    std::future::ready(Ok(()))
}

pub(super) fn write_json_opts(
    out: &mut Reply,
    status: u16,
    reason: &str,
    val: &Value,
    opts: ResponseOptions,
) -> Written {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    write_response_opts(
        out,
        status,
        reason,
        "application/json; charset=utf-8",
        &bytes,
        opts,
    )
}

pub(super) fn mime_for_path(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "json" => "application/json; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

// Unauthenticated mode is local-only, including the browser origin and Host.
pub(super) fn request_origin_allowed(
    req: &ParsedRequest,
    local: std::net::SocketAddr,
    authenticated: bool,
) -> bool {
    let Some(host) = req.headers.get("host") else {
        return false;
    };
    let Ok(authority) = reqwest::Url::parse(&format!("http://{host}/")) else {
        return false;
    };
    if !authority.username().is_empty()
        || authority.password().is_some()
        || authority.path() != "/"
        || authority.query().is_some()
        || authority.fragment().is_some()
    {
        return false;
    }
    if !authenticated {
        let loopback = authority.host_str().is_some_and(|name| {
            name.eq_ignore_ascii_case("localhost")
                || name
                    .trim_matches(|c| c == '[' || c == ']')
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !local.ip().is_loopback()
            || !loopback
            || authority.port_or_known_default() != Some(local.port())
        {
            return false;
        }
    }
    if req
        .headers
        .get("sec-fetch-site")
        .is_some_and(|v| v == "cross-site")
    {
        return false;
    }
    if let Some(origin) = req.headers.get("origin") {
        let Ok(origin) = reqwest::Url::parse(origin) else {
            return false;
        };
        if !matches!(origin.scheme(), "http" | "https")
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return false;
        }
        let Ok(expected) = reqwest::Url::parse(&format!("{}://{host}/", origin.scheme())) else {
            return false;
        };
        if origin.origin() != expected.origin() {
            return false;
        }
    }
    true
}

/// Serves one accepted connection through the gateway.
pub(super) async fn handle_http_connection(
    stream: TcpStream,
    state: Arc<HeadlessState>,
) -> std::io::Result<()> {
    crate::gateway::serve_connection(stream, move |req, info| {
        let state = state.clone();
        async move {
            let mut out = Reply::default();
            let _ = handle_request(req, info, state, &mut out).await;
            out
        }
    })
    .await
}

/// Routes one request. The answer is left in `out`; the gateway sends it.
pub(super) async fn handle_request(
    req: ParsedRequest,
    info: ConnInfo,
    state: Arc<HeadlessState>,
    out: &mut Reply,
) -> std::io::Result<()> {
    let local_addr = info.local;
    let peer_ip = info.peer.map(|a| a.ip());
    let peer_str = peer_ip
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());

    // One pass: the `continue`/`break` below end the request, the gateway owns the connection.
    for _ in 0..1 {
        let started = std::time::Instant::now();
        state
            .metrics
            .http_requests_total
            .fetch_add(1, Ordering::Relaxed);

        let hsts = req.headers.get("x-forwarded-proto").is_some_and(|v| {
            v.split(',')
                .next()
                .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
        });
        let can_keep_alive = info.can_keep_alive;
        let resp_opts = ResponseOptions {
            keep_alive: can_keep_alive,
            hsts,
        };
        let close_opts = ResponseOptions {
            keep_alive: false,
            hsts,
        };

        if !request_origin_allowed(&req, local_addr, state.auth_enabled()) {
            write_json_opts(
                out,
                403,
                "Forbidden",
                &json!({"ok":false,"error":"Untrusted request origin"}),
                close_opts,
            )
            .await?;
            return Ok(());
        }

        if req.method == "OPTIONS" {
            write_response_opts(out, 204, "No Content", "text/plain", b"", resp_opts).await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }

        // Public healthcheck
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
                resp_opts,
            )
            .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }

        // Webhook senders (GitHub, Stripe, a CRM...) cannot carry the panel token: each service
        // checks its own bearer token or HMAC signature.
        if let Some(service_id) = req.path.strip_prefix("/webhooks/") {
            let answer = if service_id.is_empty() || service_id.contains('/') {
                None
            } else {
                state.triggers.handle_http(service_id, &req).await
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
                peer: &peer_str,
                method: &req.method,
                path: &req.path,
                cmd: Some("webhook"),
                status: reply.status,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: reply.status < 400,
            });
            *out = reply;
            return Ok(());
        }

        // Approval links in e-mails carry their own signed, single-use token instead of the panel token.
        if let Some(token) = req.path.strip_prefix("/approve/") {
            let (reply, principal) = approval_link_reply(&state, &req, token).await;
            append_audit_event(&AuditRecord {
                principal: &principal,
                role: "approver",
                peer: &peer_str,
                method: &req.method,
                path: "/approve/<token>",
                cmd: Some("approval_link"),
                status: reply.status,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: reply.status < 400,
            });
            *out = reply;
            return Ok(());
        }

        // All protected endpoints share the same failed-authentication budget and audit log.
        if req.path.starts_with("/api/") || req.path == "/metrics" {
            let Some(client) = authenticate_request(&req, &state.auth_tokens, state.rpc_access)
            else {
                state
                    .metrics
                    .auth_failures_total
                    .fetch_add(1, Ordering::Relaxed);
                let allowed = match peer_ip {
                    Some(ip) => state
                        .auth_failures
                        .lock()
                        .map(|mut failures| failures.record(ip, std::time::Instant::now()))
                        .unwrap_or(false),
                    None => false,
                };
                let status = if allowed { 401 } else { 429 };
                append_audit_event(&AuditRecord {
                    principal: "anonymous",
                    role: "none",
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: None,
                    status,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                });
                if !allowed {
                    let body = b"{\"ok\":false,\"error\":\"Too many authentication failures\"}";
                    write_response_opts(
                        out,
                        429,
                        "Too Many Requests",
                        "application/json",
                        body,
                        close_opts,
                    )
                    .await?;
                    out.headers
                        .push(("retry-after".to_string(), "60".to_string()));
                    return Ok(());
                }
                write_json_opts(
                    out,
                    401,
                    "Unauthorized",
                    &json!({"ok":false,"error":"Authentication required"}),
                    close_opts,
                )
                .await?;
                return Ok(());
            };

            let effective_role = client.role.cap(state.rpc_access);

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
                    peer: &peer_str,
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
                    resp_opts,
                )
                .await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            if req.method == "POST" && req.path == "/api/auth/verify" {
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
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
                    resp_opts,
                )
                .await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            // Server-Sent Events stream (takes over the TCP connection)
            if req.method == "GET" && req.path == "/api/events" {
                if effective_role != RpcAccess::Full {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: &peer_str,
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
                        close_opts,
                    )
                    .await?;
                    return Ok(());
                }
                let Ok(_event_permit) = state.event_connections.clone().try_acquire_owned() else {
                    write_json_opts(
                        out,
                        503,
                        "Service Unavailable",
                        &json!({"ok":false,"error":"Event stream limit reached"}),
                        close_opts,
                    )
                    .await?;
                    return Ok(());
                };
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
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
                                match ev {
                                    Ok((name, payload)) => {
                                        let msg = json!({ "event": name, "payload": payload });
                                        let frame = format!("data: {}\n\n", msg);
                                        if frame.len() > 4 * 1024 * 1024 { continue; }
                                        if !send(frame.into_bytes()).await { break; }
                                    }
                                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(broadcast::error::RecvError::Closed) => break,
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
                return Ok(());
            }

            // Unified RPC endpoint: POST /api/rpc/<cmd>
            if req.method == "POST" && req.path.starts_with("/api/rpc/") {
                let cmd = req.path.trim_start_matches("/api/rpc/").trim();
                if !effective_role.allows(cmd) {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: &peer_str,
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
                        resp_opts,
                    )
                    .await?;
                    if !can_keep_alive {
                        break;
                    }
                    continue;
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
                                peer: &peer_str,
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
                                resp_opts,
                            )
                            .await?;
                            if !can_keep_alive {
                                break;
                            }
                            continue;
                        }
                    }
                };
                if let Some(obj) = args.as_object_mut() {
                    // Always overwrite: a client-sent value must never pass as identity.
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
                match dispatch_rpc_as(state.clone(), effective_role, cmd, args).await {
                    Ok(data) => {
                        if let Some(detail) = gate_audit.as_deref() {
                            append_audit_event(&AuditRecord {
                                principal: &client.principal,
                                role: effective_role.as_str(),
                                peer: &peer_str,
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
                            peer: &peer_str,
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
                            resp_opts,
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
                            peer: &peer_str,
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
                            resp_opts,
                        )
                        .await?;
                    }
                }
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            // Clean REST endpoints for external automation / curl
            if req.method == "GET" && req.path == "/api/workflows" {
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("list_saved_workflows"),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                write_json_opts(out, 200, "OK", &list_workflows_json(), resp_opts).await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            // GET /api/runs/<run id>/artifacts/<file>: a file the run kept.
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
                    peer: &peer_str,
                    method: &req.method,
                    path: "/api/runs/<id>/artifacts/<file>",
                    cmd: Some("download_run_artifact"),
                    status: reply.status,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: reply.status < 400,
                });
                *out = reply;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            if req.method == "POST" && req.path == "/api/runs" {
                if !effective_role.allows("start_workflow") {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: &peer_str,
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
                        resp_opts,
                    )
                    .await?;
                    if !can_keep_alive {
                        break;
                    }
                    continue;
                }
                let body_val: Value = match serde_json::from_slice::<Value>(&req.body) {
                    Ok(v) if v.is_object() => v,
                    _ => {
                        write_json_opts(
                            out,
                            400,
                            "Bad Request",
                            &json!({"ok":false,"error":"Invalid JSON object"}),
                            resp_opts,
                        )
                        .await?;
                        if !can_keep_alive {
                            break;
                        }
                        continue;
                    }
                };
                state
                    .metrics
                    .rpc_calls_total
                    .fetch_add(1, Ordering::Relaxed);
                match dispatch_rpc_as(state.clone(), effective_role, "start_workflow", body_val)
                    .await
                {
                    Ok(run_id) => {
                        append_audit_event(&AuditRecord {
                            principal: &client.principal,
                            role: effective_role.as_str(),
                            peer: &peer_str,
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
                            resp_opts,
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
                            peer: &peer_str,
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
                            resp_opts,
                        )
                        .await?;
                    }
                }
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            write_json_opts(
                out,
                404,
                "Not Found",
                &json!({ "ok": false, "error": "API route not found" }),
                resp_opts,
            )
            .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }

        // Serve static Web UI bundle (dist/)
        let Some(dist_root) = &state.dist_dir else {
            let msg = b"Loors Headless API is running.\nNo frontend dist/ bundle found. Run `npm run build` or pass `--dist <path>` to enable the Web Panel.\n";
            write_response_opts(out, 200, "OK", "text/plain; charset=utf-8", msg, resp_opts)
                .await?;
            if !can_keep_alive {
                break;
            }
            continue;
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
            if !can_keep_alive {
                break;
            }
            continue;
        }
        let root = match dist_root.canonicalize() {
            Ok(p) => p,
            Err(_) => {
                write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                    .await?;
                if !can_keep_alive {
                    break;
                }
                continue;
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
            write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                .await?;
            if !can_keep_alive {
                break;
            }
            continue;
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
                write_response_opts(out, 200, "OK", mime_for_path(&target), &bytes, resp_opts)
                    .await?;
            }
            Err(_) => {
                write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                    .await?;
            }
        }
        if !can_keep_alive {
            break;
        }
    }
    Ok(())
}
