//! Sends a permitted tool call to whoever carries it out: built-in tool, MCP server, sub-agent
//! or shell.

use super::permissions::isolated_agent_tool_allowed;
use super::tool_handlers::{
    tool_ask_question, tool_generate_image, tool_list_artifacts, tool_schedule_task,
    tool_spawn_parallel_subagents, tool_spawn_subagent, tool_update_todo_list, tool_write_artifact,
};
use super::types::{AgentChatEvent, AgentToolCallRecord, AgentTurnState};
use crate::inference::llama_cpp::LlamaCppManager;
use crate::knowledge::{build_knowledge_tree, search_bm25, KnowledgeIndex};
use crate::mcp::McpSession;
use crate::tools::{
    cancel_scheduled_task, capture_file_state, compute_compact_diff,
    execute_tool_result_cancellable, get_bg_task_status, kill_bg_task, list_scheduled_tasks,
    start_bg_task, ToolResult,
};
use serde_json::{json, Value};
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// What the tools of a turn work with: the conversation, its project and its model.
#[derive(Clone, Copy)]
pub(super) struct ToolContext<'a> {
    pub(super) state: &'a AgentTurnState,
    pub(super) session_id: &'a str,
    pub(super) workspace: &'a str,
    pub(super) model_path: &'a str,
    pub(super) llama: &'a LlamaCppManager,
    /// Where the local model listens; `None` for a hosted one.
    pub(super) port: Option<u16>,
    pub(super) rag_index: &'a Option<KnowledgeIndex>,
    pub(super) cancel: &'a Arc<AtomicBool>,
}

impl ToolContext<'_> {
    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// The connected MCP servers, and which one serves each of their tools.
pub(super) struct McpTools<'a> {
    pub(super) sessions: &'a mut [McpSession],
    pub(super) routes: &'a HashMap<String, (usize, String)>,
}

/// One call the model asked for.
#[derive(Clone, Copy)]
pub(super) struct RequestedTool<'a> {
    pub(super) call_id: &'a str,
    pub(super) name: &'a str,
    pub(super) args: &'a Value,
}

pub(super) async fn dispatch_agent_tool<F>(
    ctx: ToolContext<'_>,
    mcp: McpTools<'_>,
    call: RequestedTool<'_>,
    record: &mut AgentToolCallRecord,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let ToolContext {
        state,
        session_id,
        workspace,
        rag_index,
        cancel,
        ..
    } = ctx;
    let RequestedTool {
        call_id,
        name,
        args: parsed_args,
    } = call;
    // Defense in depth for callers that reach this dispatcher directly.
    // The Windows broker has a dedicated authorization path in the turn.
    if crate::tools::commands::isolated_tools_required()
        && !isolated_agent_tool_allowed(name, false)
    {
        record.status = "denied".into();
        return "Tool unavailable under strict isolation policy.".into();
    }
    if name == "ask_question" {
        return tool_ask_question(
            state,
            call_id,
            session_id,
            parsed_args,
            record,
            cancel,
            emit,
        )
        .await;
    }

    if name == "write_artifact" {
        return tool_write_artifact(session_id, workspace, parsed_args, record, emit).await;
    }

    if name == "list_artifacts" {
        return tool_list_artifacts(workspace).await;
    }

    if name == "generate_image" {
        return tool_generate_image(workspace, parsed_args, record).await;
    }

    if name == "spawn_parallel_subagents" {
        return tool_spawn_parallel_subagents(ctx, parsed_args, record).await;
    }

    if name == "update_todo_list" {
        return tool_update_todo_list(state, session_id, parsed_args, emit).await;
    }

    if let Some(output) =
        dispatch_background_tool(session_id, workspace, name, parsed_args, record).await
    {
        return output;
    }

    if let Some((idx, real_tool)) = mcp.routes.get(name) {
        if let Some(sess) = mcp.sessions.get_mut(*idx) {
            return dispatch_mcp_tool(sess, real_tool, name, parsed_args, record, cancel).await;
        }
        record.status = "error".to_string();
        return format!("MCP server session for '{name}' is not connected.");
    }

    if name == "spawn_subagent" {
        return tool_spawn_subagent(ctx, parsed_args, record).await;
    }

    let browser_args_owned;
    let effective_args = if name == "browser_action" {
        let mut cloned = parsed_args.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("__session_id".to_string(), json!(session_id));
        }
        browser_args_owned = cloned;
        &browser_args_owned
    } else {
        parsed_args
    };
    run_single_tool(workspace, name, effective_args, record, rag_index, cancel).await
}

/// Scheduled-task and background-process tools; `None` when `name` is not one of them.
async fn dispatch_background_tool(
    session_id: &str,
    workspace: &str,
    name: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
) -> Option<String> {
    let output = match name {
        "schedule_task" => tool_schedule_task(session_id, workspace, parsed_args, record).await,
        "list_scheduled_tasks" => record.apply_tool_result(list_scheduled_tasks(session_id)),
        "cancel_scheduled_task" => {
            let id = parsed_args
                .get("task_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            record.apply_tool_result(cancel_scheduled_task(session_id, id))
        }
        "run_bg_cmd" => {
            let cmd = parsed_args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let result = match start_bg_task(session_id, workspace, cmd) {
                Ok(msg) => ToolResult::success(msg),
                Err(err) => ToolResult::failed(err),
            };
            record.apply_tool_result(result)
        }
        "bg_task_status" => {
            let task_id = parsed_args.get("task_id").and_then(|v| v.as_str());
            let tail = parsed_args
                .get("tail_lines")
                .and_then(|v| v.as_u64())
                .unwrap_or(40) as usize;
            record.apply_tool_result(get_bg_task_status(session_id, task_id, tail))
        }
        "kill_bg_task" => {
            let task_id = parsed_args
                .get("task_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            record.apply_tool_result(kill_bg_task(session_id, task_id))
        }
        _ => return None,
    };
    Some(output)
}

/// Calls a tool served by a connected MCP server, abandoning the call if the turn is cancelled.
async fn dispatch_mcp_tool(
    sess: &mut McpSession,
    real_tool: &str,
    name: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    cancel: &Arc<AtomicBool>,
) -> String {
    if cancel.load(Ordering::Acquire) {
        record.status = "cancelled".into();
        return "MCP operation cancelled before dispatch.".into();
    }
    let result = tokio::select! {
        biased;
        _ = async {
            while !cancel.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        } => None,
        result = sess.call_tool(real_tool, parsed_args.clone()) => Some(result),
    };
    let Some(result) = result else {
        sess.abort();
        record.status = "cancelled".into();
        return "MCP operation cancelled; outcome unknown. Verify before retrying.".into();
    };
    record.apply_tool_result(match result {
        Ok(out) => ToolResult::success(out),
        Err(err) => ToolResult::failed(format!("MCP tool error ({name}): {err}")),
    })
}

pub(super) async fn run_single_tool(
    workspace: &str,
    name: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
) -> String {
    if let Some(output) = knowledge_tool(name, parsed_args, rag_index, record) {
        return output;
    }
    // Isolated edit/delete receipts come from the same sandbox process that
    // performed the mutation. Never send the original snapshot to the model.
    #[cfg(target_os = "linux")]
    if crate::tools::commands::isolated_tools_required()
        && matches!(name, "edit_file" | "delete_file")
    {
        let Some(rel) = parsed_args.get("path").and_then(Value::as_str) else {
            record.status = "error".into();
            return "Error: missing file path".into();
        };
        let (operation, old, new) = if name == "edit_file" {
            let (Some(old), Some(new)) = (
                parsed_args.get("old_text").and_then(Value::as_str),
                parsed_args.get("new_text").and_then(Value::as_str),
            ) else {
                record.status = "error".into();
                return "Error: missing edit arguments".into();
            };
            ("edit", old, new)
        } else {
            ("delete", "", "")
        };
        if cancel.load(Ordering::SeqCst) {
            record.status = "cancelled".into();
            return "Error: mutation cancelled before execution".into();
        }
        record.file_path = Some(rel.to_owned());
        return match crate::tools::isolated_mutate_text(workspace, rel, operation, old, new).await {
            Ok(receipt) => {
                if let (Some(previous), Some(expected)) = (receipt.previous, receipt.expected) {
                    let valid = if operation == "delete" {
                        expected == "missing"
                    } else {
                        expected.strip_prefix("sha256:").is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    };
                    if valid {
                        record.previous_content = Some(previous);
                        record.file_existed = true;
                        record.undo_expected_state = Some(format!("isolated:{expected}"));
                    }
                }
                if operation == "edit" {
                    format!("File '{rel}' edited successfully.")
                } else {
                    format!("File '{rel}' deleted.")
                }
            }
            Err(e) => {
                record.status = "error".into();
                format!("Error: {e}")
            }
        };
    }

    // Capture pre-mutation snapshot for Undo support
    let is_file_mutation = matches!(name, "edit_file" | "write_file" | "delete_file");
    let snapshot = if is_file_mutation {
        snapshot_before_mutation(workspace, parsed_args, record)
    } else {
        FileSnapshot::default()
    };

    let result = execute_tool_result_cancellable(workspace, name, parsed_args, Some(cancel)).await;
    let out = record.apply_tool_result(result);
    record_office_output(name, &out, record);
    if is_file_mutation {
        record_mutation_receipt(workspace, name, parsed_args, record, snapshot);
    }
    if name == "browser_action" && record.status == "success" {
        record_browser_result(&out, record);
    }
    out
}

/// The knowledge-base tools; `None` when `name` is not one of them.
fn knowledge_tool(
    name: &str,
    parsed_args: &Value,
    rag_index: &Option<KnowledgeIndex>,
    record: &mut AgentToolCallRecord,
) -> Option<String> {
    if name == "search_knowledge" {
        let result = match rag_index {
            Some(idx) => {
                let q = parsed_args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let k = parsed_args
                    .get("top_k")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5) as usize;
                ToolResult::success(search_bm25(idx, q, k, 6000))
            }
            None => ToolResult::failed("RAG is not enabled in this session."),
        };
        return Some(record.apply_tool_result(result));
    }
    if name == "knowledge_tree" {
        let result = match rag_index {
            Some(idx) => {
                let sub = parsed_args.get("path").and_then(|v| v.as_str());
                ToolResult::success(build_knowledge_tree(idx, sub, 6000))
            }
            None => ToolResult::failed("RAG is not enabled in this session."),
        };
        return Some(record.apply_tool_result(result));
    }

    None
}

/// The file as it was before a mutating tool ran, kept to verify and undo the change.
#[derive(Default)]
struct FileSnapshot {
    abs: Option<PathBuf>,
    content: Option<String>,
}

fn snapshot_before_mutation(
    workspace: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
) -> FileSnapshot {
    let mut snapshot = FileSnapshot::default();
    if let Some(rel) = parsed_args.get("path").and_then(|v| v.as_str()) {
        record.file_path = Some(rel.to_string());
        if let Ok((abs, existing)) = capture_file_state(workspace, rel) {
            record.file_existed = existing.is_some();
            record.previous_content = existing.clone();
            snapshot.abs = Some(abs);
            snapshot.content = existing;
        }
    }
    snapshot
}

/// Office-document tools report the created file's path as JSON; a result without one is an error.
fn record_office_output(name: &str, out: &str, record: &mut AgentToolCallRecord) {
    if record.status == "success"
        && matches!(
            name,
            "create_excel" | "create_csv" | "create_word" | "create_pdf"
        )
    {
        match serde_json::from_str::<Value>(out).ok().and_then(|result| {
            result
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }) {
            Some(path) => {
                record.file_path = Some(path);
                record.file_existed = false;
            }
            None => record.status = "error".into(),
        }
    }
}

/// Fills the undo fingerprint and diff once the change is verified on disk.
fn record_mutation_receipt(
    workspace: &str,
    name: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    snapshot: FileSnapshot,
) {
    let FileSnapshot {
        abs: captured_abs,
        content: prev_content,
    } = snapshot;
    // Execution status is authoritative; undo still requires matching
    // the independently verified filesystem fingerprint.
    if record.status == "success" {
        if let (Some(abs), Some(rel)) = (captured_abs, record.file_path.as_deref()) {
            // Compute the expected result from the requested change, not from
            // whatever a concurrent writer happens to leave on disk.
            let expected: Option<Option<String>> = match name {
                "write_file" => parsed_args
                    .get("content")
                    .and_then(Value::as_str)
                    .map(|s| Some(s.to_owned())),
                "edit_file" => prev_content.as_deref().and_then(|before| {
                    let old = parsed_args.get("old_text").and_then(Value::as_str)?;
                    let new = parsed_args.get("new_text").and_then(Value::as_str)?;
                    crate::tools::apply_fuzzy_edit(before, old, new).map(|(text, _)| Some(text))
                }),
                "delete_file" if prev_content.is_some() => Some(None),
                _ => None,
            };
            if let (Some(expected), Ok((after_path, after_content))) =
                (expected, capture_file_state(workspace, rel))
            {
                if after_path == abs && expected == after_content && prev_content != after_content {
                    record.undo_expected_state = Some(crate::tools::file_state_fingerprint(
                        after_content.as_deref(),
                    ));
                    let (diff, add, rem) = compute_compact_diff(
                        prev_content.as_deref(),
                        after_content.as_deref(),
                        rel,
                    );
                    record.diff_preview = Some(diff);
                    record.added_lines = add;
                    record.removed_lines = rem;
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    if record.status == "success"
        && name == "write_file"
        && crate::tools::commands::isolated_tools_required()
    {
        if let (Some(rel), Some(content)) = (
            record.file_path.as_deref(),
            parsed_args.get("content").and_then(Value::as_str),
        ) {
            if let Ok(root) = crate::tools::workspace_root(workspace) {
                if crate::tools::isolated_read_text_with_limit(
                    &root,
                    Path::new(rel),
                    2 * 1024 * 1024,
                )
                .is_ok_and(|current| current == content)
                {
                    record.undo_expected_state = Some(format!(
                        "isolated:{}",
                        crate::tools::file_state_fingerprint(Some(content))
                    ));
                    record.file_existed = false;
                    record.previous_content = None;
                }
            }
        }
    }
    if record.undo_expected_state.is_none() {
        record.previous_content = None;
        record.file_existed = false;
    }
}

/// The screenshot and cursor position a browser action reports.
fn record_browser_result(out: &str, record: &mut AgentToolCallRecord) {
    if let Ok(val) = serde_json::from_str::<Value>(out) {
        if let Some(shot) = val.get("screenshot").and_then(|v| v.as_str()) {
            record.screenshot_path = Some(shot.to_string());
        }
        if let Some(cur) = val.get("cursor") {
            record.cursor_x = cur.get("x").and_then(|v| v.as_f64());
            record.cursor_y = cur.get("y").and_then(|v| v.as_f64());
        }
    }
}
