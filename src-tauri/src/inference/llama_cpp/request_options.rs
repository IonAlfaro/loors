//! Options of a chat request: reasoning effort, context limits and shared slots.

use super::model_identity::MAX_TOKENIZER_JSON_BYTES;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(super) async fn bounded_tokenizer_json(response: reqwest::Response) -> Option<Value> {
    let response = response.error_for_status().ok()?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_TOKENIZER_JSON_BYTES as u64)
    {
        return None;
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.ok()?;
        if chunk.len() > MAX_TOKENIZER_JSON_BYTES.saturating_sub(bytes.len()) {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn required_context_permits(
    capacity: u32,
    prompt: Option<u32>,
    output: Option<u32>,
) -> Result<u32, String> {
    if capacity == 0 {
        return Err("The shared context has no capacity".into());
    }
    if let Some(prompt) = prompt {
        if prompt >= capacity {
            return Err(format!("The prompt requires {prompt} tokens, leaving no generation space in the {capacity}-token shared context. Shorten or compact the prompt, or increase the model context."));
        }
    }
    // max_tokens is an upper bound, not a promise that generation will reach
    // that length. Reserve the entire window for requests that may fill it,
    // preserving existing output settings rather than silently rewriting them.
    Ok(match (prompt, output) {
        (Some(prompt), Some(output)) => prompt.saturating_add(output).min(capacity).max(1),
        _ => capacity,
    })
}

/// llama-server refuses an effort level the model's chat template does not define.
pub(super) fn rejects_reasoning_effort(status: u16, error: &str, body: &Value) -> bool {
    status == 400
        && body.get("reasoning_effort").is_some()
        && error.contains("reasoning_effort")
        && error.contains("not supported by the chat template")
}

pub(super) fn apply_reasoning_options(body: &mut Value, effort: Option<&str>) {
    // Levels some chat templates define beyond low/medium/high are sent as the template spells them.
    if let Some(level) = effort
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "minimal" | "xhigh" | "max"))
    {
        body["chat_template_kwargs"] = json!({ "enable_thinking": true });
        body["reasoning_budget"] = json!(if level == "minimal" { 1024 } else { -1 });
        body["reasoning_effort"] = json!(level);
        return;
    }
    if let Some(effort) = super::super::normalize_reasoning_effort(effort) {
        match effort {
            "off" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": false });
                body["reasoning_effort"] = json!("none");
                body["reasoning_budget"] = json!(0);
            }
            "low" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": true });
                body["reasoning_effort"] = json!("low");
                body["reasoning_budget"] = json!(1024);
            }
            "medium" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": true });
                body["reasoning_effort"] = json!("medium");
                body["reasoning_budget"] = json!(4096);
            }
            "high" => {
                body["chat_template_kwargs"] = json!({ "enable_thinking": true });
                body["reasoning_effort"] = json!("high");
                body["reasoning_budget"] = json!(-1);
            }
            _ => {}
        }
    }
}

/// Whether a runtime started with `current` slots can serve a lease asking for
/// `requested`. A plain request (`None`, used by workflows, swarm and headless)
/// only needs the full context window for each sequence, so it can reuse an
/// agent runtime with one slot, or with automatic slots, where shared-context
/// admission still applies. Fixed multi-slot runtimes split the window, so
/// they are not reused.
pub(super) fn slots_compatible(
    current: Option<u32>,
    shared_context: bool,
    requested: Option<u32>,
) -> bool {
    current == requested
        || (requested.is_none()
            && match current {
                Some(0) | Some(1) => true,
                Some(_) => shared_context,
                None => false,
            })
}

pub(super) async fn reserve_shared_context(
    budget: Arc<Semaphore>,
    capacity: u32,
    prompt_tokens: Option<u32>,
    output_tokens: Option<u32>,
) -> Result<OwnedSemaphorePermit, String> {
    let required = required_context_permits(capacity, prompt_tokens, output_tokens)?;
    budget
        .acquire_many_owned(required)
        .await
        .map_err(|err| err.to_string())
}
