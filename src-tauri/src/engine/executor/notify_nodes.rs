//! The `notify` node: a message to the desktop, Telegram, Slack and other channels.

use super::helpers::email_port;
use super::parsing::parse_email_list;
use super::NodeStepOutcome;
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, WorkflowGraph};
use crate::outbound::{private_network_allowed, Outbound};
use crate::request_error::request_error;
use crate::secrets::expand_env_vars;
use crate::text::truncate;
use std::time::Duration;

/// Base URL of the Slack Web API (overridable so tests can talk to a local stand-in).
pub(crate) fn slack_api_base() -> String {
    std::env::var("LOORS_SLACK_API_BASE")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "https://slack.com/api".to_string())
}

pub(super) async fn run_notify_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let msg_tpl = node.text("messageTemplate", "{{agent_output}}");
    let rendered_msg = ctx.render_template(&msg_tpl);
    let message = if rendered_msg.trim().is_empty() {
        "Loors workflow run finished.".to_string()
    } else {
        rendered_msg
    };
    deliver(node, graph, message, ctx.iteration, log).await;
    NodeStepOutcome::Continue("exec".to_string())
}

/// Sends `message` on the node's channel. A delivery problem is logged, never fatal.
pub(super) async fn deliver(
    node: &GraphNode,
    graph: &WorkflowGraph,
    message: String,
    iter: u32,
    log: &impl Fn(u32, LogStreamKind, String),
) {
    let channel = node.text("channel", "telegram");
    let outbound = Outbound::new(private_network_allowed(false));
    let client = match outbound.client(
        reqwest::Client::builder()
            .user_agent("loors-studio/0.1")
            .timeout(Duration::from_secs(20)),
    ) {
        Ok(c) => c,
        Err(e) => {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("HTTP client error: {e}"),
            );
            return;
        }
    };
    let job = NotifyJob {
        node,
        graph,
        outbound,
        client,
        message,
        iter,
        bot_token: expand_env_vars(&node.text("botToken", "")),
        chat_id: expand_env_vars(&node.text("chatId", "")),
        webhook_url: expand_env_vars(&node.text("webhookUrl", "")),
        log,
    };
    match channel.as_str() {
        "telegram" => job.telegram().await,
        "slack" => job.slack().await,
        "discord" => job.discord().await,
        "teams" => job.teams().await,
        "email" => job.email().await,
        _ => job.generic_webhook().await,
    }
}

/// One notification to deliver, with the credentials of its channel already resolved.
struct NotifyJob<'a, L: Fn(u32, LogStreamKind, String)> {
    node: &'a GraphNode,
    graph: &'a WorkflowGraph,
    outbound: Outbound,
    client: reqwest::Client,
    message: String,
    iter: u32,
    bot_token: String,
    chat_id: String,
    webhook_url: String,
    log: &'a L,
}

impl<L: Fn(u32, LogStreamKind, String)> NotifyJob<'_, L> {
    fn say(&self, stream: LogStreamKind, text: impl Into<String>) {
        (self.log)(self.iter, stream, text.into());
    }

    /// Checks a webhook address before anything is sent; logs and returns `false` when the
    /// channel is not configured or the address is refused by the SSRF policy.
    async fn webhook_allowed(&self, skipped: &str, blocked: &str) -> bool {
        if self.webhook_url.trim().is_empty() {
            self.say(LogStreamKind::Stderr, skipped);
            return false;
        }
        if let Err(err) = self.outbound.check(&self.webhook_url).await {
            self.say(LogStreamKind::Stderr, format!("{blocked}: {err}"));
            return false;
        }
        true
    }

    /// Posts a JSON body to the webhook and logs how it went.
    async fn post_webhook(
        &self,
        body: serde_json::Value,
        sent: &str,
        rejected: &str,
        failed: &str,
    ) {
        match self
            .client
            .post(self.webhook_url.trim())
            .json(&body)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => self.say(LogStreamKind::System, sent),
            Ok(r) => self.say(LogStreamKind::Stderr, format!("{rejected} {}.", r.status())),
            Err(e) => self.say(
                LogStreamKind::Stderr,
                format!("{failed}: {}", request_error(e)),
            ),
        }
    }

    async fn telegram(&self) {
        if self.bot_token.trim().is_empty() || self.chat_id.trim().is_empty() {
            self.say(
                LogStreamKind::Stderr,
                "Notify Telegram skipped: botToken or chatId is missing.",
            );
            return;
        }
        let url = format!(
            "https://api.telegram.org/bot{}/sendMessage",
            self.bot_token.trim()
        );
        // Split into <= 3900 char chunks to respect Telegram's 4096 char limit
        let chars: Vec<char> = self.message.chars().collect();
        let mut sent_ok = true;
        for chunk in chars.chunks(3900) {
            let part: String = chunk.iter().collect();
            let res = self
                .client
                .post(&url)
                .json(&serde_json::json!({
                    "chat_id": self.chat_id.trim(),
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
                    self.say(
                        LogStreamKind::Stderr,
                        format!("Telegram returned HTTP {status}: {}", truncate(&body, 220)),
                    );
                    sent_ok = false;
                }
                Err(e) => {
                    self.say(
                        LogStreamKind::Stderr,
                        format!("Could not send to Telegram: {}", request_error(e)),
                    );
                    sent_ok = false;
                }
            }
        }
        if sent_ok {
            self.say(
                LogStreamKind::System,
                format!(
                    "Message sent to Telegram (chat_id={}).",
                    self.chat_id.trim()
                ),
            );
        }
    }

    async fn slack(&self) {
        // Bot token + channel posts into a channel or thread; a webhook URL is the simple fallback.
        if !self.bot_token.trim().is_empty() && !self.chat_id.trim().is_empty() {
            self.slack_bot_message().await;
        } else if self
            .webhook_allowed(
                "Notify Slack skipped: botToken + chatId or webhookUrl is missing.",
                "Notify Slack blocked by the SSRF policy",
            )
            .await
        {
            self.post_webhook(
                serde_json::json!({ "text": truncate(&self.message, 39_000) }),
                "Notification sent to the Slack Webhook.",
                "Slack Webhook returned HTTP",
                "Could not send to Slack",
            )
            .await;
        }
    }

    async fn slack_bot_message(&self) {
        let thread_ts = self.node.text("threadTs", "");
        let mut body = serde_json::json!({
            "channel": self.chat_id.trim(),
            "text": truncate(&self.message, 39_000)
        });
        if !thread_ts.trim().is_empty() {
            body["thread_ts"] = serde_json::json!(thread_ts.trim());
        }
        let url = format!("{}/chat.postMessage", slack_api_base());
        match self
            .client
            .post(&url)
            .bearer_auth(self.bot_token.trim())
            .json(&body)
            .send()
            .await
        {
            Ok(r) => match r.json::<serde_json::Value>().await {
                Ok(v) if v.get("ok").and_then(|o| o.as_bool()) == Some(true) => self.say(
                    LogStreamKind::System,
                    format!("Message sent to Slack ({}).", self.chat_id.trim()),
                ),
                Ok(v) => {
                    let reason = v
                        .get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("unknown error");
                    self.say(
                        LogStreamKind::Stderr,
                        format!("Slack rejected the message: {reason}"),
                    );
                }
                Err(e) => self.say(
                    LogStreamKind::Stderr,
                    format!("Invalid Slack response: {}", request_error(e)),
                ),
            },
            Err(e) => self.say(
                LogStreamKind::Stderr,
                format!("Could not send to Slack: {}", request_error(e)),
            ),
        }
    }

    async fn discord(&self) {
        if self
            .webhook_allowed(
                "Notify Discord skipped: webhookUrl is missing.",
                "Notify Discord blocked by SSRF policy",
            )
            .await
        {
            self.post_webhook(
                serde_json::json!({ "content": truncate(&self.message, 1950) }),
                "Notification sent to Discord Webhook.",
                "Discord Webhook returned HTTP",
                "Could not send to Discord",
            )
            .await;
        }
    }

    /// The "Workflows" webhook of a Teams channel or chat, which takes an Adaptive Card.
    async fn teams(&self) {
        if self
            .webhook_allowed(
                "Notify Teams skipped: webhookUrl is missing.",
                "Notify Teams blocked by SSRF policy",
            )
            .await
        {
            self.post_webhook(
                teams_card(&self.graph.name, &self.message),
                "Notification sent to Teams.",
                "Teams Webhook returned HTTP",
                "Could not send to Teams",
            )
            .await;
        }
    }

    /// Sent over SMTP with the same settings as the `email` node.
    async fn email(&self) {
        match self.send_email().await {
            Ok(to) => self.say(LogStreamKind::System, format!("Notification sent to {to}.")),
            Err(err) => self.say(LogStreamKind::Stderr, format!("Notify Email: {err}")),
        }
    }

    async fn send_email(&self) -> Result<String, String> {
        let setting = |key: &str| expand_env_vars(&self.node.text(key, "")).trim().to_string();
        let to = parse_email_list(&setting("to"));
        let host = setting("smtpHost");
        if host.is_empty() || to.is_empty() {
            return Err("skipped: smtpHost or the recipient is missing.".into());
        }
        let username = setting("smtpUser");
        let from = [setting("from"), username.clone()]
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or_else(|| "loors@localhost".into());
        let subject = Some(setting("subject"))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| format!("Loors: {}", self.graph.name));
        let outbound = crate::email::OutboundEmail {
            from,
            to: to.clone(),
            cc: Vec::new(),
            subject,
            body: self.message.clone(),
            html: false,
            in_reply_to: None,
            attachment_paths: Vec::new(),
        };
        let raw = crate::email::build_rfc5322_email(&outbound)?;
        let smtp = crate::email::SmtpConfig {
            host,
            port: email_port(self.node, "smtpPort", 587)?,
            tls_mode: self.node.text("smtpTlsMode", "starttls"),
            username,
            password: expand_env_vars(&self.node.text("smtpPassword", "")),
            connection: self.node.text("connection", "").trim().to_string(),
        };
        crate::email::send_smtp_email(&smtp, &outbound, &raw).await?;
        Ok(to.join(", "))
    }

    async fn generic_webhook(&self) {
        if self
            .webhook_allowed(
                "Notify Webhook skipped: webhookUrl is missing.",
                "Notify Webhook blocked by SSRF policy",
            )
            .await
        {
            self.post_webhook(
                serde_json::json!({
                    "workflow": self.graph.name,
                    "iteration": self.iter,
                    "message": self.message
                }),
                "Notification sent to Webhook.",
                "Webhook returned HTTP",
                "Could not send to the webhook",
            )
            .await;
        }
    }
}

/// One text block per line: Teams does not keep single line breaks inside one. The message is
/// cut to stay under the 28 KB a Teams message may have.
fn teams_card(title: &str, message: &str) -> serde_json::Value {
    let mut body = vec![serde_json::json!(
        {"type": "TextBlock", "text": title, "weight": "Bolder", "wrap": true}
    )];
    let mut spaced = false;
    for line in truncate(message, 8_000).lines().take(200) {
        if line.trim().is_empty() {
            spaced = true;
            continue;
        }
        body.push(serde_json::json!({
            "type": "TextBlock",
            "text": line,
            "wrap": true,
            "spacing": if spaced { "Medium" } else { "None" }
        }));
        spaced = false;
    }
    serde_json::json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "content": {
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": body
            }
        }]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    #[test]
    fn a_teams_card_keeps_the_lines_of_the_message() {
        let card = teams_card("Daily", "first\nsecond\n\nthird");
        let body = card["attachments"][0]["content"]["body"]
            .as_array()
            .unwrap();
        let texts: Vec<&str> = body.iter().filter_map(|b| b["text"].as_str()).collect();
        assert_eq!(texts, ["Daily", "first", "second", "third"]);
        assert_eq!(body[3]["spacing"], "Medium");
        let long = teams_card("t", &"x\n".repeat(50_000));
        assert!(long.to_string().len() < 28_000);
    }

    #[tokio::test]
    async fn a_failed_delivery_never_writes_the_token_down() {
        let node: GraphNode = serde_json::from_value(json!({
            "id": "notify", "data": {"kind": "notify", "title": "Notify", "config": {}}
        }))
        .unwrap();
        let graph = WorkflowGraph {
            name: "t".into(),
            nodes: vec![],
            edges: vec![],
        };
        let lines = RefCell::new(Vec::new());
        let log = |_: u32, _: LogStreamKind, text: String| lines.borrow_mut().push(text);
        let job = NotifyJob {
            node: &node,
            graph: &graph,
            outbound: Outbound::new(false),
            // Nothing listens there, so every delivery fails without leaving this computer.
            client: reqwest::Client::builder()
                .proxy(reqwest::Proxy::all("http://127.0.0.1:1").unwrap())
                .build()
                .unwrap(),
            message: "hi".into(),
            iter: 1,
            bot_token: "123:secret".into(),
            chat_id: "1".into(),
            webhook_url: "https://hooks.example.com/services/secret".into(),
            log: &log,
        };
        job.telegram().await;
        job.post_webhook(json!({}), "sent", "rejected", "Could not send")
            .await;
        let lines = lines.borrow();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|line| line.starts_with("Could not send")));
        assert!(
            !lines.iter().any(|line| line.contains("secret")),
            "{lines:?}"
        );
    }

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
