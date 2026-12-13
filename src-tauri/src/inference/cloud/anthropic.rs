use super::*;

pub(super) fn build_anthropic_messages(
    messages: &[ChatMessage],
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

/// Request body for the Messages API, with the extended-thinking budget worked out from the
/// requested reasoning effort and the output limit.
pub(super) fn anthropic_request_body(
    model_id: &str,
    request: &ChatRequest,
) -> Result<Value, String> {
    let (system_prompt, messages) = build_anthropic_messages(&request.messages)?;
    let explicit_limit = request.max_tokens.filter(|&v| v > 0);
    let mut max_tokens = explicit_limit.unwrap_or(8192);

    let thinking_budget = super::super::normalize_reasoning_effort(
        request.reasoning_effort.as_deref(),
    )
    .and_then(|eff| match eff {
        "low" => Some(1024u32),
        "medium" => Some(4096u32),
        "high" => Some(10240u32),
        _ => None,
    });

    let thinking_budget = if let Some(limit) = explicit_limit {
        thinking_budget
            .map(|budget| budget.min(limit.saturating_sub(1)))
            .filter(|&budget| budget >= 1024)
    } else {
        if let Some(budget) = thinking_budget {
            max_tokens = max_tokens.max(budget + 4096);
        }
        thinking_budget
    };

    let mut body = json!({
        "model": model_id,
        "max_tokens": max_tokens,
        "messages": messages,
        "stream": true,
    });

    if !system_prompt.is_empty() {
        body["system"] = json!(system_prompt);
    }
    if let Some(budget) = thinking_budget {
        body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
    } else {
        body["temperature"] = json!(request.temperature);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(convert_tools_to_anthropic(&request.tools));
    }
    Ok(body)
}

/// Everything accumulated while an Anthropic SSE stream is read.
#[derive(Default)]
pub(super) struct AnthropicStreamState {
    full_content: String,
    generated_bytes: usize,
    finish_reason: Option<String>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    tool_calls_map: BTreeMap<usize, ToolCall>,
    received_stop: bool,
    open_tool_blocks: std::collections::HashSet<usize>,
}

impl AnthropicStreamState {
    /// Applies one SSE event. `Ok(true)` means the message is complete.
    fn apply_event<F>(&mut self, parsed: &Value, on_token: &mut F) -> Result<bool, String>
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
                    on_token(false, txt);
                }
            }
            "thinking_delta" => {
                if let Some(txt) = delta.get("thinking").and_then(|v| v.as_str()) {
                    charge_cloud_output(&mut self.generated_bytes, txt.len())?;
                    on_token(true, txt);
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

    /// Checks the stream ended cleanly, records usage and builds the response.
    fn finish(mut self, base_url: &str, model_id: &str) -> Result<ChatResponse, String> {
        if self.finish_reason.as_deref() == Some("max_tokens") {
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
        let is_local_endpoint = reqwest::Url::parse(base_url)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| matches!(h, "localhost" | "127.0.0.1" | "::1" | "[::1]"))
            })
            .unwrap_or(false);
        let cost_model = if is_local_endpoint { "local" } else { model_id };
        let recorded_completion = self
            .completion_tokens
            .unwrap_or_else(|| (self.generated_bytes as u64).div_ceil(4));
        super::super::record_inference_usage(
            cost_model,
            self.prompt_tokens.unwrap_or(0),
            recorded_completion,
        );
        super::usage::record_tokens(self.prompt_tokens.unwrap_or(0), recorded_completion);
        Ok(ChatResponse {
            tokens_per_second: None,
            prefill_ms: None,
            generation_ms: None,
            prompt_tokens: self.prompt_tokens,
            content: self.full_content,
            tool_calls: self.tool_calls_map.into_values().collect(),
            finish_reason: self.finish_reason,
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
) -> Result<ChatResponse, String>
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
    .map_err(|e| format!("Could not connect to Anthropic ({url}): {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(format!(
            "Anthropic API error {status} ({model_id}){}",
            retry_after_note(resp.headers())
        ));
    }
    super::usage::record_rate_limits(resp.headers());

    let mut stream = resp.bytes_stream();
    let mut sse_buf = Vec::new();
    let mut received_bytes = 0usize;
    let mut state = AnthropicStreamState::default();
    'stream: while let Some(chunk_res) = cloud_wait(stream.next(), cancel).await? {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err("__CANCELLED__".to_string());
        }
        let chunk = chunk_res.map_err(|e| format!("Could not read the Anthropic stream: {e}"))?;
        received_bytes = received_bytes
            .checked_add(chunk.len())
            .ok_or("Provider stream size overflow")?;
        if received_bytes > 32 * 1024 * 1024 {
            return Err("Provider stream exceeds size limit".into());
        }
        for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
            append_cloud_sse(&mut sse_buf, piece)?;
            if !piece.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut sse_buf);
            let line = std::str::from_utf8(&raw)
                .map_err(|_| "Invalid UTF-8 in cloud SSE stream")?
                .trim();

            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data.is_empty() {
                continue;
            }
            let parsed = serde_json::from_str::<Value>(data)
                .map_err(|_| "Invalid JSON in Anthropic SSE event")?;
            if state.apply_event(&parsed, &mut on_token)? {
                break 'stream;
            }
        }
    }
    state.finish(base_url, model_id)
}
