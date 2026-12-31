//! The Anthropic Messages API.

use super::*;
use crate::inference::ModelError;

pub(super) fn build_anthropic_messages(
    messages: &[ChatMessage],
    model_id: &str,
) -> Result<(String, Vec<Value>), String> {
    let mut system_parts: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();

    for msg in messages {
        match msg.role.as_str() {
            "system" => {
                if let Some(ref txt) = msg.content {
                    if !txt.trim().is_empty() {
                        system_parts.push(txt.clone());
                    }
                }
            }
            "tool" => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": msg.tool_call_id.clone().unwrap_or_else(|| "tool_0".to_string()),
                    "content": msg.content.clone().unwrap_or_default(),
                });
                // Merge consecutive tool_result blocks into the same user message (Anthropic requirement)
                let merged = if let Some(last) = out.last_mut() {
                    if last.get("role").and_then(|r| r.as_str()) == Some("user") {
                        if let Some(arr) = last.get_mut("content").and_then(|c| c.as_array_mut()) {
                            if arr
                                .first()
                                .and_then(|b| b.get("type"))
                                .and_then(|t| t.as_str())
                                == Some("tool_result")
                            {
                                arr.push(block.clone());
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !merged {
                    out.push(json!({
                        "role": "user",
                        "content": [block],
                    }));
                }
            }
            "assistant" => {
                if let Some(blocks) = untouched_blocks(msg, model_id) {
                    out.push(json!({ "role": "assistant", "content": blocks }));
                    continue;
                }
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(ref txt) = msg.content {
                    if !txt.is_empty() {
                        blocks.push(json!({ "type": "text", "text": txt }));
                    }
                }
                if let Some(ref tcs) = msg.tool_calls {
                    for tc in tcs {
                        let input: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.function.name,
                            "input": input,
                        }));
                    }
                }
                if !blocks.is_empty() {
                    out.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            _ => {
                let mut blocks: Vec<Value> = Vec::new();
                for img_path in &msg.image_paths {
                    let (mime, bytes) = super::super::read_image_attachment(img_path)?;
                    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                    blocks.push(json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": mime, "data": b64 }
                    }));
                }
                if let Some(ref txt) = msg.content {
                    blocks.push(json!({ "type": "text", "text": txt }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                out.push(json!({ "role": "user", "content": blocks }));
            }
        }
    }

    Ok((system_parts.join("\n\n"), out))
}

/// The message exactly as this model wrote it, with its reasoning, while its calls are the same.
fn untouched_blocks<'a>(message: &'a ChatMessage, model_id: &str) -> Option<&'a Value> {
    let blocks = message
        .reasoning
        .as_ref()?
        .for_model(model_id, ReasoningKind::Blocks)?;
    let written = blocks
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "tool_use")
        .map(|block| block["id"].as_str().unwrap_or_default());
    let called = message.tool_calls.iter().flatten().map(|c| c.id.as_str());
    written.eq(called).then_some(blocks)
}

pub(super) fn convert_tools_to_anthropic(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|t| {
            let func = t.get("function")?;
            let name = func.get("name")?.as_str()?;
            let description = func
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or("");
            let schema = func
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(json!({
                "name": name,
                "description": description,
                "input_schema": schema,
            }))
        })
        .collect()
}

pub(super) fn anthropic_messages_url(base_url: &str) -> String {
    if base_url.ends_with("/messages") {
        base_url.to_string()
    } else if base_url.ends_with("/v1") {
        format!("{base_url}/messages")
    } else {
        format!("{base_url}/v1/messages")
    }
}

/// Request body for the Messages API, in the form the model accepts.
pub(super) fn anthropic_request_body(
    model_id: &str,
    request: &ChatRequest,
) -> Result<Value, String> {
    let (system_prompt, messages) = build_anthropic_messages(&request.messages, model_id)?;
    let settings = model_settings(
        model_id,
        super::super::normalize_reasoning_effort(request.reasoning_effort.as_deref()),
        request.max_tokens.filter(|&v| v > 0),
        request.temperature,
    );

    let mut body = json!({
        "model": model_id,
        "max_tokens": settings.max_tokens,
        "messages": messages,
        "stream": true,
    });

    if !system_prompt.is_empty() {
        body["system"] = json!(system_prompt);
    }
    if let Some(thinking) = settings.thinking {
        body["thinking"] = thinking;
    }
    if let Some(effort) = settings.effort {
        body["output_config"] = json!({ "effort": effort });
    }
    if let Some(temperature) = settings.temperature {
        body["temperature"] = json!(temperature);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(convert_tools_to_anthropic(&request.tools));
        // Other models behind this API may not know the marks.
        if claude_version(model_id).is_some() {
            mark_cached_prefix(&mut body);
        }
    }
    Ok(body)
}

/// What the API says was wrong with a request, as a suffix for the error. Limits and server
/// failures are told by their status alone, which decides whether the call is repeated.
pub(super) async fn rejection_reason(response: reqwest::Response) -> String {
    let status = response.status();
    if !status.is_client_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return String::new();
    }
    let read = bounded_provider_json(response, 64 * 1024);
    let Ok(Ok(body)) = tokio::time::timeout(Duration::from_secs(5), read).await else {
        return String::new();
    };
    let error = &body["error"];
    let said = [&error["message"], error, &body["message"], &body["detail"]];
    let mut reasons = said.into_iter().map(reason_suffix);
    reasons
        .find(|reason| !reason.is_empty())
        .unwrap_or_default()
}

/// A text from the API as the end of an error message, in one line of at most 400 characters.
fn reason_suffix(text: &Value) -> String {
    let words = text.as_str().unwrap_or_default().split_whitespace();
    let line = words.collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return String::new();
    }
    format!(": {}", line.chars().take(400).collect::<String>())
}

/// Blocks of one answer that are kept to be sent back.
const MAX_ANSWER_BLOCKS: usize = 512;

/// Everything accumulated while an Anthropic SSE stream is read.
#[derive(Default)]
pub(super) struct AnthropicStreamState {
    full_content: String,
    generated_bytes: usize,
    finish_reason: Option<String>,
    /// Why Claude declined, when it did and the API says so.
    refusal: String,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    tool_calls_map: BTreeMap<usize, ToolCall>,
    /// Every block as it came, to send them back untouched.
    blocks: BTreeMap<usize, Value>,
    received_stop: bool,
    open_tool_blocks: std::collections::HashSet<usize>,
}

impl AnthropicStreamState {
    /// Applies one SSE event. `Ok(true)` means the message is complete.
    fn apply_event<F>(&mut self, parsed: &Value, on_token: &mut F) -> Result<bool, ModelError>
    where
        F: FnMut(bool, &str),
    {
        let ev_type = parsed.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ev_type {
            "message_start" => self.on_message_start(parsed),
            "content_block_start" => self.on_block_start(parsed)?,
            "content_block_delta" => self.on_block_delta(parsed, on_token)?,
            "content_block_stop" => {
                if let Some(index) = parsed.get("index").and_then(Value::as_u64) {
                    self.open_tool_blocks.remove(&(index as usize));
                }
            }
            "message_stop" => {
                self.received_stop = true;
                return Ok(true);
            }
            "message_delta" => {
                if let Some(sr) = parsed
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(|v| v.as_str())
                {
                    self.finish_reason = Some(sr.to_string());
                    self.refusal = reason_suffix(&parsed["delta"]["stop_details"]["explanation"]);
                }
                if let Some(out) = parsed
                    .get("usage")
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                {
                    self.completion_tokens = Some(out);
                }
            }
            "error" => {
                return Err("Anthropic provider reported a streaming error".into());
            }
            _ => {}
        }
        Ok(false)
    }

    fn on_message_start(&mut self, parsed: &Value) {
        let Some(usage) = parsed.get("message").and_then(|m| m.get("usage")) else {
            return;
        };
        let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let total = count("input_tokens")
            .saturating_add(count("cache_read_input_tokens"))
            .saturating_add(count("cache_creation_input_tokens"));
        if total > 0 {
            self.prompt_tokens = Some(total);
        }
        if let Some(out) = usage
            .get("output_tokens")
            .and_then(Value::as_u64)
            .filter(|&n| n > 0)
        {
            self.completion_tokens = Some(out);
        }
    }

    fn on_block_start(&mut self, parsed: &Value) -> Result<(), String> {
        let idx = parsed.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let Some(block) = parsed.get("content_block") else {
            return Ok(());
        };
        if self.blocks.len() < MAX_ANSWER_BLOCKS {
            charge_cloud_output(
                &mut self.generated_bytes,
                block["data"].as_str().map_or(0, str::len),
            )?;
            self.blocks.insert(idx, block.clone());
        }
        if block.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
            return Ok(());
        }
        let id = block
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("tool_0")
            .to_string();
        let name = block
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if self.tool_calls_map.len() >= MAX_CLOUD_TOOL_CALLS {
            return Err("Too many Anthropic tool calls".into());
        }
        if name.is_empty() || name.len() > 256 || id.is_empty() || id.len() > 256 {
            return Err("Invalid Anthropic tool identity".into());
        }
        charge_cloud_output(&mut self.generated_bytes, id.len())?;
        charge_cloud_output(&mut self.generated_bytes, name.len())?;
        if self.tool_calls_map.contains_key(&idx) || !self.open_tool_blocks.insert(idx) {
            return Err("Duplicate Anthropic tool block".into());
        }
        self.tool_calls_map.insert(
            idx,
            ToolCall {
                id,
                call_type: "function".to_string(),
                function: ToolCallFunction {
                    name,
                    arguments: String::new(),
                },
            },
        );
        Ok(())
    }

    fn on_block_delta<F>(&mut self, parsed: &Value, on_token: &mut F) -> Result<(), String>
    where
        F: FnMut(bool, &str),
    {
        let idx = parsed.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let Some(delta) = parsed.get("delta") else {
            return Ok(());
        };
        let d_type = delta.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match d_type {
            "text_delta" => {
                if let Some(txt) = delta.get("text").and_then(|v| v.as_str()) {
                    charge_cloud_output(&mut self.generated_bytes, txt.len())?;
                    self.full_content.push_str(txt);
                    self.extend_block(idx, "text", txt);
                    on_token(false, txt);
                }
            }
            "thinking_delta" => {
                if let Some(txt) = delta.get("thinking").and_then(|v| v.as_str()) {
                    charge_cloud_output(&mut self.generated_bytes, txt.len())?;
                    self.extend_block(idx, "thinking", txt);
                    on_token(true, txt);
                }
            }
            "signature_delta" => {
                if let Some(signature) = delta.get("signature").and_then(Value::as_str) {
                    charge_cloud_output(&mut self.generated_bytes, signature.len())?;
                    self.extend_block(idx, "signature", signature);
                }
            }
            "input_json_delta" => {
                if let Some(partial) = delta.get("partial_json").and_then(|v| v.as_str()) {
                    if !self.open_tool_blocks.contains(&idx) {
                        return Err("Unexpected Anthropic tool input delta".into());
                    }
                    if let Some(tc) = self.tool_calls_map.get_mut(&idx) {
                        if partial.len()
                            > (1024usize * 1024).saturating_sub(tc.function.arguments.len())
                        {
                            return Err("Tool arguments exceed size limit".into());
                        }
                        charge_cloud_output(&mut self.generated_bytes, partial.len())?;
                        tc.function.arguments.push_str(partial);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn extend_block(&mut self, index: usize, field: &str, text: &str) {
        let Some(Value::Object(block)) = self.blocks.get_mut(&index) else {
            return;
        };
        match block.get_mut(field) {
            Some(Value::String(so_far)) => so_far.push_str(text),
            _ => {
                block.insert(field.into(), json!(text));
            }
        }
    }

    /// The whole answer in its order, when the model reasoned: it is asked back untouched.
    fn reasoning(&mut self, model_id: &str) -> Option<Reasoning> {
        let blocks = std::mem::take(&mut self.blocks);
        let reasoned = |block: &Value| {
            matches!(
                block["type"].as_str(),
                Some("thinking" | "redacted_thinking")
            )
        };
        if !blocks.values().any(reasoned) {
            return None;
        }
        let mut content = Vec::new();
        for (index, mut block) in blocks {
            if let Some(call) = self.tool_calls_map.get(&index) {
                block["input"] = serde_json::from_str(&call.function.arguments).ok()?;
            }
            // The API rejects an empty text.
            if block["type"] != "text" || block["text"].as_str() != Some("") {
                content.push(block);
            }
        }
        Some(Reasoning {
            model: model_id.to_string(),
            kind: ReasoningKind::Blocks,
            value: Value::Array(content),
        })
    }

    /// Checks the stream ended cleanly, records usage and builds the response.
    fn finish(mut self, base_url: &str, model_id: &str) -> Result<ChatResponse, ModelError> {
        // A declined answer is not to be used, not even the tool calls already written, and asking
        // again gets the same reply. It is billed like any other.
        if self.received_stop && self.finish_reason.as_deref() == Some("refusal") {
            record_stream_usage(
                base_url,
                model_id,
                self.prompt_tokens,
                self.completion_tokens,
                self.generated_bytes,
            );
            return Err(format!(
                "Claude declined to answer this request ({model_id}){}",
                self.refusal
            )
            .into());
        }
        if matches!(
            self.finish_reason.as_deref(),
            Some("max_tokens" | "model_context_window_exceeded")
        ) {
            self.finish_reason = Some("length".into());
            self.open_tool_blocks.clear();
            self.tool_calls_map.clear();
        }
        if !self.received_stop
            || self.finish_reason.is_none()
            || !self.open_tool_blocks.is_empty()
            || ((self.finish_reason.as_deref() == Some("tool_use"))
                != !self.tool_calls_map.is_empty())
        {
            return Err("Anthropic stream ended before completion".into());
        }
        if self.finish_reason.as_deref() == Some("tool_use") {
            self.finish_reason = Some("tool_calls".into());
        }
        for tc in self.tool_calls_map.values_mut() {
            if tc.function.arguments.trim().is_empty() {
                tc.function.arguments = "{}".to_string();
            }
        }

        validate_completed_tool_calls(&self.tool_calls_map)?;
        record_stream_usage(
            base_url,
            model_id,
            self.prompt_tokens,
            self.completion_tokens,
            self.generated_bytes,
        );
        let cut = self.finish_reason.as_deref() == Some("length");
        let reasoning = if cut { None } else { self.reasoning(model_id) };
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

pub(super) async fn stream_anthropic<F>(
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
    let url = anthropic_messages_url(base_url);
    let body = anthropic_request_body(model_id, &request)?;

    let client = provider_client(base_url)?
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

    let resp = cloud_wait(
        client
            .post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body)
            .send(),
        cancel,
    )
    .await?
    .map_err(|e| ModelError::Unavailable(format!("Could not connect to Anthropic ({url}): {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let wait = super::retry::retry_after(resp.headers());
        let reason = cloud_wait(rejection_reason(resp), cancel).await?;
        return Err(ModelError::from_status(
            status.as_u16(),
            format!("Anthropic API error {status} ({model_id}): {reason}"),
            wait,
        ));
    }
    super::usage::record_rate_limits(resp.headers());

    let mut state = AnthropicStreamState::default();
    read_sse(resp, cancel, "Anthropic", |data| {
        let parsed = serde_json::from_str::<Value>(data)
            .map_err(|_| "Invalid JSON in Anthropic SSE event")?;
        state.apply_event(&parsed, &mut on_token)
    })
    .await?;
    state.finish(base_url, model_id)
}
