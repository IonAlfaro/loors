//! E-mail triggers: messages posted to us, polled from an API or read from a mailbox.

use super::http::{verify_bearer_hmac, Endpoint, EndpointFuture, TriggerHttpRequest};
use super::manager::{dispatch_keyed, DispatchResult, Service};
use super::payload::{
    forget_seen_email, inject_email, parse_email_json, record_seen_email,
    resolve_trigger_workspace, save_json_email_attachments, sender_allowed, ParsedEmail,
};
use super::types::{load_checkpoint, save_checkpoint};
use crate::request_error::request_error;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Answers `POST /email`: a service that receives mail hands each message over as JSON.
pub(super) fn email_webhook_endpoint(
    auth_token: String,
    allowed_senders: Vec<String>,
    service: Service,
) -> Endpoint {
    let checkpoint = Arc::new(Mutex::new(load_checkpoint(&service.runtime.id)));
    Arc::new(move |req: TriggerHttpRequest| {
        let (auth_token, allowed_senders) = (auth_token.clone(), allowed_senders.clone());
        let (service, checkpoint) = (service.clone(), checkpoint.clone());
        Box::pin(async move {
            let runtime = &service.runtime;
            if req.method != "POST" || !matches!(req.path.as_str(), "/email" | "/trigger") {
                return (405u16, json!({"ok": false, "error": "Use POST /email"}));
            }
            if !verify_bearer_hmac(&auth_token, req.authorization.as_deref()) {
                return (401, json!({"ok": false, "error": "Unauthorized"}));
            }
            let Ok(val) = serde_json::from_slice::<Value>(&req.body) else {
                return (
                    400,
                    json!({"ok": false, "error": "Expected JSON email payload"}),
                );
            };
            let ws = resolve_trigger_workspace(&service.target.graph);
            let Some(mut email) = parse_email_json(&val) else {
                return (
                    400,
                    json!({"ok": false, "error": "Missing email fields (from/subject/body)"}),
                );
            };
            if !sender_allowed(&email.from, &allowed_senders) {
                return (
                    403,
                    json!({"ok": false, "error": "Sender not in allowed list"}),
                );
            }
            {
                let Ok(mut cp) = checkpoint.lock() else {
                    return (
                        503,
                        json!({"status": "error", "error": "checkpoint unavailable"}),
                    );
                };
                if !record_seen_email(&mut cp, &email.message_id) {
                    return (
                        200,
                        json!({"status": "duplicate", "message_id": email.message_id}),
                    );
                }
                email.attachments = save_json_email_attachments(&val, &email.message_id, &ws);
                save_checkpoint(&runtime.id, &cp);
            }
            let mut run_graph = service.target.graph.clone();
            inject_email(&mut run_graph, &email);
            let dispatched = dispatch_keyed(&service, run_graph, None);
            // We answer that it did not run, so the sender may send it again.
            if matches!(dispatched, Ok(DispatchResult::Skipped) | Err(_)) {
                if let Ok(mut cp) = checkpoint.lock() {
                    forget_seen_email(&mut cp, &email.message_id);
                    save_checkpoint(&runtime.id, &cp);
                }
            }
            match dispatched {
                Ok(DispatchResult::Duplicate(_)) => (
                    200,
                    json!({"status": "duplicate", "message_id": email.message_id}),
                ),
                Ok(DispatchResult::Started(run_id)) => (
                    200,
                    json!({"status": "triggered", "service_id": runtime.id, "run_id": run_id, "message_id": email.message_id}),
                ),
                Ok(DispatchResult::Queued) => (
                    202,
                    json!({"status": "queued", "service_id": runtime.id, "message_id": email.message_id}),
                ),
                Ok(DispatchResult::Skipped) => (
                    409,
                    json!({"status": "skipped", "service_id": runtime.id, "reason": "service busy"}),
                ),
                Err(err) => (503, json!({"status": "error", "error": err})),
            }
        }) as EndpointFuture
    })
}

/// Asks a mail API for new messages every `poll_seconds`.
pub(super) async fn run_email_poll_loop(
    url: String,
    auth_token: Option<String>,
    poll_seconds: u64,
    allowed_senders: Vec<String>,
    service: Service,
) {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(25))
        .build()
        .unwrap_or_default();
    let runtime = &service.runtime;
    let mut cp = load_checkpoint(&runtime.id);

    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let mut req = client.get(&url);
        if let Some(ref token) = auth_token {
            req = req.bearer_auth(token);
        }
        let request = async {
            let answer = req
                .send()
                .await
                .map_err(|e| format!("Email service: {}", request_error(e)))?;
            if !answer.status().is_success() {
                return Err(format!("Email service: it answered {}", answer.status()));
            }
            answer
                .json::<Value>()
                .await
                .map_err(|e| format!("Email service: {}", request_error(e)))
        };
        let answer = tokio::select! {
            answer = request => answer,
            _ = runtime.stop_notify.notified() => break,
        };
        match answer {
            Err(reason) => runtime.note_poll(Err(reason)),
            Ok(val) => {
                runtime.note_poll(Ok(()));
                let items: Vec<&Value> = if let Some(arr) = val.as_array() {
                    arr.iter().collect()
                } else if let Some(arr) = val
                    .get("messages")
                    .or_else(|| val.get("value"))
                    .or_else(|| val.get("items"))
                    .and_then(Value::as_array)
                {
                    arr.iter().collect()
                } else {
                    Vec::new()
                };

                let ws = resolve_trigger_workspace(&service.target.graph);
                let mut dirty = false;
                for item in items.into_iter().take(100) {
                    let Some(mut email) = parse_email_json(item) else {
                        continue;
                    };
                    if !sender_allowed(&email.from, &allowed_senders) {
                        continue;
                    }
                    if !record_seen_email(&mut cp, &email.message_id) {
                        continue;
                    }
                    email.attachments = save_json_email_attachments(item, &email.message_id, &ws);
                    dirty = true;
                    let mut run_graph = service.target.graph.clone();
                    inject_email(&mut run_graph, &email);
                    if let Err(err) = dispatch_keyed(&service, run_graph, None) {
                        log::warn!(
                            "trigger {}: email left for the next poll: {err}",
                            runtime.id
                        );
                        forget_seen_email(&mut cp, &email.message_id);
                    }
                }
                if dirty {
                    save_checkpoint(&runtime.id, &cp);
                }
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(poll_seconds)) => {}
            _ = runtime.stop_notify.notified() => break,
        }
    }
}

/// The mailbox to look in and which of its messages to take.
pub(super) struct ImapSource {
    pub(super) imap: crate::email::ImapConfig,
    pub(super) mailbox: String,
    pub(super) search_query: String,
    pub(super) mark_seen: bool,
}

/// Looks in an IMAP mailbox for new messages every `poll_seconds`.
pub(super) async fn run_email_imap_loop(
    source: ImapSource,
    poll_seconds: u64,
    allowed_senders: Vec<String>,
    service: Service,
) {
    let runtime = &service.runtime;
    let mut cp = load_checkpoint(&runtime.id);
    let ws = resolve_trigger_workspace(&service.target.graph);
    let attach_dir = ws.join(".loors").join("inbox");
    let mut poll_cursor = 0;

    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let fetch_fut = crate::email::fetch_imap_messages(
            &source.imap,
            crate::email::ImapFetch {
                mailbox: &source.mailbox,
                search_query: &source.search_query,
                max_messages: 25,
                mark_seen: source.mark_seen,
                attachment_dir: &attach_dir,
                workspace_root: &ws,
            },
            Some(&mut poll_cursor),
            |from, id| {
                sender_allowed(from, &allowed_senders)
                    && !cp.seen_email_ids.iter().any(|seen| seen == id)
            },
        );
        let fetched = tokio::select! {
            res = fetch_fut => res,
            _ = runtime.stop_notify.notified() => break,
        };
        runtime.note_poll(
            fetched
                .as_ref()
                .map(|_| ())
                .map_err(|reason| format!("Mailbox: {reason}")),
        );
        if let Ok(messages) = fetched {
            let mut dirty = false;
            for item in messages {
                if !record_seen_email(&mut cp, &item.message_id) {
                    continue;
                }
                dirty = true;
                let email = ParsedEmail {
                    message_id: item.message_id,
                    from: item.from,
                    to: item.to,
                    subject: item.subject,
                    body: item.body,
                    attachments: item.attachments,
                };
                let mut run_graph = service.target.graph.clone();
                inject_email(&mut run_graph, &email);
                if let Err(err) = dispatch_keyed(&service, run_graph, None) {
                    log::warn!("trigger {}: email not run: {err}", runtime.id);
                    forget_seen_email(&mut cp, &email.message_id);
                }
            }
            if dirty {
                save_checkpoint(&runtime.id, &cp);
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(poll_seconds)) => {}
            _ = runtime.stop_notify.notified() => break,
        }
    }
}
