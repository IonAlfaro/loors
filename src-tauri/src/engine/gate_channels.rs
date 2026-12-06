//! Out-of-band approval of Human Gates through chat channels.
//!
//! A gate that is configured with a channel sends a message and then waits for a
//! reply of the form `aprobar <CODE>` / `rechazar <CODE>: motivo` (English verbs
//! work too). Only outbound connections are used, so this works on servers that
//! are not reachable from the Internet.
//!
//! Telegram is implemented here. All bots share one polling loop per bot token
//! (running on its own thread and runtime) so several runs can wait on the same
//! chat at once without stealing each other's updates.

use crate::engine::executor::GateSlot;
use crate::engine::types::HumanDecision;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const TELEGRAM_MAX_CHARS: usize = 3900;
const DIFF_PREVIEW_CHARS: usize = 2500;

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

fn clean_token(raw: &str) -> String {
    raw.trim_matches(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '.' | ';' | '!' | '¡'))
        .to_string()
}

/// Parses `aprobar ABC123`, `/rechazar abc123: falta el caso vacío`, `yes ABC123`, ...
/// The code is mandatory; text without a code never decides a gate.
pub fn parse_reply(text: &str) -> Option<GateReply> {
    let trimmed = text.trim().trim_start_matches('/');
    let (verb_raw, after_verb) = trimmed.split_once(char::is_whitespace)?;
    let (code_raw, rest) = after_verb
        .trim_start()
        .split_once(char::is_whitespace)
        .unwrap_or((after_verb.trim_start(), ""));
    // Telegram appends the bot name to commands: `/aprobar@mi_bot`.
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

fn truncate_chars(s: &str, max: usize) -> String {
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

struct PendingGate {
    chat_ids: Vec<String>,
    request_id: String,
    slot: GateSlot,
}

#[derive(Default)]
struct Hub {
    pending: HashMap<String, PendingGate>,
    running: bool,
}

fn hubs() -> &'static Mutex<HashMap<String, Hub>> {
    static HUBS: OnceLock<Mutex<HashMap<String, Hub>>> = OnceLock::new();
    HUBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Delivers a reply to the gate if it is still waiting. First answer wins.
fn resolve_slot(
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

fn gate_is_waiting(slot: &GateSlot, request_id: &str) -> bool {
    slot.lock()
        .map(|g| g.as_ref().map(|(id, _)| id.as_str()) == Some(request_id))
        .unwrap_or(false)
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("loors-gate/0.1")
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e.without_url()))
}

async fn telegram_send(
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

async fn poll_loop(token: String) {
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
fn telegram_identity(msg: &Value, chat_id: &str) -> String {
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

fn mark_stopped(token: &str) {
    if let Ok(mut hubs) = hubs().lock() {
        hubs.remove(token);
    }
}

// ---------------------------------------------------------------------------
// Email channel: sent over SMTP, reply read over IMAP.
// ---------------------------------------------------------------------------

const EMAIL_POLL_SECS: u64 = 15;
const EMAIL_DIFF_PREVIEW_CHARS: usize = 20_000;

#[derive(Debug, Clone)]
pub struct EmailGateConfig {
    pub smtp: crate::email::SmtpConfig,
    pub imap: crate::email::ImapConfig,
    pub from: String,
    /// Recipients. Replies are only accepted from these addresses.
    pub to: Vec<String>,
    pub include_diff: bool,
}

/// Where approval links point and until when they work.
#[derive(Debug, Clone)]
pub struct LinkPlan {
    pub base_url: String,
    pub expires_ms: u64,
}

fn link_block(approve: &str, reject: &str) -> String {
    format!(
        "

También puedes decidir con un clic (cada enlace sirve una sola vez y es solo para ti):
  Aprobar:  {approve}
  Rechazar: {reject}"
    )
}

/// One message per recipient when links are on (a link names who it was sent to).
fn personal_messages(
    to: &[String],
    body: &str,
    request_id: &str,
    links: Option<&LinkPlan>,
) -> Vec<(Vec<String>, String)> {
    match links {
        None => vec![(to.to_vec(), body.to_string())],
        Some(plan) => to
            .iter()
            .map(|r| {
                let text = match super::approval_links::links_for(
                    &plan.base_url,
                    request_id,
                    r,
                    plan.expires_ms,
                ) {
                    Some((a, j)) => format!("{body}{}", link_block(&a, &j)),
                    None => body.to_string(),
                };
                (vec![r.clone()], text)
            })
            .collect(),
    }
}

pub fn email_subject(code: &str, title: &str) -> String {
    format!("[Loors Human Gate {code}] {title}")
}

/// A reminder or an escalation for a gate that is still waiting. It only informs: the answer
/// goes through the usual channels (the panel, or the code in the original message).
#[allow(clippy::too_many_arguments)]
pub async fn notify_sla_email(
    cfg: &EmailGateConfig,
    to: Vec<String>,
    request_id: &str,
    title: &str,
    escalated: bool,
    message: &str,
    waited_minutes: u64,
    links: Option<&LinkPlan>,
) -> Result<(), String> {
    let code = short_code(request_id);
    let label = if escalated { "ESCALATED" } else { "Reminder" };
    let body = format!(
        "{title} has been waiting for a decision for about {waited_minutes} minutes.

{message}

Code: {code}
"
    );
    for (to, body) in personal_messages(&to, &body, request_id, links) {
        let outbound = crate::email::OutboundEmail {
            from: cfg.from.clone(),
            to,
            cc: Vec::new(),
            subject: format!("[Loors Human Gate {code}] {label}: {title}"),
            body,
            html: false,
            in_reply_to: None,
            attachment_paths: Vec::new(),
        };
        let raw = crate::email::build_rfc5322_email(&outbound)?;
        crate::email::send_smtp_email(&cfg.smtp, &outbound, &raw)
            .await
            .map(|_| ())
            .map_err(|e| format!("SMTP: {e}"))?;
    }
    Ok(())
}

fn email_body(
    title: &str,
    iteration: u32,
    message: &str,
    code: &str,
    diff: Option<&str>,
) -> String {
    let mut out = format!(
        "Human Gate: {title} (iteration {iteration})\n\n{}\n\nTo decide, reply to this email. The FIRST line of your reply must be:\n  approve {code}\n  reject {code}: reason\n(Following lines are sent as comments if you reject. Do not change the subject.)",
        message.trim()
    );
    if let Some(d) = diff.map(str::trim).filter(|d| !d.is_empty()) {
        out.push_str("\n\n--- Vista previa ---\n");
        out.push_str(&truncate_chars(d, EMAIL_DIFF_PREVIEW_CHARS));
    }
    out
}

/// Text the person actually wrote: everything before the quoted original.
/// The original message contains the example commands, so they must never be read.
pub fn extract_reply_text(body: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        let lower = t.to_lowercase();
        let is_quote_header = t.starts_with('>')
            || t.starts_with("-----")
            || (lower.starts_with("on ") && lower.contains(" wrote"))
            || (lower.starts_with("el ") && lower.contains("escribi"))
            || lower.starts_with("from:")
            || lower.starts_with("de:");
        if is_quote_header && !lines.is_empty() {
            break;
        }
        if is_quote_header {
            continue;
        }
        if t.is_empty() && lines.is_empty() {
            continue;
        }
        lines.push(line);
    }
    lines.join("\n").trim().to_string()
}

fn sender_is_allowed(from_header: &str, allowed: &[String]) -> bool {
    let bare = crate::email::extract_bare_email(from_header).to_lowercase();
    !bare.is_empty()
        && allowed
            .iter()
            .any(|a| crate::email::extract_bare_email(a).to_lowercase() == bare)
}

/// `Some` only if the reply's own text is a command carrying this gate's code.
pub fn reply_from_email(body: &str, code: &str) -> Option<GateReply> {
    parse_reply(&extract_reply_text(body)).filter(|r| r.code.eq_ignore_ascii_case(code))
}

/// Sends the notification email, verifies the mailbox is reachable, and starts
/// polling for the reply. Errors are returned (sanitised) so the node can log them.
#[allow(clippy::too_many_arguments)]
pub async fn notify_email(
    cfg: &EmailGateConfig,
    slot: GateSlot,
    request_id: &str,
    title: &str,
    iteration: u32,
    message: &str,
    diff: &str,
    links: Option<&LinkPlan>,
) -> Result<String, String> {
    let code = short_code(request_id);
    let body = email_body(
        title,
        iteration,
        message,
        &code,
        cfg.include_diff.then_some(diff),
    );
    let mut mails = Vec::new();
    for (to, body) in personal_messages(&cfg.to, &body, request_id, links) {
        let outbound = crate::email::OutboundEmail {
            from: cfg.from.clone(),
            to,
            cc: Vec::new(),
            subject: email_subject(&code, title),
            body,
            html: false,
            in_reply_to: None,
            attachment_paths: Vec::new(),
        };
        let raw = crate::email::build_rfc5322_email(&outbound)?;
        mails.push((outbound, raw));
    }
    // Check the mailbox first so a wrong IMAP setting is reported instead of waiting forever.
    let scratch = tempfile::tempdir().map_err(|e| format!("Cannot create scratch dir: {e}"))?;
    let query = format!("SUBJECT \"{code}\"");
    let mut cursor = 0u32;
    crate::email::fetch_imap_messages(
        &cfg.imap,
        "INBOX",
        &query,
        10,
        false,
        &scratch.path().join("inbox"),
        scratch.path(),
        Some(&mut cursor),
        |_, _| false,
    )
    .await
    .map_err(|e| format!("IMAP: {e}"))?;
    for (outbound, raw) in &mails {
        crate::email::send_smtp_email(&cfg.smtp, outbound, raw)
            .await
            .map_err(|e| format!("SMTP: {e}"))?;
    }

    let cfg = cfg.clone();
    let req = request_id.to_string();
    let poll_code = code.clone();
    tokio::spawn(async move {
        let mut cursor = cursor;
        loop {
            tokio::time::sleep(Duration::from_secs(EMAIL_POLL_SECS)).await;
            if !gate_is_waiting(&slot, &req) {
                return;
            }
            let allowed = cfg.to.clone();
            let found = crate::email::fetch_imap_messages(
                &cfg.imap,
                "INBOX",
                &format!("SUBJECT \"{poll_code}\""),
                10,
                false,
                &scratch.path().join("inbox"),
                scratch.path(),
                Some(&mut cursor),
                move |from, _| sender_is_allowed(from, &allowed),
            )
            .await;
            let Ok(messages) = found else { continue };
            for m in messages {
                if let Some(reply) = reply_from_email(&m.body, &poll_code) {
                    let who = format!(
                        "email:{}",
                        crate::email::extract_bare_email(&m.from).to_lowercase()
                    );
                    if resolve_slot(&slot, &req, &reply, "email", &who) {
                        return;
                    }
                }
            }
        }
    });
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::oneshot;

    #[test]
    fn short_code_is_six_uppercase_chars() {
        assert_eq!(short_code("abcdef0123456789"), "ABCDEF");
        assert_eq!(short_code("ab"), "AB");
    }

    #[test]
    fn parses_approve_and_reject_in_both_languages() {
        let r = parse_reply("aprobar abc123").unwrap();
        assert!(r.approved && r.code == "ABC123" && r.feedback.is_none());
        assert!(parse_reply("Approve ABC123").unwrap().approved);
        assert!(parse_reply("/aprobar@mi_bot abc123").unwrap().approved);
        assert!(parse_reply("yes ABC123").unwrap().approved);
        assert!(parse_reply("  APROBAR   abc123  ").unwrap().approved);

        let r = parse_reply("rechazar ABC123: falta cubrir el array vacío").unwrap();
        assert!(!r.approved);
        assert_eq!(r.feedback.as_deref(), Some("falta cubrir el array vacío"));
        let r = parse_reply("reject abc123 - too risky").unwrap();
        assert_eq!(r.feedback.as_deref(), Some("too risky"));
    }

    #[test]
    fn replies_without_a_code_or_with_other_words_do_not_decide() {
        for text in [
            "aprobar",
            "yes",
            "ok ABC123",
            "aprobado ABC123",
            "hola",
            "",
            "aprobar !!!",
        ] {
            assert!(parse_reply(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn message_keeps_instructions_when_the_preview_is_huge() {
        let diff = "x".repeat(10_000);
        let msg = build_message("Review", 2, "¿Todo bien?", "ABC123", Some(&diff));
        assert!(msg.chars().count() <= TELEGRAM_MAX_CHARS);
        assert!(msg.contains("approve ABC123"));
        assert!(msg.contains("reject ABC123"));
        let no_diff = build_message("Review", 1, "m", "ABC123", None);
        assert!(!no_diff.contains("Vista previa"));
    }

    #[test]
    fn config_requires_token_and_chat() {
        assert!(TelegramGateConfig::from_values("", "1", false).is_none());
        assert!(TelegramGateConfig::from_values("t", " ", false).is_none());
        let c = TelegramGateConfig::from_values("t", "1, 2,", true).unwrap();
        assert_eq!(c.chat_ids, vec!["1", "2"]);
    }

    #[test]
    fn first_reply_wins_and_stale_requests_are_ignored() {
        let (tx, mut rx) = oneshot::channel::<HumanDecision>();
        let slot: GateSlot = Arc::new(Mutex::new(Some(("req-1".to_string(), tx))));
        let reply = parse_reply("aprobar REQ-1").unwrap_or(GateReply {
            code: "REQ1".into(),
            approved: true,
            feedback: None,
        });
        assert!(!resolve_slot(
            &slot,
            "other-request",
            &reply,
            "telegram",
            "t"
        ));
        assert!(gate_is_waiting(&slot, "req-1"));
        assert!(resolve_slot(
            &slot,
            "req-1",
            &reply,
            "telegram",
            "telegram:@ana (id 1, chat 2)"
        ));
        assert!(!gate_is_waiting(&slot, "req-1"));
        assert!(!resolve_slot(
            &slot,
            "req-1",
            &reply,
            "email",
            "email:x@y.z"
        ));
        let d = rx.try_recv().unwrap();
        assert!(d.approved && d.request_id == "req-1");
        assert_eq!(d.channel.as_deref(), Some("telegram"));
        assert_eq!(
            d.decided_by.as_deref(),
            Some("telegram:@ana (id 1, chat 2)")
        );
    }

    #[test]
    fn email_reply_ignores_the_quoted_original_with_example_commands() {
        let body = "aprobar abc123\n\nEl lun, 1 ene 2026 Loors <l@x.com> escribió:\n> Para decidir:\n>   rechazar ABC123: motivo\n";
        let r = reply_from_email(body, "ABC123").unwrap();
        assert!(r.approved);

        // A reply that only quotes the instructions must not decide anything.
        let quoted_only = "Gracias, lo miro luego\n\n> aprobar ABC123\n> rechazar ABC123: motivo";
        assert!(reply_from_email(quoted_only, "ABC123").is_none());
        let quoted_first = "> aprobar ABC123\n";
        assert!(reply_from_email(quoted_first, "ABC123").is_none());
        // Wrong code is ignored.
        assert!(reply_from_email("aprobar ZZZ999", "ABC123").is_none());
    }

    #[test]
    fn email_reject_keeps_multiline_feedback_until_the_quote() {
        let body = "rechazar abc123: faltan tests\nsobre todo el caso vacío\n\nOn Mon, X wrote:\n> aprobar ABC123";
        let r = reply_from_email(body, "ABC123").unwrap();
        assert!(!r.approved);
        assert_eq!(
            r.feedback.as_deref(),
            Some("faltan tests\nsobre todo el caso vacío")
        );
    }

    #[test]
    fn only_listed_senders_can_reply_by_email() {
        let allowed = vec![
            "Ana <ana@corp.com>".to_string(),
            "luis@corp.com".to_string(),
        ];
        assert!(sender_is_allowed("Ana Pérez <ANA@corp.com>", &allowed));
        assert!(sender_is_allowed("luis@corp.com", &allowed));
        assert!(!sender_is_allowed("eve@evil.com", &allowed));
        assert!(!sender_is_allowed("", &allowed));
        assert_eq!(
            email_subject("ABC123", "Review"),
            "[Loors Human Gate ABC123] Review"
        );
    }
}
