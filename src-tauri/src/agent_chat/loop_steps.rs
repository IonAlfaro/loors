//! One round of the agent loop: limits, stagnation, the model's answer and what follows from it.

use super::no_tools::LAST_ROUND_NOTICE;
use super::permissions::AgentWorkMode;
use super::plan::{current_todo, TurnOutcome};
use super::session_storage::save_session_in;
use super::turn_loop::{StepFlow, TurnLoop};
use super::turn_setup::new_assistant_message;
use super::types::{AgentChatEvent, AgentChatMessage, AgentSession, AgentToolCallRecord};
use super::{now_epoch_secs, tool_dispatch, tool_round};
use crate::inference::{parse_inline_tool_calls, ChatMessage};
use crate::knowledge::KnowledgeIndex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) fn recover_from_stagnation(
        &mut self,
        session: &mut AgentSession,
    ) -> Result<Option<()>, String> {
        if self.so_far.stagnant {
            if self.work_mode == AgentWorkMode::Agent
                && self.so_far.replans < self.state.budget.recovery_attempts
            {
                self.so_far.replans += 1;
                (self.emit)(AgentChatEvent::HarnessProgress {
                    session_id: session.id.clone(),
                    phase: "recovering".into(),
                    task_title: current_todo(self.state),
                    inferences: self.state.inference_count.load(Ordering::SeqCst),
                    inference_limit: self.state.budget.total_inferences,
                });
                self.so_far.stagnant = false;
                self.so_far.observed_results.clear();
                self.so_far.last_call_sig.clear();
                self.so_far.repeat_count = 0;
                self.llm_messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(format!(
                            "Loors detected repeated identical tool results. Recovery attempt {replans}/{}. Diagnose the blocker, inspect relevant evidence, and choose a materially different strategy. Keep the original objective and the work already done. Do not repeat the same failed operation without new evidence. If blocked, report failure.", self.state.budget.recovery_attempts, replans = self.so_far.replans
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
        if sig == self.so_far.last_call_sig {
            self.so_far.repeat_count += 1;
        } else {
            self.so_far.last_call_sig = sig;
            self.so_far.repeat_count = 1;
        }
    }

    /// What follows a round of tool calls: stop for a pending review or a presented plan, show
    /// the model the screenshots and warn it about repeating itself. `true` ends the turn.
    pub(super) fn settle_after_tools(&mut self, attach_shots: Vec<String>) -> bool {
        if self.so_far.isolated_review_pending {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = "Isolated changes are waiting for user review. No proposed changes have been applied. Apply or reject them in the review panel before continuing.".into();
            return true;
        }

        if self.so_far.plan_presented {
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

        if self.so_far.repeat_count >= 3 {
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
            self.so_far.repeat_count = 0;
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
                    "recoveries": self.so_far.replans,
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
            context_used_chars: self.so_far.used_chars,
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
            self.so_far.wrapping_up = true;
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
            self.so_far.degenerate_retries = 0;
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

        self.so_far.prefetched.clear();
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
            || !tool_calls
                .iter()
                .all(|tc| crate::tool_rules::only_reads_locally(&tc.function.name))
        {
            return;
        }
        self.so_far.prefetched = read_together(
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
            assert!(crate::tool_rules::only_reads_locally(name), "{name}");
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
            assert!(!crate::tool_rules::only_reads_locally(name), "{name}");
        }
    }
}
