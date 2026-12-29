use super::*;
use crate::request_error::request_error;

const MAX_REDIRECT_HOPS: usize = 5;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// What a request needs besides its target: headers, the optional OAuth connection and the
/// network policy that every redirect hop is checked against.
struct HttpPlan {
    headers: Vec<(String, String)>,
    connection: Option<String>,
    allow_private: bool,
}

/// Status, success flag and body of a finished request, or why it failed.
pub(super) type HttpOutcome = Result<(u16, bool, String), String>;

pub(super) async fn http_request<F>(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &F,
) -> NodeStepOutcome
where
    F: Fn(u32, LogStreamKind, String),
{
    let method = config_str(node, "method", "GET").to_uppercase();
    let raw_url = config_str(node, "url", "");
    let url = render_authored(ctx, &raw_url, |_| None);
    let headers_raw = config_str(node, "headersJson", "{}");
    let body_tpl = config_str(node, "bodyTemplate", "");
    let iter = ctx.iteration;

    if url.trim().is_empty() {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "HTTP Connector has no URL configured.".to_string(),
        );
    }

    log(
        iter,
        LogStreamKind::System,
        // The setting as written, so a key in the address stays out of the log.
        format!("HTTP {method} {}", ctx.render_template(&raw_url)),
    );

    let req_method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let expanded_headers = render_authored(ctx, &headers_raw, |_| None);
    let rendered_body = if !body_tpl.trim().is_empty() && method != "GET" && method != "HEAD" {
        Some(ctx.render_template(&body_tpl))
    } else {
        None
    };
    // A connection supplies the Authorization header (OAuth token kept server-side).
    let connection = opt_config_str(node, "connection")
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty());

    let outcome = send_guarded(
        node,
        &url,
        req_method,
        &expanded_headers,
        connection,
        rendered_body,
    )
    .await;
    record_http_outcome(ctx, outcome, iter, log)
}

/// Sends a node's request under the network policy: private addresses are refused unless the
/// node or the environment allows them, on every redirect too, and the answer is capped.
pub(super) async fn send_guarded(
    node: &GraphNode,
    url: &str,
    method: reqwest::Method,
    headers_json: &str,
    connection: Option<String>,
    body: Option<String>,
) -> HttpOutcome {
    let force_block_private = std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let node_allow_private = node
        .data
        .config
        .get("allowPrivateNetwork")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let allow_private = !force_block_private && (env_http_allow_private() || node_allow_private);
    let initial_url = validate_outbound_http_url(url, allow_private)
        .await
        .map_err(|err| format!("HTTP error (blocked by the SSRF policy): {err}"))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("loors-studio/0.1")
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "Could not initialise the HTTP client.".to_string())?;
    let plan = HttpPlan {
        headers: parse_header_object(headers_json)?,
        connection,
        allow_private,
    };
    send_following_redirects(&client, &plan, initial_url, method, body).await
}

/// The headers of a JSON object. A request sent without the ones it was meant to carry could
/// reach the service with no credentials, so anything else is an error (which never quotes them).
fn parse_header_object(raw: &str) -> Result<Vec<(String, String)>, String> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let map: serde_json::Map<String, Value> = serde_json::from_str(raw)
        .map_err(|_| "The headers are not a JSON object such as {\"Name\": \"value\"}.")?;
    map.into_iter()
        .map(|(name, value)| match value {
            Value::String(text) => Ok((name, text)),
            Value::Number(_) | Value::Bool(_) => Ok((name, value.to_string())),
            _ => Err(format!("The value of the header '{name}' must be a text.")),
        })
        .collect()
}

/// Sends the request and follows redirects by hand, so each hop passes the SSRF policy and the
/// connection's token never leaves its own host. Credentials the author wrote in the headers
/// follow a redirect inside the same origin and are dropped for good once it leaves it.
async fn send_following_redirects(
    client: &reqwest::Client,
    plan: &HttpPlan,
    initial_url: reqwest::Url,
    method: reqwest::Method,
    body: Option<String>,
) -> HttpOutcome {
    let mut token_retried = false;
    let mut current_url = initial_url;
    let mut current_method = method;
    let mut current_body = body;
    let mut hops = 0usize;
    let mut left_origin = false;

    loop {
        let mut req = client.request(current_method.clone(), current_url.clone());
        for (k, v) in &plan.headers {
            let is_authorization = k.eq_ignore_ascii_case("authorization");
            let is_credential = is_authorization
                || k.eq_ignore_ascii_case("cookie")
                || k.eq_ignore_ascii_case("proxy-authorization");
            if (left_origin && is_credential) || (plan.connection.is_some() && is_authorization) {
                continue;
            }
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(id) = &plan.connection {
            match crate::connections::authorization_for(id, &current_url).await {
                Ok(Some(value)) => {
                    req = req.header("Authorization", value);
                }
                // After a redirect to another host the token stays home.
                Ok(None) if hops > 0 => {}
                Ok(None) => {
                    return Err(format!(
                        "Connection '{id}' is not allowed to send its token to {}",
                        current_url.host_str().unwrap_or("this host")
                    ));
                }
                Err(err) => return Err(err),
            }
        }
        if let Some(ref b) = current_body {
            req = req
                .header("Content-Type", "application/json")
                .body(b.clone());
        }
        let mut resp = match req.send().await {
            Ok(resp) => resp,
            Err(err) => return Err(format!("HTTP error: {}", request_error(err))),
        };
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hops >= MAX_REDIRECT_HOPS {
                return Err("Too many HTTP redirects".to_string());
            }
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Ok((status, false, String::new()));
            };
            let Ok(next_url) = current_url.join(loc) else {
                return Err("Invalid HTTP redirect target".to_string());
            };
            if let Err(err) =
                validate_outbound_http_url(next_url.as_str(), plan.allow_private).await
            {
                return Err(format!("Redirect blocked by SSRF policy: {err}"));
            }
            if status == 303
                || (matches!(status, 301 | 302) && current_method == reqwest::Method::POST)
            {
                current_method = reqwest::Method::GET;
                current_body = None;
            }
            left_origin |= next_url.origin() != current_url.origin();
            current_url = next_url;
            hops += 1;
            continue;
        }
        if status == 401 && !token_retried {
            if let Some(id) = &plan.connection {
                // The provider rejected the token: get a fresh one and try once more.
                token_retried = true;
                crate::connections::invalidate(id).await;
                continue;
            }
        }
        let ok = resp.status().is_success();
        let mut bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|err| format!("HTTP response cut short: {}", request_error(err)))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
                return Err("HTTP response exceeds 8 MiB limit".to_string());
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok((status, ok, String::from_utf8_lossy(&bytes).to_string()));
    }
}

/// Stores the response (or the failure) on the run context, logs it and picks the exit port.
fn record_http_outcome<F>(
    ctx: &mut ExecutionContext,
    outcome: HttpOutcome,
    iter: u32,
    log: &F,
) -> NodeStepOutcome
where
    F: Fn(u32, LogStreamKind, String),
{
    match outcome {
        Ok((status, ok, text)) => {
            ctx.last_http_status = Some(status);
            ctx.last_http_response = text.clone();
            if ok && ctx.current_prompt.trim().is_empty() {
                ctx.current_prompt = text.clone();
            }
            log(
                iter,
                LogStreamKind::Stdout,
                format!(
                    "HTTP {status} ({} bytes): {}",
                    text.len(),
                    truncate(&text, 220)
                ),
            );
            NodeStepOutcome::Continue(if ok { "ok" } else { "error" }.to_string())
        }
        Err(msg) => {
            ctx.last_http_status = None;
            ctx.last_http_response = msg.clone();
            log(iter, LogStreamKind::Stderr, msg);
            NodeStepOutcome::Continue("error".to_string())
        }
    }
}
