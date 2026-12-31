//! The OpenAI chat API and the many services compatible with it.

use crate::inference::{Reasoning, ReasoningKind};

use super::retry::retry_after;
use super::stream::{
    charge_cloud_output, cloud_wait, provider_client, read_sse, record_stream_usage,
    validate_completed_tool_calls, MAX_CLOUD_TOOL_CALLS,
};
use crate::inference::ModelError;
use crate::inference::{ChatMessage, ChatRequest, ChatResponse, ToolCall, ToolCallFunction};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

pub(super) fn openai_chat_url(base_url: &str) -> String {
    if base_url.ends_with("/chat/completions") {
        base_url.to_string()
    } else {
        format!("{base_url}/chat/completions")
    }
}

/// Providers that count the tokens of a streamed answer only when they are asked to. Others may
/// reject the question.
fn tells_usage_when_asked(base_url: &str) -> bool {
    [
        "https://api.openai.com/",
        "https://api.deepseek.com/",
        "https://openrouter.ai/",
        "https://api.groq.com/",
        "https://api.x.ai/",
    ]
    .iter()
    .any(|provider| base_url.starts_with(provider))
}

/// A message with the reasoning that led to its calls, for the providers that gave it: DeepSeek,
/// Kimi or GLM go on from it, and some of them refuse the call without it.
fn message_with_reasoning(message: &ChatMessage, model_id: &str) -> Result<Value, String> {
    let mut json = message.to_openai_json()?;
    let reasoning = message.reasoning.as_ref();
    if let Some(reasoning) = reasoning.filter(|_| message.tool_calls.is_some()) {
        if let Some(text) = reasoning.for_model(model_id, ReasoningKind::Text) {
            json["reasoning_content"] = text.clone();
        }
        if let Some(details) = reasoning.for_model(model_id, ReasoningKind::Details) {
            json["reasoning_details"] = details.clone();
        }
    }
    Ok(json)
}

/// Request body for an OpenAI-compatible chat completion (reasoning models take a different
/// set of parameters).
pub(super) fn openai_request_body(
    base_url: &str,
    model_id: &str,
    request: &ChatRequest,
) -> Result<Value, String> {
    let serialized_messages: Vec<Value> = request
        .messages
        .iter()
        .map(|message| message_with_reasoning(message, model_id))
        .collect::<Result<_, _>>()?;

    let lower_model = model_id.to_ascii_lowercase();
    let is_openai_reasoning = ["o1", "o3", "o4", "gpt-5"]
        .iter()
        .any(|family| lower_model.starts_with(family))
        && !lower_model.contains("-chat");

    let mut body = json!({
        "model": model_id,
        "messages": serialized_messages,
        "stream": true,
    });
    if tells_usage_when_asked(base_url) {
        body["stream_options"] = json!({ "include_usage": true });
    }

    if !is_openai_reasoning {
        body["temperature"] = json!(request.temperature);
        if let Some(top_p) = request.top_p {
            body["top_p"] = json!(top_p);
        }
    }
    if let Some(max_tokens) = request.max_tokens.filter(|&v| v > 0) {
        if is_openai_reasoning {
            body["max_completion_tokens"] = json!(max_tokens);
        } else {
            body["max_tokens"] = json!(max_tokens);
        }
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools);
        body["tool_choice"] = json!("auto");
    }
    if let Some(trimmed) =
        super::super::normalize_reasoning_effort(request.reasoning_effort.as_deref())
    {
        if matches!(trimmed, "low" | "medium" | "high") && is_openai_reasoning {
            body["reasoning_effort"] = json!(trimmed);
        } else if trimmed == "off"
            && lower_model.starts_with("deepseek-v4")
            && (base_url.starts_with("https://opencode.ai/")
                || base_url.starts_with("https://api.deepseek.com/"))
        {
            body["thinking"] = json!({"type": "disabled"});
        }
    }
    Ok(body)
}

/// Everything accumulated while an OpenAI-style SSE stream is read.
#[derive(Default)]
pub(super) struct OpenAiStreamState {
    full_content: String,
    generated_bytes: usize,
    finish_reason: Option<String>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    tool_calls_map: BTreeMap<usize, ToolCall>,
    reasoning_text: String,
    reasoning_details: Vec<Value>,
}

impl OpenAiStreamState {
    /// Applies one parsed `data:` event.
    fn apply_chunk<F>(&mut self, parsed: &Value, on_token: &mut F) -> Result<(), String>
    where
        F: FnMut(bool, &str),
    {
        if parsed.get("error").is_some_and(|e| !e.is_null()) {
            return Err("Cloud provider returned a streaming error".into());
        }
        if let Some(usage) = parsed.get("usage") {
            self.prompt_tokens = usage
                .get("prompt_tokens")
                .and_then(Value::as_u64)
                .or(self.prompt_tokens);
            self.completion_tokens = usage
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .or(self.completion_tokens);
        }
        let Some(choice) = parsed
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
        else {
            return Ok(());
        };

        if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
            self.finish_reason = Some(fr.to_string());
        }

        let Some(delta) = choice.get("delta") else {
            return Ok(());
        };
        if let Some(text) = delta.get("reasoning_content").and_then(Value::as_str) {
            self.reasoning_text.push_str(text);
        }
        for detail in delta["reasoning_details"].as_array().into_iter().flatten() {
            self.add_reasoning_detail(detail)?;
        }
        if let Some(reason_tok) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(|v| v.as_str())
        {
            if !reason_tok.is_empty() {
                charge_cloud_output(&mut self.generated_bytes, reason_tok.len())?;
                on_token(true, reason_tok);
            }
        }
        if let Some(tok) = delta.get("content").and_then(|v| v.as_str()) {
            if !tok.is_empty() {
                charge_cloud_output(&mut self.generated_bytes, tok.len())?;
                self.full_content.push_str(tok);
                on_token(false, tok);
            }
        }
        if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for (fallback_idx, tc) in tcs.iter().enumerate() {
                self.apply_tool_call_delta(tc, fallback_idx)?;
            }
        }
        Ok(())
    }

    /// The details arrive in pieces: those of the same index are one.
    fn add_reasoning_detail(&mut self, piece: &Value) -> Result<(), String> {
        charge_cloud_output(&mut self.generated_bytes, piece.to_string().len())?;
        let same = |detail: &&mut Value| {
            detail["index"] == piece["index"] && detail["type"] == piece["type"]
        };
        let Some(detail) = self.reasoning_details.iter_mut().rev().find(same) else {
            self.reasoning_details.push(piece.clone());
            return Ok(());
        };
        for (field, value) in piece.as_object().into_iter().flatten() {
            let grows = matches!(field.as_str(), "text" | "summary" | "data");
            match (&mut detail[field], value) {
                (Value::String(so_far), Value::String(more)) if grows => so_far.push_str(more),
                (_, Value::Null) => {}
                (kept, value) => *kept = value.clone(),
            }
        }
        Ok(())
    }

    fn reasoning(&mut self, model_id: &str) -> Option<Reasoning> {
        let (kind, value) = if !self.reasoning_details.is_empty() {
            let details = std::mem::take(&mut self.reasoning_details);
            (ReasoningKind::Details, Value::Array(details))
        } else if !self.reasoning_text.is_empty() {
            (ReasoningKind::Text, json!(self.reasoning_text))
        } else {
            return None;
        };
        Some(Reasoning {
            model: model_id.to_string(),
            kind,
            value,
        })
    }

    fn apply_tool_call_delta(&mut self, tc: &Value, fallback_idx: usize) -> Result<(), String> {
        let idx = tc
            .get("index")
            .and_then(|v| v.as_u64())
            .unwrap_or(fallback_idx as u64);
        if idx >= MAX_CLOUD_TOOL_CALLS as u64 {
            return Err("Cloud tool call index exceeds limit".into());
        }
        let idx = idx as usize;
        let entry = self.tool_calls_map.entry(idx).or_insert_with(|| ToolCall {
            id: format!("call_{idx}"),
            call_type: "function".to_string(),
            function: ToolCallFunction {
                name: String::new(),
                arguments: String::new(),
            },
        });
        if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
            if !id.is_empty() {
                if id.len() > 256 {
                    return Err("Tool call ID exceeds size limit".into());
                }
                charge_cloud_output(&mut self.generated_bytes, id.len())?;
                entry.id = id.to_string();
            }
        }
        if let Some(func) = tc.get("function") {
            if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                if name.len() > 256usize.saturating_sub(entry.function.name.len()) {
                    return Err("Tool name exceeds size limit".into());
                }
                charge_cloud_output(&mut self.generated_bytes, name.len())?;
                entry.function.name.push_str(name);
            }
            if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                if args.len() > (1024usize * 1024).saturating_sub(entry.function.arguments.len()) {
                    return Err("Tool arguments exceed size limit".into());
                }
                charge_cloud_output(&mut self.generated_bytes, args.len())?;
                entry.function.arguments.push_str(args);
            }
        }
        Ok(())
    }

    /// Checks the stream ended cleanly, records usage and builds the response.
    fn finish(
        mut self,
        base_url: &str,
        model_id: &str,
        received_done: bool,
        has_partial_line: bool,
    ) -> Result<ChatResponse, ModelError> {
        if !received_done && (self.finish_reason.is_none() || has_partial_line) {
            return Err("Cloud stream ended before completion".into());
        }
        if self.finish_reason.as_deref() == Some("length") {
            self.tool_calls_map.clear();
        }
        if (self.finish_reason.as_deref() == Some("tool_calls")) != !self.tool_calls_map.is_empty()
        {
            return Err("Cloud stream returned incomplete tool calls".into());
        }
        validate_completed_tool_calls(&self.tool_calls_map)?;
        record_stream_usage(
            base_url,
            model_id,
            self.prompt_tokens,
            self.completion_tokens,
            self.generated_bytes,
        );
        let reasoning = self.reasoning(model_id);
        Ok(ChatResponse {
            tokens_per_second: None,
            prefill_ms: None,
            generation_ms: None,
            prompt_tokens: self.prompt_tokens,
            content: self.full_content,
            tool_calls: self.tool_calls_map.into_values().collect(),
            finish_reason: self.finish_reason,
            reasoning,
        })
    }
}

pub(super) async fn stream_openai_compat<F>(
    base_url: &str,
    api_key: &str,
    model_id: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_token: F,
) -> Result<ChatResponse, ModelError>
where
    F: FnMut(bool, &str),
{
    let url = openai_chat_url(base_url);
    let body = openai_request_body(base_url, model_id, &request)?;

    let client = provider_client(base_url)?
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let mut req_builder = client
        .post(&url)
        .header("content-type", "application/json")
        .header("HTTP-Referer", "https://github.com/loors")
        .header("X-Title", "Loors");
    if !api_key.is_empty() {
        req_builder = req_builder.bearer_auth(api_key);
    }

    let resp = cloud_wait(req_builder.json(&body).send(), cancel)
        .await?
        .map_err(|e| {
            ModelError::Unavailable(format!("Could not connect to the API ({url}): {e}"))
        })?;

    if !resp.status().is_success() {
        let status = resp.status();
        let wait = retry_after(resp.headers());
        let reason = cloud_wait(super::anthropic::rejection_reason(resp), cancel).await?;
        return Err(ModelError::from_status(
            status.as_u16(),
            format!("API error {status} ({model_id}){reason}"),
            wait,
        ));
    }
    super::usage::record_rate_limits(resp.headers());

    let mut state = OpenAiStreamState::default();
    let mut received_done = false;
    let has_partial_line = read_sse(resp, cancel, "API", |data| {
        if data == "[DONE]" {
            received_done = true;
            return Ok(true);
        }
        let parsed =
            serde_json::from_str::<Value>(data).map_err(|_| "Invalid JSON in cloud SSE event")?;
        state.apply_chunk(&parsed, &mut on_token)?;
        Ok(false)
    })
    .await?;
    state.finish(base_url, model_id, received_done, has_partial_line)
}
