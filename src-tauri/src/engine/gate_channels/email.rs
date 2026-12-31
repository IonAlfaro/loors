//! Human gates by e-mail: the request, its approval links and reading the reply.

use super::telegram::{
    gate_is_waiting, parse_reply, resolve_slot, short_code, GateReply, EMAIL_POLL_SECS,
};
use crate::engine::executor::OpenGates;
use crate::text::truncate;
use std::time::Duration;

pub(super) const EMAIL_DIFF_PREVIEW_CHARS: usize = 20_000;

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

pub(super) fn link_block(approve: &str, reject: &str) -> String {
    format!(
        "

You can also decide with one click (each link works once and is only for you):
  Approve: {approve}
  Reject:  {reject}"
    )
}

/// One message per recipient when links are on (a link names who it was sent to).
pub(super) fn personal_messages(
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
                let text = match super::super::approval_links::links_for(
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

/// What a message about a waiting gate says, whatever the reason for sending it.
pub struct GateNotice<'a> {
    pub request_id: &'a str,
    pub title: &'a str,
    pub message: &'a str,
    pub links: Option<&'a LinkPlan>,
}

/// A reminder or an escalation for a gate that is still waiting. It only informs: the answer
/// goes through the usual channels (the panel, or the code in the original message).
pub async fn notify_sla_email(
    cfg: &EmailGateConfig,
    to: Vec<String>,
    notice: GateNotice<'_>,
    escalated: bool,
    waited_minutes: u64,
) -> Result<(), String> {
    let GateNotice {
        request_id,
        title,
        message,
        links,
    } = notice;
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

pub(super) fn email_body(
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
        out.push_str("\n\n--- Preview ---\n");
        out.push_str(&truncate(d, EMAIL_DIFF_PREVIEW_CHARS));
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

pub(super) fn sender_is_allowed(from_header: &str, allowed: &[String]) -> bool {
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
pub async fn notify_email(
    cfg: &EmailGateConfig,
    open_gates: OpenGates,
    notice: GateNotice<'_>,
    iteration: u32,
    diff: &str,
) -> Result<String, String> {
    let GateNotice {
        request_id,
        title,
        message,
        links,
    } = notice;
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
        crate::email::ImapFetch {
            mailbox: "INBOX",
            search_query: &query,
            max_messages: 10,
            mark_seen: false,
            attachment_dir: &scratch.path().join("inbox"),
            workspace_root: scratch.path(),
        },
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
            if !gate_is_waiting(&open_gates, &req) {
                return;
            }
            let allowed = cfg.to.clone();
            let found = crate::email::fetch_imap_messages(
                &cfg.imap,
                crate::email::ImapFetch {
                    mailbox: "INBOX",
                    search_query: &format!("SUBJECT \"{poll_code}\""),
                    max_messages: 10,
                    mark_seen: false,
                    attachment_dir: &scratch.path().join("inbox"),
                    workspace_root: scratch.path(),
                },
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
                    if resolve_slot(&open_gates, &req, &reply, "email", &who) {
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
    use crate::engine::gate_channels::telegram::{
        build_message, TelegramGateConfig, TELEGRAM_MAX_CHARS,
    };
    use crate::engine::HumanDecision;
    use std::sync::Arc;
    use std::sync::Mutex;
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
        assert!(!no_diff.contains("Preview"));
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
        let open_gates: OpenGates = Arc::new(Mutex::new([("req-1".to_string(), tx)].into()));
        let reply = parse_reply("aprobar REQ-1").unwrap_or(GateReply {
            code: "REQ1".into(),
            approved: true,
            feedback: None,
        });
        assert!(!resolve_slot(
            &open_gates,
            "other-request",
            &reply,
            "telegram",
            "t"
        ));
        assert!(gate_is_waiting(&open_gates, "req-1"));
        assert!(resolve_slot(
            &open_gates,
            "req-1",
            &reply,
            "telegram",
            "telegram:@ana (id 1, chat 2)"
        ));
        assert!(!gate_is_waiting(&open_gates, "req-1"));
        assert!(!resolve_slot(
            &open_gates,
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
