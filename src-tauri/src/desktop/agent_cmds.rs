//! Agent Mode commands of the window.

use crate::agent_chat::{CommandSummary, RewindResult, SessionWorkflow};

use crate::agent_chat::{
    clear_workspace_memory_file as do_clear_workspace_memory_file, delete_session_in,
    fork_session_in, list_commands, list_sessions_checked, load_session_in, recover_session_in,
    restore_rewound_in, rewind_session_in, run_agent_turn_with_retry as do_run_agent_turn,
    save_session_in, sessions_dir, undo_tool_call_in_dir, workflow_of_session, AgentChatState,
    AgentSession, AgentSessionSummary, PermissionDecision, QuestionDecision,
};
use crate::engine::EngineManager;
use crate::hardware::RuntimeBackendKind;
use crate::{engine, inference, runtime, tools};
use std::path::Path;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub(super) async fn list_agent_sessions() -> Result<Vec<AgentSessionSummary>, String> {
    tokio::task::spawn_blocking(|| list_sessions_checked(&sessions_dir()))
        .await
        .map_err(|_| "Session listing worker failed".to_string())?
}

#[tauri::command]
pub(super) async fn load_agent_session(id: String) -> Result<AgentSession, String> {
    // Native decryption and anchor checks must not block the UI thread.
    tokio::task::spawn_blocking(move || load_session_in(&sessions_dir(), &id))
        .await
        .map_err(|_| "Session loading worker failed".to_string())?
}

/// The conversation as a workflow, to be opened in the Studio.
#[tauri::command]
pub(super) async fn agent_session_as_workflow(id: String) -> Result<SessionWorkflow, String> {
    let convert = move || workflow_of_session(&load_session_in(&sessions_dir(), &id)?);
    tokio::task::spawn_blocking(convert)
        .await
        .map_err(|_| "Session loading worker failed".to_string())?
}

// Async commands run on a runtime worker instead of the UI thread.
#[tauri::command]
pub(super) async fn save_agent_session(
    mut session: AgentSession,
    agent_state: State<'_, AgentChatState>,
) -> Result<AgentSession, String> {
    let id = session.id.clone();
    agent_state.with_idle_session(&id, || {
        // Ordinary history saves must not discard a valid review. A change
        // of workspace or permission policy must invalidate it.
        let dir = sessions_dir();
        // Validate the identifier before constructing a filesystem path.
        if session.id.is_empty()
            || session.id.len() > 128
            || !session
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid session identifier".into());
        }
        let invalidate = match std::fs::symlink_metadata(dir.join(format!("{}.json", session.id))) {
            Ok(_) => {
                let previous = load_session_in(&dir, &session.id)?;
                previous.workspace != session.workspace
                    || previous.permission_mode != session.permission_mode
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => return Err("Cannot inspect existing session".into()),
        };
        save_session_in(&sessions_dir(), &mut session)?;
        if invalidate {
            agent_state.invalidate_isolated_reviews(&session.id);
        }
        Ok(session)
    })
}

#[tauri::command]
pub(super) async fn recover_agent_session(
    id: String,
    agent_state: State<'_, AgentChatState>,
) -> Result<AgentSession, String> {
    agent_state.with_idle_session(&id, || recover_session_in(&sessions_dir(), &id))
}

#[tauri::command]
pub(super) async fn delete_agent_session(
    id: String,
    agent_state: State<'_, AgentChatState>,
) -> Result<(), String> {
    agent_state.with_idle_session(&id, || {
        agent_state.invalidate_isolated_reviews(&id);
        delete_session_in(&sessions_dir(), &id)
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // they are the arguments of the command
pub(super) async fn run_agent_turn(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    agent_state: State<'_, AgentChatState>,
    backend: Option<RuntimeBackendKind>,
    session: AgentSession,
    user_prompt: String,
    override_ctx: Option<u32>,
    attachments: Option<Vec<String>>,
    turn_id: Option<String>,
    retry_message_id: Option<String>,
    locale: Option<String>,
) -> Result<AgentSession, String> {
    let is_cloud = inference::cloud::is_cloud_model(&session.model_path);
    // No refusal while a harness runs: on the same model they share the runtime, and a turn
    // that needs another local model waits for its turn (shown under the memory icon).
    if !is_cloud
        && (session.model_path.trim().is_empty() || !Path::new(&session.model_path).exists())
    {
        return Err(
            "Select a valid GGUF model or configure a Cloud/API provider to chat in Agent Mode."
                .to_string(),
        );
    }

    let binary_path = if is_cloud {
        let model_short = inference::cloud::parse_cloud_model(&session.model_path)
            .map(|(p, m)| format!("{p}/{m}"))
            .unwrap_or_else(|| session.model_path.clone());
        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(128_000),
                cloud: true,
            },
        );
        String::new()
    } else {
        let rt = runtime::find_installed_binary(backend.unwrap_or(RuntimeBackendKind::Auto))
            .ok_or_else(|| {
                "The llama.cpp runtime is not installed. Open Runtime to download it.".to_string()
            })?;
        let model_short = Path::new(&session.model_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&session.model_path)
            .to_string();
        let (preview_cfg, profile) = inference::resolve_load_config_with_profile(
            rt.binary_path.clone(),
            &session.model_path,
            override_ctx,
            None,
        );
        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(preview_cfg.context_size / profile.agent_parallelism.max(1)),
                cloud: false,
            },
        );
        rt.binary_path
    };

    let app_events = app.clone();

    do_run_agent_turn(
        &engine.llama,
        binary_path,
        &agent_state,
        session,
        user_prompt,
        override_ctx,
        attachments.unwrap_or_default(),
        retry_message_id,
        locale.as_deref() == Some("es"),
        move |ev| {
            if let crate::agent_chat::AgentChatEvent::TurnFinished {
                status, summary, ..
            } = &ev
            {
                let (level, message) = match status.as_str() {
                    "error" | "failed" => ("ERROR", "Agent turn failed"),
                    "cancelled" => ("WARN", "Agent turn cancelled"),
                    _ => ("INFO", "Agent turn ended"),
                };
                // After an error the summary is the error itself, never the model's text.
                let message = if status == "error" {
                    format!("{message}: {}", crate::diagnostics::reason(summary))
                } else {
                    message.to_owned()
                };
                let _ = crate::diagnostics::record(level, "agent", &message);
            }
            if let Ok(mut payload) = serde_json::to_value(ev) {
                if let Some(object) = payload.as_object_mut() {
                    object.insert("turn_id".into(), serde_json::json!(turn_id));
                }
                let _ = app_events.emit("loors://agent-chat-event", payload);
            }
        },
    )
    .await
}

#[tauri::command]
pub(super) fn stop_agent_turn(
    agent_state: State<'_, AgentChatState>,
    session_id: Option<String>,
) -> Result<(), String> {
    agent_state.stop_turn(session_id.as_deref());
    if let Some(id) = session_id.as_deref() {
        tools::stop_session_bg_tasks(id);
    }
    Ok(())
}

#[tauri::command]
pub(super) fn list_bg_tasks(session_id: String) -> Vec<tools::BgTaskView> {
    tools::list_bg_tasks(&session_id)
}

#[tauri::command]
pub(super) fn stop_bg_task(session_id: String, task_id: String) {
    tools::kill_bg_task(&session_id, &task_id);
}

#[tauri::command]
pub(super) fn dismiss_bg_tasks(session_id: String, task_id: Option<String>) {
    tools::dismiss_bg_tasks(&session_id, task_id.as_deref());
}

/// Notices of tasks that ended, each handed out once.
#[tauri::command]
pub(super) fn take_bg_notices() -> Vec<tools::BgNotice> {
    tools::take_bg_notices(None)
}

/// Sends a message to the agent while it works; `false` means it should be sent as a new turn.
#[tauri::command]
pub(super) fn steer_agent_turn(
    agent_state: State<'_, AgentChatState>,
    session_id: String,
    message_id: String,
    text: String,
) -> Result<bool, String> {
    agent_state.steer_turn(&session_id, message_id, text)
}

/// Takes back a message sent with `steer_agent_turn` that the agent has not read yet.
#[tauri::command]
pub(super) fn unsteer_agent_turn(
    agent_state: State<'_, AgentChatState>,
    session_id: String,
    message_id: String,
) -> bool {
    agent_state.unsteer_turn(&session_id, &message_id)
}

#[tauri::command]
pub(super) fn resolve_agent_permission(
    agent_state: State<'_, AgentChatState>,
    decision: PermissionDecision,
    session_id: Option<String>,
) -> Result<(), String> {
    agent_state.resolve_permission(session_id.as_deref(), decision)
}

#[tauri::command]
pub(super) fn resolve_agent_question(
    agent_state: State<'_, AgentChatState>,
    decision: QuestionDecision,
    session_id: Option<String>,
) -> Result<(), String> {
    agent_state.resolve_question(session_id.as_deref(), decision)
}

#[tauri::command]
pub(super) fn undo_agent_tool_call(
    session_id: String,
    message_id: String,
    call_id: String,
    agent_state: State<'_, AgentChatState>,
) -> Result<AgentSession, String> {
    agent_state.with_idle_session(&session_id, || {
        undo_tool_call_in_dir(&sessions_dir(), &session_id, &message_id, &call_id)
    })
}

/// The commands that can be sent in a project with `/name`.
#[tauri::command]
pub(super) async fn list_agent_commands(workspace: String) -> Result<Vec<CommandSummary>, String> {
    tokio::task::spawn_blocking(move || list_commands(&workspace))
        .await
        .map_err(|_| "Command listing worker failed".to_string())
}

/// Goes back to a message of the user: it and what came after leave the conversation.
#[tauri::command]
pub(super) async fn rewind_agent_session(
    id: String,
    message_id: String,
    undo_files: bool,
    agent_state: State<'_, AgentChatState>,
) -> Result<RewindResult, String> {
    agent_state.with_idle_session(&id, || {
        agent_state.invalidate_isolated_reviews(&id);
        rewind_session_in(&sessions_dir(), &id, &message_id, undo_files)
    })
}

/// Brings back what `rewind_agent_session` took out.
#[tauri::command]
pub(super) async fn restore_rewound_session(
    id: String,
    agent_state: State<'_, AgentChatState>,
) -> Result<RewindResult, String> {
    agent_state.with_idle_session(&id, || restore_rewound_in(&sessions_dir(), &id))
}

/// Copies a conversation, up to a message if one is given, into a new one.
#[tauri::command]
pub(super) async fn fork_agent_session(
    id: String,
    message_id: Option<String>,
) -> Result<RewindResult, String> {
    let fork = move || fork_session_in(&sessions_dir(), &id, message_id.as_deref());
    tokio::task::spawn_blocking(fork)
        .await
        .map_err(|_| "Session fork worker failed".to_string())?
}

#[tauri::command]
pub(super) fn get_engine_busy_state(
    engine: State<'_, EngineManager>,
    agent_state: State<'_, AgentChatState>,
) -> serde_json::Value {
    serde_json::json!({
        "harnessRunning": engine.is_running(),
        "agentRunning": agent_state.is_running()
    })
}

#[tauri::command]
pub(super) async fn clear_workspace_memory_file(
    workspace: String,
    rel_path: String,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || clear_workspace_memory_file_blocking(workspace, rel_path))
        .await
        .map_err(|e| format!("clear_workspace_memory_file worker failed: {e}"))?
}

pub(super) fn clear_workspace_memory_file_blocking(
    workspace: String,
    rel_path: String,
) -> Result<(), String> {
    do_clear_workspace_memory_file(&workspace, &rel_path)
}

#[tauri::command]
pub(super) async fn find_workspace_files(
    workspace: String,
    query: String,
) -> Result<Vec<String>, String> {
    crate::workspace_files::find_workspace_files(workspace, query).await
}

#[tauri::command]
pub(super) async fn read_workspace_file_preview(
    workspace: String,
    rel_path: String,
) -> Result<String, String> {
    crate::workspace_files::read_workspace_file_preview(workspace, rel_path).await
}

#[tauri::command]
pub(super) async fn read_generated_document(
    session_id: String,
    message_id: String,
    call_id: String,
) -> Result<String, String> {
    crate::workspace_files::read_generated_document(session_id, message_id, call_id).await
}

#[tauri::command]
pub(super) async fn browser_interact(
    request: tools::BrowserInteractRequest,
) -> Result<tools::BrowserInteractResponse, String> {
    tools::browser_interact(request).await
}

#[tauri::command]
pub(super) async fn read_screenshot_base64(path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        crate::workspace_files::read_screenshot_base64_blocking(path)
    })
    .await
    .map_err(|e| format!("read_screenshot_base64 worker failed: {e}"))?
}
#[tauri::command]
pub(super) async fn read_workspace_pdf(workspace: String, path: String) -> Result<String, String> {
    crate::workspace_files::read_workspace_pdf(workspace, path).await
}
#[tauri::command]
pub(super) async fn save_edited_pdf(
    workspace: String,
    name: String,
    base64_data: String,
) -> Result<String, String> {
    crate::workspace_files::save_edited_pdf(workspace, name, base64_data).await
}
