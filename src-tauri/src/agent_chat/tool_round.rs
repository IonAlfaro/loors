use super::*;

/// How a tool call ran, handed to `settle_tool_record`.
pub(super) struct ToolRunInfo {
    pub(super) step: usize,
    pub(super) denied: bool,
    pub(super) journaled: bool,
    pub(super) started: Instant,
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) async fn execute_tool_call(
        &mut self,
        _step: usize,
        assistant_msg_id: &String,
        attach_shots: &mut Vec<String>,
        request_tools: &[Value],
        session: &mut AgentSession,
        tc: &crate::inference::ToolCall,
    ) -> Result<StepFlow<()>, String> {
        let call_id = tc.id.clone();
        let active_task_id = self.active_task_id();
        let mut record = new_call_record(tc, active_task_id.clone());

        self.emit_executing_progress(&session.id);
        let journaled = is_journaled_tool(&record.name);
        let needs_inspection = needs_interrupted_file_check(&session.messages, &record);
        if journaled {
            self.journal_intent(session, &record)?;
        }
        (self.emit)(AgentChatEvent::ToolStarted {
            session_id: session.id.clone(),
            message_id: assistant_msg_id.clone(),
            call: record.clone(),
        });

        let parsed_res = if tc.function.arguments.trim().is_empty() {
            Ok(json!({}))
        } else {
            serde_json::from_str::<Value>(&tc.function.arguments)
        };
        #[cfg(test)]
        let benchmark_rejection = self
            .benchmark
            .filter(|config| {
                parsed_res
                    .as_ref()
                    .is_ok_and(|args| !config.allows_tool(&tc.function.name, args))
            })
            .map(|_| local_model_benchmark::restriction(&tc.function.name));
        #[cfg(not(test))]
        let benchmark_rejection: Option<String> = None;

        let t0 = Instant::now();
        let mut denied = false;

        let tool_output = self
            .run_tool_call(
                ToolCallInput {
                    active_task_id: &active_task_id,
                    assistant_msg_id,
                    benchmark_rejection,
                    call_id: &call_id,
                    needs_inspection: &needs_inspection,
                    parsed_res,
                    request_tools,
                    tc,
                },
                &mut denied,
                &mut record,
                &mut (*session),
            )
            .await;

        self.settle_tool_record(
            &ToolRunInfo {
                step: _step,
                denied,
                journaled,
                started: t0,
            },
            &mut *attach_shots,
            &mut record,
            &mut *session,
            &tool_output,
        )?;
        session.updated_at = now_epoch_secs();
        save_session_in(&self.dir, &mut (*session)).map_err(|error| {
                    format!("Could not confirm the tool result in session storage. Reload and inspect the target before retrying. {error}")
                })?;

        let model_tool_status = record.status.clone();
        (self.emit)(AgentChatEvent::ToolFinished {
            session_id: session.id.clone(),
            message_id: assistant_msg_id.clone(),
            call: record,
        });

        let tool_message = self.model_tool_message(tc, &tool_output);
        self.llm_messages.push(ChatMessage {
            role: "tool".to_string(),
            content: Some(format!(
                "[Tool status: {model_tool_status}]\n{tool_message}"
            )),
            tool_calls: None,
            tool_call_id: Some(call_id),
            image_paths: Vec::new(),
        });

        if self.cancel.load(Ordering::SeqCst)
            || self.isolated_review_pending
            || self.plan_blocker.is_some()
        {
            return Ok(StepFlow::Break);
        }
        Ok(StepFlow::Next(()))
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) fn settle_tool_record(
        &mut self,
        info: &ToolRunInfo,
        attach_shots: &mut Vec<String>,
        record: &mut AgentToolCallRecord,
        session: &mut AgentSession,
        tool_output: &str,
    ) -> Result<(), String> {
        let ToolRunInfo {
            step: _step,
            denied,
            journaled,
            started: t0,
        } = info;
        if !(*denied) && record.status == "running" {
            record.status = crate::tools::ToolStatus::Success.record_status().into();
        }
        record.duration_ms = t0.elapsed().as_millis() as u64;
        record.output_preview = local_tool_preview(tool_output, 3600);
        self.command_verification
            .observe(&(*record), &self.trimmed_prompt);
        self.record_task_outcome(record, tool_output);
        if self.has_mmproj {
            if let Some(ref shot) = record.screenshot_path {
                if Path::new(shot).exists() {
                    attach_shots.push(shot.clone());
                }
            }
        }

        self.track_stagnation(record, tool_output);
        if let Some(last) = session.messages.last_mut() {
            if *journaled {
                *last.tool_calls.last_mut().ok_or("Missing tool intent")? = record.clone();
            } else {
                last.tool_calls.push(record.clone());
            }
        }
        self.write_checkpoint(session, *_step);
        Ok(())
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    fn active_task_id(&self) -> Option<String> {
        self.state.execution_plan.lock().ok().and_then(|slot| {
            slot.as_ref().and_then(|plan| {
                plan.tasks
                    .iter()
                    .find(|task| task.status == PlanTaskStatus::InProgress)
                    .map(|task| task.id.clone())
            })
        })
    }

    fn emit_executing_progress(&self, session_id: &str) {
        (self.emit)(AgentChatEvent::HarnessProgress {
            session_id: session_id.to_string(),
            phase: "executing".into(),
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

    /// Records that the call was requested before it runs, so an interruption leaves a trace.
    fn journal_intent(
        &self,
        session: &mut AgentSession,
        record: &AgentToolCallRecord,
    ) -> Result<(), String> {
        let mut intent = record.clone();
        intent.status = "uncertain".into();
        intent.output_preview = "Execution was requested. Its outcome is unknown until confirmed. Inspect the target before repeating this operation.".into();
        session
            .messages
            .last_mut()
            .ok_or("Missing assistant message")?
            .tool_calls
            .push(intent);
        save_session_in(&self.dir, &mut (*session))
    }

    /// The tool output as the model sees it, bounded to the context window.
    fn model_tool_message(&self, tc: &crate::inference::ToolCall, tool_output: &str) -> String {
        let mut tool_message =
            tool_result_for_model(tool_output, tool_result_limit(self.context_size));
        if self.adaptive_tools
            && tool_message != tool_output
            && matches!(
                tc.function.name.as_str(),
                "read_file" | "list_files" | "grep_search"
            )
        {
            tool_message.push_str("\n[Output shortened. Use grep_search to find a symbol or phrase, then read only the matching line range. For directory listings, scope the path.]");
        }
        tool_message
    }

    /// Updates verification, failed-check and evidence bookkeeping for the active task.
    fn record_task_outcome(&mut self, record: &AgentToolCallRecord, tool_output: &str) {
        // A file mutation invalidates earlier command verification for the active task.
        if let Some(task_id) = &record.task_id {
            if let Ok(mut checks) = self.state.task_verification.lock() {
                if matches!(
                    record.name.as_str(),
                    "edit_file"
                        | "write_file"
                        | "delete_file"
                        | "create_excel"
                        | "create_csv"
                        | "create_word"
                        | "create_pdf"
                ) && record.status != "denied"
                {
                    checks.insert(task_id.clone(), false);
                } else if record.successful_command() {
                    if let Some(verified) = checks.get_mut(task_id) {
                        *verified = true;
                    }
                }
            }
        }
        if record.name == "run_cmd" {
            if let Some(task_id) = &record.task_id {
                if let Ok(mut failures) = self.state.task_failed_checks.lock() {
                    if !record.successful_command() {
                        failures
                            .entry(task_id.clone())
                            .or_default()
                            .insert(command_identity(&record.args_json));
                    } else if let Some(commands) = failures.get_mut(task_id) {
                        commands.remove(&command_identity(&record.args_json));
                    }
                }
            }
        }
        let work_tool = is_work_tool(&record.name);
        if record.name == "set_execution_plan" {
            self.plan_blocker = self.plan_errors.observe(
                &record.status,
                tool_output,
                self.state.budget.identical_results,
                &self.command_verification,
            );
        }
        if record.status == "success" && work_tool {
            if let Some(task_id) = &record.task_id {
                if let Ok(mut evidence) = self.state.task_evidence.lock() {
                    evidence
                        .entry(task_id.clone())
                        .or_default()
                        .push(record.id.clone());
                }
            }
        }
    }

    /// Detects repeated identical results and resets the counters when real progress happened.
    fn track_stagnation(&mut self, record: &AgentToolCallRecord, tool_output: &str) {
        let work_tool = is_work_tool(&record.name);
        let check_recovered = if record.name == "run_cmd" {
            let key = (record.task_id.clone(), command_identity(&record.args_json));
            if record.successful_command() {
                self.failed_commands.remove(&key)
            } else {
                self.failed_commands.insert(key);
                false
            }
        } else {
            false
        };
        if check_recovered
            || (record.status == "success"
                && matches!(
                    record.name.as_str(),
                    "edit_file" | "write_file" | "delete_file"
                )
                && (record.added_lines > 0
                    || record.removed_lines > 0
                    || (record.name == "write_file" && !record.file_existed)))
        {
            self.observed_results.clear();
            self.stagnant = false;
        }
        // Compare actual tool results within the current period of progress.
        if work_tool {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            record.task_id.hash(&mut hash);
            record.name.hash(&mut hash);
            record.args_json.hash(&mut hash);
            record.status.hash(&mut hash);
            tool_output.hash(&mut hash);
            let count = self.observed_results.entry(hash.finish()).or_default();
            *count += 1;
            if *count >= self.state.budget.identical_results {
                self.stagnant = true;
            }
        }
    }

    /// Persists the plan state so an interrupted turn can resume.
    fn write_checkpoint(&self, session: &mut AgentSession, step: usize) {
        if let (Ok(plan), Ok(evidence), Ok(failures), Ok(verification), Ok(review_attempts)) = (
            self.state.execution_plan.lock(),
            self.state.task_evidence.lock(),
            self.state.task_failed_checks.lock(),
            self.state.task_verification.lock(),
            self.state.task_review_attempts.lock(),
        ) {
            if let Some(plan) = plan.as_ref() {
                session.execution_checkpoint = Some(json!({
                    "version": 1,
                    "awaitingApproval": self.work_mode == AgentWorkMode::Plan,
                    "workspace": session.workspace,
                    "originalRequestId": &self.original_request_id,
                    "plan": plan,
                    "evidence": &*evidence,
                    "failedChecks": &*failures,
                    "verification": &*verification,
                    "commandVerification": &self.command_verification,
                    "reviewAttempts": &*review_attempts,
                    "telemetry": {
                        "iterations": step,
                        "iterationLimit": self.state.budget.iterations,
                        "inferences": self.state.inference_count.load(Ordering::SeqCst),
                        "inferenceLimit": self.state.budget.total_inferences,
                        "recoveries": self.replans,
                        "recoveryLimit": self.state.budget.recovery_attempts,
                    },
                }));
            }
        }
    }
}

fn new_call_record(
    tc: &crate::inference::ToolCall,
    task_id: Option<String>,
) -> AgentToolCallRecord {
    AgentToolCallRecord {
        id: tc.id.clone(),
        name: tc.function.name.clone(),
        args_json: tc.function.arguments.clone(),
        status: "running".to_string(),
        output_preview: String::new(),
        duration_ms: 0,
        exit_code: None,
        task_id,
        file_path: None,
        previous_content: None,
        undo_expected_state: None,
        file_existed: false,
        diff_preview: None,
        added_lines: 0,
        removed_lines: 0,
        screenshot_path: None,
        cursor_x: None,
        cursor_y: None,
        undone: false,
    }
}

/// Whether the call changes state and so gets an intent entry in the session journal.
fn is_journaled_tool(name: &str) -> bool {
    !READONLY_TOOLS.contains(&name)
        && !matches!(
            name,
            "ask_question"
                | "ask_user"
                | "search_knowledge"
                | "knowledge_tree"
                | "enable_tools"
                | "set_execution_plan"
                | "update_todo_list"
        )
}

/// Planning and tool-discovery calls do not count as work toward the task.
fn is_work_tool(name: &str) -> bool {
    !matches!(
        name,
        "set_execution_plan" | "update_todo_list" | tool_catalog::ENABLE_TOOL
    )
}
