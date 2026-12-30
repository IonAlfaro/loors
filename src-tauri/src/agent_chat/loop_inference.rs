//! One call to the model inside a turn: what it is asked, how its answer is streamed and what
//! happens when it fails.

use super::plan::TurnOutcome;
use super::turn_loop::{StepFlow, TurnLoop};
use super::types::{AgentChatEvent, AgentSession};
use super::{build_ephemeral_turn_state, context, step_down_reasoning};
use crate::inference::context_window::{chat_prompt_tokens, chat_tool_bytes};
use crate::inference::ModelError;
use crate::inference::{ChatMessage, ChatRequest};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Instant;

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
            self.so_far
                .tightened_budget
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
                            self.so_far.tightened_budget = Some(threshold);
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
        self.so_far.used_chars = request_messages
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
                    || result
                        .as_ref()
                        .is_err_and(|err| *err == ModelError::Cancelled) =>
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
                self.so_far.degenerate_retries,
                self.context_size,
                prompt_tokens,
            ),
            min_p: Some(self.profile.min_p),
            repeat_penalty: Some(if self.so_far.degenerate_retries > 0 {
                self.profile.repeat_penalty.max(1.1) + 0.05 * self.so_far.degenerate_retries as f32
            } else {
                self.profile.repeat_penalty
            }),
            seed: Some(if self.profile.seed >= 0 {
                self.profile
                    .seed
                    .wrapping_add(self.so_far.degenerate_retries as i64)
            } else {
                self.profile.seed
            }),
            reasoning_effort: step_down_reasoning(
                session.reasoning_effort.as_deref(),
                self.so_far.degenerate_retries,
            ),
        }
    }

    /// A failed model call: reveal a rejected-but-permitted tool and retry, else end in error.
    fn handle_chat_failure<R>(
        &mut self,
        err: ModelError,
        step: usize,
        request_tools: &[Value],
        session: &mut AgentSession,
    ) -> StepFlow<R> {
        if let ModelError::UnofferedTool(rejected) = &err {
            // Revealing a permitted hidden tool is bounded by the catalog
            // size and is progress, so it does not consume the budget
            // reserved for genuinely unknown tool names.
            let loaded = rejected
                .as_deref()
                .is_some_and(|name| self.tool_catalog.reveal_rejected_tool(request_tools, name));
            if step < self.max_steps
                && (loaded
                    || self.so_far.rejected_tool_recoveries
                        < self.state.budget.recovery_attempts.max(2))
                && self.state.inference_count.load(Ordering::SeqCst)
                    < self.state.budget.total_inferences
            {
                if !loaded {
                    self.so_far.rejected_tool_recoveries += 1;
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
        if matches!(err, ModelError::InvalidToolArguments(_))
            && step < self.max_steps
            && self.so_far.rejected_tool_recoveries < self.state.budget.recovery_attempts.max(2)
            && self.state.inference_count.load(Ordering::SeqCst)
                < self.state.budget.total_inferences
        {
            // A call that breaks its own schema is the model's to correct, like any failed
            // tool call; nothing from that response ran.
            self.so_far.rejected_tool_recoveries += 1;
            self.push_chat_text(
                "user",
                format!("{err}. No tool from that response was executed. Send the call again with arguments that follow the tool's schema."),
            );
            return StepFlow::Continue;
        }
        // The connection dropped or the provider was busy: the same step is asked again, as a
        // new message, rather than losing the turn. What arrived before the drop stays shown.
        if err.is_transient()
            && !self.cancel.load(Ordering::SeqCst)
            && step < self.max_steps
            && self.so_far.transient_retries < MAX_TRANSIENT_RETRIES
            && self.state.inference_count.load(Ordering::SeqCst)
                < self.state.budget.total_inferences
        {
            self.so_far.transient_retries += 1;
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
        self.final_summary = err.to_string();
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
