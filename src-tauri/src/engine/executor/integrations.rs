use super::*;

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
    let url = expand_env_vars(&ctx.render_template(&raw_url));
    let headers_raw = config_str(node, "headersJson", "{}");
    let body_tpl = config_str(node, "bodyTemplate", "");
    let iter = ctx.iteration;

    if url.trim().is_empty() {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "HTTP Connector has no URL configured.".to_string(),
        );
    }

    let force_block_private = std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let node_allow_private = node
        .data
        .config
        .get("allowPrivateNetwork")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let allow_private = !force_block_private && (env_http_allow_private() || node_allow_private);

    let initial_url = match validate_outbound_http_url(&url, allow_private).await {
        Ok(u) => u,
        Err(err) => {
            let msg = format!("Error HTTP (SSRF bloqueado): {err}");
            ctx.last_http_status = None;
            ctx.last_http_response = msg.clone();
            log(iter, LogStreamKind::Stderr, msg);
            return NodeStepOutcome::Continue("error".to_string());
        }
    };

    log(
        iter,
        LogStreamKind::System,
        format!("HTTP {method} {initial_url}"),
    );

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("loors-studio/0.1")
        .timeout(Duration::from_secs(30))
        .build();

    let Ok(client) = client else {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Could not initialise the HTTP client.".to_string(),
        );
    };

    let req_method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let expanded_headers = expand_env_vars(&ctx.render_template(&headers_raw));
    let parsed_headers: Vec<(String, String)> = if let Ok(serde_json::Value::Object(map)) =
        serde_json::from_str::<serde_json::Value>(&expanded_headers)
    {
        map.into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
            .collect()
    } else {
        Vec::new()
    };
    let rendered_body = if !body_tpl.trim().is_empty() && method != "GET" && method != "HEAD" {
        Some(ctx.render_template(&body_tpl))
    } else {
        None
    };

    // A connection supplies the Authorization header (OAuth token kept server-side).
    let connection = opt_config_str(node, "connection")
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty());
    let mut token_retried = false;
    let mut current_url = initial_url;
    let mut current_method = req_method;
    let mut current_body = rendered_body;
    let mut hops = 0usize;
    const MAX_REDIRECT_HOPS: usize = 5;
    const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

    let outcome = loop {
        let mut req = client.request(current_method.clone(), current_url.clone());
        for (k, v) in &parsed_headers {
            if (hops > 0 || connection.is_some()) && k.eq_ignore_ascii_case("authorization") {
                continue;
            }
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(id) = &connection {
            match crate::connections::authorization_for(id, &current_url).await {
                Ok(Some(value)) => {
                    req = req.header("Authorization", value);
                }
                // After a redirect to another host the token stays home.
                Ok(None) if hops > 0 => {}
                Ok(None) => {
                    break Err(format!(
                        "Connection '{id}' is not allowed to send its token to {}",
                        current_url.host_str().unwrap_or("this host")
                    ));
                }
                Err(err) => break Err(err),
            }
        }
        if let Some(ref b) = current_body {
            req = req
                .header("Content-Type", "application/json")
                .body(b.clone());
        }
        match req.send().await {
            Ok(mut resp) => {
                let status = resp.status().as_u16();
                if matches!(status, 301 | 302 | 303 | 307 | 308) {
                    if hops >= MAX_REDIRECT_HOPS {
                        break Err("Too many HTTP redirects".to_string());
                    }
                    let Some(loc) = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                    else {
                        break Ok((status, false, String::new()));
                    };
                    let next_url = match current_url.join(loc) {
                        Ok(u) => u,
                        Err(_) => break Err("Invalid HTTP redirect target".to_string()),
                    };
                    if let Err(err) =
                        validate_outbound_http_url(next_url.as_str(), allow_private).await
                    {
                        break Err(format!("Redirect blocked by SSRF policy: {err}"));
                    }
                    if status == 303
                        || (matches!(status, 301 | 302) && current_method == reqwest::Method::POST)
                    {
                        current_method = reqwest::Method::GET;
                        current_body = None;
                    }
                    current_url = next_url;
                    hops += 1;
                    continue;
                }
                if status == 401 && !token_retried {
                    if let Some(id) = &connection {
                        // The provider rejected the token: get a fresh one and try once more.
                        token_retried = true;
                        crate::connections::invalidate(id).await;
                        continue;
                    }
                }
                let ok = resp.status().is_success();
                let mut bytes = Vec::new();
                let mut overflow = false;
                while let Ok(Some(chunk)) = resp.chunk().await {
                    if bytes.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
                        overflow = true;
                        break;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                if overflow {
                    break Err("HTTP response exceeds 8 MiB limit".to_string());
                }
                let text = String::from_utf8_lossy(&bytes).to_string();
                break Ok((status, ok, text));
            }
            Err(err) => break Err(format!("Error HTTP: {err}")),
        }
    };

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
