//! Chat requests to the local server.

use super::local_api::{authenticate_local, local_client};
use super::metrics::{mtp_timing_sample, speculative_sample, valid_timing, SpeculativeSample};
use super::model_identity::{prompt_count_key, prompt_template_inputs};
use super::probe::{check_load_cancel, wait_or_cancel, wait_until_cancelled};
use super::request_options::{
    apply_reasoning_options, bounded_tokenizer_json, rejects_reasoning_effort,
    reserve_shared_context,
};
use super::streaming::{
    bounded_http_error, count_generated_bytes, finalize_tool_calls, take_sse_piece,
    GenerationWatchdog, ToolCallParts, MAX_TOOL_CALLS,
};
use super::LlamaCppManager;
use crate::inference::{ChatMessage, Reasoning, ReasoningKind};
use crate::inference::{ChatRequest, ChatResponse, ModelError, PromptProgress};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

impl LlamaCppManager {
    pub(super) async fn shared_prompt_tokens(&self, port: u16, body: &Value) -> Option<u32> {
        // The text tokenizer cannot count image embeddings.
        if body["messages"]
            .as_array()?
            .iter()
            .any(|message| message["content"].is_array())
        {
            return None;
        }
        let inputs = prompt_template_inputs(body);
        let key = prompt_count_key(&inputs)?;
        let (identity, api_key) = {
            let mut active = self.active.lock().await;
            let runtime = active.as_mut().filter(|runtime| runtime.port == port)?;
            if !matches!(runtime.child.try_wait(), Ok(None)) {
                return None;
            }
            if let Some(tokens) = runtime.prompt_counts.get(&key) {
                return Some(tokens);
            }
            (runtime.identity.clone(), runtime.api_key.clone())
        };
        let base = format!("http://127.0.0.1:{port}");
        let client = local_client().ok()?;
        let formatted = bounded_tokenizer_json(
            authenticate_local(
                client.post(format!("{base}/apply-template")),
                api_key.as_deref(),
            )
            .timeout(Duration::from_secs(5))
            .json(&inputs)
            .send()
            .await
            .ok()?,
        )
        .await?;
        let prompt = formatted["prompt"].as_str()?;
        let tokenized = bounded_tokenizer_json(
            authenticate_local(client.post(format!("{base}/tokenize")), api_key.as_deref())
                .timeout(Duration::from_secs(5))
                .json(&json!({ "content": prompt, "add_special": true }))
                .send()
                .await
                .ok()?,
        )
        .await?;
        let tokens = tokenized["tokens"].as_array()?;
        if !tokens
            .iter()
            .all(|token| token.as_u64().is_some_and(|n| n <= u32::MAX as u64))
        {
            return None;
        }
        let count = u32::try_from(tokens.len()).ok()?;
        // Never reuse a count from a replaced server, even if its port was
        // assigned to a different model. Failed probes are not cached.
        let mut active = self.active.lock().await;
        let runtime = active
            .as_mut()
            .filter(|runtime| runtime.port == port && Arc::ptr_eq(&runtime.identity, &identity))?;
        if !matches!(runtime.child.try_wait(), Ok(None)) {
            return None;
        }
        runtime.prompt_counts.insert(key, count);
        Some(count)
    }

    /// Ask the running model to render its chat template and tokenize the
    /// resulting text, including tool definitions and reasoning options.
    /// Image embeddings and unsupported tokenizer endpoints remain unknown.
    /// The caller must retain its runtime lease during this request.
    pub(crate) async fn count_chat_prompt(
        &self,
        port: u16,
        messages: &[crate::inference::ChatMessage],
        tools: &[Value],
        effort: Option<&str>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Option<u32>, ModelError> {
        check_load_cancel(cancel)?;
        if messages
            .iter()
            .any(|message| !message.image_paths.is_empty())
        {
            return Ok(None);
        }
        let model_id = {
            let active = self.active.lock().await;
            active
                .as_ref()
                .filter(|runtime| runtime.port == port)
                .map(|runtime| runtime.model_id.clone())
                .ok_or("Local model is no longer active")?
        };
        let mut body = json!({
            "model": model_id,
            "messages": messages.iter().map(local_message).collect::<Result<Vec<_>, _>>()?,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
        }
        apply_reasoning_options(&mut body, effort);
        wait_or_cancel(self.shared_prompt_tokens(port, &body), cancel).await
    }

    pub async fn chat_stream<F>(
        &self,
        port: u16,
        request: ChatRequest,
        cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
        on_token: F,
    ) -> Result<ChatResponse, ModelError>
    where
        F: FnMut(bool, &str),
    {
        self.chat_stream_with_progress(port, request, cancel, on_token, None)
            .await
    }

    /// Like `chat_stream`, and also reports prompt-evaluation progress while the server has not
    /// produced a token yet. Progress also counts as liveness for the idle watchdog.
    pub async fn chat_stream_with_progress<F>(
        &self,
        port: u16,
        mut request: ChatRequest,
        cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
        mut on_token: F,
        mut on_progress: Option<&mut (dyn FnMut(PromptProgress) + Send)>,
    ) -> Result<ChatResponse, ModelError>
    where
        F: FnMut(bool, &str),
    {
        let (runtime_identity, model_id, api_key, model_path) = {
            let mut active = self.active.lock().await;
            let runtime = active
                .as_mut()
                .filter(|runtime| runtime.port == port)
                .ok_or("Local model is no longer active")?;
            if !matches!(runtime.child.try_wait(), Ok(None)) {
                return Err("Local model process is no longer running".into());
            }
            (
                Some(runtime.identity.clone()),
                runtime.model_id.clone(),
                runtime.api_key.clone(),
                runtime.config.model_path.clone(),
            )
        };
        // Ask for a level the model's template defines, as the chat's selector shows it, so a
        // node on Medium runs Qwen4 (low, high, xhigh) on Low instead of a level it refuses.
        if let (Some(effort), Some(caps)) = (
            request.reasoning_effort.as_deref(),
            crate::inference::reasoning_caps::for_model_cached(&model_path),
        ) {
            request.reasoning_effort =
                Some(crate::inference::reasoning_caps::snap_effort(effort, &caps));
        }
        let mut body = local_chat_body(&model_id, &mut request)?;
        if on_progress.is_some() {
            // llama-server streams `prompt_progress` chunks during prefill; older builds ignore it.
            body["return_progress"] = json!(true);
        }

        let shared_context = self.active.lock().await.as_ref().and_then(|runtime| {
            runtime
                .shared_context
                .as_ref()
                .filter(|_| runtime.port == port)
                .map(|budget| (budget.clone(), runtime.config.context_size))
        });
        let _context_permit = if let Some((budget, capacity)) = shared_context {
            let reserve = async {
                let prompt_tokens = self.shared_prompt_tokens(port, &body).await;
                let output_tokens = request.max_tokens.filter(|&tokens| tokens > 0);
                reserve_shared_context(budget, capacity, prompt_tokens, output_tokens).await
            };
            Some(if let Some(flag) = cancel {
                tokio::select! {
                    biased;
                    _ = wait_until_cancelled(flag) => return Err(ModelError::Cancelled),
                    permit = reserve => permit?,
                }
            } else {
                reserve.await?
            })
        } else {
            None
        };

        let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
        let resp = post_chat_request(&url, api_key.as_deref(), &mut body, cancel).await?;

        let mut stream = resp.bytes_stream();
        let mut line_buf: Vec<u8> = Vec::new();
        let mut state = LocalStreamState::default();
        let mut received_done = false;
        let mut watchdog = GenerationWatchdog::new(tokio::time::Instant::now());

        'stream: loop {
            if let Some(flag) = cancel {
                if flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(ModelError::Cancelled);
                }
            }

            let next_item = watchdog.next(stream.next(), cancel).await?;

            let Some(chunk_res) = next_item else {
                break;
            };
            let chunk = chunk_res.map_err(|e| format!("Could not read the token stream: {e}"))?;
            // Process one line at a time, even if a transport chunk contains
            // many events. Never accumulate an unbounded unterminated line.
            for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
                check_load_cancel(cancel)?;
                watchdog.check(tokio::time::Instant::now())?;
                let Some(raw) = take_sse_piece(&mut line_buf, piece)? else {
                    continue;
                };
                let raw_line = raw.trim();

                let Some(data) = raw_line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() {
                    continue;
                }
                if data == "[DONE]" {
                    received_done = true;
                    break 'stream;
                }

                let parsed = serde_json::from_str::<Value>(data)
                    .map_err(|_| "Invalid JSON event in llama-server SSE stream")?;
                if let Some(progress) = parsed
                    .get("prompt_progress")
                    .and_then(parse_prompt_progress)
                {
                    watchdog.progress(tokio::time::Instant::now());
                    if let Some(report) = on_progress.as_mut() {
                        report(progress);
                    }
                }
                state.apply_event(&parsed, &mut watchdog, &mut on_token)?;
            }
        }

        // A clean EOF without a completion marker is not a successful
        // generation. Do not return partial tool calls to the executor.
        if !received_done && (state.finish_reason.is_none() || !line_buf.is_empty()) {
            return Err("llama-server stream ended before completion".into());
        }
        let tool_calls = finalize_tool_calls(
            std::mem::take(&mut state.tool_acc),
            state.finish_reason.as_deref(),
            body.get("tools"),
        )?;
        crate::inference::validate_response_tools(
            &tool_calls,
            body.get("tools")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )?;

        self.record_runtime_samples(runtime_identity, &mut state)
            .await;
        let recorded_prompt = state
            .prompt_tokens
            .or_else(|| state.prefill_sample.map(|(tokens, _)| tokens))
            .unwrap_or(0);
        let recorded_completion = state
            .completion_tokens
            .or_else(|| state.generation_sample.map(|(tokens, _)| tokens))
            .unwrap_or_else(|| (state.generated_bytes as u64).div_ceil(4));
        crate::inference::record_inference_usage("local", recorded_prompt, recorded_completion);
        Ok(ChatResponse {
            tokens_per_second: state.tokens_per_second,
            prefill_ms: state.prefill_ms,
            generation_ms: state.generation_ms,
            prompt_tokens: state.prompt_tokens,
            content: state.full_content,
            tool_calls,
            finish_reason: state.finish_reason,
            reasoning: (!state.reasoning.is_empty()).then(|| Reasoning {
                model: LOCAL_REASONING.into(),
                kind: ReasoningKind::Text,
                value: state.reasoning.into(),
            }),
        })
    }

    /// Feeds the measured speculation, generation and prefill speeds back into the running
    /// model's memory history, if that model is still the one that answered.
    async fn record_runtime_samples(
        &self,
        runtime_identity: Option<Arc<()>>,
        state: &mut LocalStreamState,
    ) {
        let Some(identity) = runtime_identity else {
            return;
        };
        let mut active = self.active.lock().await;
        let Some(runtime) = active
            .as_mut()
            .filter(|runtime| Arc::ptr_eq(&runtime.identity, &identity))
        else {
            return;
        };
        if let Some(sample) = state.last_speculative.as_ref() {
            runtime.memory_history.speculative_totals.observe(sample);
        }
        if let Some((tokens, ms)) = state.generation_sample {
            runtime.memory_history.generation_totals.observe(tokens, ms);
        }
        if let Some((tokens, ms)) = state.prefill_sample {
            runtime.memory_history.prefill_totals.observe(tokens, ms);
        }
        if runtime.mtp_enabled {
            if let Some((tokens, ms, sample)) = state.mtp_sample.take() {
                runtime
                    .memory_history
                    .mtp_observations
                    .observe(tokens, ms, &sample);
            }
        }
        runtime.memory_history.last_speculative = state.last_speculative.take();
    }
}

/// The request body for llama-server's OpenAI-compatible endpoint.
fn local_chat_body(model_id: &str, request: &mut ChatRequest) -> Result<Value, String> {
    let serialized_messages: Vec<Value> = request
        .messages
        .iter()
        .map(local_message)
        .collect::<Result<_, _>>()?;

    let mut body = json!({
        "model": model_id,
        "messages": serialized_messages,
        "temperature": request.temperature,
        "stream": true,
        "stream_options": { "include_usage": true },
    });

    if let Some(top_p) = request.top_p {
        body["top_p"] = json!(top_p);
    }
    if let Some(min_p) = request.min_p {
        body["min_p"] = json!(min_p);
    }
    if let Some(rp) = request.repeat_penalty {
        body["repeat_penalty"] = json!(rp);
    }
    if let Some(seed) = request.seed {
        if seed >= 0 {
            body["seed"] = json!(seed);
        }
    }
    if let Some(max_t) = request.max_tokens {
        if max_t > 0 {
            body["max_tokens"] = json!(max_t);
        }
    }
    apply_reasoning_options(&mut body, request.reasoning_effort.as_deref());

    if !request.tools.is_empty() {
        body["tools"] = Value::Array(std::mem::take(&mut request.tools));
        body["tool_choice"] = json!("auto");
    }
    Ok(body)
}

async fn send_cancellable(
    send_fut: impl std::future::Future<Output = reqwest::Result<reqwest::Response>>,
    cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<reqwest::Response, ModelError> {
    let unreachable = |e| {
        ModelError::Unavailable(format!(
            "Could not connect to the embedded llama-server: {e}"
        ))
    };
    if let Some(flag) = cancel {
        tokio::select! {
            r = send_fut => r.map_err(unreachable),
            _ = wait_until_cancelled(flag) => Err(ModelError::Cancelled),
        }
    } else {
        send_fut.await.map_err(unreachable)
    }
}

async fn read_error_body(
    resp: reqwest::Response,
    cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<String, ModelError> {
    Ok(wait_or_cancel(
        tokio::time::timeout(Duration::from_secs(5), bounded_http_error(resp)),
        cancel,
    )
    .await?
    .unwrap_or_else(|_| "Error response body timed out".to_owned()))
}

/// Posts the chat request. A server whose chat template rejects the reasoning-effort level
/// gets the request once more without it.
async fn post_chat_request(
    url: &str,
    api_key: Option<&str>,
    body: &mut Value,
    cancel: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<reqwest::Response, ModelError> {
    let post = |body: &Value| {
        let send_fut = authenticate_local(local_client()?.post(url), api_key)
            .json(body)
            .send();
        Ok::<_, String>(send_fut)
    };
    let resp = send_cancellable(post(body)?, cancel).await?;
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let err_body = read_error_body(resp, cancel).await?;
    if !rejects_reasoning_effort(status.as_u16(), &err_body, body) {
        return Err(server_error(format!(
            "llama-server returned HTTP {status}: {err_body}"
        )));
    }
    // The chat template has its own effort levels (Qwen4: low, high, xhigh). The thinking
    // budget still bounds the reasoning, so repeat the request without the level.
    if let Some(map) = body.as_object_mut() {
        map.remove("reasoning_effort");
    }
    let resp = send_cancellable(post(body)?, cancel).await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let err_body = read_error_body(resp, cancel).await?;
        return Err(server_error(format!(
            "llama-server returned HTTP {status}: {err_body}"
        )));
    }
    Ok(resp)
}

fn parse_prompt_progress(value: &Value) -> Option<PromptProgress> {
    let total = value.get("total").and_then(Value::as_u64)?;
    let processed = value.get("processed").and_then(Value::as_u64)?;
    let cache = value.get("cache").and_then(Value::as_u64).unwrap_or(0);
    (total > 0).then_some(PromptProgress {
        processed: processed.min(total),
        total,
        cache: cache.min(total),
    })
}

/// The writer of the reasoning of any local model: a turn has only one.
const LOCAL_REASONING: &str = "local";

/// A message for llama-server, with the reasoning that led to its calls: the chat template of
/// each model decides what to do with it, and what was generated is reused from the cache. Some
/// templates refuse a message that has both reasoning and text.
fn local_message(message: &ChatMessage) -> Result<Value, String> {
    let mut json = message.to_openai_json()?;
    let reasoning = message.reasoning.as_ref();
    let only_calls = message.tool_calls.is_some() && message.content.is_none();
    if let Some(text) = reasoning
        .filter(|_| only_calls)
        .and_then(|reasoning| reasoning.for_model(LOCAL_REASONING, ReasoningKind::Text))
    {
        json["reasoning_content"] = text.clone();
    }
    Ok(json)
}

/// What a local generation has produced so far, and how fast.
#[derive(Default)]
struct LocalStreamState {
    last_speculative: Option<SpeculativeSample>,
    mtp_sample: Option<(u64, f64, SpeculativeSample)>,
    generation_sample: Option<(u64, f64)>,
    prefill_sample: Option<(u64, f64)>,
    full_content: String,
    reasoning: String,
    tool_acc: BTreeMap<usize, ToolCallParts>,
    finish_reason: Option<String>,
    generated_bytes: usize,
    tokens_per_second: Option<f64>,
    prefill_ms: Option<f64>,
    generation_ms: Option<f64>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

/// The failure llama-server reports in `message`. It has no code for a tool call it could not
/// read: only its text tells.
fn server_error(message: String) -> ModelError {
    if message.contains("Failed to parse tool call arguments as JSON") {
        ModelError::UnreadableToolCall(message)
    } else {
        ModelError::Failed(message)
    }
}

/// What llama-server says went wrong, bounded: it ends up in the chat and in the log.
fn generation_error(error: &Value) -> String {
    let said = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .unwrap_or_default()
        .trim();
    let said: String = said.chars().take(600).collect();
    if said.is_empty() {
        "llama-server reported an error during generation".into()
    } else {
        format!("llama-server reported an error during generation: {said}")
    }
}

#[cfg(test)]
#[test]
fn a_generation_error_says_what_the_server_said() {
    let said = generation_error(&serde_json::json!({ "code": 500, "message": "Compute error." }));
    assert!(said.ends_with("during generation: Compute error."));
    assert!(generation_error(&serde_json::json!({ "code": 500 })).ends_with("generation"));
}

impl LocalStreamState {
    /// Applies one parsed `data:` event of llama-server's stream.
    fn apply_event<F>(
        &mut self,
        parsed: &Value,
        watchdog: &mut GenerationWatchdog,
        on_token: &mut F,
    ) -> Result<(), ModelError>
    where
        F: FnMut(bool, &str),
    {
        if let Some(error) = parsed.get("error").filter(|error| !error.is_null()) {
            return Err(server_error(generation_error(error)));
        }
        if let Some(t) = parsed.get("timings") {
            self.apply_timings(t);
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
        let Some(choice0) = parsed.get("choices").and_then(|c| c.get(0)) else {
            return Ok(());
        };
        if let Some(fr) = choice0.get("finish_reason").and_then(|v| v.as_str()) {
            if !fr.is_empty() {
                if self.finish_reason.is_none() {
                    watchdog.progress(tokio::time::Instant::now());
                }
                self.finish_reason = Some(fr.to_string());
            }
        }
        let Some(delta) = choice0.get("delta") else {
            return Ok(());
        };

        if let Some(thinking) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .or_else(|| delta.get("thinking"))
            .and_then(|v| v.as_str())
        {
            if !thinking.is_empty() {
                self.reasoning.push_str(thinking);
                count_generated_bytes(&mut self.generated_bytes, thinking.len())?;
                watchdog.progress(tokio::time::Instant::now());
                on_token(true, thinking);
            }
        }

        if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
            if !text.is_empty() {
                count_generated_bytes(&mut self.generated_bytes, text.len())?;
                watchdog.progress(tokio::time::Instant::now());
                self.full_content.push_str(text);
                on_token(false, text);
            }
        }

        if let Some(tcs) = delta.get("tool_calls").filter(|v| !v.is_null()) {
            let tcs = tcs
                .as_array()
                .ok_or("Invalid llama-server tool_calls array")?;
            for tc in tcs {
                self.apply_tool_call(tc, watchdog, on_token)?;
            }
        }
        Ok(())
    }

    fn apply_timings(&mut self, t: &Value) {
        self.last_speculative = speculative_sample(t).or(self.last_speculative.take());
        if let Some(sample) = mtp_timing_sample(t) {
            self.mtp_sample = Some(sample);
        }
        if let Some((tokens, ms)) = t
            .get("prompt_n")
            .and_then(Value::as_u64)
            .zip(valid_timing(t.get("prompt_ms")))
        {
            if tokens > 0 && ms > 0.0 {
                self.prefill_sample = Some((tokens, ms));
            }
        }
        if let Some((tokens, ms)) = t
            .get("predicted_n")
            .and_then(Value::as_u64)
            .zip(valid_timing(t.get("predicted_ms")))
        {
            if tokens > 0 && ms > 0.0 {
                self.generation_sample = Some((tokens, ms));
            }
        }
        self.tokens_per_second =
            valid_timing(t.get("predicted_per_second")).or(self.tokens_per_second);
        self.prefill_ms = valid_timing(t.get("prompt_ms")).or(self.prefill_ms);
        self.generation_ms = valid_timing(t.get("predicted_ms")).or(self.generation_ms);
    }

    fn apply_tool_call<F>(
        &mut self,
        tc: &Value,
        watchdog: &mut GenerationWatchdog,
        on_token: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(bool, &str),
    {
        if tc
            .get("type")
            .filter(|v| !v.is_null())
            .is_some_and(|v| v.as_str() != Some("function"))
        {
            return Err("Unsupported llama-server tool call type".into());
        }
        let idx = tc
            .get("index")
            .and_then(Value::as_u64)
            .ok_or("Missing or invalid tool call index")?;
        if idx >= MAX_TOOL_CALLS as u64 {
            return Err("llama-server tool call index exceeds limit".into());
        }
        let idx = idx as usize;
        let entry = self.tool_acc.entry(idx).or_default();
        if let Some(id) = tc.get("id").filter(|v| !v.is_null()) {
            let id = id.as_str().ok_or("Invalid llama-server tool call ID")?;
            if !id.is_empty() {
                count_generated_bytes(&mut self.generated_bytes, id.len())?;
                if entry.id.as_deref().is_some_and(|previous| previous != id) {
                    return Err("Conflicting llama-server tool call IDs".into());
                }
                entry.id = Some(id.to_owned());
            }
        }
        if let Some(func) = tc.get("function").filter(|v| !v.is_null()) {
            if !func.is_object() {
                return Err("Invalid llama-server tool function".into());
            }
            if let Some(name) = func.get("name").filter(|v| !v.is_null()) {
                let name = name.as_str().ok_or("Invalid llama-server tool name")?;
                count_generated_bytes(&mut self.generated_bytes, name.len())?;
                if !name.is_empty() {
                    watchdog.progress(tokio::time::Instant::now());
                }
                if entry.name.is_empty() && !name.is_empty() {
                    on_token(true, &format!("\n[Preparing tool call: {name}...]\n"));
                }
                entry.name.push_str(name);
            }
            if let Some(args) = func.get("arguments").filter(|v| !v.is_null()) {
                let args = args
                    .as_str()
                    .ok_or("Invalid llama-server tool argument fragment")?;
                count_generated_bytes(&mut self.generated_bytes, args.len())?;
                if !args.is_empty() {
                    watchdog.progress(tokio::time::Instant::now());
                }
                entry.arguments.push_str(args);
            }
        }
        Ok(())
    }
}
