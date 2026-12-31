//! Requests paid with the user's ChatGPT plan: OpenAI's Responses API with the access token of
//! Sign in with ChatGPT. The plan route takes the history in every request (`store: false`),
//! always streams, and refuses sampling settings and system-role items.

use super::chatgpt_auth::forget_access_token;
use super::*;
use crate::inference::{ModelError, ToolCall};

pub(super) const RESPONSES_URL: &str = "https://api.openai.com/v1/responses";
const MODELS_URL: &str = "https://api.openai.com/v1/models";

/// Usage of the plan is not billed per token: recorded under this prefix, priced at zero.
pub(super) const PLAN_COST_PREFIX: &str = "chatgpt-plan/";

/// The plan route said no to giving the reasoning: it is not asked again in this run.
static REASONING_REFUSED: AtomicBool = AtomicBool::new(false);

fn user_content(message: &ChatMessage) -> Result<Value, String> {
    let text = message.content.clone().unwrap_or_default();
    if message.image_paths.is_empty() {
        return Ok(json!(text));
    }
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(json!({ "type": "input_text", "text": text }));
    }
    for path in &message.image_paths {
        let (mime, bytes) = super::super::read_image_attachment(path)?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        parts.push(
            json!({ "type": "input_image", "image_url": format!("data:{mime};base64,{b64}") }),
        );
    }
    Ok(Value::Array(parts))
}

/// Body of a Responses request for the plan route.
pub(super) fn responses_body(model_id: &str, request: &ChatRequest) -> Result<Value, String> {
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    for message in &request.messages {
        match message.role.as_str() {
            // System-role items are refused on this route: they become the instructions.
            "system" | "developer" => {
                if let Some(text) = message.content.as_deref().filter(|t| !t.trim().is_empty()) {
                    instructions.push(text.to_string());
                }
            }
            "assistant" => {
                let reasoning = message.reasoning.as_ref();
                if let Some(Value::Array(items)) =
                    reasoning.and_then(|r| r.for_model(model_id, ReasoningKind::Items))
                {
                    input.extend(items.iter().cloned());
                }
                if let Some(text) = message.content.as_deref().filter(|t| !t.is_empty()) {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                for call in message.tool_calls.iter().flatten() {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "name": call.function.name,
                        "arguments": call.function.arguments,
                    }));
                }
            }
            "tool" => input.push(json!({
                "type": "function_call_output",
                "call_id": message.tool_call_id.clone().unwrap_or_default(),
                "output": message.content.clone().unwrap_or_default(),
            })),
            _ => input.push(json!({ "role": "user", "content": user_content(message)? })),
        }
    }
    let mut body = json!({
        "model": model_id,
        "input": input,
        "store": false,
        "stream": true,
    });
    // Nothing is stored there, so the reasoning travels with the conversation, encrypted.
    if !REASONING_REFUSED.load(Ordering::Relaxed) {
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    if !instructions.is_empty() {
        body["instructions"] = json!(instructions.join("\n\n"));
    }
    let tools: Vec<Value> = request
        .tools
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function")?;
            let mut out = json!({
                "type": "function",
                "name": function.get("name")?,
                "parameters": function.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                // Loors' schemas are not written for strict mode.
                "strict": false,
            });
            if let Some(description) = function.get("description") {
                out["description"] = description.clone();
            }
            Some(out)
        })
        .collect();
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        body["tool_choice"] = json!("auto");
    }
    if let Some(effort) =
        super::super::normalize_reasoning_effort(request.reasoning_effort.as_deref())
            .filter(|e| matches!(*e, "low" | "medium" | "high"))
    {
        body["reasoning"] = json!({ "effort": effort });
    }
    Ok(body)
}

/// How every message about a spent ChatGPT plan starts. Its limits renew by themselves.
pub const PLAN_LIMIT_REACHED: &str = "The ChatGPT plan limit for Loors has been reached";

/// A plan error as the user should read it.
pub(super) fn plan_error(
    status: Option<u16>,
    code: &str,
    message: &str,
    param: &str,
    retry_after: Option<u64>,
) -> ModelError {
    match code {
        "subscription_sharing_usage_limit_exceeded" => ModelError::UsageLimit(format!("{PLAN_LIMIT_REACHED} (the app's weekly cap, the five-hour window on Plus, or the plan itself). See https://chatgpt.com/settings/usage.")),
        "subscription_sharing_user_not_eligible" => "This ChatGPT account cannot use its plan in other apps (it needs Plus or Pro, and a workspace that allows it).".into(),
        "subscription_sharing_invalid_user" => "ChatGPT did not accept the sign-in. If you disconnected Loors in ChatGPT, sign in again under Models -> APIs / Cloud -> ChatGPT.".into(),
        "subscription_sharing_unsupported_capability" => format!("The ChatGPT plan does not support part of this request ({}).", if param.is_empty() { message } else { param }).into(),
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => {
            ModelError::Unavailable(format!("ChatGPT plan usage is temporarily unavailable ({code})."))
        }
        _ => {
            let detail = if message.is_empty() { code } else { message };
            let error = match status {
                Some(status) => ModelError::from_status(status, format!("API error {status} (ChatGPT plan): {detail}"), retry_after),
                None => ModelError::Failed(format!("ChatGPT plan request failed: {detail}")),
            };
            match error {
                ModelError::Failed(message) if is_limit_code(code) => ModelError::UsageLimit(message),
                error => error,
            }
        }
    }
}

/// Whether OpenAI's error code speaks of a limit of the account.
fn is_limit_code(code: &str) -> bool {
    ["usage_limit", "rate_limit", "quota"]
        .iter()
        .any(|limit| code.contains(limit))
}

fn error_parts(value: &Value) -> (String, String, String) {
    let error = value.get("error").unwrap_or(value);
    let text = |key: &str| {
        error
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let message = if text("message").is_empty() {
        value
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    } else {
        text("message")
    };
    (text("code"), message, text("param"))
}

#[derive(Default)]
pub(super) struct ResponsesStreamState {
    content: String,
    generated_bytes: usize,
    tool_calls: BTreeMap<usize, ToolCall>,
    reasoning_items: Vec<Value>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    completed: bool,
    truncated: bool,
}

impl ResponsesStreamState {
    pub(super) fn apply_event<F>(
        &mut self,
        event: &Value,
        on_token: &mut F,
    ) -> Result<(), ModelError>
    where
        F: FnMut(bool, &str),
    {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let delta = || {
            event
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        match kind {
            "response.output_text.delta" => {
                let text = delta();
                if !text.is_empty() {
                    charge_cloud_output(&mut self.generated_bytes, text.len())?;
                    self.content.push_str(text);
                    on_token(false, text);
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let text = delta();
                if !text.is_empty() {
                    charge_cloud_output(&mut self.generated_bytes, text.len())?;
                    on_token(true, text);
                }
            }
            "response.output_item.done" => {
                let Some(item) = event.get("item") else {
                    return Ok(());
                };
                if item["type"] == "reasoning" && item["encrypted_content"].is_string() {
                    charge_cloud_output(&mut self.generated_bytes, item.to_string().len())?;
                    self.reasoning_items.push(json!({
                        "type": "reasoning",
                        "id": item["id"],
                        "summary": item.get("summary").cloned().unwrap_or_else(|| json!([])),
                        "encrypted_content": item["encrypted_content"],
                    }));
                }
                if item.get("type").and_then(Value::as_str) != Some("function_call") {
                    return Ok(());
                }
                if self.tool_calls.len() >= MAX_CLOUD_TOOL_CALLS {
                    return Err("Cloud tool call count exceeds limit".into());
                }
                let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
                let arguments = field("arguments");
                charge_cloud_output(&mut self.generated_bytes, arguments.len())?;
                let index = self.tool_calls.len();
                self.tool_calls.insert(
                    index,
                    ToolCall {
                        id: field("call_id").to_string(),
                        call_type: "function".into(),
                        function: crate::inference::ToolCallFunction {
                            name: field("name").to_string(),
                            arguments: if arguments.trim().is_empty() {
                                "{}".into()
                            } else {
                                arguments.to_string()
                            },
                        },
                    },
                );
            }
            "response.completed" | "response.incomplete" => {
                let response = event.get("response");
                if let Some(usage) = response.and_then(|r| r.get("usage")) {
                    self.input_tokens = usage.get("input_tokens").and_then(Value::as_u64);
                    self.output_tokens = usage.get("output_tokens").and_then(Value::as_u64);
                }
                if kind == "response.incomplete" {
                    let reason = response
                        .and_then(|r| r.pointer("/incomplete_details/reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    if reason != "max_output_tokens" {
                        return Err(format!("ChatGPT stopped the answer early ({reason}).").into());
                    }
                    self.truncated = true;
                }
                self.completed = true;
            }
            "response.failed" => {
                let (code, message, param) =
                    event.get("response").map(error_parts).unwrap_or_default();
                return Err(plan_error(None, &code, &message, &param, None));
            }
            "error" => {
                let (code, message, param) = error_parts(event);
                return Err(plan_error(None, &code, &message, &param, None));
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn finish(mut self, model_id: &str) -> Result<ChatResponse, ModelError> {
        if !self.completed {
            return Err("Cloud stream ended before completion".into());
        }
        if self.truncated {
            self.tool_calls.clear();
        }
        validate_completed_tool_calls(&self.tool_calls)?;
        let output = self
            .output_tokens
            .unwrap_or_else(|| (self.generated_bytes as u64).div_ceil(4));
        super::super::record_inference_usage(
            &format!("{PLAN_COST_PREFIX}{model_id}"),
            self.input_tokens.unwrap_or(0),
            output,
        );
        super::usage::record_tokens(self.input_tokens.unwrap_or(0), output);
        let finish_reason = if self.truncated {
            "length"
        } else if self.tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        Ok(ChatResponse {
            tokens_per_second: None,
            prefill_ms: None,
            generation_ms: None,
            prompt_tokens: self.input_tokens,
            content: self.content,
            tool_calls: self.tool_calls.into_values().collect(),
            finish_reason: Some(finish_reason.into()),
            reasoning: (!self.reasoning_items.is_empty()).then(|| Reasoning {
                model: model_id.to_string(),
                kind: ReasoningKind::Items,
                value: Value::Array(self.reasoning_items),
            }),
        })
    }
}

fn plan_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))
}

async fn http_error(response: reqwest::Response) -> ModelError {
    let status = response.status().as_u16();
    let wait = retry_after(response.headers());
    let body = bounded_provider_json(response, 64 * 1024)
        .await
        .unwrap_or(Value::Null);
    let (code, message, param) = error_parts(&body);
    plan_error(Some(status), &code, &message, &param, wait)
}

pub(super) async fn stream_chatgpt_plan<F>(
    access_token: &str,
    model_id: &str,
    request: ChatRequest,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_token: F,
) -> Result<ChatResponse, ModelError>
where
    F: FnMut(bool, &str),
{
    let client = plan_client()?;
    let response = loop {
        let body = responses_body(model_id, &request)?;
        let response = cloud_wait(
            client
                .post(RESPONSES_URL)
                .bearer_auth(access_token)
                .json(&body)
                .send(),
            cancel,
        )
        .await?
        .map_err(|e| format!("Could not connect to the API ({RESPONSES_URL}): {e}"))?;
        if response.status().is_success() {
            break response;
        }
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            // The next request refreshes the access token instead of sending it again.
            forget_access_token();
        }
        let error = http_error(response).await;
        let description = error.to_string();
        let about_reasoning =
            description.contains("include") || description.contains("encrypted_content");
        if !about_reasoning || REASONING_REFUSED.swap(true, Ordering::Relaxed) {
            return Err(error);
        }
    };
    let mut stream = response.bytes_stream();
    let mut line_buf = Vec::new();
    let mut received = 0usize;
    let mut state = ResponsesStreamState::default();
    while let Some(chunk) = cloud_wait(stream.next(), cancel).await? {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(ModelError::Cancelled);
        }
        let chunk = chunk
            .map_err(|e| ModelError::Unavailable(format!("Could not read the API stream: {e}")))?;
        received = received.saturating_add(chunk.len());
        if received > 32 * 1024 * 1024 {
            return Err("Provider stream exceeds size limit".into());
        }
        for piece in chunk.split_inclusive(|&b| b == b'\n') {
            append_cloud_sse(&mut line_buf, piece)?;
            if !piece.ends_with(b"\n") {
                continue;
            }
            let raw = std::mem::take(&mut line_buf);
            let line = std::str::from_utf8(&raw)
                .map_err(|_| "Invalid UTF-8 in cloud SSE stream")?
                .trim();
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let event: Value =
                serde_json::from_str(data).map_err(|_| "Invalid JSON in cloud SSE event")?;
            state.apply_event(&event, &mut on_token)?;
        }
    }
    state.finish(model_id)
}

/// The models this ChatGPT account may use, in OpenAI's order.
pub(super) async fn fetch_plan_models() -> Result<Vec<String>, String> {
    let token = chatgpt_access_token()
        .await
        .map_err(|error| error.to_string())?;
    let response = plan_client()?
        .get(MODELS_URL)
        .bearer_auth(&token)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Could not connect to OpenAI ({MODELS_URL}): {e}"))?;
    if !response.status().is_success() {
        return Err(http_error(response).await.to_string());
    }
    let value = bounded_provider_json(response, 4 * 1024 * 1024).await?;
    let models = plan_model_slugs(&value);
    if models.is_empty() {
        return Err("OpenAI returned no models for this ChatGPT account.".into());
    }
    Ok(models)
}

pub(super) fn plan_model_slugs(value: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for model in value
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if model.get("visibility").and_then(Value::as_str) != Some("list") {
            continue;
        }
        if let Some(slug) = model
            .get("slug")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !out.iter().any(|s| s == slug) {
                out.push(slug.to_string());
            }
        }
    }
    out
}
