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
        let tool_output: String;
        match parsed_res {
            Err(parse_err) => {
                record.status = "error".to_string();
                tool_output = format!(
                    "JSON syntax error in arguments for '{}': {parse_err}. Fix the JSON and retry.",
                    tc.function.name
                );
            }
            Ok(parsed_args) => {
                let tool_name = tc.function.name.as_str();
                let commands = permission_commands(tool_name, &parsed_args);
                let permission = self.rejected_commands.permission(
                    tool_name,
                    commands.clone(),
                    self.command_verification.edited,
                );
                let reapproval = permission == RejectedCommandPermission::AskAfterEdit;
                // Once a plan exists, side-effecting tools require an active task.
                let plan_requires_task = self
                    .state
                    .execution_plan
                    .lock()
                    .map(|slot| slot.is_some())
                    .unwrap_or(true);
                // A missing file cannot return a successful read_file receipt.
                // Its verified absence also resolves whether creation is needed.
                let confirmed_absent = (*needs_inspection)
                    && !self.strict_isolation
                    && parsed_args["path"].as_str().is_some_and(|path| {
                        capture_file_state(&session.workspace, path)
                            .is_ok_and(|(_, content)| content.is_none())
                    });
                if (*needs_inspection) && !confirmed_absent {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = "An interrupted mutation has an unknown outcome. Inspect this path with read_file before retrying.".into();
                } else if self.strict_isolation
                    && !isolated_agent_tool_allowed(tool_name, self.desktop_broker)
                {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = "Tool unavailable under strict isolation policy.".into();
                } else if let Some(route) =
                    self.tool_catalog
                        .route(request_tools, tool_name, &parsed_args)
                {
                    tool_output = match route {
                        Ok(message) => message,
                        Err(message) => {
                            record.status = "error".into();
                            message
                        }
                    };
                } else if let Some(message) = benchmark_rejection {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = message;
                } else if permission == RejectedCommandPermission::Blocked {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = "The user already rejected this command during this turn. Report the block and do not repeat the execution with another tool.".into();
                } else if self.work_mode == AgentWorkMode::Plan
                    && tc.function.name == "set_execution_plan"
                    && serde_json::from_value::<ExecutionPlan>(parsed_args.clone()).map_or(
                        true,
                        |plan| {
                            plan.tasks
                                .iter()
                                .any(|task| task.status != PlanTaskStatus::Pending)
                        },
                    )
                {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = "Plan mode permits only pending tasks. Use /approve to execute the proposal.".into();
                } else if !self.work_mode.allows_tool(&tc.function.name) {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = "Tool unavailable in the selected work mode.".into();
                } else if plan_requires_task
                    && (*active_task_id).is_none()
                    && tool_requires_permission(&tc.function.name)
                {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output =
                        "Start a ready task with set_execution_plan before using this tool.".into();
                } else if session.permission_mode == PermissionMode::ReadOnly
                    && !(READONLY_TOOLS.contains(&tool_name)
                        || matches!(
                            tool_name,
                            "search_knowledge" | "knowledge_tree" | "set_execution_plan"
                        ))
                {
                    (*denied) = true;
                    record.status = "denied".to_string();
                    tool_output = format!(
                        "Permission denied: the session is in Read-only mode; '{}' is not allowed.",
                        tc.function.name
                    );
                } else if self.isolated_command_selected
                    && tool_name != "run_isolated_cmd"
                    && !matches!(tool_name, "update_todo_list" | "ask_question")
                {
                    (*denied) = true;
                    record.status = "denied".into();
                    tool_output = "This turn selected isolated execution. Other tools are unavailable until the next user turn.".into();
                } else if tool_name == "run_isolated_cmd" {
                    tool_output = self
                        .run_isolated_command_tool(
                            commands,
                            &mut *denied,
                            &parsed_args,
                            &mut *record,
                            &mut *session,
                            tool_name,
                        )
                        .await;
                } else if reapproval
                    || ((session.permission_mode == PermissionMode::Ask
                        || session.permission_mode == PermissionMode::AutoReview)
                        && tool_requires_permission(&tc.function.name)
                        && (!session_allowable(&tc.function.name)
                            || !session.allowed_session_tools.contains(&tc.function.name)))
                {
                    let (needs_user_approval, summary) = self
                        .review_tool_permission(&reapproval, &mut *session, tc)
                        .await;

                    if self.cancel.load(Ordering::SeqCst) {
                        (*denied) = true;
                        record.status = "cancelled".into();
                        tool_output = "Cancelled before tool execution.".into();
                    } else if !needs_user_approval {
                        tool_output = dispatch_agent_tool(
                            self.state,
                            call_id,
                            &session.id,
                            &session.workspace,
                            &session.model_path,
                            self.llama,
                            self.port,
                            &tc.function.name,
                            &parsed_args,
                            &mut (*record),
                            &self.rag_index,
                            &mut self.mcp_sessions,
                            &self.mcp_tool_routes,
                            &self.cancel,
                            &self.emit,
                        )
                        .await;
                    } else {
                        tool_output = self
                            .ask_permission_and_dispatch(
                                &ToolCallRef {
                                    assistant_msg_id,
                                    call_id,
                                    tc,
                                    parsed_args: &parsed_args,
                                    tool_name,
                                },
                                commands,
                                summary,
                                &mut *denied,
                                &mut *record,
                                &mut *session,
                            )
                            .await;
                    }
                } else {
                    tool_output = dispatch_agent_tool(
                        self.state,
                        call_id,
                        &session.id,
                        &session.workspace,
                        &session.model_path,
                        self.llama,
                        self.port,
                        &tc.function.name,
                        &parsed_args,
                        &mut (*record),
                        &self.rag_index,
                        &mut self.mcp_sessions,
                        &self.mcp_tool_routes,
                        &self.cancel,
                        &self.emit,
                    )
                    .await;
                }
            }
        }
        tool_output
    }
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
            message_id: (*assistant_msg_id).clone(),
            call_id: (*call_id).clone(),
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
                            tool_output = (*record).apply_tool_result(ToolResult::cancelled(error));
                        } else {
                            // The broker deliberately hides failure details; keep the
                            // conservative denial/reapproval boundary.
                            self.rejected_commands.record_denial(
                                tool_name,
                                commands,
                                &self.command_verification,
                            );
                            tool_output = (*record).apply_tool_result(ToolResult::denied(error));
                        }
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            (*record).status = "denied".into();
            tool_output = "Isolated execution is unavailable on this platform.".into();
        }
        tool_output
    }
}
