#![allow(unused_imports)]

use super::*;
use crate::engine::executor::GateSlot;
use crate::engine::types::HumanDecision;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub(super) const TELEGRAM_MAX_CHARS: usize = 3900;
pub(super) const DIFF_PREVIEW_CHARS: usize = 2500;

/// Short code that ties a reply to one specific gate request.
pub fn short_code(request_id: &str) -> String {
    request_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect::<String>()
        .to_ascii_uppercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReply {
    pub code: String,
    pub approved: bool,
    pub feedback: Option<String>,
}

pub(super) fn clean_token(raw: &str) -> String {
    raw.trim_matches(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '.' | ';' | '!' | '¡'))
        .to_string()
}

/// Parses `approve ABC123`, `/reject abc123: the empty case is missing`, `yes ABC123`, ...
/// The code is mandatory; text without a code never decides a gate.
pub fn parse_reply(text: &str) -> Option<GateReply> {
    let trimmed = text.trim().trim_start_matches('/');
    let (verb_raw, after_verb) = trimmed.split_once(char::is_whitespace)?;
    let (code_raw, rest) = after_verb
        .trim_start()
        .split_once(char::is_whitespace)
        .unwrap_or((after_verb.trim_start(), ""));
    // Telegram appends the bot name to commands: `/approve@my_bot`.
    let verb = clean_token(verb_raw.split('@').next().unwrap_or(verb_raw)).to_lowercase();
    let code = clean_token(code_raw).to_ascii_uppercase();
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let approved = match verb.as_str() {
        "aprobar" | "approve" | "yes" | "si" | "sí" => true,
        "rechazar" | "reject" | "no" | "denegar" | "deny" => false,
        _ => return None,
    };
    let feedback = Some(
        rest.trim()
            .trim_start_matches([':', '-', '—'])
            .trim()
            .to_string(),
    )
    .filter(|s| !s.is_empty());
    Some(GateReply {
        code,
        approved,
        feedback,
    })
}

pub(super) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// The instructions always come before the optional diff so truncation never cuts them off.
pub fn build_message(
    title: &str,
    iteration: u32,
    message: &str,
    code: &str,
    diff: Option<&str>,
) -> String {
    let mut out = format!(
        "🛑 Human Gate: {title} (iteration {iteration})\n\n{}\n\nTo decide, reply:\n  approve {code}\n  reject {code}: reason",
        message.trim()
    );
    if let Some(d) = diff.map(str::trim).filter(|d| !d.is_empty()) {
        out.push_str("\n\n--- Vista previa ---\n");
        out.push_str(&truncate_chars(d, DIFF_PREVIEW_CHARS));
    }
    truncate_chars(&out, TELEGRAM_MAX_CHARS)
}

#[derive(Debug, Clone)]
pub struct TelegramGateConfig {
    pub bot_token: String,
    pub chat_ids: Vec<String>,
    pub include_diff: bool,
}

impl TelegramGateConfig {
    /// `None` when the gate has no Telegram channel configured.
    pub fn from_values(bot_token: &str, chat_ids_csv: &str, include_diff: bool) -> Option<Self> {
        let bot_token = bot_token.trim().to_string();
        let chat_ids: Vec<String> = chat_ids_csv
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if bot_token.is_empty() || chat_ids.is_empty() {
            return None;
        }
        Some(Self {
            bot_token,
            chat_ids,
            include_diff,
        })
    }
}

pub(super) struct PendingGate {
    pub(super) chat_ids: Vec<String>,
    pub(super) request_id: String,
    pub(super) slot: GateSlot,
}

#[derive(Default)]
pub(super) struct Hub {
    pub(super) pending: HashMap<String, PendingGate>,
    pub(super) running: bool,
}

pub(super) fn hubs() -> &'static Mutex<HashMap<String, Hub>> {
    static HUBS: OnceLock<Mutex<HashMap<String, Hub>>> = OnceLock::new();
    HUBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Delivers a reply to the gate if it is still waiting. First answer wins.
pub(super) fn resolve_slot(
    slot: &GateSlot,
    request_id: &str,
    reply: &GateReply,
    channel: &str,
    decided_by: &str,
) -> bool {
    let Ok(mut guard) = slot.lock() else {
        return false;
    };
    if guard.as_ref().map(|(id, _)| id.as_str()) != Some(request_id) {
        return false;
    }
    let Some((_, tx)) = guard.take() else {
        return false;
    };
    tx.send(HumanDecision {
        request_id: request_id.to_string(),
        approved: reply.approved,
        feedback: reply.feedback.clone(),
        channel: Some(channel.to_string()),
        decided_by: Some(decided_by.to_string()),
        data: None,
    })
    .is_ok()
}

pub(super) fn gate_is_waiting(slot: &GateSlot, request_id: &str) -> bool {
    slot.lock()
        .map(|g| g.as_ref().map(|(id, _)| id.as_str()) == Some(request_id))
        .unwrap_or(false)
}

pub(super) fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("loors-gate/0.1")
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e.without_url()))
}

pub(super) async fn telegram_send(
    client: &reqwest::Client,
    token: &str,
    chat_id: &str,
    text: &str,
) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    let res = client
        .post(&url)
        .json(&serde_json::json!({ "chat_id": chat_id, "text": text }))
        .send()
        .await
        // `without_url` keeps the bot token out of error messages and logs.
        .map_err(|e| format!("{}", e.without_url()))?;
    if res.status().is_success() {
        Ok(())
    } else {
        Err(format!("Telegram returned HTTP {}", res.status()))
    }
}

/// Registers the gate with the shared Telegram poller and sends the notification.
/// Returns an error only if the message could not be delivered to any chat.
pub async fn notify_telegram(
    cfg: &TelegramGateConfig,
    slot: GateSlot,
    request_id: &str,
    title: &str,
    iteration: u32,
    message: &str,
    diff: &str,
) -> Result<String, String> {
    let code = short_code(request_id);
    {
        let mut hubs = hubs()
            .lock()
            .map_err(|_| "Gate channel lock poisoned".to_string())?;
        let hub = hubs.entry(cfg.bot_token.clone()).or_default();
        hub.pending.insert(
            code.clone(),
            PendingGate {
                chat_ids: cfg.chat_ids.clone(),
                request_id: request_id.to_string(),
                slot,
            },
        );
        if !hub.running {
            hub.running = true;
            let token = cfg.bot_token.clone();
            std::thread::Builder::new()
                .name("loors-gate-telegram".into())
                .spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        rt.block_on(poll_loop(token));
                    }
                })
                .map_err(|e| format!("Cannot start Telegram poller: {e}"))?;
        }
    }

    let text = build_message(
        title,
        iteration,
        message,
        &code,
        cfg.include_diff.then_some(diff),
    );
    let client = http_client(20)?;
    let mut delivered = 0usize;
    let mut last_err = String::new();
    for chat in &cfg.chat_ids {
        match telegram_send(&client, &cfg.bot_token, chat, &text).await {
            Ok(()) => delivered += 1,
            Err(e) => last_err = e,
        }
    }
    if delivered == 0 {
        forget(&cfg.bot_token, &code);
        return Err(format!("Telegram message not delivered: {last_err}"));
    }
    Ok(code)
}

/// Stops waiting for replies to this gate (used when it is resolved elsewhere).
pub fn forget(bot_token: &str, code: &str) {
    if let Ok(mut hubs) = hubs().lock() {
        if let Some(hub) = hubs.get_mut(bot_token) {
            hub.pending.remove(code);
        }
    }
}

pub(super) async fn poll_loop(token: String) {
    let Ok(client) = http_client(35) else {
        mark_stopped(&token);
        return;
    };
    let base = format!("https://api.telegram.org/bot{token}/getUpdates");
    let mut offset: i64 = 0;
    // Skip anything sent before this loop started.
    if let Ok(resp) = client
        .get(&base)
        .query(&[("timeout", "0"), ("offset", "-1")])
        .send()
        .await
    {
        if let Ok(val) = resp.json::<Value>().await {
            if let Some(last) = val.get("result").and_then(Value::as_array).and_then(|a| {
                a.iter()
                    .filter_map(|u| u.get("update_id").and_then(Value::as_i64))
                    .max()
            }) {
                offset = last + 1;
            }
        }
    }

    loop {
        // Drop gates that were resolved elsewhere (modal, expiry, cancel); exit when idle.
        {
            let Ok(mut hubs) = hubs().lock() else { return };
            let Some(hub) = hubs.get_mut(&token) else {
                return;
            };
            hub.pending
                .retain(|_, p| gate_is_waiting(&p.slot, &p.request_id));
            if hub.pending.is_empty() {
                hubs.remove(&token);
                return;
            }
        }

        let resp = client
            .get(&base)
            .query(&[("timeout", "10"), ("offset", &offset.to_string())])
            .send()
            .await;
        let val = match resp {
            Ok(r) => r.json::<Value>().await.ok(),
            Err(_) => None,
        };
        let Some(arr) = val
            .as_ref()
            .and_then(|v| v.get("result"))
            .and_then(Value::as_array)
        else {
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        };

        for u in arr {
            if let Some(uid) = u.get("update_id").and_then(Value::as_i64) {
                offset = offset.max(uid + 1);
            }
            let Some(msg) = u.get("message") else {
                continue;
            };
            let chat_id = msg
                .pointer("/chat/id")
                .and_then(Value::as_i64)
                .map(|i| i.to_string())
                .unwrap_or_default();
            let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
            let Some(reply) = parse_reply(text) else {
                continue;
            };

            let target = {
                let Ok(hubs) = hubs().lock() else { return };
                hubs.get(&token).and_then(|hub| {
                    hub.pending.get(&reply.code).and_then(|p| {
                        p.chat_ids
                            .iter()
                            .any(|c| c == &chat_id)
                            .then(|| (p.slot.clone(), p.request_id.clone()))
                    })
                })
            };
            let Some((slot, request_id)) = target else {
                continue;
            };
            let who = telegram_identity(msg, &chat_id);
            if resolve_slot(&slot, &request_id, &reply, "telegram", &who) {
                forget(&token, &reply.code);
                let ack = if reply.approved {
                    format!("✅ Aprobado ({})", reply.code)
                } else {
                    format!("❌ Rechazado ({})", reply.code)
                };
                let _ = telegram_send(&client, &token, &chat_id, &ack).await;
            }
        }
    }
}

/// `telegram:@user (id 123, chat 456)` from the message's sender.
pub(super) fn telegram_identity(msg: &Value, chat_id: &str) -> String {
    let from = msg.get("from");
    let id = from
        .and_then(|f| f.get("id"))
        .and_then(Value::as_i64)
        .map(|i| i.to_string())
        .unwrap_or_else(|| "?".to_string());
    let name = from
        .and_then(|f| f.get("username"))
        .and_then(Value::as_str)
        .map(|u| format!("@{u}"))
        .or_else(|| {
            from.and_then(|f| f.get("first_name"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "unknown".to_string());
    format!("telegram:{name} (id {id}, chat {chat_id})")
}

pub(super) fn mark_stopped(token: &str) {
    if let Ok(mut hubs) = hubs().lock() {
        hubs.remove(token);
    }
}

// ---------------------------------------------------------------------------
// Email channel: sent over SMTP, reply read over IMAP.
// ---------------------------------------------------------------------------

pub(super) const EMAIL_POLL_SECS: u64 = 15;
