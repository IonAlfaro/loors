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
        match serve_health(&can_keep_alive, &mut *out, &req, &resp_opts, &state).await? {
            StepFlow::Next(()) => {}
            StepFlow::Break => break,
            StepFlow::Continue => continue,
            StepFlow::Return => return Ok(()),
        }

        // Webhook senders (GitHub, Stripe, a CRM...) cannot carry the panel token: each service
        // checks its own bearer token or HMAC signature.
        match serve_webhook(&mut *out, &peer_str, &req, &started, &state).await? {
            StepFlow::Next(()) => {}
            StepFlow::Break => break,
            StepFlow::Continue => continue,
            StepFlow::Return => return Ok(()),
        }

        // Approval links in e-mails carry their own signed, single-use token instead of the panel token.
        match serve_approval(&mut *out, &peer_str, &req, &started, &state).await? {
            StepFlow::Next(()) => {}
            StepFlow::Break => break,
            StepFlow::Continue => continue,
            StepFlow::Return => return Ok(()),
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

            match serve_metrics(
                &can_keep_alive,
                &client,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &resp_opts,
                &started,
                &state,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
            }

            match serve_auth_verify(
                &can_keep_alive,
                &client,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &resp_opts,
                &started,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
            }

            // Server-Sent Events stream (takes over the TCP connection)
            match serve_events(
                &client,
                &close_opts,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &started,
                &state,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
            }

            // Unified RPC endpoint: POST /api/rpc/<cmd>
            match serve_rpc(
                &can_keep_alive,
                &client,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &resp_opts,
                &started,
                &state,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
            }

            // Clean REST endpoints for external automation / curl
            match serve_workflows(
                &can_keep_alive,
                &client,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &resp_opts,
                &started,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
            }

            // GET /api/runs/<run id>/artifacts/<file>: a file the run kept.
            match serve_artifact(
                &can_keep_alive,
                &client,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &started,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
            }

            match serve_runs(
                &can_keep_alive,
                &client,
                &effective_role,
                &mut *out,
                &peer_str,
                &req,
                &resp_opts,
                &started,
                &state,
            )
            .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
                StepFlow::Return => return Ok(()),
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
