//! The Telegram trigger.

use super::manager::{dispatch_keyed, Service};
use super::types::{load_checkpoint, save_checkpoint};
use crate::engine::types::NodeKind;
use crate::request_error::request_error;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(super) struct TelegramFailure {
    pub(super) reason: String,
    /// How long Telegram asked to wait.
    pub(super) retry_after: Option<Duration>,
}

pub(super) async fn telegram_updates(
    client: &reqwest::Client,
    url: &str,
    offset: i64,
    wait_secs: u64,
) -> Result<Vec<Value>, TelegramFailure> {
    let failed = |reason| TelegramFailure {
        reason: format!("Telegram: {reason}"),
        retry_after: None,
    };
    let answer: Value = client
        .get(url)
        .query(&[
            ("timeout", wait_secs.to_string()),
            ("offset", offset.to_string()),
        ])
        .send()
        .await
        .map_err(|e| failed(request_error(e)))?
        .json()
        .await
        .map_err(|e| failed(request_error(e)))?;
    if let Some(updates) = answer.get("result").and_then(Value::as_array) {
        return Ok(updates.clone());
    }
    let reason = answer
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("unexpected answer");
    Err(TelegramFailure {
        retry_after: answer
            .pointer("/parameters/retry_after")
            .and_then(Value::as_u64)
            .map(Duration::from_secs),
        ..failed(reason.to_string())
    })
}

/// Asks Telegram for new messages and runs the workflow for each one from an allowed chat.
pub(super) async fn run_telegram_loop(
    base_url: String,
    bot_token: String,
    allowed_chat_ids: Vec<String>,
    service: Service,
) {
    let runtime = &service.runtime;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(35))
        .build()
        .unwrap_or_default();
    let mut cp = load_checkpoint(&runtime.id);
    let mut offset = cp.telegram_offset;

    // Without a checkpoint this bot has never been read: what was sent before now is not run.
    let mut skip_old = offset == 0;

    const FIRST_WAIT: Duration = Duration::from_secs(3);
    let mut wait = FIRST_WAIT;
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        // -1 answers with the last message only, and Telegram forgets the earlier ones.
        let (from, wait_secs) = if skip_old { (-1, 0) } else { (offset, 20) };
        let answer = tokio::select! {
            answer = telegram_updates(&client, &base_url, from, wait_secs) => answer,
            _ = runtime.stop_notify.notified() => break,
        };
        let updates = match answer {
            Ok(updates) => updates,
            Err(failure) => {
                runtime.note_poll(Err(failure.reason));
                let pause = failure.retry_after.unwrap_or(wait).max(FIRST_WAIT);
                wait = (wait * 2).min(Duration::from_secs(60));
                tokio::select! {
                    _ = tokio::time::sleep(pause) => continue,
                    _ = runtime.stop_notify.notified() => break,
                }
            }
        };
        runtime.note_poll(Ok(()));
        wait = FIRST_WAIT;
        if skip_old {
            skip_old = false;
            if let Some(last) = updates
                .iter()
                .filter_map(|u| u.get("update_id").and_then(Value::as_i64))
                .max()
            {
                offset = last + 1;
                cp.telegram_offset = offset;
                save_checkpoint(&runtime.id, &cp);
            }
            continue;
        }

        let mut offset_changed = false;
        let mut held_back = false;
        for u in &updates {
            let before = offset;
            if let Some(uid) = u.get("update_id").and_then(Value::as_i64) {
                if uid + 1 > offset {
                    offset = uid + 1;
                    offset_changed = true;
                }
            }
            let Some(msg) = u.get("message") else {
                continue;
            };
            let chat_id = msg
                .pointer("/chat/id")
                .and_then(Value::as_i64)
                .map(|i| i.to_string())
                .unwrap_or_default();
            // A photo, a video or a file carries its text as a caption.
            let text = msg
                .get("text")
                .or_else(|| msg.get("caption"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            if text.is_empty() || chat_id.is_empty() {
                continue;
            }
            if !allowed_chat_ids.iter().any(|allowed| allowed == &chat_id) {
                continue;
            }

            let mut run_graph = service.target.graph.clone();
            if let Some(trig) = run_graph
                .nodes
                .iter_mut()
                .find(|n| n.data.kind == NodeKind::Trigger)
            {
                let existing = trig
                    .data
                    .config
                    .get("payloadTemplate")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let merged =
                    if existing.trim().is_empty() || existing.trim() == "Automatic run on event" {
                        text.clone()
                    } else if existing.contains("{{payload}}") {
                        existing.replace("{{payload}}", &text)
                    } else {
                        format!("{}\n\n[Telegram]:\n{text}", existing.trim())
                    };
                trig.data
                    .config
                    .insert("payloadTemplate".to_string(), Value::String(merged));
                trig.data
                    .config
                    .insert("lastChatId".to_string(), Value::String(chat_id.clone()));
            }
            for n in run_graph.nodes.iter_mut() {
                if n.data.kind == NodeKind::Notify {
                    let has_chat = n
                        .data
                        .config
                        .get("chatId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_chat {
                        n.data
                            .config
                            .insert("chatId".to_string(), Value::String(chat_id.clone()));
                    }
                    let has_tok = n
                        .data
                        .config
                        .get("botToken")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_tok {
                        n.data
                            .config
                            .insert("botToken".to_string(), Value::String(bot_token.clone()));
                    }
                }
            }

            if let Err(err) = dispatch_keyed(&service, run_graph, None) {
                // Telegram forgets what is behind the offset: this message is asked for again.
                log::warn!(
                    "trigger {}: message left for the next poll: {err}",
                    runtime.id
                );
                offset = before;
                held_back = true;
                break;
            }
        }

        if offset_changed {
            cp.telegram_offset = offset;
            save_checkpoint(&runtime.id, &cp);
        }
        if held_back {
            tokio::select! {
                _ = tokio::time::sleep(FIRST_WAIT) => {}
                _ = runtime.stop_notify.notified() => break,
            }
        }
    }
}
