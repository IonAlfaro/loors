use super::*;

/// Base URL of the Slack Web API (overridable so tests can talk to a local stand-in).
pub(crate) fn slack_api_base() -> String {
    std::env::var("LOORS_SLACK_API_BASE")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "https://slack.com/api".to_string())
}

/// What a Socket Mode envelope asks of the workflow, when it is something we act on.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SlackMessage {
    pub(super) event_id: String,
    pub(super) channel: String,
    pub(super) user: String,
    pub(super) text: String,
    pub(super) thread_ts: Option<String>,
}

/// Removes the leading `<@BOT>` mention a user types to address the app.
pub(super) fn strip_slack_mentions(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<@") {
        out.push_str(&rest[..start]);
        match rest[start..].find('>') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = &rest[start..];
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Reads an envelope into a message when it is a mention, a direct message or a slash command.
/// Bot output, edits and every other event type are ignored.
pub(super) fn parse_slack_envelope(envelope: &Value) -> Option<SlackMessage> {
    let payload = envelope.get("payload")?;
    let get = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    match envelope.get("type").and_then(Value::as_str)? {
        "events_api" => {
            let event = payload.get("event")?;
            let kind = event.get("type").and_then(Value::as_str)?;
            let direct = kind == "message"
                && event.get("channel_type").and_then(Value::as_str) == Some("im");
            if kind != "app_mention" && !direct {
                return None;
            }
            if event.get("bot_id").is_some() || event.get("subtype").is_some() {
                return None;
            }
            let text = strip_slack_mentions(&get(event, "text"));
            let ts = get(event, "ts");
            let thread_ts = Some(get(event, "thread_ts"))
                .filter(|t| !t.is_empty())
                .or_else(|| Some(ts.clone()).filter(|t| !t.is_empty()));
            let event_id = Some(get(payload, "event_id"))
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| get(envelope, "envelope_id"));
            Some(SlackMessage {
                event_id,
                channel: get(event, "channel"),
                user: get(event, "user"),
                text,
                thread_ts,
            })
        }
        "slash_commands" => {
            let text = format!("{} {}", get(payload, "command"), get(payload, "text"))
                .trim()
                .to_string();
            Some(SlackMessage {
                event_id: get(envelope, "envelope_id"),
                channel: get(payload, "channel_id"),
                user: get(payload, "user_id"),
                text,
                thread_ts: None,
            })
        }
        _ => None,
    }
}

/// Fail-closed: whatever lists are configured must all match.
pub(super) fn slack_sender_allowed(
    msg: &SlackMessage,
    channels: &[String],
    users: &[String],
) -> bool {
    let listed =
        |list: &[String], value: &str| list.is_empty() || list.iter().any(|item| item == value);
    (!channels.is_empty() || !users.is_empty())
        && listed(channels, &msg.channel)
        && listed(users, &msg.user)
}

pub(super) fn slack_run_graph(
    graph: &WorkflowGraph,
    msg: &SlackMessage,
    bot_token: Option<&str>,
) -> WorkflowGraph {
    let mut run_graph = graph.clone();
    if let Some(trig) = run_graph
        .nodes
        .iter_mut()
        .find(|n| n.data.kind == "trigger")
    {
        let existing = trig
            .data
            .config
            .get("payloadTemplate")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        trig.data.config.insert(
            "payloadTemplate".into(),
            Value::String(merge_trigger_template(&existing, "Slack", &msg.text)),
        );
        trig.data
            .config
            .insert("lastChatId".into(), Value::String(msg.channel.clone()));
    }
    for node in run_graph
        .nodes
        .iter_mut()
        .filter(|n| n.data.kind == "notify")
    {
        let is_slack = node.data.config.get("channel").and_then(Value::as_str) == Some("slack");
        if !is_slack {
            continue;
        }
        let missing = |node: &crate::engine::types::GraphNode, key: &str| {
            node.data
                .config
                .get(key)
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
        };
        if missing(node, "chatId") {
            node.data
                .config
                .insert("chatId".into(), Value::String(msg.channel.clone()));
        }
        if let (true, Some(token)) = (missing(node, "botToken"), bot_token) {
            node.data
                .config
                .insert("botToken".into(), Value::String(token.to_string()));
        }
        if let (true, Some(ts)) = (missing(node, "threadTs"), msg.thread_ts.as_ref()) {
            node.data
                .config
                .insert("threadTs".into(), Value::String(ts.clone()));
        }
    }
    run_graph
}

/// Asks Slack for a one-use WebSocket URL.
pub(super) async fn slack_open_connection(
    client: &reqwest::Client,
    app_token: &str,
) -> Result<String, String> {
    let response: Value = client
        .post(format!("{}/apps.connections.open", slack_api_base()))
        .bearer_auth(app_token)
        .send()
        .await
        .map_err(|e| format!("Slack connection request failed: {}", request_error(e)))?
        .json()
        .await
        .map_err(|e| {
            format!(
                "Slack answered with something unexpected: {}",
                request_error(e)
            )
        })?;
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        let reason = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(format!("Slack refused the connection: {reason}"));
    }
    response
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "Slack gave no WebSocket URL".to_string())
}

/// Slack sends a ping every few seconds. After this long without a word the connection is dead,
/// even if nobody closed it: the computer slept or changed network.
#[cfg(not(test))]
pub(super) const SLACK_SILENCE: Duration = Duration::from_secs(90);
#[cfg(test)]
pub(super) const SLACK_SILENCE: Duration = Duration::from_millis(400);
/// A connection that lasted this long was a good one.
const SLACK_STEADY: Duration = Duration::from_secs(30);

pub(super) enum SlackSession {
    /// Slack asked for a new connection or the socket closed: reconnect right away.
    Reconnect,
    Stopped,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_slack_session(
    url: &str,
    bot_token: Option<&str>,
    allowed_channels: &[String],
    allowed_users: &[String],
    runtime: &Arc<ServiceRuntime>,
    graph: &WorkflowGraph,
    backend: &RuntimeBackendKind,
    engine: &EngineManager,
    emit: &TriggerEventSink,
) -> Result<SlackSession, String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let connecting = tokio_tungstenite::connect_async(url);
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(20), connecting)
        .await
        .map_err(|_| "Slack WebSocket timed out".to_string())?
        .map_err(|e| format!("Slack WebSocket failed: {e}"))?;
    runtime.note_poll(Ok(()));
    loop {
        let frame = tokio::select! {
            frame = socket.next() => frame,
            _ = tokio::time::sleep(SLACK_SILENCE) => {
                return Err("Slack stopped answering".into());
            }
            _ = runtime.stop_notify.notified() => {
                let _ = socket.close(None).await;
                return Ok(SlackSession::Stopped);
            }
        };
        let Some(frame) = frame else {
            return Ok(SlackSession::Reconnect);
        };
        let text = match frame.map_err(|e| format!("Slack WebSocket error: {e}"))? {
            Message::Text(text) => text,
            Message::Close(_) => return Ok(SlackSession::Reconnect),
            _ => continue,
        };
        let Ok(envelope) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match envelope.get("type").and_then(Value::as_str) {
            Some("disconnect") => return Ok(SlackSession::Reconnect),
            Some("hello") | None => continue,
            Some(_) => {}
        }
        let envelope_id = envelope
            .get("envelope_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut acknowledge = true;
        if let Some(msg) = parse_slack_envelope(&envelope) {
            if slack_sender_allowed(&msg, allowed_channels, allowed_users) && !msg.text.is_empty() {
                let run_graph = slack_run_graph(graph, &msg, bot_token);
                // The event id deduplicates Slack's retries of a message it thinks we missed.
                if dispatch_keyed(
                    runtime,
                    run_graph,
                    backend.clone(),
                    engine,
                    emit,
                    Some(&msg.event_id),
                )
                .is_err()
                {
                    acknowledge = false;
                }
            }
        }
        if let (true, Some(id)) = (acknowledge, envelope_id) {
            socket
                .send(Message::Text(json!({ "envelope_id": id }).to_string()))
                .await
                .map_err(|e| format!("Slack acknowledgement failed: {e}"))?;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_slack_loop(
    app_token: String,
    bot_token: Option<String>,
    allowed_channels: Vec<String>,
    allowed_users: Vec<String>,
    runtime: Arc<ServiceRuntime>,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    engine: EngineManager,
    emit: TriggerEventSink,
) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default();
    let mut delay = Duration::from_secs(1);
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let started = tokio::time::Instant::now();
        let session = async {
            let url = slack_open_connection(&client, &app_token).await?;
            run_slack_session(
                &url,
                bot_token.as_deref(),
                &allowed_channels,
                &allowed_users,
                &runtime,
                &graph,
                &backend,
                &engine,
                &emit,
            )
            .await
        };
        let outcome = tokio::select! {
            outcome = session => outcome,
            _ = runtime.stop_notify.notified() => break,
        };
        let steady = started.elapsed() >= SLACK_STEADY;
        if steady {
            delay = Duration::from_secs(1);
        }
        match outcome {
            Ok(SlackSession::Stopped) => break,
            Ok(SlackSession::Reconnect) if steady => continue,
            // Closed as soon as it opened: asking again at once would only repeat it.
            Ok(SlackSession::Reconnect) => {}
            Err(err) => {
                eprintln!(
                    "[loors-slack:{}] {err}; retrying in {}s",
                    runtime.id,
                    delay.as_secs()
                );
                runtime.note_poll(Err(err));
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = runtime.stop_notify.notified() => break,
        }
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}
