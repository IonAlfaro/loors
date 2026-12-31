//! Agent Mode: conversations, turns, background commands and permission answers.

use crate::agent_chat::{
    clear_workspace_memory_file, delete_session_in, fork_session_in, list_commands,
    list_sessions_checked, load_session_in, read_workspace_memory_files, recover_session_in,
    restore_rewound_in, rewind_session_in, save_session_in, sessions_dir, undo_tool_call_in_dir,
    workflow_of_session, AgentSession, PermissionDecision, QuestionDecision,
};
use crate::headless::rpc::{get_opt_str, get_str};
use crate::headless::{live_turns, HeadlessState};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) async fn dispatch(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "list_agent_sessions" => {
            let sessions = tokio::task::spawn_blocking(|| list_sessions_checked(&sessions_dir()))
                .await
                .map_err(|_| "Session listing worker failed".to_string())??;
            Ok(json!(sessions))
        }
        "load_agent_session" => {
            let id = get_str(args, &["id"]);
            Ok(json!(load_session_in(&sessions_dir(), &id)?))
        }
        "save_agent_session" => {
            let mut session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let id = session.id.clone();
            state
                .agent
                .with_idle_session(&id, || save_session_in(&sessions_dir(), &mut session))?;
            Ok(json!(session))
        }
        "delete_agent_session" => {
            let id = get_str(args, &["id"]);
            state
                .agent
                .with_idle_session(&id, || delete_session_in(&sessions_dir(), &id))?;
            Ok(json!(null))
        }
        "recover_agent_session" => {
            let id = get_str(args, &["id"]);
            let recovered = state
                .agent
                .with_idle_session(&id, || recover_session_in(&sessions_dir(), &id))?;
            Ok(json!(recovered))
        }
        "run_agent_turn" => live_turns::run(state, args).await,
        "list_agent_turns" => live_turns::list(state),
        "attach_agent_turn" => {
            live_turns::attach(state, &get_str(args, &["sessionId", "session_id"]))
        }
        "wait_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            live_turns::wait(state, &id, &get_str(args, &["turnId", "turn_id"])).await
        }
        "stop_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            state
                .agent
                .stop_turn((!id.is_empty()).then_some(id.as_str()));
            if !id.is_empty() {
                crate::tools::stop_session_bg_tasks(&id);
            }
            Ok(json!(null))
        }
        "list_bg_tasks" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            Ok(json!(crate::tools::list_bg_tasks(&id)))
        }
        "stop_bg_task" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let task = get_str(args, &["taskId", "task_id"]);
            crate::tools::kill_bg_task(&id, &task);
            Ok(json!(null))
        }
        "dismiss_bg_tasks" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let task = get_str(args, &["taskId", "task_id"]);
            crate::tools::dismiss_bg_tasks(&id, (!task.is_empty()).then_some(task.as_str()));
            Ok(json!(null))
        }
        "take_bg_notices" => Ok(json!(crate::tools::take_bg_notices(None))),
        "steer_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let text = get_str(args, &["text"]);
            Ok(json!(state.agent.steer_turn(&id, message_id, text)?))
        }
        "unsteer_agent_turn" => {
            let id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            Ok(json!(state.agent.unsteer_turn(&id, &message_id)))
        }
        "resolve_agent_permission" => {
            let decision: PermissionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid permission decision: {e}"))?;
            let id = get_str(args, &["sessionId", "session_id"]);
            state
                .agent
                .resolve_permission((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "resolve_agent_question" => {
            let decision: QuestionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid question decision: {e}"))?;
            let id = get_str(args, &["sessionId", "session_id"]);
            state
                .agent
                .resolve_question((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "undo_agent_tool_call" => {
            let session_id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let call_id = get_str(args, &["callId", "call_id"]);
            let updated = state.agent.with_idle_session(&session_id, || {
                undo_tool_call_in_dir(&sessions_dir(), &session_id, &message_id, &call_id)
            })?;
            Ok(json!(updated))
        }
        "read_workspace_memory_files" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(read_workspace_memory_files(&workspace)))
        }
        "clear_workspace_memory_file" => {
            let workspace = get_str(args, &["workspace"]);
            let rel_path = get_str(args, &["relPath", "rel_path"]);
            clear_workspace_memory_file(&workspace, &rel_path)?;
            Ok(json!(null))
        }
        "agent_session_as_workflow" => {
            let session = load_session_in(&sessions_dir(), &get_str(args, &["id"]))?;
            Ok(json!(workflow_of_session(&session)?))
        }
        "list_agent_commands" => Ok(json!(list_commands(&get_str(args, &["workspace"])))),
        "rewind_agent_session" => {
            let id = get_str(args, &["id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let undo_files = args["undoFiles"].as_bool().unwrap_or(false);
            let back = state.agent.with_idle_session(&id, || {
                rewind_session_in(&sessions_dir(), &id, &message_id, undo_files)
            })?;
            Ok(json!(back))
        }
        "restore_rewound_session" => {
            let id = get_str(args, &["id"]);
            let whole = state
                .agent
                .with_idle_session(&id, || restore_rewound_in(&sessions_dir(), &id))?;
            Ok(json!(whole))
        }
        "fork_agent_session" => {
            let id = get_str(args, &["id"]);
            let message_id = get_opt_str(args, &["messageId", "message_id"]);
            let fork = fork_session_in(&sessions_dir(), &id, message_id.as_deref())?;
            Ok(json!(fork))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
