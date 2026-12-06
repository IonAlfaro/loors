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
                    task_title: self.state.execution_plan.lock().ok().and_then(|slot| {
                        slot.as_ref().and_then(|plan| {
                            plan.tasks
                                .iter()
                                .find(|task| task.status == PlanTaskStatus::InProgress)
                                .map(|task| task.title.clone())
                        })
                    }),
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
                            "Harness detected repeated identical tool results. Recovery attempt {replans}/{}. Diagnose the blocker, inspect relevant evidence, and choose a materially different strategy. Preserve the approved objective and completed tasks. Update the plan only if needed. Do not repeat the same failed operation without new evidence. If blocked, report failure.", self.state.budget.recovery_attempts, replans = self.replans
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
            self.state,
        )?;
        let request_tools = self.tool_catalog.request_tools();
        let tool_bytes = chat_tool_bytes(&request_tools);
        let mut request_messages = context::project_for_request(
            &self.llm_messages,
            &session.messages,
            tool_bytes,
            self.effective_compact_budget,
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
                "estimado"
            };
            self.final_summary = format!(
                    "The {source} context ({prompt_tokens} tokens) leaves no room for the reply ({} tokens). Reduce the content of the turn or adjust the agent's budget to the server's active context.", self.context_size
                );
            if let Some(last) = session.messages.last_mut() {
                last.content = self.final_summary.clone();
            }
            return Ok(None);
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
        _step: usize,
        assistant_msg_id: &str,
        request_messages: Vec<ChatMessage>,
        request_tools: &[Value],
        prompt_tokens: usize,
        session: &mut AgentSession,
    ) -> Result<StepFlow<crate::inference::ChatResponse>, String> {
        let sid_clone = session.id.clone();
        let mid_clone = assistant_msg_id.to_string();
        let chat_req = ChatRequest {
            messages: request_messages,
            tools: request_tools.to_vec(),
            temperature: self.profile.temperature,
            top_p: Some(self.profile.top_p),
            max_tokens: if self.context_size > 0 && prompt_tokens < self.context_size as usize {
                let available = self.context_size - prompt_tokens as u32;
                Some(if self.profile.max_tokens == 0 {
                    available
                } else {
                    self.profile.max_tokens.min(available)
                })
            } else if self.profile.max_tokens > 0 {
                Some(self.profile.max_tokens)
            } else {
                None
            },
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
        };

        let inference_start = Instant::now();
        let mut first_token_ms = None;
        let mut step_started_content = true;
        let chat_res = if let Some(p) = self.port {
            self.llama
                .chat_stream(p, chat_req, Some(&self.cancel), |is_thinking, tok| {
                    if !tok.is_empty() && first_token_ms.is_none() {
                        first_token_ms = Some(inference_start.elapsed().as_millis() as u64);
                    }
                    if let Some(last) = session.messages.last_mut() {
                        if is_thinking {
                            last.thinking.push_str(tok);
                        } else {
                            if !last.content.is_empty()
                                && !last.content.ends_with('\n')
                                && !last.content.ends_with(' ')
                                && _step > 1
                                && step_started_content
                            {
                                last.content.push_str("\n\n");
                                (self.emit)(AgentChatEvent::Token {
                                    session_id: sid_clone.clone(),
                                    message_id: mid_clone.clone(),
                                    is_thinking: false,
                                    token: "\n\n".to_string(),
                                });
                            }
                            step_started_content = false;
                            last.content.push_str(tok);
                        }
                    }
                    (self.emit)(AgentChatEvent::Token {
                        session_id: sid_clone.clone(),
                        message_id: mid_clone.clone(),
                        is_thinking,
                        token: tok.to_string(),
                    });
                })
                .await
        } else {
            crate::inference::cloud::chat_stream_cloud(
                &session.model_path,
                chat_req,
                Some(&self.cancel),
                |is_thinking, tok| {
                    if !tok.is_empty() && first_token_ms.is_none() {
                        first_token_ms = Some(inference_start.elapsed().as_millis() as u64);
                    }
                    if let Some(last) = session.messages.last_mut() {
                        if is_thinking {
                            last.thinking.push_str(tok);
                        } else {
                            if !last.content.is_empty()
                                && !last.content.ends_with('\n')
                                && !last.content.ends_with(' ')
                                && _step > 1
                                && step_started_content
                            {
                                last.content.push_str("\n\n");
                                (self.emit)(AgentChatEvent::Token {
                                    session_id: sid_clone.clone(),
                                    message_id: mid_clone.clone(),
                                    is_thinking: false,
                                    token: "\n\n".to_string(),
                                });
                            }
                            step_started_content = false;
                            last.content.push_str(tok);
                        }
                    }
                    (self.emit)(AgentChatEvent::Token {
                        session_id: sid_clone.clone(),
                        message_id: mid_clone.clone(),
                        is_thinking,
                        token: tok.to_string(),
                    });
                },
            )
            .await
        };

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
            Err(err) => {
                if let Some(rejected) = crate::inference::llama_cpp::rejected_tool_name(&err) {
                    // Revealing a permitted hidden tool is bounded by the catalog
                    // size and is progress, so it does not consume the budget
                    // reserved for genuinely unknown tool names.
                    let loaded = rejected.is_some_and(|name| {
                        self.tool_catalog.reveal_rejected_tool(request_tools, name)
                    });
                    if _step < self.max_steps
                        && (loaded
                            || self.rejected_tool_recoveries
                                < self.state.budget.recovery_attempts.max(2))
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
                        return Ok(StepFlow::Continue);
                    }
                }
                self.execution.finish(TurnOutcome::Error);
                self.final_summary = err.clone();
                if let Some(last) = session.messages.last_mut() {
                    if !last.content.is_empty() {
                        last.content.push_str("\n\n");
                    }
                    last.content.push_str(&format!("Error: {err}"));
                }
                return Ok(StepFlow::Break);
            }
        };
        Ok(StepFlow::Next(resp))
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
            task_title: self.state.execution_plan.lock().ok().and_then(|slot| {
                slot.as_ref().and_then(|plan| {
                    plan.tasks
                        .iter()
                        .find(|task| task.status == PlanTaskStatus::InProgress)
                        .map(|task| task.title.clone())
                })
            }),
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

    /// What follows a round of tool calls: stop for a pending review or a plan blocker, show
    /// the model the screenshots and warn it about repeating itself. `true` ends the turn.
    pub(super) fn settle_after_tools(&mut self, attach_shots: Vec<String>) -> bool {
        if self.isolated_review_pending {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = "Isolated changes are waiting for user review. No proposed changes have been applied. Apply or reject them in the review panel before continuing.".into();
            return true;
        }

        if let Some(summary) = self.plan_blocker.take() {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = summary;
            return true;
        }
        if !attach_shots.is_empty() {
            self.llm_messages.push(ChatMessage {
                role: "user".to_string(),
                content: Some("[Browser screenshot attached for visual inspection]".to_string()),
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

        // Persist the terminal outcome with the existing plan checkpoint.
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
