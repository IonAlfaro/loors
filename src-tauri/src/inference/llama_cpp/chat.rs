use super::*;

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
    ) -> Result<Option<u32>, String> {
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
            "messages": messages.iter().map(|message| message.to_openai_json()).collect::<Result<Vec<_>, _>>()?,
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
        mut on_token: F,
    ) -> Result<ChatResponse, String>
    where
        F: FnMut(bool, &str),
    {
        let (runtime_identity, model_id, api_key) = {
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
            )
        };
        let mut last_speculative = None;
        let mut mtp_sample = None;
        let mut generation_sample = None;
        let mut prefill_sample = None;
        let serialized_messages: Vec<Value> = request
            .messages
            .iter()
            .map(|m| m.to_openai_json())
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
            body["tools"] = Value::Array(request.tools);
            body["tool_choice"] = json!("auto");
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
                    _ = wait_until_cancelled(flag) => return Err("__CANCELLED__".into()),
                    permit = reserve => permit?,
                }
            } else {
                reserve.await?
            })
        } else {
            None
        };

        let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
        let post = |body: &Value| {
            let send_fut = authenticate_local(local_client()?.post(&url), api_key.as_deref())
                .json(body)
                .send();
            Ok::<_, String>(send_fut)
        };
        let send_fut = post(&body)?;
        let mut resp = if let Some(flag) = cancel {
            tokio::select! {
                r = send_fut => r.map_err(|e| format!("Could not connect to the embedded llama-server: {e}"))?,
                _ = wait_until_cancelled(flag) => {
                    return Err("__CANCELLED__".to_string());
                }
            }
        } else {
            send_fut
                .await
                .map_err(|e| format!("Could not connect to the embedded llama-server: {e}"))?
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = wait_or_cancel(
                tokio::time::timeout(Duration::from_secs(5), bounded_http_error(resp)),
                cancel,
            )
            .await?
            .unwrap_or_else(|_| "Error response body timed out".to_owned());
            if !rejects_reasoning_effort(status.as_u16(), &err_body, &body) {
                return Err(format!("llama-server returned HTTP {status}: {err_body}"));
            }
            // The chat template has its own effort levels (Qwen4: low, high, xhigh). The thinking
            // budget still bounds the reasoning, so repeat the request without the level.
            if let Some(map) = body.as_object_mut() {
                map.remove("reasoning_effort");
            }
            let retry = post(&body)?;
            resp = if let Some(flag) = cancel {
                tokio::select! {
                    r = retry => r.map_err(|e| format!("Could not connect to the embedded llama-server: {e}"))?,
                    _ = wait_until_cancelled(flag) => return Err("__CANCELLED__".to_string()),
                }
            } else {
                retry
                    .await
                    .map_err(|e| format!("Could not connect to the embedded llama-server: {e}"))?
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let err_body = wait_or_cancel(
                    tokio::time::timeout(Duration::from_secs(5), bounded_http_error(resp)),
                    cancel,
                )
                .await?
                .unwrap_or_else(|_| "Error response body timed out".to_owned());
                return Err(format!("llama-server returned HTTP {status}: {err_body}"));
            }
        }

        let mut stream = resp.bytes_stream();
        let mut line_buf: Vec<u8> = Vec::new();
        let mut full_content = String::new();
        let mut tool_acc: BTreeMap<usize, ToolCallParts> = BTreeMap::new();
        let mut finish_reason: Option<String> = None;
        let mut received_done = false;
        let mut generated_bytes = 0usize;
        let mut watchdog = GenerationWatchdog::new(tokio::time::Instant::now());
        let (
            mut tokens_per_second,
            mut prefill_ms,
            mut generation_ms,
            mut prompt_tokens,
            mut completion_tokens,
        ) = (None, None, None, None, None);

        'stream: loop {
            if let Some(flag) = cancel {
                if flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("__CANCELLED__".to_string());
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
                if parsed.get("error").is_some_and(|error| !error.is_null()) {
                    return Err("llama-server reported an error during generation".into());
                }
                if let Some(t) = parsed.get("timings") {
                    last_speculative = speculative_sample(t).or(last_speculative);
                    if let Some(sample) = mtp_timing_sample(t) {
                        mtp_sample = Some(sample);
                    }
                    if let Some((tokens, ms)) = t
                        .get("prompt_n")
                        .and_then(Value::as_u64)
                        .zip(valid_timing(t.get("prompt_ms")))
                    {
                        if tokens > 0 && ms > 0.0 {
                            prefill_sample = Some((tokens, ms));
                        }
                    }
                    if let Some((tokens, ms)) = t
                        .get("predicted_n")
                        .and_then(Value::as_u64)
                        .zip(valid_timing(t.get("predicted_ms")))
                    {
                        if tokens > 0 && ms > 0.0 {
                            generation_sample = Some((tokens, ms));
                        }
                    }
                    tokens_per_second =
                        valid_timing(t.get("predicted_per_second")).or(tokens_per_second);
                    prefill_ms = valid_timing(t.get("prompt_ms")).or(prefill_ms);
                    generation_ms = valid_timing(t.get("predicted_ms")).or(generation_ms);
                }
                if let Some(usage) = parsed.get("usage") {
                    prompt_tokens = usage
                        .get("prompt_tokens")
                        .and_then(Value::as_u64)
                        .or(prompt_tokens);
                    completion_tokens = usage
                        .get("completion_tokens")
                        .and_then(Value::as_u64)
                        .or(completion_tokens);
                }
                let Some(choice0) = parsed.get("choices").and_then(|c| c.get(0)) else {
                    continue;
                };
                if let Some(fr) = choice0.get("finish_reason").and_then(|v| v.as_str()) {
                    if !fr.is_empty() {
                        if finish_reason.is_none() {
                            watchdog.progress(tokio::time::Instant::now());
                        }
                        finish_reason = Some(fr.to_string());
                    }
                }
                let Some(delta) = choice0.get("delta") else {
                    continue;
                };

                if let Some(thinking) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .or_else(|| delta.get("thinking"))
                    .and_then(|v| v.as_str())
                {
                    if !thinking.is_empty() {
                        count_generated_bytes(&mut generated_bytes, thinking.len())?;
                        watchdog.progress(tokio::time::Instant::now());
                        on_token(true, thinking);
                    }
                }

                if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        count_generated_bytes(&mut generated_bytes, text.len())?;
                        watchdog.progress(tokio::time::Instant::now());
                        full_content.push_str(text);
                        on_token(false, text);
                    }
                }

                if let Some(tcs) = delta.get("tool_calls").filter(|v| !v.is_null()) {
                    let tcs = tcs
                        .as_array()
                        .ok_or("Invalid llama-server tool_calls array")?;
                    for tc in tcs {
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
                        let entry = tool_acc.entry(idx).or_default();
                        if let Some(id) = tc.get("id").filter(|v| !v.is_null()) {
                            let id = id.as_str().ok_or("Invalid llama-server tool call ID")?;
                            if !id.is_empty() {
                                count_generated_bytes(&mut generated_bytes, id.len())?;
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
                                count_generated_bytes(&mut generated_bytes, name.len())?;
                                if !name.is_empty() {
                                    watchdog.progress(tokio::time::Instant::now());
                                }
                                if entry.name.is_empty() && !name.is_empty() {
                                    on_token(
                                        true,
                                        &format!("\n[Preparing tool call: {name}...]\n"),
                                    );
                                }
                                entry.name.push_str(name);
                            }
                            if let Some(args) = func.get("arguments").filter(|v| !v.is_null()) {
                                let args = args
                                    .as_str()
                                    .ok_or("Invalid llama-server tool argument fragment")?;
                                count_generated_bytes(&mut generated_bytes, args.len())?;
                                if !args.is_empty() {
                                    watchdog.progress(tokio::time::Instant::now());
                                }
                                entry.arguments.push_str(args);
                            }
                        }
                    }
                }
            }
        }

        // A clean EOF without a completion marker is not a successful
        // generation. Do not return partial tool calls to the executor.
        if !received_done && (finish_reason.is_none() || !line_buf.is_empty()) {
            return Err("llama-server stream ended before completion".into());
        }
        let tool_calls =
            finalize_tool_calls(tool_acc, finish_reason.as_deref(), body.get("tools"))?;
        crate::inference::validate_response_tools(
            &tool_calls,
            body.get("tools")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )?;

        if let Some(identity) = runtime_identity {
            if let Some(runtime) = self
                .active
                .lock()
                .await
                .as_mut()
                .filter(|runtime| Arc::ptr_eq(&runtime.identity, &identity))
            {
                if let Some(sample) = last_speculative.as_ref() {
                    runtime.memory_history.speculative_totals.observe(sample);
                }
                if let Some((tokens, ms)) = generation_sample {
                    runtime.memory_history.generation_totals.observe(tokens, ms);
                }
                if let Some((tokens, ms)) = prefill_sample {
                    runtime.memory_history.prefill_totals.observe(tokens, ms);
                }
                if runtime.mtp_enabled {
                    if let Some((tokens, ms, sample)) = mtp_sample {
                        runtime
                            .memory_history
                            .mtp_observations
                            .observe(tokens, ms, &sample);
                    }
                }
                runtime.memory_history.last_speculative = last_speculative;
            }
        }
        let recorded_prompt = prompt_tokens
            .or_else(|| prefill_sample.map(|(tokens, _)| tokens))
            .unwrap_or(0);
        let recorded_completion = completion_tokens
            .or_else(|| generation_sample.map(|(tokens, _)| tokens))
            .unwrap_or_else(|| (generated_bytes as u64).div_ceil(4));
        crate::inference::record_inference_usage("local", recorded_prompt, recorded_completion);
        Ok(ChatResponse {
            tokens_per_second,
            prefill_ms,
            generation_ms,
            prompt_tokens,
            content: full_content,
            tool_calls,
            finish_reason,
        })
    }
}
