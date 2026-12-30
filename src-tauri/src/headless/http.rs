//! HTTP requests to the server: headers, origin checks, authentication and routing.

use super::audit::{append_audit_event, AuditRecord};
use super::auth::{authenticate_request, AuthenticatedClient};
use super::http_routes::{serve_approval, serve_health, serve_static, serve_webhook, ApiCall};
use super::rpc::artifact_path;
use super::HeadlessState;
use crate::gateway::{ConnInfo, ParsedRequest, Reply, ReplyBody};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::net::TcpStream;

#[derive(Clone, Copy)]
pub(super) struct ResponseOptions {
    pub(super) keep_alive: bool,
    pub(super) hsts: bool,
}

/// Fills `out` with a response carrying the security headers every answer shares.
pub(super) fn respond(
    out: &mut Reply,
    status: u16,
    content_type: &str,
    body: &[u8],
    opts: ResponseOptions,
) {
    let mut headers = vec![
        ("content-type".to_string(), content_type.to_string()),
        ("cache-control".to_string(), "no-store".to_string()),
        ("referrer-policy".to_string(), "no-referrer".to_string()),
        ("x-content-type-options".to_string(), "nosniff".to_string()),
        ("x-frame-options".to_string(), "DENY".to_string()),
        (
            "content-security-policy".to_string(),
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self' data:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'; object-src 'none'".to_string(),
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
}

pub(super) fn respond_json(out: &mut Reply, status: u16, val: &Value, opts: ResponseOptions) {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    respond(out, status, "application/json; charset=utf-8", &bytes, opts);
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
            handle_request(req, info, state, &mut out).await;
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
) {
    let local_addr = info.local;
    let peer_ip = info.peer.map(|a| a.ip());
    let peer_str = peer_ip
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());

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
    let resp_opts = ResponseOptions {
        keep_alive: info.can_keep_alive,
        hsts,
    };
    let close_opts = ResponseOptions {
        keep_alive: false,
        hsts,
    };

    if !request_origin_allowed(&req, local_addr, state.auth_enabled()) {
        respond_json(
            out,
            403,
            &json!({"ok":false,"error":"Untrusted request origin"}),
            close_opts,
        );
        return;
    }

    if req.method == "OPTIONS" {
        respond(out, 204, "text/plain", b"", resp_opts);
        return;
    }

    if req.method == "GET" && req.path == "/api/health" {
        return serve_health(out, &state, resp_opts);
    }

    // Pairing has no token yet: the one-time code is the credential.
    if req.method == "POST" && req.path == "/api/enroll" {
        let body = serde_json::from_slice::<Value>(&req.body).unwrap_or_default();
        let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
        // A client that used up its attempts is refused before its code is looked at, so
        // guessing on past the limit can never pair.
        let exhausted = peer_ip.is_some_and(|ip| {
            state
                .auth_failures
                .lock()
                .map(|mut f| f.exhausted(ip, std::time::Instant::now()))
                .unwrap_or(true)
        });
        let redeemed = if exhausted {
            Ok(None)
        } else {
            super::enroll::redeem(text("code"), text("device"))
        };
        let allowed = !exhausted
            && (!matches!(redeemed, Ok(None))
                || peer_ip.is_some_and(|ip| {
                    state
                        .auth_failures
                        .lock()
                        .map(|mut f| f.record(ip, std::time::Instant::now()))
                        .unwrap_or(false)
                }));
        let mut new_access = None;
        let (status, body) = match redeemed {
            Ok(Some(paired)) => {
                log::info!("New access: {} role {}", paired.who, paired.role);
                new_access = Some((paired.who, paired.role.clone()));
                (
                    200,
                    json!({"ok":true,"token":paired.token,"role":paired.role}),
                )
            }
            Ok(None) if allowed => (401, json!({"ok":false,"error":"Unknown or expired code"})),
            Ok(None) => (429, json!({"ok":false,"error":"Too many attempts"})),
            Err(error) => (500, json!({"ok":false,"error":error})),
        };
        append_audit_event(&AuditRecord {
            principal: new_access.as_ref().map_or("enrollment", |a| &a.0),
            role: new_access.as_ref().map_or("none", |a| &a.1),
            peer: &peer_str,
            method: &req.method,
            path: &req.path,
            cmd: Some("enroll"),
            status,
            duration_ms: started.elapsed().as_millis() as u64,
            ok: status == 200,
        });
        respond_json(out, status, &body, close_opts);
        return;
    }

    // Webhook senders (GitHub, Stripe, a CRM...) cannot carry the panel token: each service
    // checks its own bearer token or HMAC signature.
    if let Some(service_id) = req.path.strip_prefix("/webhooks/") {
        return serve_webhook(out, &peer_str, &req, &started, &state, service_id).await;
    }

    // Approval links in e-mails carry their own signed, single-use token instead of the panel token.
    if let Some(token) = req.path.strip_prefix("/approve/") {
        return serve_approval(out, &peer_str, &req, &started, &state, token).await;
    }

    // All protected endpoints share the same failed-authentication budget and audit log.
    if req.path.starts_with("/api/") || req.path == "/metrics" {
        let conn = RequestConn {
            peer_ip,
            peer_str,
            started,
            resp_opts,
            close_opts,
        };
        return serve_api(&req, &state, out, conn).await;
    }
    serve_static(out, &req, &state, resp_opts);
}

/// Who is asking and how the answer should be framed, shared by the protected endpoints.
struct RequestConn {
    peer_ip: Option<std::net::IpAddr>,
    peer_str: String,
    started: std::time::Instant,
    resp_opts: ResponseOptions,
    close_opts: ResponseOptions,
}

/// The client behind a request: a configured token, or one obtained by pairing.
pub(super) fn identify(req: &ParsedRequest, state: &HeadlessState) -> Option<AuthenticatedClient> {
    authenticate_request(req, &state.auth_tokens, state.rpc_access)
        .or_else(|| super::enroll::authenticate(req, state.rpc_access))
}

/// The protected endpoints (`/api/*` and `/metrics`): authenticate, then route.
async fn serve_api(
    req: &ParsedRequest,
    state: &Arc<HeadlessState>,
    out: &mut Reply,
    conn: RequestConn,
) {
    let RequestConn {
        peer_ip,
        peer_str,
        started,
        resp_opts,
        close_opts,
    } = conn;
    let Some(client) = identify(req, state) else {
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
            respond(out, 429, "application/json", body, close_opts);
            out.headers
                .push(("retry-after".to_string(), "60".to_string()));
            return;
        }
        respond_json(
            out,
            401,
            &json!({"ok":false,"error":"Authentication required"}),
            close_opts,
        );
        return;
    };

    let call = ApiCall {
        role: client.role.cap(state.rpc_access),
        client: &client,
        peer: &peer_str,
        req,
        started,
        state,
        opts: resp_opts,
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/metrics" | "/api/metrics") => call.metrics(out),
        ("POST", "/api/auth/verify") => call.verify_access(out),
        // Server-Sent Events: the answer stays open and takes over the connection.
        ("GET", "/api/events") => call.follow_events(out, close_opts),
        ("GET", "/api/workflows") => call.list_workflows(out),
        ("POST", "/api/runs") => call.start_run(out).await,
        ("POST", path) if path.starts_with("/api/rpc/") => {
            let cmd = path.trim_start_matches("/api/rpc/").trim();
            call.rpc(out, cmd).await
        }
        // GET /api/runs/<run id>/artifacts/<file>: a file the run kept.
        ("GET", path) if artifact_path(path).is_some() => call.download_artifact(out).await,
        _ => call.fail(out, 404, "API route not found"),
    }
}
