use super::*;

/// Per-call inputs of `TurnLoop::run_tool_call`.
pub(super) struct ToolCallInput<'a> {
    pub(super) active_task_id: &'a Option<String>,
    pub(super) assistant_msg_id: &'a String,
    pub(super) benchmark_rejection: Option<String>,
    pub(super) call_id: &'a String,
    pub(super) needs_inspection: &'a bool,
    pub(super) parsed_res: Result<Value, serde_json::Error>,
    pub(super) request_tools: &'a [Value],
    pub(super) tc: &'a crate::inference::ToolCall,
}

/// Identity of the tool call being executed, shared by its sub-steps.
pub(super) struct ToolCallRef<'a> {
    pub(super) assistant_msg_id: &'a String,
    pub(super) call_id: &'a String,
    pub(super) tc: &'a crate::inference::ToolCall,
    pub(super) parsed_args: &'a Value,
    pub(super) tool_name: &'a str,
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) async fn run_tool_call(
        &mut self,
        input: ToolCallInput<'_>,
        denied: &mut bool,
        record: &mut AgentToolCallRecord,
        session: &mut AgentSession,
    ) -> String {
        let ToolCallInput {
            active_task_id,
            assistant_msg_id,
            benchmark_rejection,
            call_id,
            needs_inspection,
            parsed_res,
            request_tools,
            tc,
        } = input;
        let parsed_args = match parsed_res {
            Ok(parsed_args) => parsed_args,
            Err(parse_err) => {
                record.status = "error".to_string();
                return format!(
                    "JSON syntax error in arguments for '{}': {parse_err}. Fix the JSON and retry.",
                    tc.function.name
                );
            }
        };
        let tool_name = tc.function.name.as_str();
        let mut parsed_args = parsed_args;
        if self.work_mode == AgentWorkMode::Plan && tool_name == "set_execution_plan" {
            // Plan mode only proposes: whatever statuses the model sends, the
            // proposal is stored as pending until the user approves it.
            if let Some(tasks) = parsed_args.get_mut("tasks").and_then(Value::as_array_mut) {
                for task in tasks.iter_mut().filter_map(Value::as_object_mut) {
                    task.insert("status".into(), Value::String("pending".into()));
                }
            }
        }
        if self.work_mode == AgentWorkMode::Agent
            && tool_name == "set_execution_plan"
            && self
                .state
                .execution_plan
                .lock()
                .is_ok_and(|slot| slot.is_none())
        {
            // A brand-new plan with nothing started: begin its first unblocked task now,
            // otherwise the next work tool (often in the same round) is refused until
            // the model spends another call just to start it.
            if let Some(tasks) = parsed_args.get_mut("tasks").and_then(Value::as_array_mut) {
                let started = tasks.iter().any(|t| {
                    t.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("in_progress"))
                });
                let first = tasks.iter_mut().find(|t| {
                    t.get("depends_on")
                        .is_none_or(|d| d.as_array().is_some_and(|a| a.is_empty()) || d.is_null())
                });
                if let (false, Some(task)) = (started, first) {
                    if let Some(obj) = task.as_object_mut() {
                        obj.insert("status".into(), Value::String("in_progress".into()));
                    }
                }
            }
        }
        let commands = permission_commands(tool_name, &parsed_args);
        let permission = self.rejected_commands.permission(
            tool_name,
            commands.clone(),
            self.command_verification.edited,
        );
        let reapproval = permission == RejectedCommandPermission::AskAfterEdit;

        if let Some(message) =
            self.denial_before_routing(*needs_inspection, &parsed_args, session, tool_name)
        {
            return deny(denied, record, message);
        }
        if let Some(route) = self
            .tool_catalog
            .route(request_tools, tool_name, &parsed_args)
        {
            return match route {
                Ok(message) => message,
                Err(message) => {
                    record.status = "error".into();
                    message
                }
            };
        }
        if let Some(message) = benchmark_rejection {
            return deny(denied, record, message);
        }
        if let Some(message) =
            self.denial_after_routing(permission, active_task_id.is_none(), session, tc)
        {
            return deny(denied, record, message);
        }
        if tool_name == "run_isolated_cmd" {
            return self
                .run_isolated_command_tool(
                    commands,
                    denied,
                    &parsed_args,
                    record,
                    session,
                    tool_name,
                )
                .await;
        }
        if !reapproval && !self.needs_permission_prompt(session, &tc.function.name) {
            return self
                .dispatch_call(call_id, session, tc, &parsed_args, record)
                .await;
        }
        let (needs_user_approval, summary) = self
            .review_tool_permission(&reapproval, &mut *session, tc)
            .await;
        if self.cancel.load(Ordering::SeqCst) {
            *denied = true;
            record.status = "cancelled".into();
            "Cancelled before tool execution.".into()
        } else if !needs_user_approval {
            self.dispatch_call(call_id, session, tc, &parsed_args, record)
                .await
        } else {
            self.ask_permission_and_dispatch(
                &ToolCallRef {
                    assistant_msg_id,
                    call_id,
                    tc,
                    parsed_args: &parsed_args,
                    tool_name,
                },
                commands,
                summary,
                denied,
                record,
                session,
            )
            .await
        }
    }

    /// Checks that run before the tool catalog gets a chance to route the call.
    fn denial_before_routing(
        &self,
        needs_inspection: bool,
        parsed_args: &Value,
        session: &AgentSession,
        tool_name: &str,
    ) -> Option<String> {
        // A missing file cannot return a successful read_file receipt.
        // Its verified absence also resolves whether creation is needed.
        let confirmed_absent = needs_inspection
            && !self.strict_isolation
            && parsed_args["path"].as_str().is_some_and(|path| {
                capture_file_state(&session.workspace, path)
                    .is_ok_and(|(_, content)| content.is_none())
            });
        if needs_inspection && !confirmed_absent {
            return Some("An interrupted mutation has an unknown outcome. Inspect this path with read_file before retrying.".into());
        }
        if self.strict_isolation && !isolated_agent_tool_allowed(tool_name, self.desktop_broker) {
            return Some("Tool unavailable under strict isolation policy.".into());
        }
        None
    }

    /// Policy checks (rejections, work mode, plan, permission mode) that deny a call outright.
    fn denial_after_routing(
        &self,
        permission: RejectedCommandPermission,
        no_active_task: bool,
        session: &AgentSession,
        tc: &crate::inference::ToolCall,
    ) -> Option<String> {
        let tool_name = tc.function.name.as_str();
        // Once a plan exists, side-effecting tools require an active task.
        let plan_requires_task = self
            .state
            .execution_plan
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(true);
        if permission == RejectedCommandPermission::Blocked {
            Some("The user already rejected this command during this turn. Report the block and do not repeat the execution with another tool.".into())
        } else if !self.work_mode.allows_tool(tool_name) {
            Some("Tool unavailable in the selected work mode.".into())
        } else if plan_requires_task && no_active_task && tool_requires_permission(tool_name) {
            Some("Start a ready task with set_execution_plan before using this tool.".into())
        } else if session.permission_mode == PermissionMode::ReadOnly
            && !(READONLY_TOOLS.contains(&tool_name)
                || matches!(
                    tool_name,
                    "search_knowledge" | "knowledge_tree" | "set_execution_plan"
                ))
        {
            Some(format!(
                "Permission denied: the session is in Read-only mode; '{tool_name}' is not allowed."
            ))
        } else if self.isolated_command_selected
            && tool_name != "run_isolated_cmd"
            && !matches!(tool_name, "update_todo_list" | "ask_question")
        {
            Some("This turn selected isolated execution. Other tools are unavailable until the next user turn.".into())
        } else {
            None
        }
    }

    /// Whether the session's permission mode asks about this tool before it runs.
    fn needs_permission_prompt(&self, session: &AgentSession, tool_name: &str) -> bool {
        (session.permission_mode == PermissionMode::Ask
            || session.permission_mode == PermissionMode::AutoReview)
            && tool_requires_permission(tool_name)
            && (!session_allowable(tool_name)
                || !session.allowed_session_tools.iter().any(|t| t == tool_name))
    }

    async fn dispatch_call(
        &mut self,
        call_id: &str,
        session: &AgentSession,
        tc: &crate::inference::ToolCall,
        parsed_args: &Value,
        record: &mut AgentToolCallRecord,
    ) -> String {
        dispatch_agent_tool(
            self.state,
            call_id,
            &session.id,
            &session.workspace,
            &session.model_path,
            self.llama,
            self.port,
            &tc.function.name,
            parsed_args,
            record,
            &self.rag_index,
            &mut self.mcp_sessions,
            &self.mcp_tool_routes,
            &self.cancel,
            &self.emit,
        )
        .await
    }
}

/// Marks the call denied and returns the message the model sees.
fn deny(denied: &mut bool, record: &mut AgentToolCallRecord, message: String) -> String {
    *denied = true;
    record.status = "denied".into();
    message
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) async fn ask_permission_and_dispatch<'b>(
        &mut self,
        call: &ToolCallRef<'_>,
        commands: impl Iterator<Item = &'b str>,
        summary: String,
        denied: &mut bool,
        record: &mut AgentToolCallRecord,
        session: &mut AgentSession,
    ) -> String {
        let ToolCallRef {
            assistant_msg_id,
            call_id,
            tc,
            parsed_args,
            tool_name,
        } = *call;
        let preview = truncate_chars(&tc.function.arguments, 800);
        let request_id = crate::headless::generate_random_token();
        let (tx, rx) = oneshot::channel::<PermissionDecision>();
        if let Ok(mut slot) = self.state.pending_permission.lock() {
            *slot = Some((request_id.clone(), tx));
        }
        (self.emit)(AgentChatEvent::PermissionRequested {
            request_id: request_id.clone(),
            session_id: session.id.clone(),
            message_id: assistant_msg_id.clone(),
            call_id: call_id.clone(),
            tool_name: tc.function.name.clone(),
            summary,
            preview,
        });

        let mut permission_timed_out = false;
        let response = tokio::select! {
            res = rx => res.ok(),
            _ = tokio::time::sleep(Duration::from_secs(300)) => { permission_timed_out = true; None },
            _ = async {
                while !self.cancel.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(90)).await;
                }
            } => None,
        };
        if let Ok(mut slot) = self.state.pending_permission.lock() {
            slot.take();
        }
        if response.as_ref().is_some_and(|decision| !decision.approved)
            && !self.cancel.load(Ordering::SeqCst)
        {
            self.rejected_commands
                .record_denial(tool_name, commands, &self.command_verification);
        }
        let decision = response.unwrap_or(PermissionDecision {
            request_id,
            approved: false,
            always_allow_tool: false,
        });

        let tool_output: String = if !decision.approved || self.cancel.load(Ordering::SeqCst) {
            (*denied) = true;
            record.status = if self.cancel.load(Ordering::SeqCst) {
                "cancelled"
            } else if permission_timed_out {
                "timeout"
            } else {
                "denied"
            }
            .into();
            if permission_timed_out && record.status == "timeout" {
                "Permission request timed out; tool was not executed.".into()
            } else if self.cancel.load(Ordering::SeqCst) {
                "Cancelled by the user while waiting for approval.".to_string()
            } else {
                format!(
                                                "Permission not granted to run '{}' ({}). Look for an alternative or ask how to proceed.",
                                                tc.function.name,
                                                truncate_chars(&tc.function.arguments, 120)
                                            )
            }
        } else {
            if decision.always_allow_tool
                && session_allowable(&tc.function.name)
                && !session.allowed_session_tools.contains(&tc.function.name)
            {
                session.allowed_session_tools.push(tc.function.name.clone());
            }
            dispatch_agent_tool(
                self.state,
                call_id,
                &session.id,
                &session.workspace,
                &session.model_path,
                self.llama,
                self.port,
                &tc.function.name,
                parsed_args,
                &mut (*record),
                &self.rag_index,
                &mut self.mcp_sessions,
                &self.mcp_tool_routes,
                &self.cancel,
                &self.emit,
            )
            .await
        };
        tool_output
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    pub(super) async fn review_tool_permission(
        &mut self,
        reapproval: &bool,
        session: &mut AgentSession,
        tc: &crate::inference::ToolCall,
    ) -> (bool, String) {
        let mut needs_user_approval = true;
        let mut summary = if *reapproval {
            "Verify after editing in the project terminal".to_string()
        } else {
            format!("Run {}", tc.function.name)
        };

        if !(*reapproval)
            && session.permission_mode == PermissionMode::AutoReview
            && (!requires_explicit_approval(&tc.function.name)
                || auto_review_may_decide(&tc.function.name))
            && !self.cancel.load(Ordering::SeqCst)
            && self.state.reserve_inference()
        {
            let (is_safe, reason) = llm_check_tool_safety(
                self.llama,
                self.port,
                &session.model_path,
                &session.workspace,
                &tc.function.name,
                &tc.function.arguments,
                &self.cancel,
            )
            .await;
            if is_safe {
                needs_user_approval = false;
            } else {
                summary = if reason.is_empty() {
                    format!("AI Safety Review: confirmar {}", tc.function.name)
                } else {
                    format!("AI Safety Review ({}): {}", tc.function.name, reason)
                };
            }
        }

        if !(*reapproval)
            && session.permission_mode == PermissionMode::AutoReview
            && needs_user_approval
            && self.state.inference_count.load(Ordering::SeqCst)
                >= self.state.budget.total_inferences
        {
            summary = format!(
                "{} (automatic review budget exhausted; explicit approval required)",
                summary
            );
        }
        (needs_user_approval, summary)
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    #[cfg_attr(not(windows), allow(unused_variables))]
    pub(super) async fn run_isolated_command_tool<'b>(
        &mut self,
        commands: impl Iterator<Item = &'b str>,
        denied: &mut bool,
        parsed_args: &Value,
        record: &mut AgentToolCallRecord,
        session: &mut AgentSession,
        tool_name: &str,
    ) -> String {
        let tool_output: String;
        // This operation is never dispatched through the
        // generic tool runner or automatic safety review.
        #[cfg(windows)]
        {
            if !self.owner_state.desktop_isolated_enabled {
                record.status = "denied".into();
                tool_output = "Isolated execution requires the Windows desktop.".into();
            } else {
                match run_isolated_agent_command(
                    self.owner_state,
                    self.state,
                    &session.id,
                    &session.workspace,
                    parsed_args,
                    &self.cancel,
                    self._spanish,
                )
                .await
                {
                    Ok((output, pending, exit_code)) => {
                        self.isolated_review_pending = pending;
                        // Only proposals awaiting review make other tools unsafe;
                        // a denied, cancelled or no-op run must not block the turn.
                        self.isolated_command_selected |= pending;
                        tool_output = (*record)
                            .apply_tool_result(ToolResult::command(Some(exit_code), output));
                        // Pending proposals are never treated as applied, even on exit 0.
                        if pending {
                            record.status = "pending_review".into();
                        }
                    }
                    Err(error) => {
                        (*denied) = true;
                        if self.cancel.load(Ordering::Acquire) {
                            tool_output = record.apply_tool_result(ToolResult::cancelled(error));
                        } else {
                            // The broker deliberately hides failure details; keep the
                            // conservative denial/reapproval boundary.
                            self.rejected_commands.record_denial(
                                tool_name,
                                commands,
                                &self.command_verification,
                            );
                            tool_output = record.apply_tool_result(ToolResult::denied(error));
                        }
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            record.status = "denied".into();
            tool_output = "Isolated execution is unavailable on this platform.".into();
        }
        tool_output
    }
}
