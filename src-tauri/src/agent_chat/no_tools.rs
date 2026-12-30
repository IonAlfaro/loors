//! How a turn ends when the model answers without calling any tool.

use super::history::LEGACY_TOOL_SUMMARY;
use super::permissions::AgentWorkMode;
use super::plan::TurnOutcome;
use super::turn_loop::{StepFlow, TurnLoop};
use super::types::AgentChatEvent;
use crate::inference::ChatMessage;
use std::sync::atomic::Ordering;

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) fn push_chat_text(&mut self, role: &str, content: String) {
        self.llm_messages.push(ChatMessage {
            role: role.into(),
            content: Some(content),
            tool_calls: None,
            tool_call_id: None,
            image_paths: Vec::new(),
        });
    }

    fn end_turn_incomplete(&mut self, summary: impl Into<String>) -> StepFlow<()> {
        self.execution.finish(TurnOutcome::Incomplete);
        self.final_summary = summary.into();
        StepFlow::Break
    }

    pub(super) fn finish_without_tool_calls(
        &mut self,
        step: usize,
        output_truncated: bool,
        resp: &crate::inference::ChatResponse,
    ) -> Result<StepFlow<()>, String> {
        if resp.content.contains(LEGACY_TOOL_SUMMARY) {
            if step < self.max_steps && !self.so_far.retried_tool_summary {
                self.so_far.retried_tool_summary = true;
                self.push_chat_text("user", "Answer the original question directly with the results available. If they do not provide enough data, explain what is missing.".into());
                return Ok(StepFlow::Continue);
            }
            return Ok(self.end_turn_incomplete(
                "The model returned an internal summary instead of answering.",
            ));
        }
        let truncated = output_truncated || resp.content.trim().is_empty();
        if truncated && step < self.max_steps && self.so_far.repeat_count < 3 {
            self.so_far.repeat_count += 1;
            self.so_far.degenerate_retries += 1;
            if !resp.content.trim().is_empty() {
                self.push_chat_text("assistant", resp.content.clone());
            }
            self.push_chat_text(
                "user",
                "Your previous turn was cut off by the length limit while reasoning. Continue by running the pending tool or give your final answer.".to_string(),
            );
            return Ok(StepFlow::Continue);
        }
        if truncated {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = "The model did not produce a complete final response.".to_string();
            return Ok(StepFlow::Next(()));
        }
        // The model stopped calling tools, so the turn is over: a free loop, like a person at
        // the keyboard. The one thing worth a reminder is work it changed and never ran
        // successfully.
        if self.work_mode == AgentWorkMode::Agent && self.so_far.unchecked_edits {
            if !self.so_far.verify_reminded
                && step < self.max_steps
                && self.state.inference_count.load(Ordering::SeqCst)
                    < self.state.budget.total_inferences
            {
                self.so_far.verify_reminded = true;
                if !resp.content.trim().is_empty() {
                    self.push_chat_text("assistant", resp.content.clone());
                }
                self.push_chat_text("user", UNCHECKED_EDITS_REMINDER.into());
                return Ok(StepFlow::Continue);
            }
            self.execution.finish(TurnOutcome::Unverified);
            self.final_summary =
                "The changes were saved, but nothing ran successfully after the last one, so they are unverified."
                    .into();
            return Ok(StepFlow::Next(()));
        }
        // Something ran successfully after the last change (or nothing changed), so a check
        // that failed along the way does not make the work unverified; one the user asked for
        // explicitly still does.
        if let Some(summary) = self
            .command_verification
            .requested_check_summary()
            .filter(|_| self.work_mode == AgentWorkMode::Agent)
        {
            self.execution.finish(TurnOutcome::Unverified);
            self.final_summary = summary.into();
        } else if self.so_far.wrapping_up {
            // It answered because it was told to: the limit is still why the turn ends.
            self.execution.finish(TurnOutcome::StepLimit);
        } else {
            self.execution.finish(TurnOutcome::Completed);
            self.final_summary.clear();
        }
        Ok(StepFlow::Next(()))
    }
}

/// Said before the last model call the limits of the turn allow.
pub(super) const LAST_ROUND_NOTICE: &str = "This is your last round in this turn: another tool call would end it without an answer. Do not call tools. Answer the user now with what you have: what you found or changed, what you checked, and what is left to do.";

/// Said once when the model finishes right after changing files without running anything.
pub(super) const UNCHECKED_EDITS_REMINDER: &str = "Nothing has run successfully since your last change, so it is not known to work. Check it by running it: browser_action for a page (url = its path), the tests, or the program on a small example. Fix what fails, then finish. If it cannot be run here, say what is unverified.";
