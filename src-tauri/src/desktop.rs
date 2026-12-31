use self::agent_cmds::*;
use self::model_cmds::*;
use self::notify::*;
use self::recovery::*;
use self::settings_cmds::*;
use self::trigger_cmds::*;
use crate::agent_chat::{
    clear_workspace_memory_file as do_clear_workspace_memory_file, delete_session_in,
    fork_session_in, list_commands, list_sessions_checked, load_session_in, recover_session_in,
    restore_rewound_in, rewind_session_in, run_agent_turn_with_retry as do_run_agent_turn,
    save_session_in, sessions_dir, undo_tool_call_in_dir, workflow_of_session, AgentChatState,
    AgentSession, AgentSessionSummary, CommandSummary, PermissionDecision, QuestionDecision,
    RewindResult, SessionWorkflow,
};
use crate::engine::{self, EngineManager, WorkflowGraph};
use crate::hardware::{detect_hardware_profile, HardwareProfile, RuntimeBackendKind};
use crate::inference;
use crate::mcp::{self, SavedMcpServer};
use crate::models::{
    self, list_hf_gguf_files as do_list_hf_gguf_files,
    run_managed_download as do_download_hf_model_cancellable,
    search_hf_models as do_search_hf_models, HfGgufFile, HfModelRepo, ModelDownloadEvent,
    ModelDownloadManager,
};
use crate::notifications;
use crate::runtime::{
    self, check_runtime_updates as do_check_runtime_updates,
    get_runtime_status as runtime_status_snapshot, RuntimeInstallInfo, RuntimeStatusSnapshot,
};
use crate::tools;
use crate::triggers::{self, TriggerManager, TriggerStatus};
use crate::updater;
use crate::{LocalModelFile, SavedWorkflowEntry, MODEL_FILE_OPERATIONS};
use std::fs;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager, State};

mod agent_cmds;
mod architect_commands;
#[cfg(target_os = "linux")]
mod microphone;
mod model_cmds;
mod notify;
mod picker_guard;
#[cfg(target_os = "linux")]
mod pinch_zoom;
mod recovery;
mod settings_cmds;
#[cfg(target_os = "linux")]
mod shortcut_icon;
mod tray;
mod trigger_cmds;
#[cfg(target_os = "linux")]
mod webview_guard;
mod workflow_commands;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::architect_commands::*;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::workflow_commands::*;
