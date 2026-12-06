use super::*;

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    fn push_chat_text(&mut self, role: &str, content: String) {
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

    pub(super) async fn finish_without_tool_calls(
        &mut self,
        step: usize,
        output_truncated: &bool,
        request_tools: &[Value],
        resp: &crate::inference::ChatResponse,
        session: &mut AgentSession,
        turn: &Arc<AgentTurnState>,
    ) -> Result<StepFlow<()>, String> {
        if resp.content.contains(LEGACY_TOOL_SUMMARY) {
            if step < self.max_steps && !self.retried_tool_summary {
                self.retried_tool_summary = true;
                self.push_chat_text("user", "Answer the original question directly with the results available. If they do not provide enough data, explain what is missing.".into());
                return Ok(StepFlow::Continue);
            }
            return Ok(self.end_turn_incomplete(
                "The model returned an internal summary instead of answering.",
            ));
        }
        let truncated = (*output_truncated) || resp.content.trim().is_empty();
        if truncated && step < self.max_steps && self.repeat_count < 3 {
            self.repeat_count += 1;
            self.degenerate_retries += 1;
            if !resp.content.trim().is_empty() {
                self.push_chat_text("assistant", resp.content.clone());
            }
            self.push_chat_text(
                "user",
                "Your previous turn was cut off by the length limit while reasoning. Continue by running the pending tool or give your final answer.".to_string(),
            );
            return Ok(StepFlow::Continue);
        }
        if let Some(remaining) =
            unfinished_plan_tasks(turn).filter(|_| self.work_mode == AgentWorkMode::Agent)
        {
            if step < self.max_steps && self.plan_reminders < 3 {
                self.plan_reminders += 1;
                self.push_chat_text("assistant", resp.content.clone());
                self.push_chat_text("user", format!("Execution plan is unfinished: {remaining}. Continue the next ready task, verify results, and update set_execution_plan. If blocked, explain the blocker without claiming completion."));
                return Ok(StepFlow::Continue);
            }
            return Ok(self.end_turn_incomplete(format!("Unfinished plan: {remaining}")));
        }
        if let Some(summary) = self.command_verification.incomplete_summary() {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = summary.into();
        } else if truncated {
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = "The model did not produce a complete final response.".to_string();
        } else if self.work_mode == AgentWorkMode::Agent
            && self.command_verification.needs_additional_check()
        {
            if !self.prompted_additional_check
                && step < self.max_steps
                && self.state.inference_count.load(Ordering::SeqCst)
                    < self.state.budget.total_inferences
            {
                self.prompted_additional_check = true;
                self.push_chat_text("user", "The failing check passed after your edit. Before closing, run a distinct check that exercises a related behavior the fix should preserve. Use an existing test or a focused runtime check. Repeating the same command with a wrapper, inspecting a diff, or reporting expected behavior does not establish additional coverage. If you cannot run a suitable check, explain what remains unverified.".into());
                return Ok(StepFlow::Continue);
            }
            self.execution.finish(TurnOutcome::Incomplete);
            self.final_summary = "Partial verification: the original failure was checked after the fix, but there is no separate passing check for related behavior.".into();
        } else if self.work_mode == AgentWorkMode::Agent {
            // All deterministic plan and verification gates have passed.
            // Evaluate the candidate semantically in a separate, tool-free
            // inference on the same provider and under the same budget.
            // Protocol-level missing calls can be detected without a reviewer.
            let missing_tool_call = matches!(
                resp.finish_reason.as_deref(),
                Some("tool_calls" | "function_call")
            );
            let (verdict, changes_made) = if missing_tool_call {
                (Some(CompletionVerdict::Continue), false)
            } else {
                self.review_completion(session, &resp.content).await
            };
            if self.cancel.load(Ordering::SeqCst) {
                self.execution.finish(TurnOutcome::Cancelled);
                self.final_summary = "Stopped by the user.".into();
                return Ok(StepFlow::Break);
            }
            return Ok(self.apply_verdict(verdict, changes_made, step, request_tools, resp));
        } else {
            self.execution.finish(TurnOutcome::Completed);
            self.final_summary.clear();
        }
        Ok(StepFlow::Next(()))
    }

    /// Asks the model, without tools, whether the candidate answer completes the objective.
    async fn review_completion(
        &mut self,
        session: &AgentSession,
        candidate: &str,
    ) -> (Option<CompletionVerdict>, bool) {
        if !self.state.reserve_inference() {
            return (None, false);
        }
        self.execution.verify_completion();
        (self.emit)(AgentChatEvent::HarnessProgress {
            session_id: session.id.clone(),
            phase: "verifying".into(),
            task_title: None,
            inferences: self.state.inference_count.load(Ordering::SeqCst),
            inference_limit: self.state.budget.total_inferences,
        });
        let plan = self
            .state
            .execution_plan
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let char_budget = if self.bounded_context && self.context_size > 0 {
            (self.context_size as usize)
                .saturating_sub(1024)
                .saturating_mul(2)
                .clamp(1200, 12000)
        } else {
            12000
        };
        let (data, ids) = completion_review_data(
            &session.messages,
            candidate,
            plan.as_ref(),
            char_budget,
            self.original_request_id.as_deref(),
        );
        // Files changed or outside actions taken this turn: the kind of work a missing
        // verdict must not wave through.
        let changes_made = ids.values().any(|effect| *effect != "command");
        let verdict = review_turn_completion(
            self.llama,
            self.port,
            &session.model_path,
            data,
            &ids,
            &self.cancel,
        )
        .await;
        (verdict, changes_made)
    }

    /// Turns the reviewer's verdict into the turn outcome, or a recovery nudge.
    fn apply_verdict(
        &mut self,
        verdict: Option<CompletionVerdict>,
        changes_made: bool,
        step: usize,
        request_tools: &[Value],
        resp: &crate::inference::ChatResponse,
    ) -> StepFlow<()> {
        match verdict {
            Some(CompletionVerdict::Answered | CompletionVerdict::CompletedAction) => {
                self.execution.finish(TurnOutcome::Completed);
                self.final_summary.clear();
            }
            Some(CompletionVerdict::NeedsInput) => {
                self.execution.finish(TurnOutcome::NeedsInput);
                self.final_summary = "The agent requires user input before proceeding.".into();
            }
            Some(CompletionVerdict::Blocked) => {
                self.execution.finish(TurnOutcome::Blocked);
                self.final_summary =
                    "The agent reported a blocker; the requested objective is not complete.".into();
            }
            Some(CompletionVerdict::Continue) => {
                if !request_tools.is_empty()
                    && step < self.max_steps
                    && self.premature_finish_recoveries < self.state.budget.recovery_attempts
                    && self.state.inference_count.load(Ordering::SeqCst)
                        < self.state.budget.total_inferences
                {
                    self.premature_finish_recoveries += 1;
                    if !resp.content.trim().is_empty() {
                        self.push_chat_text("assistant", resp.content.clone());
                    }
                    self.push_chat_text("user", "Completion check found the original objective unfinished. Continue only the remaining work using the appropriate advertised tools; do not repeat already successful side effects. Respect all permissions. Report actual results, a concrete blocker, or a necessary question.".into());
                    return StepFlow::Continue;
                }
                self.execution.finish(TurnOutcome::Incomplete);
                self.final_summary = "The completion check found unfinished work; the recovery budget or available tools were insufficient.".into();
            }
            Some(CompletionVerdict::Uncertain) | None if !changes_made => {
                // A reply with nothing changed behind it: the answer stands, the check just
                // could not confirm it. Say so without calling the work incomplete.
                self.execution.finish(TurnOutcome::Unverified);
                self.final_summary =
                    "The completion check could not confirm this reply. Nothing was changed, so review the answer yourself."
                        .into();
            }
            Some(CompletionVerdict::Uncertain) | None => {
                // Do not blindly retry operations when evidence may be
                // missing or the reviewer returned invalid output.
                self.execution.finish(TurnOutcome::Incomplete);
                self.final_summary =
                    "The agent could not verify completion from the available evidence.".into();
            }
        }
        StepFlow::Next(())
    }
}

/// The unfinished tasks of the execution plan as `id: title; ...`, if a plan is unfinished.
fn unfinished_plan_tasks(turn: &AgentTurnState) -> Option<String> {
    turn.execution_plan.lock().ok().and_then(|slot| {
        slot.as_ref()
            .filter(|plan| !plan.is_complete())
            .map(|plan| {
                plan.tasks
                    .iter()
                    .filter(|task| task.status != PlanTaskStatus::Done)
                    .map(|task| format!("{}: {}", task.id, task.title))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
    })
}
