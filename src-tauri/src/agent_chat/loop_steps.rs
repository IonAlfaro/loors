use super::no_tools::LAST_ROUND_NOTICE;
use super::*;

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) fn recover_from_stagnation(
        &mut self,
        session: &mut AgentSession,
    ) -> Result<Option<()>, String> {
        if self.stagnant {
            if self.work_mode == AgentWorkMode::Agent
                && self.replans < self.state.budget.recovery_attempts
            {
                self.replans += 1;
                (self.emit)(AgentChatEvent::HarnessProgress {
                    session_id: session.id.clone(),
                    phase: "recovering".into(),
                    task_title: current_todo(self.state),
                    inferences: self.state.inference_count.load(Ordering::SeqCst),
                    inference_limit: self.state.budget.total_inferences,
                });
                self.stagnant = false;
                self.observed_results.clear();
                self.last_call_sig.clear();
                self.repeat_count = 0;
                self.llm_messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(format!(
                            "Loors detected repeated identical tool results. Recovery attempt {replans}/{}. Diagnose the blocker, inspect relevant evidence, and choose a materially different strategy. Keep the original objective and the work already done. Do not repeat the same failed operation without new evidence. If blocked, report failure.", self.state.budget.recovery_attempts, replans = self.replans
                        )),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
            } else {
                self.execution.finish(TurnOutcome::Incomplete);
                self.final_summary = "Repeated identical tool results after recovery budget exhausted. Execution paused; inspect the blocker before resuming.".into();
                return Ok(None);
            }
        }
        Ok(Some(()))
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) async fn prepare_request(
        &mut self,
        session: &mut AgentSession,
    ) -> Result<Option<(Vec<Value>, Vec<ChatMessage>, usize)>, String> {
        let ephemeral_state = build_ephemeral_turn_state(
            &self.command_verification,
            self.has_workspace,
            self.work_mode,
            self.adaptive_tools,
        )?;
        let request_tools = self.tool_catalog.request_tools();
        let tool_bytes = chat_tool_bytes(&request_tools);
        let mut request_messages = context::project_for_request(
            &self.llm_messages,
            &session.messages,
            tool_bytes,
            self.tightened_budget
                .unwrap_or(self.effective_compact_budget),
            self.bounded_context,
            &ephemeral_state,
        );
        let mut measured_tokens = None;
        if let Some(p) = self.port {
            // The runtime lease acquired above keeps the tokenizer and
            // generation on the same loaded model.
            measured_tokens = self
                .llama
                .count_chat_prompt(
                    p,
                    &request_messages,
                    &request_tools,
                    session.reasoning_effort.as_deref(),
                    Some(&self.cancel),
                )
                .await
                .ok()
                .flatten();
            if let Some(measured) = measured_tokens {
                if let Some(threshold) = context::measured_compaction_threshold(
                    chat_prompt_tokens(&request_messages, tool_bytes),
                    measured,
                    self.effective_compact_budget,
                ) {
                    let candidate = context::project_for_request(
                        &self.llm_messages,
                        &session.messages,
                        tool_bytes,
                        threshold,
                        self.bounded_context,
                        &ephemeral_state,
                    );
                    // Accept a stricter projection only if the model's own
                    // tokenizer confirms it is shorter. Never edit the transcript.
                    if let Ok(Some(tokens)) = self
                        .llama
                        .count_chat_prompt(
                            p,
                            &candidate,
                            &request_tools,
                            session.reasoning_effort.as_deref(),
                            Some(&self.cancel),
                        )
                        .await
                    {
                        if tokens < measured {
                            request_messages = candidate;
                            self.tightened_budget = Some(threshold);
                            measured_tokens = Some(tokens);
                        }
                    }
                }
            }
        }
        if self.cancel.load(Ordering::SeqCst) {
            self.execution.finish(TurnOutcome::Cancelled);
            self.final_summary = "Stopped by the user.".to_string();
            return Ok(None);
        }
        let prompt_tokens = measured_tokens
            .map(|n| n as usize)
            .unwrap_or_else(|| chat_prompt_tokens(&request_messages, tool_bytes));
        self.used_chars = request_messages
            .iter()
            .filter_map(|message| message.content.as_ref())
            .map(String::len)
            .sum();
        (self.emit)(AgentChatEvent::ContextUsage {
            session_id: session.id.clone(),
            model_path: session.model_path.clone(),
            used_tokens: prompt_tokens,
            max_tokens: self.context_size,
            compact_at_tokens: self.effective_compact_budget,
        });
        if self.context_size > 0
            && (self.is_cloud || measured_tokens.is_some())
            && prompt_tokens >= self.context_size as usize
        {
            self.execution.finish(TurnOutcome::Error);
            let source = if measured_tokens.is_some() {
                "measured by the tokenizer"
            } else {
                "estimated"
            };
            self.final_summary = format!(
                    "The {source} context ({prompt_tokens} tokens) leaves no room for the reply ({} tokens). Reduce the content of the turn or adjust the agent's budget to the server's active context.", self.context_size
                );
            if let Some(last) = session.messages.last_mut() {
                last.content = self.final_summary.clone();
            }
            return Ok(None);
        }
        #[cfg(test)]
        if let Ok(path) = std::env::var("LOORS_DEBUG_REQUEST") {
            if !Path::new(&path).exists() {
                let _ = fs::write(&path, serde_json::to_string_pretty(&json!({
                    "tools": request_tools.iter().map(|t| t["function"]["name"].clone()).collect::<Vec<_>>(),
                    "messages": request_messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
                })).unwrap_or_default());
            }
        }
        Ok(Some((request_tools, request_messages, prompt_tokens)))
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) async fn run_inference(
        &mut self,
        step: usize,
        assistant_msg_id: &str,
        request_messages: Vec<ChatMessage>,
        request_tools: &[Value],
        prompt_tokens: usize,
        session: &mut AgentSession,
    ) -> Result<StepFlow<crate::inference::ChatResponse>, String> {
        let chat_req = self.chat_request(request_messages, request_tools, prompt_tokens, session);
        let model_path = session.model_path.clone();
        let session_id = session.id.clone();
        let inference_start = Instant::now();
        let mut sink = TokenSink {
            session: &mut *session,
            emit: &self.emit,
            session_id,
            message_id: assistant_msg_id.to_string(),
            step,
            started: inference_start,
            first_token_ms: None,
            thinking_since: None,
            thought_ms: 0,
            step_started_content: true,
        };
        let chat_res = if let Some(p) = self.port {
            let emit = &self.emit;
            let progress_session = sink.session_id.clone();
            let mut report = |progress: crate::inference::PromptProgress| {
                emit(AgentChatEvent::PromptProgress {
                    session_id: progress_session.clone(),
                    processed: progress.processed,
                    total: progress.total,
                    cache: progress.cache,
                })
            };
            self.llama
                .chat_stream_with_progress(
                    p,
                    chat_req,
                    Some(&self.cancel),
                    |is_thinking, tok| sink.push(is_thinking, tok),
                    Some(&mut report),
                )
                .await
        } else {
            crate::inference::cloud::chat_stream_cloud(
                &model_path,
                chat_req,
                Some(&self.cancel),
                |is_thinking, tok| sink.push(is_thinking, tok),
            )
            .await
        };
        let first_token_ms = sink.first_token_ms;

        if let Some(last) = session.messages.last_mut() {
            last.inference_ms = Some(inference_start.elapsed().as_millis() as u64);
            last.first_token_ms = first_token_ms;
        }
        let resp = match chat_res {
            result
                if self.cancel.load(Ordering::SeqCst)
                    || result.as_ref().is_err_and(|err| err == "__CANCELLED__") =>
            {
                self.execution.finish(TurnOutcome::Cancelled);
                self.final_summary = "Stopped by the user.".to_string();
                return Ok(StepFlow::Break);
            }
            Ok(r) => r,
            Err(err) => return Ok(self.handle_chat_failure(err, step, request_tools, session)),
        };
        Ok(StepFlow::Next(resp))
    }

    fn chat_request(
        &self,
        request_messages: Vec<ChatMessage>,
        request_tools: &[Value],
        prompt_tokens: usize,
        session: &AgentSession,
    ) -> ChatRequest {
        ChatRequest {
            messages: request_messages,
            tools: request_tools.to_vec(),
            temperature: self.profile.temperature,
            top_p: Some(self.profile.top_p),
            max_tokens: output_limit(
                self.profile.max_tokens,
                self.degenerate_retries,
                self.context_size,
                prompt_tokens,
            ),
            min_p: Some(self.profile.min_p),
            repeat_penalty: Some(if self.degenerate_retries > 0 {
                self.profile.repeat_penalty.max(1.1) + 0.05 * self.degenerate_retries as f32
            } else {
                self.profile.repeat_penalty
            }),
            seed: Some(if self.profile.seed >= 0 {
                self.profile
                    .seed
                    .wrapping_add(self.degenerate_retries as i64)
            } else {
                self.profile.seed
            }),
            reasoning_effort: step_down_reasoning(
                session.reasoning_effort.as_deref(),
                self.degenerate_retries,
            ),
        }
    }

    /// A failed model call: reveal a rejected-but-permitted tool and retry, else end in error.
    fn handle_chat_failure<R>(
        &mut self,
        err: String,
        step: usize,
        request_tools: &[Value],
        session: &mut AgentSession,
    ) -> StepFlow<R> {
        if let Some(rejected) = crate::inference::llama_cpp::rejected_tool_name(&err) {
            // Revealing a permitted hidden tool is bounded by the catalog
            // size and is progress, so it does not consume the budget
            // reserved for genuinely unknown tool names.
            let loaded = rejected
                .is_some_and(|name| self.tool_catalog.reveal_rejected_tool(request_tools, name));
            if step < self.max_steps
                && (loaded
                    || self.rejected_tool_recoveries < self.state.budget.recovery_attempts.max(2))
                && self.state.inference_count.load(Ordering::SeqCst)
                    < self.state.budget.total_inferences
            {
                if !loaded {
                    self.rejected_tool_recoveries += 1;
                }
                let correction = if loaded {
                    "A tool call was rejected because its definition had not been loaded. The tool is now available in the next request. Reissue it using the provided schema if still needed. No tool from the rejected response was executed."
                } else {
                    "A tool call was rejected because it was not offered. No tool from that response was executed. Use only the currently advertised functions, call enable_tools if advertised to load an available function, or explain the blocker. Do not invent tool names."
                };
                self.llm_messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some(correction.into()),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths: Vec::new(),
                });
                return StepFlow::Continue;
            }
        }
        if err.starts_with(crate::inference::INVALID_TOOL_ARGUMENTS)
            && step < self.max_steps
            && self.rejected_tool_recoveries < self.state.budget.recovery_attempts.max(2)
            && self.state.inference_count.load(Ordering::SeqCst)
                < self.state.budget.total_inferences
        {
            // A call that breaks its own schema is the model's to correct, like any failed
            // tool call; nothing from that response ran.
            self.rejected_tool_recoveries += 1;
            self.push_chat_text(
                "user",
                format!("{err}. No tool from that response was executed. Send the call again with arguments that follow the tool's schema."),
            );
            return StepFlow::Continue;
        }
        // The connection dropped or the provider was busy: the same step is asked again, as a
        // new message, rather than losing the turn. What arrived before the drop stays shown.
        if crate::inference::cloud::is_transient_failure(&err)
            && !self.cancel.load(Ordering::SeqCst)
            && step < self.max_steps
            && self.transient_retries < MAX_TRANSIENT_RETRIES
            && self.state.inference_count.load(Ordering::SeqCst)
                < self.state.budget.total_inferences
        {
            self.transient_retries += 1;
            if let Some(last) = session.messages.last_mut() {
                let gap = if last.content.is_empty() { "" } else { "\n\n" };
                let note = format!("{gap}[Connection to the model lost; repeating this step]");
                last.content.push_str(&note);
                (self.emit)(AgentChatEvent::Token {
                    session_id: session.id.clone(),
                    message_id: last.id.clone(),
                    is_thinking: false,
                    token: note,
                });
            }
            return StepFlow::Continue;
        }
        self.execution.finish(TurnOutcome::Error);
        self.final_summary = err.clone();
        if let Some(last) = session.messages.last_mut() {
            if !last.content.is_empty() {
                last.content.push_str("\n\n");
            }
            last.content.push_str(&format!("Error: {err}"));
        }
        StepFlow::Break
    }
}

/// Writes streamed tokens into the assistant message and forwards them to the UI.
struct TokenSink<'s, E: Fn(AgentChatEvent)> {
    session: &'s mut AgentSession,
    emit: &'s E,
    session_id: String,
    message_id: String,
    step: usize,
    started: Instant,
    first_token_ms: Option<u64>,
    /// Since when it has been reasoning, and how long it did before that.
    thinking_since: Option<Instant>,
    thought_ms: u64,
    step_started_content: bool,
}

impl<E: Fn(AgentChatEvent)> TokenSink<'_, E> {
    fn push(&mut self, is_thinking: bool, tok: &str) {
        if !tok.is_empty() && self.first_token_ms.is_none() {
            self.first_token_ms = Some(self.started.elapsed().as_millis() as u64);
        }
        if let Some(last) = self.session.messages.last_mut() {
            if is_thinking {
                last.thinking.push_str(tok);
                let since = *self.thinking_since.get_or_insert_with(Instant::now);
                last.thinking_ms = Some(self.thought_ms + since.elapsed().as_millis() as u64);
            } else {
                if self.thinking_since.take().is_some() {
                    self.thought_ms = last.thinking_ms.unwrap_or(0);
                }
                if !last.content.is_empty()
                    && !last.content.ends_with('\n')
                    && !last.content.ends_with(' ')
                    && self.step > 1
                    && self.step_started_content
                {
                    last.content.push_str("\n\n");
                    (self.emit)(AgentChatEvent::Token {
                        session_id: self.session_id.clone(),
                        message_id: self.message_id.clone(),
                        is_thinking: false,
                        token: "\n\n".to_string(),
                    });
                }
                self.step_started_content = false;
                last.content.push_str(tok);
            }
        }
        (self.emit)(AgentChatEvent::Token {
            session_id: self.session_id.clone(),
            message_id: self.message_id.clone(),
            is_thinking,
            token: tok.to_string(),
        });
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Tells the UI a model call is starting, with the plan task in progress.
    pub(super) fn emit_progress(&self, session_id: &str) {
        (self.emit)(AgentChatEvent::HarnessProgress {
            session_id: session_id.to_string(),
            phase: "reasoning".into(),
            task_title: current_todo(self.state),
            inferences: self.state.inference_count.load(Ordering::SeqCst),
            inference_limit: self.state.budget.total_inferences,
        });
    }

    /// Counts how many times in a row the model asked for the same calls.
    pub(super) fn note_call_signature(&mut self, tool_calls: &[crate::inference::ToolCall]) {
        let sig: String = tool_calls
            .iter()
            .map(|c| format!("{}:{}", c.function.name, c.function.arguments))
            .collect::<Vec<_>>()
            .join("|");
        if sig == self.last_call_sig {
            self.repeat_count += 1;
        } else {
            self.last_call_sig = sig;
            self.repeat_count = 1;
        }
    }

    /// What follows a round of tool calls: stop for a pending review or a presented plan, show
    /// the model the screenshots and warn it about repeating itself. `true` ends the turn.
    pub(super) fn settle_after_tools(&mut self, attach_shots: Vec<String>) -> bool {
        if self.isolated_review_pending {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = "Isolated changes are waiting for user review. No proposed changes have been applied. Apply or reject them in the review panel before continuing.".into();
            return true;
        }

        if self.plan_presented {
            // Plan mode ends once the plan is in front of the user.
            self.execution.finish(TurnOutcome::Completed);
            self.final_summary.clear();
            return true;
        }
        if !attach_shots.is_empty() {
            self.llm_messages.push(ChatMessage {
                role: "user".to_string(),
                content: Some("[Image attached for visual inspection: the screenshot or picture from the tool call above]".to_string()),
                tool_calls: None,
                tool_call_id: None,
                image_paths: attach_shots,
            });
        }

        if self.repeat_count >= 3 {
            self.llm_messages.push(ChatMessage {
                role: "user".to_string(),
                content: Some(
                    "Notice: you repeated the same tool call 3 times in a row. Change approach or conclude your answer now."
                        .to_string(),
                ),
                tool_calls: None,
                tool_call_id: None,
                image_paths: Vec::new(),
            });
            self.repeat_count = 0;
        }
        false
    }

    /// Puts what the user sent during the turn into the conversation, as their own messages,
    /// so the model reads it before its next step. `true` if anything arrived.
    pub(super) fn deliver_steering(&mut self, session: &mut AgentSession) -> bool {
        let notes = self.state.take_steering();
        if notes.is_empty() {
            return false;
        }
        for note in notes {
            let message = AgentChatMessage {
                role: "user".to_string(),
                content: note.text.clone(),
                ..new_assistant_message(note.id)
            };
            session.messages.push(message.clone());
            self.push_chat_text(
                "user",
                format!(
                    "[Message from the user, sent while you were working]\n{}",
                    note.text
                ),
            );
            (self.emit)(AgentChatEvent::UserMessageInjected {
                session_id: session.id.clone(),
                message,
            });
        }
        true
    }

    fn inferences_exhausted(&self) -> String {
        format!(
            "Total model call budget exhausted ({}); work may be incomplete. Send a follow-up to continue, or raise the limit in the conversation settings under \"Agent limits\" (CLI: --max-inferences).",
            self.state.budget.total_inferences,
        )
    }

    /// Records how the turn ended on the session and tells the UI.
    pub(super) fn conclude(mut self, session: &mut AgentSession) -> Result<(), String> {
        if self.cancel.load(Ordering::SeqCst) && self.execution.outcome() == TurnOutcome::StepLimit
        {
            self.execution.finish(TurnOutcome::Cancelled);
            self.final_summary = "Stopped by the user.".to_string();
        }
        if self.execution.outcome() == TurnOutcome::StepLimit
            || self.execution.outcome() == TurnOutcome::Incomplete
        {
            if let Some(last) = session.messages.last_mut() {
                last.content
                    .push_str(&format!("\n\n[Agent: {}]", self.final_summary));
            }
        }

        // An approved plan that was carried out is finished; one that stopped stays, so the
        // user can resume it.
        let plan_done = self.execution.outcome() == TurnOutcome::Completed
            && session
                .execution_checkpoint
                .as_ref()
                .and_then(|checkpoint| checkpoint.get("awaitingApproval"))
                .and_then(Value::as_bool)
                == Some(false);
        if plan_done {
            session.execution_checkpoint = None;
        }
        if let Some(checkpoint) = session
            .execution_checkpoint
            .as_mut()
            .and_then(Value::as_object_mut)
        {
            checkpoint.insert(
                "telemetry".into(),
                json!({
                    "iterations": self.execution.iterations,
                    "iterationLimit": self.state.budget.iterations,
                    "inferences": self.state.inference_count.load(Ordering::SeqCst),
                    "inferenceLimit": self.state.budget.total_inferences,
                    "recoveries": self.replans,
                    "recoveryLimit": self.state.budget.recovery_attempts,
                }),
            );
            checkpoint.insert(
                "outcome".into(),
                json!({
                    "status": self.execution.outcome().as_str(),
                    "summary": &self.final_summary,
                    "inferences": self.state.inference_count.load(Ordering::SeqCst),
                    "inferenceLimit": self.state.budget.total_inferences,
                }),
            );
        }
        session.updated_at = now_epoch_secs();
        save_session_in(&self.dir, session)?;

        (self.emit)(AgentChatEvent::TurnFinished {
            session_id: session.id.clone(),
            status: self.execution.outcome().as_str().to_string(),
            context_used_chars: self.used_chars,
            context_max_tokens: self.context_size,
            summary: self.final_summary,
        });
        Ok(())
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// One model round: budget checks, a model call, then either the final answer or its tool
    /// calls. `Break` ends the turn; `Next` and `Continue` both go on to the next round.
    pub(super) async fn run_round(
        &mut self,
        step: usize,
        base_msg_id: &str,
        session: &mut AgentSession,
    ) -> Result<StepFlow<()>, String> {
        if self.cancel.load(Ordering::SeqCst) {
            self.execution.finish(TurnOutcome::Cancelled);
            self.final_summary = "Stopped by the user.".to_string();
            return Ok(StepFlow::Break);
        }
        if self.recover_from_stagnation(&mut *session)?.is_none() {
            return Ok(StepFlow::Break);
        }
        if !self.execution.begin_iteration() {
            return Ok(StepFlow::Break);
        }
        if !self.state.reserve_inference() {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = self.inferences_exhausted();
            return Ok(StepFlow::Break);
        }
        // The first step answers into the message created with the turn, so steering waits
        // for the second, where it lands between two assistant messages.
        if step > 1 {
            self.deliver_steering(&mut *session);
        }
        // Without this the turn is cut in the middle and what it found out is never told.
        let out_of_inferences =
            self.state.inference_count.load(Ordering::SeqCst) >= self.state.budget.total_inferences;
        if step > 1 && (step == self.max_steps || out_of_inferences) {
            self.wrapping_up = true;
            if out_of_inferences {
                self.final_summary = self.inferences_exhausted();
            }
            self.push_chat_text("user", LAST_ROUND_NOTICE.into());
        }
        self.emit_progress(&session.id);
        // Preserve each model iteration as its own chronological assistant message.
        let assistant_msg_id = if step == 1 {
            base_msg_id.to_string()
        } else {
            let id = format!("{}-{}", base_msg_id, step);
            session.messages.push(new_assistant_message(id.clone()));
            id
        };

        let Some((request_tools, request_messages, prompt_tokens)) =
            self.prepare_request(&mut *session).await?
        else {
            return Ok(StepFlow::Break);
        };

        let resp = match self
            .run_inference(
                step,
                &assistant_msg_id,
                request_messages,
                &request_tools,
                prompt_tokens,
                &mut *session,
            )
            .await?
        {
            StepFlow::Next(v) => v,
            StepFlow::Break => return Ok(StepFlow::Break),
            StepFlow::Continue => return Ok(StepFlow::Continue),
        };

        if let Some(last) = session.messages.last_mut() {
            last.tokens_per_second = resp.tokens_per_second;
            last.prefill_ms = resp.prefill_ms;
            last.generation_ms = resp.generation_ms;
            last.prompt_tokens = resp.prompt_tokens;
            last.context_capacity = (self.context_size > 0).then_some(self.context_size);
        }
        let output_truncated = resp.finish_reason.as_deref() == Some("length");
        let mut tool_calls = if output_truncated {
            Vec::new()
        } else {
            resp.tool_calls.clone()
        };
        if !output_truncated && !resp.content.trim().is_empty() || !tool_calls.is_empty() {
            self.degenerate_retries = 0;
        }
        if !output_truncated && tool_calls.is_empty() && resp.content.contains("<tool_call>") {
            tool_calls = parse_inline_tool_calls(&resp.content);
        }

        if tool_calls.is_empty() {
            // The user wrote while this answer was being written: the turn goes on, so the
            // model can take the message into account instead of ending without it.
            if !output_truncated
                && !resp.content.trim().is_empty()
                && step < self.max_steps
                && self.state.inference_count.load(Ordering::SeqCst)
                    < self.state.budget.total_inferences
                && self.state.has_steering()
            {
                self.push_chat_text("assistant", resp.content.clone());
                return Ok(StepFlow::Continue);
            }
            match self.finish_without_tool_calls(step, output_truncated, &resp)? {
                StepFlow::Next(()) => {}
                StepFlow::Break => return Ok(StepFlow::Break),
                StepFlow::Continue => return Ok(StepFlow::Continue),
            }
            return Ok(StepFlow::Break);
        }

        self.llm_messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: if resp.content.is_empty() {
                None
            } else {
                Some(resp.content.clone())
            },
            tool_calls: Some(tool_calls.clone()),
            tool_call_id: None,
            image_paths: Vec::new(),
        });

        self.note_call_signature(&tool_calls);

        self.execution.execute_tools();
        let mut attach_shots: Vec<String> = Vec::new();
        self.prefetch_reads(&tool_calls, session).await;

        let mut pending = tool_calls.into_iter();
        while let Some(tc) = pending.next() {
            match self
                .execute_tool_call(
                    step,
                    &assistant_msg_id,
                    &mut attach_shots,
                    &request_tools,
                    &mut *session,
                    &tc,
                )
                .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => {
                    // Every call the model made needs an answer, or the next request is
                    // rejected when the turn goes on after a recoverable block.
                    for skipped in pending.by_ref() {
                        self.llm_messages.push(ChatMessage {
                            role: "tool".to_string(),
                            content: Some("[Tool status: skipped]\nNot executed: an earlier call in this round stopped the round.".to_string()),
                            tool_calls: None,
                            tool_call_id: Some(skipped.id),
                            image_paths: Vec::new(),
                        });
                    }
                    break;
                }
                StepFlow::Continue => continue,
            }
        }

        self.prefetched.clear();
        if self.settle_after_tools(attach_shots) {
            return Ok(StepFlow::Break);
        }
        Ok(StepFlow::Next(()))
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// When every call of a reply only reads, runs them together; each call then goes through
    /// its usual checks, events and records one by one, and takes its result from here instead
    /// of running. A reply that also changes something runs in order, as written.
    async fn prefetch_reads(
        &mut self,
        tool_calls: &[crate::inference::ToolCall],
        session: &AgentSession,
    ) {
        if tool_calls.len() < 2
            || self.work_mode == AgentWorkMode::Chat
            || self.strict_isolation
            || crate::tools::commands::isolated_tools_required()
            || !tool_calls.iter().all(|tc| reads_only(&tc.function.name))
        {
            return;
        }
        self.prefetched = read_together(
            &session.workspace,
            tool_calls,
            &self.rag_index,
            &self.cancel,
        )
        .await;
    }
}

/// Runs read-only calls side by side; each result is keyed by its call id, with the record
/// the call would have left had it run alone.
pub(super) async fn read_together(
    workspace: &str,
    tool_calls: &[crate::inference::ToolCall],
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
) -> HashMap<String, (String, AgentToolCallRecord)> {
    let reads = tool_calls.iter().filter_map(|tc| {
        let args = if tc.function.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(&tc.function.arguments).ok()?
        };
        Some(async move {
            let mut record = tool_round::new_call_record(tc);
            let output = tool_dispatch::run_single_tool(
                workspace,
                &tc.function.name,
                &args,
                &mut record,
                rag_index,
                cancel,
            )
            .await;
            (tc.id.clone(), (output, record))
        })
    });
    futures_util::future::join_all(reads)
        .await
        .into_iter()
        .collect()
}

/// Tools that only read the workspace or the knowledge index, and so may run side by side.
pub(super) fn reads_only(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "list_files"
            | "find_files"
            | "grep_search"
            | "code_symbols"
            | "git_diff"
            | "git_log"
            | "compare_documents"
            | "binary_inspect"
            | "search_knowledge"
            | "knowledge_tree"
    )
}

/// Times one turn repeats a step after the model's connection failed.
const MAX_TRANSIENT_RETRIES: u32 = 2;

/// The output cap for one request. A reply cut off by the cap loses its tool calls, so each
/// retry doubles it (up to 8x); a configured 0 means "whatever the context leaves".
pub(super) fn output_limit(
    configured: u32,
    retries: u32,
    context_size: u32,
    prompt_tokens: usize,
) -> Option<u32> {
    let limit = configured.saturating_mul(1u32 << retries.min(3));
    if context_size > 0 && prompt_tokens < context_size as usize {
        let available = context_size - prompt_tokens as u32;
        Some(if limit == 0 {
            available
        } else {
            limit.min(available)
        })
    } else if limit > 0 {
        Some(limit)
    } else {
        None
    }
}

#[cfg(test)]
mod read_together_tests {
    use super::*;
    use crate::inference::{ToolCall, ToolCallFunction};

    fn call(id: &str, name: &str, args: Value) -> ToolCall {
        ToolCall {
            id: id.into(),
            call_type: "function".into(),
            function: ToolCallFunction {
                name: name.into(),
                arguments: args.to_string(),
            },
        }
    }

    #[tokio::test]
    async fn reads_run_together_give_what_each_gives_alone() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "beta needle\n").unwrap();
        let calls = [
            call("1", "read_file", json!({"path": "a.txt"})),
            call("2", "grep_search", json!({"pattern": "needle"})),
            call("3", "list_files", json!({"path": "."})),
            call("4", "read_file", json!({"path": "missing.txt"})),
        ];
        let cancel = Arc::new(AtomicBool::new(false));
        let together = read_together(ws, &calls, &None, &cancel).await;
        assert_eq!(together.len(), calls.len());
        for tc in &calls {
            let args: Value = serde_json::from_str(&tc.function.arguments).unwrap();
            let mut record = tool_round::new_call_record(tc);
            let alone = tool_dispatch::run_single_tool(
                ws,
                &tc.function.name,
                &args,
                &mut record,
                &None,
                &cancel,
            )
            .await;
            let (output, done) = &together[&tc.id];
            assert_eq!(output, &alone, "{}", tc.id);
            assert_eq!(done.status, record.status, "{}", tc.id);
        }
        assert!(together["1"].0.contains("alpha"));
        assert!(together["2"].0.contains("b.txt"));
    }

    #[test]
    fn only_reads_may_run_together() {
        for name in ["read_file", "grep_search", "list_files", "git_diff"] {
            assert!(reads_only(name), "{name}");
        }
        for name in [
            "write_file",
            "edit_file",
            "run_cmd",
            "fetch_url",
            "browser_action",
            "mcp__x__read",
            "spawn_subagent",
        ] {
            assert!(!reads_only(name), "{name}");
        }
    }
}

#[cfg(test)]
mod output_limit_tests {
    use super::output_limit;

    #[test]
    fn doubles_per_truncation_retry_and_stops_at_eight_times() {
        assert_eq!(output_limit(6144, 0, 0, 0), Some(6144));
        assert_eq!(output_limit(6144, 1, 0, 0), Some(12288));
        assert_eq!(output_limit(6144, 9, 0, 0), Some(6144 * 8));
    }

    #[test]
    fn never_exceeds_what_the_context_leaves() {
        assert_eq!(output_limit(6144, 3, 20000, 10000), Some(10000));
        assert_eq!(output_limit(0, 2, 20000, 10000), Some(10000));
    }

    #[test]
    fn zero_without_context_is_unlimited() {
        assert_eq!(output_limit(0, 2, 0, 0), None);
    }
}
