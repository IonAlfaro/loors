//! Puts an event's data into the workflow it starts.

use super::types::{TriggerCheckpoint, MAX_SEEN_EMAIL_IDS};
use crate::engine::types::NodeKind;
use crate::engine::WorkflowGraph;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) fn merge_trigger_template(existing: &str, header: &str, payload: &str) -> String {
    let trimmed = existing.trim();
    if trimmed.contains("{{payload}}") {
        return trimmed.replace("{{payload}}", payload);
    }
    if trimmed.is_empty() || trimmed == "Automatic run on event" {
        format!("[{header}]:\n{payload}")
    } else {
        format!("{trimmed}\n\n[{header}]:\n{payload}")
    }
}

pub(super) fn inject_payload(graph: &mut WorkflowGraph, header: &str, payload: &str) {
    if payload.trim().is_empty() {
        return;
    }
    if let Some(trig) = graph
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
        trig.data.config.insert(
            "payloadTemplate".to_string(),
            Value::String(merge_trigger_template(&existing, header, payload)),
        );
    } else if let Some(inp) = graph
        .nodes
        .iter_mut()
        .find(|n| n.data.kind == NodeKind::TaskInput)
    {
        let base_prompt = inp
            .data
            .config
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let combined = if base_prompt.trim().is_empty() {
            format!("[{header}]:\n{payload}")
        } else {
            format!("{base_prompt}\n\n[{header}]:\n{payload}")
        };
        inp.data
            .config
            .insert("prompt".to_string(), Value::String(combined));
    }
}

#[derive(Debug, Clone)]
pub(super) struct ParsedEmail {
    pub(super) message_id: String,
    pub(super) from: String,
    pub(super) to: String,
    pub(super) subject: String,
    pub(super) body: String,
    pub(super) attachments: Vec<String>,
}

pub(super) fn extract_email_address(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.rfind('<') {
        if let Some(end) = trimmed[start + 1..].find('>') {
            return trimmed[start + 1..start + 1 + end]
                .trim()
                .to_ascii_lowercase();
        }
    }
    trimmed.to_ascii_lowercase()
}

pub(crate) fn sender_allowed(from: &str, allowed_senders: &[String]) -> bool {
    if allowed_senders.is_empty() {
        return true;
    }
    let addr = extract_email_address(from);
    allowed_senders.iter().any(|rule| {
        let r = rule.trim().to_ascii_lowercase();
        if r.starts_with('@') {
            addr.ends_with(&r)
        } else {
            addr == r
        }
    })
}

pub(super) fn resolve_trigger_workspace(graph: &WorkflowGraph) -> PathBuf {
    let raw = graph
        .nodes
        .iter()
        .find(|n| n.data.kind == NodeKind::Trigger)
        .and_then(|n| n.setting("workspace").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            graph
                .nodes
                .iter()
                .find(|n| n.data.kind == NodeKind::TaskInput)
                .and_then(|n| n.setting("workspace").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or(".");
    PathBuf::from(raw.trim())
}

pub(super) fn save_json_email_attachments(
    val: &Value,
    message_id: &str,
    workspace: &Path,
) -> Vec<String> {
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;
    let Some(arr) = val.get("attachments").and_then(Value::as_array) else {
        return Vec::new();
    };
    let folder = crate::email::sanitize_attachment_filename(message_id);
    let attach_dir = workspace.join(".loors").join("inbox").join(folder);
    let mut saved = Vec::new();
    for item in arr.iter().take(20) {
        let Some(map) = item.as_object() else {
            continue;
        };
        let filename = map
            .get("filename")
            .or_else(|| map.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("attachment.bin");
        let b64 = map
            .get("content_base64")
            .or_else(|| map.get("contentBytes"))
            .or_else(|| map.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if b64.trim().is_empty() {
            continue;
        }
        let compact: Vec<u8> = b64.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        if let Ok(bytes) = BASE64.decode(&compact) {
            if let Ok(rel) =
                crate::email::save_attachment_bytes(&attach_dir, workspace, filename, &bytes)
            {
                saved.push(rel);
            }
        }
    }
    saved
}

pub(super) fn parse_email_json(val: &Value) -> Option<ParsedEmail> {
    let obj = val.as_object()?;
    let from = obj
        .get("from")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| {
                    v.pointer("/emailAddress/address")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .or_else(|| v.get("address").and_then(Value::as_str).map(str::to_string))
        })
        .or_else(|| {
            obj.get("sender")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let to = obj
        .get("to")
        .and_then(|v| {
            v.as_str().map(str::to_string).or_else(|| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            x.as_str().or_else(|| {
                                x.pointer("/emailAddress/address").and_then(Value::as_str)
                            })
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
            })
        })
        .unwrap_or_default();
    let subject = obj
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or("(no subject)")
        .trim()
        .to_string();
    let body = obj
        .get("text")
        .or_else(|| obj.get("plain"))
        .or_else(|| obj.get("textBody"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            obj.get("body").and_then(|b| {
                b.as_str()
                    .map(str::to_string)
                    .or_else(|| b.get("content").and_then(Value::as_str).map(str::to_string))
            })
        })
        .or_else(|| obj.get("html").and_then(Value::as_str).map(str::to_string))
        .or_else(|| {
            obj.get("bodyPreview")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            obj.get("snippet")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();

    if from.trim().is_empty() && subject == "(no subject)" && body.trim().is_empty() {
        return None;
    }

    let message_id = obj
        .get("message_id")
        .or_else(|| obj.get("messageId"))
        .or_else(|| obj.get("internetMessageId"))
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(from.as_bytes());
            hasher.update(b"\0");
            hasher.update(subject.as_bytes());
            hasher.update(b"\0");
            hasher.update(body.as_bytes());
            format!("sha256:{}", hex::encode(hasher.finalize()))
        });

    Some(ParsedEmail {
        message_id,
        from: from.trim().to_string(),
        to: to.trim().to_string(),
        subject,
        body: body.trim().to_string(),
        attachments: Vec::new(),
    })
}

pub(super) fn inject_email(graph: &mut WorkflowGraph, email: &ParsedEmail) {
    let attach_json =
        serde_json::to_string(&email.attachments).unwrap_or_else(|_| "[]".to_string());
    let formatted = if email.attachments.is_empty() {
        format!(
            "From: {}\nTo: {}\nSubject: {}\nMessage-ID: {}\n\n{}",
            email.from, email.to, email.subject, email.message_id, email.body
        )
    } else {
        format!(
            "From: {}\nTo: {}\nSubject: {}\nMessage-ID: {}\nAttachments: {}\n\n{}",
            email.from,
            email.to,
            email.subject,
            email.message_id,
            email.attachments.join(", "),
            email.body
        )
    };
    inject_payload(graph, "Email", &formatted);
    if let Some(trig) = graph
        .nodes
        .iter_mut()
        .find(|n| n.data.kind == NodeKind::Trigger)
    {
        trig.data.config.insert(
            "lastEmailFrom".to_string(),
            Value::String(email.from.clone()),
        );
        trig.data.config.insert(
            "lastEmailSubject".to_string(),
            Value::String(email.subject.clone()),
        );
        trig.data.config.insert(
            "lastEmailMessageId".to_string(),
            Value::String(email.message_id.clone()),
        );
        trig.data.config.insert(
            "lastEmailAttachments".to_string(),
            Value::String(attach_json),
        );
    }
}

/// The email could not be handed over: when it comes again, it is not a duplicate.
pub(super) fn forget_seen_email(cp: &mut TriggerCheckpoint, id: &str) {
    cp.seen_email_ids.retain(|seen| seen != id);
}

pub(super) fn record_seen_email(cp: &mut TriggerCheckpoint, id: &str) -> bool {
    if cp.seen_email_ids.iter().any(|existing| existing == id) {
        return false;
    }
    cp.seen_email_ids.push(id.to_string());
    if cp.seen_email_ids.len() > MAX_SEEN_EMAIL_IDS {
        let excess = cp.seen_email_ids.len() - MAX_SEEN_EMAIL_IDS;
        cp.seen_email_ids.drain(0..excess);
    }
    true
}
