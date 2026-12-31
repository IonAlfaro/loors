//! Handles permissions and dispatch for individual tool calls.

use super::*;

/// Per-call inputs of `TurnLoop::run_tool_call`.
pub(super) struct ToolCallInput<'a> {
    pub(super) assistant_msg_id: &'a String,
    pub(super) call_id: &'a String,
    pub(super) needs_inspection: &'a bool,
    pub(super) parsed_res: Result<Value, serde_json::Error>,
    pub(super) request_tools: &'a [Value],
    pub(super) tc: &'a crate::inference::ToolCall,
}

/// What the user is asked to allow.
pub(super) struct PermissionAsked {
    pub(super) message_id: String,
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) summary: String,
    pub(super) preview: String,
    /// The rules that "always" would add.
    pub(super) allowances: Vec<String>,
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
            assistant_msg_id,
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
        if let Some(message) = self.denial_after_routing(permission, session, tc) {
            return deny(denied, record, message);
        }
        self.load_hooks(session, assistant_msg_id).await;
        if let Some(message) = self.hook_refusal(tool_name, &parsed_args, session).await {
            return deny(denied, record, message);
        }
        if tool_name == "present_plan" {
            return self.present_plan(&parsed_args, assistant_msg_id, record, session);
        }
        if tool_name == "read_file" && self.has_mmproj && !self.strict_isolation {
            if let Some(image) = workspace_image(&session.workspace, &parsed_args) {
                // A model that sees images looks at the picture itself instead of OCR text.
                record.screenshot_path = Some(image.to_string_lossy().into_owned());
                record.status = "success".into();
                return format!(
                    "The image {} is attached below for you to look at.",
                    parsed_args["path"].as_str().unwrap_or_default()
                );
            }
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
        // A new site is asked about even where reading is free: the address itself can carry
        // what the agent has read to whoever owns the site.
        let sites = SitePolicy::of(session);
        let new_site = (tool_name == "fetch_url")
            .then(|| fetch_host(&parsed_args))
            .flatten()
            .filter(|host| !sites.permits(host));
        if let Ok(mut slot) = self.state.sites.lock() {
            *slot = sites;
        }
        if let Some(host) = new_site {
            return self
                .ask_permission_and_dispatch(
                    &ToolCallRef {
                        assistant_msg_id,
                        call_id,
                        tc,
                        parsed_args: &parsed_args,
                        tool_name,
                    },
                    commands,
                    format!("Open {host}"),
                    denied,
                    record,
                    session,
                )
                .await;
        }
        if !reapproval && !self.needs_permission_prompt(session, &tc.function.name, &parsed_args) {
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
        session: &AgentSession,
        tc: &crate::inference::ToolCall,
    ) -> Option<String> {
        let tool_name = tc.function.name.as_str();
        if permission == RejectedCommandPermission::Blocked {
            Some("The user already rejected this command during this turn. Report the block and do not repeat the execution with another tool.".into())
        } else if !self.work_mode.allows_tool(tool_name) {
            Some("Tool unavailable in the selected work mode.".into())
        } else if session.permission_mode == PermissionMode::ReadOnly
            && !(READONLY_TOOLS.contains(&tool_name)
                || matches!(
                    tool_name,
                    "search_knowledge"
                        | "knowledge_tree"
                        | "update_todo_list"
                        | "ask_question"
                        | "present_plan"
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

    /// Whether the session's permission mode asks about this call before it runs.
    fn needs_permission_prompt(
        &self,
        session: &AgentSession,
        tool_name: &str,
        args: &Value,
    ) -> bool {
        // What a worker does to its copy is looked at when it is taken to the project.
        let in_its_copy = session.works_for.is_some()
            && matches!(tool_name, "edit_file" | "write_file" | "delete_file");
        !in_its_copy
            && (session.permission_mode == PermissionMode::Ask
                || session.permission_mode == PermissionMode::AutoReview)
            && tool_requires_permission(tool_name)
            && !allowed_in_session(session, tool_name, args)
    }

    async fn dispatch_call(
        &mut self,
        call_id: &str,
        session: &AgentSession,
        tc: &crate::inference::ToolCall,
        parsed_args: &Value,
        record: &mut AgentToolCallRecord,
    ) -> String {
        if let Some((output, done)) = self.prefetched.remove(call_id) {
            *record = done;
            return output;
        }
        match tc.function.name.as_str() {
            "start_worker" => return self.start_worker(parsed_args, session, record).await,
            "take_worker_changes" => {
                return self.take_worker_changes(parsed_args, session, record).await
            }
            _ => {}
        }
        let helpers = Helpers::of(session, self.llama, &self.binary_path, self.port);
        let call = dispatch_agent_tool(
            self.state,
            call_id,
            &session.id,
            &session.workspace,
            &helpers,
            &tc.function.name,
            parsed_args,
            record,
            &self.rag_index,
            &mut self.mcp_sessions,
            &self.mcp_tool_routes,
            &self.cancel,
            &*self.emit,
        );
        if tc.function.name != "run_cmd" {
            return call.await;
        }
        // A check that takes too long proves nothing, so it does not go on alone.
        let owner = (!self.check.running).then(|| session.id.clone());
        show_output_while(call, owner, |tail| {
            (self.emit)(AgentChatEvent::ToolOutput {
                session_id: session.id.clone(),
                call_id: call_id.to_owned(),
                tail,
            })
        })
        .await
    }
}

/// How much of the end of a command's output is shown while it runs.
const LIVE_TAIL_BYTES: usize = 2048;

/// Waits for `call` while showing the end of what its command prints, at most ten times a second.
/// A command that takes too long is left to `owner` as a background task.
pub(super) async fn show_output_while(
    call: impl std::future::Future<Output = String>,
    owner: Option<String>,
    show: impl Fn(String),
) -> String {
    let (live, mut printed) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let waiter = crate::tools::commands::Waiter { live, owner };
    let call = crate::tools::commands::waited_by(waiter, call);
    tokio::pin!(call);
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut tail: Vec<u8> = Vec::new();
    let mut changed = false;
    loop {
        tokio::select! {
            output = &mut call => return output,
            Some(chunk) = printed.recv() => {
                tail.extend_from_slice(&chunk);
                let extra = tail.len().saturating_sub(LIVE_TAIL_BYTES);
                tail.drain(..extra);
                changed = true;
            }
            _ = tick.tick(), if changed => {
                changed = false;
                show(String::from_utf8_lossy(&tail).trim_start_matches('\u{fffd}').to_owned());
            }
        }
    }
}

#[cfg(all(test, unix))]
mod live_output_tests {
    use super::*;

    #[tokio::test]
    async fn a_running_command_shows_its_output_and_keeps_its_result() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap().to_owned();
        let shown = std::sync::Mutex::new(Vec::new());
        let args = json!({"command": "echo first; sleep 0.5; echo second"});
        let output = show_output_while(
            crate::tools::execute_tool(&ws, "run_cmd", &args),
            None,
            |tail| shown.lock().unwrap().push(tail),
        )
        .await;
        let shown = shown.into_inner().unwrap();
        assert_eq!(shown.first().map(String::as_str), Some("first\n"));
        assert!(output.contains("first\nsecond"), "{output}");
    }

    #[tokio::test]
    async fn a_noisy_command_shows_only_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap().to_owned();
        let shown = std::sync::Mutex::new(Vec::new());
        let args = json!({"command": "seq 1 20000; sleep 0.4"});
        show_output_while(
            crate::tools::execute_tool(&ws, "run_cmd", &args),
            None,
            |tail| shown.lock().unwrap().push(tail),
        )
        .await;
        let shown = shown.into_inner().unwrap();
        assert!(shown.iter().all(|tail| tail.len() <= LIVE_TAIL_BYTES));
        assert!(shown.last().unwrap().ends_with("20000\n"));
        assert!(shown.len() < 10, "{}", shown.len());
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Plan mode's last step: the plan is shown in the reply and saved for the user to approve
    /// (`/approve`), and the turn ends.
    fn present_plan(
        &mut self,
        args: &Value,
        assistant_msg_id: &str,
        record: &mut AgentToolCallRecord,
        session: &mut AgentSession,
    ) -> String {
        let plan = args
            .get("plan")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if plan.is_empty() {
            record.status = "error".into();
            return "present_plan needs the plan as Markdown in 'plan'.".into();
        }
        let mut steps = parse_todo_items(args);
        if steps.is_empty() {
            steps = plan_steps_from_markdown(plan);
        }
        for step in &mut steps {
            step.status = "pending".into();
        }
        session.execution_checkpoint = Some(plan_checkpoint(
            &session.workspace,
            plan,
            &steps,
            true,
            self.original_request_id.as_deref(),
        ));
        if let Some(message) = session.messages.last_mut() {
            let shown = if message.content.trim().is_empty() {
                plan.to_owned()
            } else {
                format!("\n\n{plan}")
            };
            message.content.push_str(&shown);
            (self.emit)(AgentChatEvent::Token {
                session_id: session.id.clone(),
                message_id: assistant_msg_id.to_owned(),
                is_thinking: false,
                token: shown,
            });
        }
        if let Ok(mut slot) = self.state.todo_items.lock() {
            *slot = Some(steps.clone());
        }
        (self.emit)(AgentChatEvent::TodoUpdated {
            session_id: session.id.clone(),
            items: steps,
        });
        self.plan_presented = true;
        "The plan is shown to the user, who will approve it or ask for changes. Your turn is over."
            .into()
    }
}

/// An image file inside the workspace that `read_file` was asked for, as a canonical path.
fn workspace_image(workspace: &str, args: &Value) -> Option<PathBuf> {
    let path = args.get("path")?.as_str()?;
    let lower = path.to_ascii_lowercase();
    if ![".png", ".jpg", ".jpeg", ".webp", ".gif"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return None;
    }
    let root = Path::new(workspace).canonicalize().ok()?;
    let image = root.join(path).canonicalize().ok()?;
    (image.starts_with(&root) && image.is_file()).then_some(image)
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
    /// Asks the user and waits for the answer; the other value is `true` when nobody gave one.
    /// Without one, or when the turn is stopped, the answer is no. A worker asks in the
    /// conversation it works for.
    pub(super) async fn ask_permission(
        &mut self,
        session: &AgentSession,
        asked: PermissionAsked,
    ) -> (PermissionDecision, bool) {
        let request_id = crate::headless::generate_random_token();
        let refused = PermissionDecision {
            request_id: request_id.clone(),
            approved: false,
            always_allow_tool: false,
        };
        let stopped = async {
            while !self.cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(90)).await;
            }
        };
        tokio::pin!(stopped);
        let boss = session.works_for.as_ref();
        let turn = boss.and_then(|boss| self.owner_state.get_turn(Some(&boss.session)).ok());
        let state = turn.as_deref().unwrap_or(self.state);
        let _asking = tokio::select! {
            asking = state.asking.lock() => asking,
            _ = &mut stopped => return (refused, false),
        };
        let (tx, rx) = oneshot::channel::<PermissionDecision>();
        if let Ok(mut slot) = state.pending_permission.lock() {
            *slot = Some((request_id.clone(), tx));
        }
        let shown = |rule: &String| command_rules::shown(rule);
        let request = AgentChatEvent::PermissionRequested {
            request_id,
            session_id: boss.map_or(&session.id, |boss| &boss.session).clone(),
            message_id: asked.message_id,
            call_id: asked.call_id,
            tool_name: asked.tool_name,
            summary: asked.summary,
            preview: asked.preview,
            always: asked.allowances.iter().map(shown).collect(),
            allowances: asked.allowances,
            asked_by: boss.map(|boss| boss.name.clone()),
        };
        state.set_awaiting(Some(request.clone()));
        (self.emit)(request);

        let mut timed_out = false;
        let response = tokio::select! {
            res = rx => res.ok(),
            _ = tokio::time::sleep(Duration::from_secs(300)), if !self.owner_state.person_present => { timed_out = true; None },
            _ = &mut stopped => None,
        };
        if let Ok(mut slot) = state.pending_permission.lock() {
            slot.take();
        }
        state.set_awaiting(None);
        (response.unwrap_or(refused), timed_out)
    }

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
        // The panel has the whole call when it is of its own conversation.
        let limit = if session.works_for.is_some() {
            20_000
        } else {
            800
        };
        let mut preview = truncate_chars(&tc.function.arguments, limit);
        let mut call_id = call_id.clone();
        if tool_name == "take_worker_changes" {
            if let Some(changes) = Self::changes_to_show(parsed_args, session) {
                preview = changes;
                call_id.push_str("-changes");
            }
        }
        let allowances = allowances_for(session, tool_name, parsed_args);
        let asked = PermissionAsked {
            message_id: assistant_msg_id.clone(),
            call_id,
            tool_name: tc.function.name.clone(),
            summary,
            preview,
            allowances: allowances.clone(),
        };
        let (decision, permission_timed_out) = self.ask_permission(session, asked).await;
        let cancelled = self.cancel.load(Ordering::SeqCst);
        if !decision.approved && !permission_timed_out && !cancelled {
            self.rejected_commands
                .record_denial(tool_name, commands, &self.command_verification);
        }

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
            for allowance in allowances {
                if decision.always_allow_tool && !session.allowed_session_tools.contains(&allowance)
                {
                    session.allowed_session_tools.push(allowance);
                }
            }
            self.dispatch_call(&tc.id, session, tc, parsed_args, record)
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
        } else if self.check.running {
            "Check the finished work with the project's own tests".to_string()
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
            // The call only says which worker; what matters is what it changed.
            let changes = (tc.function.name == "take_worker_changes")
                .then(|| serde_json::from_str(&tc.function.arguments).ok())
                .flatten()
                .and_then(|args| Self::changes_to_show(&args, session));
            let (is_safe, reason) = llm_check_tool_safety(
                &Helpers::of(session, self.llama, &self.binary_path, self.port),
                self.state,
                &session.workspace,
                &tc.function.name,
                changes.as_deref().unwrap_or(&tc.function.arguments),
                &self.cancel,
            )
            .await;
            if is_safe {
                needs_user_approval = false;
            } else {
                summary = if reason.is_empty() {
                    format!("AI Safety Review: confirm {}", tc.function.name)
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

#[cfg(test)]
mod workspace_image_tests {
    use super::workspace_image;
    use serde_json::json;

    #[test]
    fn only_image_files_inside_the_workspace_are_shown() {
        let root = std::env::temp_dir().join(format!("loors-img-{}", std::process::id()));
        std::fs::create_dir_all(root.join("shots")).unwrap();
        std::fs::write(root.join("shots/a.PNG"), b"x").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        let ws = root.to_string_lossy().into_owned();
        assert!(workspace_image(&ws, &json!({"path": "shots/a.PNG"})).is_some());
        assert!(workspace_image(&ws, &json!({"path": "notes.txt"})).is_none());
        assert!(workspace_image(&ws, &json!({"path": "missing.png"})).is_none());
        assert!(workspace_image(&ws, &json!({"path": "../x.png"})).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
