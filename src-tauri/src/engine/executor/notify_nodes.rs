use super::*;

pub(super) async fn run_notify_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    match node.data.kind.as_str() {
        "notify" => {
            let channel = config_str(node, "channel", "telegram");
            let bot_token = expand_env_vars(&config_str(node, "botToken", ""));
            let chat_id = expand_env_vars(&config_str(node, "chatId", ""));
            let webhook_url = expand_env_vars(&config_str(node, "webhookUrl", ""));
            let msg_tpl = config_str(node, "messageTemplate", "{{agent_output}}");
            let rendered_msg = ctx.render_template(&msg_tpl);
            let message = if rendered_msg.trim().is_empty() {
                "Loors harness run finished.".to_string()
            } else {
                rendered_msg
            };
            let iter = ctx.iteration;

            let client = match reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("loors-studio/0.1")
                .timeout(Duration::from_secs(20))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Error cliente HTTP: {e}"),
                    );
                    return NodeStepOutcome::Continue("exec".to_string());
                }
            };

            match channel.as_str() {
                "telegram" => {
                    if bot_token.trim().is_empty() || chat_id.trim().is_empty() {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            "Notify Telegram skipped: botToken or chatId is missing.".to_string(),
                        );
                        return NodeStepOutcome::Continue("exec".to_string());
                    }
                    let url = format!(
                        "https://api.telegram.org/bot{}/sendMessage",
                        bot_token.trim()
                    );
                    // Split into <= 3900 char chunks to respect Telegram's 4096 char limit
                    let chars: Vec<char> = message.chars().collect();
                    let mut sent_ok = true;
                    for chunk in chars.chunks(3900) {
                        let part: String = chunk.iter().collect();
                        let res = client
                            .post(&url)
                            .json(&serde_json::json!({
                                "chat_id": chat_id.trim(),
                                "text": part,
                                "disable_web_page_preview": false
                            }))
                            .send()
                            .await;
                        match res {
                            Ok(r) if r.status().is_success() => {}
                            Ok(r) => {
                                let status = r.status();
                                let body = r.text().await.unwrap_or_default();
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!(
                                        "Telegram returned HTTP {status}: {}",
                                        truncate(&body, 220)
                                    ),
                                );
                                sent_ok = false;
                            }
                            Err(e) => {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Could not send to Telegram: {e}"),
                                );
                                sent_ok = false;
                            }
                        }
                    }
                    if sent_ok {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Mensaje enviado a Telegram (chat_id={}).", chat_id.trim()),
                        );
                    }
                }
                "slack" => {
                    // Bot token + channel posts into a channel or thread; a webhook URL is the simple fallback.
                    let thread_ts = config_str(node, "threadTs", "");
                    if !bot_token.trim().is_empty() && !chat_id.trim().is_empty() {
                        let mut body = serde_json::json!({ "channel": chat_id.trim(), "text": truncate(&message, 39_000) });
                        if !thread_ts.trim().is_empty() {
                            body["thread_ts"] = serde_json::json!(thread_ts.trim());
                        }
                        let url = format!("{}/chat.postMessage", crate::triggers::slack_api_base());
                        match client
                            .post(&url)
                            .bearer_auth(bot_token.trim())
                            .json(&body)
                            .send()
                            .await
                        {
                            Ok(r) => match r.json::<serde_json::Value>().await {
                                Ok(v) if v.get("ok").and_then(|o| o.as_bool()) == Some(true) => {
                                    log(
                                        iter,
                                        LogStreamKind::System,
                                        format!("Mensaje enviado a Slack ({}).", chat_id.trim()),
                                    );
                                }
                                Ok(v) => {
                                    let reason = v
                                        .get("error")
                                        .and_then(|e| e.as_str())
                                        .unwrap_or("error desconocido");
                                    log(
                                        iter,
                                        LogStreamKind::Stderr,
                                        format!("Slack rejected the message: {reason}"),
                                    );
                                }
                                Err(e) => log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Invalid Slack response: {e}"),
                                ),
                            },
                            Err(e) => log(
                                iter,
                                LogStreamKind::Stderr,
                                format!("Could not send to Slack: {e}"),
                            ),
                        }
                    } else if webhook_url.trim().is_empty() {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            "Notify Slack skipped: botToken + chatId or webhookUrl is missing."
                                .to_string(),
                        );
                    } else if let Err(err) =
                        validate_outbound_http_url(webhook_url.trim(), env_http_allow_private())
                            .await
                    {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            format!("Notify Slack blocked by the SSRF policy: {err}"),
                        );
                    } else {
                        match client
                            .post(webhook_url.trim())
                            .json(&serde_json::json!({ "text": truncate(&message, 39_000) }))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    "Notification sent to the Slack Webhook.".to_string(),
                                );
                            }
                            Ok(r) => log(
                                iter,
                                LogStreamKind::Stderr,
                                format!("Slack Webhook returned HTTP {}.", r.status()),
                            ),
                            Err(e) => log(
                                iter,
                                LogStreamKind::Stderr,
                                format!("Could not send to Slack: {e}"),
                            ),
                        }
                    }
                }
                "discord" => {
                    if webhook_url.trim().is_empty() {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            "Notify Discord skipped: webhookUrl is missing.".to_string(),
                        );
                    } else if let Err(err) =
                        validate_outbound_http_url(webhook_url.trim(), env_http_allow_private())
                            .await
                    {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            format!("Notify Discord blocked by SSRF policy: {err}"),
                        );
                    } else {
                        let content = truncate(&message, 1950);
                        match client
                            .post(webhook_url.trim())
                            .json(&serde_json::json!({ "content": content }))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    "Notification sent to Discord Webhook.".to_string(),
                                );
                            }
                            Ok(r) => {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Discord Webhook returned HTTP {}.", r.status()),
                                );
                            }
                            Err(e) => {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Could not send to Discord: {e}"),
                                );
                            }
                        }
                    }
                }
                _ => {
                    if webhook_url.trim().is_empty() {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            "Notify Webhook skipped: webhookUrl is missing.".to_string(),
                        );
                    } else if let Err(err) =
                        validate_outbound_http_url(webhook_url.trim(), env_http_allow_private())
                            .await
                    {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            format!("Notify Webhook blocked by SSRF policy: {err}"),
                        );
                    } else {
                        match client
                            .post(webhook_url.trim())
                            .json(&serde_json::json!({
                                "workflow": graph.name,
                                "iteration": iter,
                                "message": message
                            }))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    "Notification sent to Webhook.".to_string(),
                                );
                            }
                            Ok(r) => {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Webhook returned HTTP {}.", r.status()),
                                );
                            }
                            Err(e) => {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Could not send to the webhook: {e}"),
                                );
                            }
                        }
                    }
                }
            }
            NodeStepOutcome::Continue("exec".to_string())
        }
        _ => NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Invalid notify node dispatch".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    #[tokio::test]
    async fn notify_without_credentials_skips_external_io_and_continues() {
        let node: GraphNode = serde_json::from_value(json!({
            "id": "notify",
            "data": {"kind": "notify", "title": "Notify", "config": {"channel": "telegram"}}
        }))
        .unwrap();
        let mut ctx = ExecutionContext::default();
        let logs = RefCell::new(Vec::new());
        let log = |iteration, stream, message| logs.borrow_mut().push((iteration, stream, message));
        let graph: WorkflowGraph =
            serde_json::from_value(json!({"name":"test","nodes":[],"edges":[]})).unwrap();
        let result = run_notify_node(&node, &graph, &mut ctx, &log).await;
        assert!(matches!(result, NodeStepOutcome::Continue(port) if port == "exec"));
        assert!(logs
            .borrow()
            .iter()
            .any(|(_, _, message)| message.contains("botToken or chatId is missing")));
    }
}
