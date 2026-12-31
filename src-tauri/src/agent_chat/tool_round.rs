//! Processes the tool calls emitted during one round.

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
        let mut record = new_call_record(tc);

        self.watch_before_change(&record.name, session).await;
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
        let t0 = Instant::now();
        let mut denied = false;

        let mut tool_output = self
            .run_tool_call(
                ToolCallInput {
                    assistant_msg_id,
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
        if !denied {
            let notes = self.after_call(&mut record, &tool_output, session).await;
            for note in notes {
                tool_output.push_str("\n\n");
                tool_output.push_str(&note);
            }
        }

        if !denied && record.status_hides_failure(&tool_output) {
            tool_output.push_str(
                "\n\nNote: this command ends in a pipe to tail/head/tee, so its exit status is theirs, not your program's. The output above shows failures, so it did not pass. Run it without the pipe (or redirect to a file and read the file) to get the real status.",
            );
        }
        if !denied && record.name == "run_cmd" {
            if let Some(note) = self.repeated_download_note(&record.args_json) {
                tool_output.push_str("\n\n");
                tool_output.push_str(&note);
            }
        }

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
        self.note_checked(&record, session).await;
        if record.name == "run_cmd" && record.status == "timeout" {
            for tool in ["bg_task_status", "kill_bg_task"] {
                self.tool_catalog.reveal_rejected_tool(request_tools, tool);
            }
        }
        session.updated_at = now_epoch_secs();
        save_session_in(&self.dir, &mut (*session)).map_err(|error| {
                    format!("Could not confirm the tool result in session storage. Reload and inspect the target before retrying. {error}")
                })?;

        self.record_taken_edits(assistant_msg_id, session).await?;

        let model_tool_status = record.status.clone();
        (self.emit)(AgentChatEvent::ToolFinished {
            session_id: session.id.clone(),
            message_id: assistant_msg_id.clone(),
            call: record,
        });

        let tool_message = self.model_tool_message(tc, &tool_output, &session.id);
        self.llm_messages.push(ChatMessage {
            role: "tool".to_string(),
            content: Some(format!(
                "[Tool status: {model_tool_status}]\n{tool_message}"
            )),
            tool_calls: None,
            tool_call_id: Some(call_id),
            image_paths: Vec::new(),
            reasoning: None,
        });

        if self.cancel.load(Ordering::SeqCst) || self.isolated_review_pending || self.plan_presented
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
    /// Adds to the conversation the files that were taken from a worker, next to the call that
    /// took them.
    async fn record_taken_edits(
        &mut self,
        message_id: &str,
        session: &mut AgentSession,
    ) -> Result<(), String> {
        let edits = std::mem::take(&mut self.taken_edits);
        if edits.is_empty() {
            return Ok(());
        }
        for edit in edits {
            self.command_verification
                .observe(&edit, &self.trimmed_prompt);
            self.note_unchecked_edits(&edit);
            self.note_checked(&edit, session).await;
            if let Some(last) = session.messages.last_mut() {
                last.tool_calls.push(edit.clone());
            }
            (self.emit)(AgentChatEvent::ToolStarted {
                session_id: session.id.clone(),
                message_id: message_id.to_owned(),
                call: edit.clone(),
            });
            (self.emit)(AgentChatEvent::ToolFinished {
                session_id: session.id.clone(),
                message_id: message_id.to_owned(),
                call: edit,
            });
        }
        save_session_in(&self.dir, session)
    }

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
        self.note_unchecked_edits(record);
        if self.has_mmproj {
            if let Some(ref shot) = record.screenshot_path {
                if Path::new(shot).exists() {
                    attach_shots.push(crate::inference::keep_image(shot));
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
        self.write_checkpoint(session);
        Ok(())
    }
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    fn emit_executing_progress(&self, session_id: &str) {
        (self.emit)(AgentChatEvent::HarnessProgress {
            session_id: session_id.to_string(),
            phase: "executing".into(),
            task_title: current_todo(self.state),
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
    fn model_tool_message(
        &self,
        tc: &crate::inference::ToolCall,
        tool_output: &str,
        session_id: &str,
    ) -> String {
        let mut tool_message =
            tool_result_for_model(tool_output, tool_result_limit(self.context_size));
        if tool_message == tool_output {
            return tool_message;
        }
        let narrows = matches!(
            tc.function.name.as_str(),
            "read_file" | "list_files" | "grep_search"
        );
        if !narrows && !self.strict_isolation {
            let path = crate::tools::keep_output(session_id, tool_output);
            tool_message.push_str(&format!("\n[Only part of this result is shown. All of it can be read with read_file (start_line, end_line) or searched with grep_search, path '{path}'. Do that instead of repeating the call.]"));
        } else if narrows && self.adaptive_tools {
            tool_message.push_str("\n[Output shortened. Use grep_search to find a symbol or phrase, then read only the matching line range. For directory listings, scope the path.]");
        }
        tool_message
    }

    /// What happens to the work of a call once it has run: the project's formatter, its hooks
    /// and the language server, each of which may have something to tell the model.
    async fn after_call(
        &mut self,
        record: &mut AgentToolCallRecord,
        output: &str,
        session: &AgentSession,
    ) -> Vec<String> {
        let formatted = self.format_edit(record, session).await;
        let hooks = self.hooks_after(record, output, session).await;
        let diagnostics = self.edit_diagnostics(record, &session.workspace).await;
        [formatted, hooks, diagnostics]
            .into_iter()
            .flatten()
            .collect()
    }

    /// The language server's view of a file the model just wrote or edited, so a mistake
    /// shows up in the same step instead of at the next build.
    async fn edit_diagnostics(
        &self,
        record: &AgentToolCallRecord,
        workspace: &str,
    ) -> Option<String> {
        let edited = matches!(record.name.as_str(), "edit_file" | "write_file")
            && matches!(record.status.as_str(), "running" | "success");
        if !edited
            || !self.has_workspace
            || self.strict_isolation
            || crate::tools::commands::isolated_tools_required()
        {
            return None;
        }
        let rel = record.file_path.as_deref()?;
        let file = crate::tools::resolve_safe_path(workspace, rel).ok()?;
        let root = crate::tools::workspace_root(workspace)
            .ok()?
            .canonicalize()
            .ok()?;
        let cancel = self.cancel.clone();
        let stopped = async move {
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        // Stopping the turn does not wait for a slow language server.
        tokio::select! {
            report = crate::lsp::diagnostics_for_file(&root, &file) => report,
            _ = stopped => None,
        }
    }

    /// Keeps track of whether what the model changed has run successfully since: a file edit
    /// leaves the work unchecked until a command exits 0 or the browser opens it without error.
    /// A failing or refused check does not count, or a broken check would hide broken work.
    fn note_unchecked_edits(&mut self, record: &AgentToolCallRecord) {
        match record.name.as_str() {
            "edit_file" | "write_file" | "delete_file" if record.status == "success" => {
                self.unchecked_edits = true;
            }
            "run_cmd" | "run_isolated_cmd" | "docker_exec" if record.successful_command() => {
                self.unchecked_edits = false;
            }
            "run_bg_cmd" | "browser_action" if record.status == "success" => {
                self.unchecked_edits = false;
            }
            _ => {}
        }
    }

    /// After the same page has been downloaded and filtered on the fly a third time, tells the
    /// model to keep one copy and search that instead.
    fn repeated_download_note(&mut self, args_json: &str) -> Option<String> {
        let command = serde_json::from_str::<Value>(args_json)
            .ok()?
            .get("command")?
            .as_str()?
            .to_owned();
        let mut note = None;
        for url in command_tracking::streamed_download_urls(&command) {
            let count = self.streamed_downloads.entry(url.clone()).or_default();
            *count += 1;
            if *count >= 3 && note.is_none() {
                note = Some(format!(
                    "Note: this turn you have downloaded {url} {count} times just to read part of it. Save it once (curl -sL '{url}' -o /tmp/page.html) and search that file, or use fetch_url; each download costs a round and gives you nothing new."
                ));
            }
        }
        note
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
            stagnation_args(&record.name, &record.args_json).hash(&mut hash);
            record.status.hash(&mut hash);
            tool_output.hash(&mut hash);
            let count = self.observed_results.entry(hash.finish()).or_default();
            *count += 1;
            if *count >= self.state.budget.identical_results {
                self.stagnant = true;
            }
        }
    }

    /// Keeps the todo list of an approved plan on its checkpoint, so a stopped run resumes
    /// where it was.
    fn write_checkpoint(&self, session: &mut AgentSession) {
        let Some(checkpoint) = session
            .execution_checkpoint
            .as_mut()
            .and_then(Value::as_object_mut)
        else {
            return;
        };
        if checkpoint.get("awaitingApproval").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if let Some(items) = self
            .state
            .todo_items
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
        {
            checkpoint.insert("steps".into(), json!(items));
        }
    }
}

pub(super) fn new_call_record(tc: &crate::inference::ToolCall) -> AgentToolCallRecord {
    AgentToolCallRecord {
        id: tc.id.clone(),
        name: tc.function.name.clone(),
        args_json: tc.function.arguments.clone(),
        status: "running".to_string(),
        output_preview: String::new(),
        duration_ms: 0,
        exit_code: None,
        task_id: None,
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
pub(super) fn is_journaled_tool(name: &str) -> bool {
    !READONLY_TOOLS.contains(&name)
        && !matches!(
            name,
            "ask_question"
                | "ask_user"
                | "search_knowledge"
                | "knowledge_tree"
                | "enable_tools"
                | "present_plan"
                | "update_todo_list"
        )
}

/// Planning and tool-discovery calls do not count as work toward the task.
/// The arguments that identify a call when looking for repetition. A page address is compared
/// without its query and fragment, so `?_=1`, `?_=2`... count as the same request.
fn stagnation_args(name: &str, args_json: &str) -> String {
    if name == "fetch_url" {
        if let Some(url) = serde_json::from_str::<Value>(args_json)
            .ok()
            .and_then(|v| v.get("url").and_then(Value::as_str).map(str::to_owned))
        {
            let end = url.find(['?', '#']).unwrap_or(url.len());
            return url[..end].to_owned();
        }
    }
    args_json.to_owned()
}

fn is_work_tool(name: &str) -> bool {
    !matches!(
        name,
        "present_plan" | "update_todo_list" | tool_catalog::ENABLE_TOOL
    )
}

#[cfg(test)]
mod stagnation_key_tests {
    use super::stagnation_args;

    #[test]
    fn cache_busting_queries_count_as_the_same_fetch() {
        let a = r#"{"url":"https://example.com/x.c?_=1"}"#;
        let b = r#"{"url":"https://example.com/x.c?_=2#top"}"#;
        assert_eq!(
            stagnation_args("fetch_url", a),
            stagnation_args("fetch_url", b)
        );
        assert_ne!(
            stagnation_args("fetch_url", a),
            stagnation_args("fetch_url", r#"{"url":"https://example.com/y.c"}"#)
        );
    }

    #[test]
    fn other_tools_keep_their_exact_arguments() {
        let args = r#"{"path":"a.rs"}"#;
        assert_eq!(stagnation_args("read_file", args), args);
    }
}
