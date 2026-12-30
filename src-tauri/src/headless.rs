//! Loors without a window: command-line runs, the HTTP server and long-running services.

mod audit;
mod auth;
mod compare;
mod deployments;
mod enroll;
mod http;
mod http_routes;
mod live_turns;
mod metrics;
mod rpc;
mod rpc_commands;
mod run;
mod server;
mod service;
mod status;
use self::audit::*;
pub use self::auth::*;
pub use self::enroll::{create_code, enrolled, revoke, Enrolled, DEFAULT_DAYS};
use self::http::*;
use self::http_routes::*;
pub use self::metrics::*;
pub use self::rpc::*;
pub use self::run::*;
pub use self::server::*;
pub use self::service::*;
pub use self::status::*;

use crate::agent_chat::{
    clear_workspace_memory_file, delete_session_in, list_sessions_checked, load_session_in,
    read_workspace_memory_files, recover_session_in, run_agent_turn_with_retry, save_session_in,
    sessions_dir, undo_tool_call_in_dir, AgentChatState, AgentSession, PermissionDecision,
    QuestionDecision,
};
use crate::architect::{
    ensure_and_load_architect_skill, run_architect_chat, ArchitectMessageInput, ArchitectState,
};
use crate::custom_nodes::{delete_custom_node, list_custom_nodes, save_custom_node, CustomNodeDef};
use crate::engine::{
    capture_git_diff,
    executor::{missing_required_settings, push_live_instruction, validate_workflow_graph},
    types::{EngineEvent, LogStreamKind, RunOutcomeKind},
    EngineManager, HumanDecision, WorkflowGraph,
};
use crate::hardware::detect_hardware_profile;
pub use crate::hardware::RuntimeBackendKind;
use crate::inference;
pub use crate::inference::{inference_usage_snapshot, InferenceUsageSnapshot};
use crate::mcp::{McpServerConfig, SavedMcpServer};
use crate::models::{
    list_hf_gguf_files, run_managed_download, search_hf_models, ModelDownloadManager,
};
pub use crate::random_token::generate_random_token;
use crate::runtime::{
    check_runtime_updates, get_runtime_status, install_runtime, remove_runtime,
    save_custom_runtime_path,
};
use crate::skills::discover_skills;
use crate::tools::{
    browser_interact, set_browser_frame_listener, set_browser_screencast_listener,
    shutdown_browser, BrowserInteractRequest,
};
pub use crate::triggers::ConcurrencyPolicy;
use crate::triggers::{parse_trigger_config, ServiceOverrides, TriggerEventSink, TriggerManager};
use crate::updater;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

/// Resolves when the process receives Ctrl+C (SIGINT) or, on Unix, SIGTERM.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

pub struct HeadlessState {
    pub engine: EngineManager,
    pub agent: AgentChatState,
    live_turns: live_turns::LiveTurns,
    pub architect: ArchitectState,
    pub triggers: TriggerManager,
    pub downloads: ModelDownloadManager,
    pub events_tx: broadcast::Sender<(String, Value)>,
    pub metrics: Arc<RuntimeMetrics>,
    event_connections: Arc<tokio::sync::Semaphore>,
    auth_failures: std::sync::Mutex<AuthFailures>,
    /// Human Gates currently waiting for a decision, keyed by `request_id`.
    /// Lets clients that connect after the event was broadcast still find them.
    pending_gates: std::sync::Mutex<HashMap<String, Value>>,
    rpc_access: RpcAccess,
    pub auth_token: Option<String>,
    pub auth_tokens: Vec<TokenEntry>,
    pub dist_dir: Option<PathBuf>,
}

impl HeadlessState {
    pub async fn shutdown_agent_runtime(&self) {
        self.engine.llama.shutdown().await;
        shutdown_browser().await;
    }

    pub fn auth_enabled(&self) -> bool {
        !self.auth_tokens.is_empty()
    }

    fn init_with_policy(
        auth_tokens: Vec<TokenEntry>,
        dist_dir: Option<PathBuf>,
        rpc_access: RpcAccess,
    ) -> Arc<Self> {
        let auth_token = auth_tokens.first().map(|t| t.secret.clone());
        let (events_tx, _) = broadcast::channel(512);
        let state = Arc::new(Self {
            engine: EngineManager::default(),
            agent: AgentChatState::default(),
            live_turns: Default::default(),
            architect: ArchitectState::default(),
            triggers: TriggerManager::default(),
            downloads: ModelDownloadManager::default(),
            events_tx,
            metrics: Arc::new(RuntimeMetrics::default()),
            event_connections: Arc::new(tokio::sync::Semaphore::new(8)),
            auth_failures: std::sync::Mutex::new(AuthFailures::default()),
            pending_gates: std::sync::Mutex::new(HashMap::new()),
            rpc_access,
            auth_token,
            auth_tokens,
            dist_dir,
        });

        let tx_browser = state.events_tx.clone();
        set_browser_frame_listener(move |ev| {
            if let Ok(val) = serde_json::to_value(ev) {
                let _ = tx_browser.send(("loors://browser-frame".to_string(), val));
            }
        });

        let tx_cast = state.events_tx.clone();
        set_browser_screencast_listener(move |ev| {
            if let Ok(val) = serde_json::to_value(ev) {
                let _ = tx_cast.send(("loors://browser-screencast".to_string(), val));
            }
        });

        let tx_load = state.events_tx.clone();
        inference::llama_cpp::set_model_load_listener(move |ev| {
            if let Ok(val) = serde_json::to_value(ev) {
                let _ = tx_load.send(("loors://model-load-progress".to_string(), val));
            }
        });

        state
    }

    pub fn new(auth_token: Option<String>, dist_dir: Option<PathBuf>) -> Arc<Self> {
        let rpc_access = RpcAccess::from_env().unwrap_or(RpcAccess::ReadOnly);
        let tokens = auth_token
            .into_iter()
            .map(|secret| TokenEntry {
                id: "default".to_string(),
                secret,
                role: rpc_access,
            })
            .collect();
        Self::init_with_policy(tokens, dist_dir, rpc_access)
    }

    pub fn new_with_tokens(
        auth_tokens: Vec<TokenEntry>,
        dist_dir: Option<PathBuf>,
        rpc_access: RpcAccess,
    ) -> Arc<Self> {
        Self::init_with_policy(auth_tokens, dist_dir, rpc_access)
    }

    /// Creates an in-process state for local CLI commands (`loors agent`),
    /// unaffected by network server `LOORS_HEADLESS_RPC_ACCESS` restrictions.
    pub fn new_local() -> Arc<Self> {
        Self::init_with_policy(Vec::new(), None, RpcAccess::Full)
    }

    pub fn emit_event<T: serde::Serialize>(&self, name: &str, payload: T) {
        if let Ok(val) = serde_json::to_value(payload) {
            if name == "loors://engine-event" {
                self.track_pending_gate(&val);
            }
            let _ = self.events_tx.send((name.to_string(), val));
        }
    }

    /// Keeps `pending_gates` in sync with engine events: a gate is added when it
    /// starts waiting and dropped when its run finishes.
    fn track_pending_gate(&self, event: &Value) {
        let Ok(mut gates) = self.pending_gates.lock() else {
            return;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("human_gate_waiting") => {
                let Some(request_id) = event.get("request_id").and_then(Value::as_str) else {
                    return;
                };
                let mut entry = event.clone();
                if let Some(obj) = entry.as_object_mut() {
                    obj.remove("type");
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    obj.insert("created_at".to_string(), json!(ts));
                }
                // Bound memory: a run has few gates open at once, but never let this grow unchecked.
                if gates.len() < 256 {
                    gates.insert(request_id.to_string(), entry);
                }
            }
            Some("human_gate_sla") => {
                let (Some(request_id), Some(stage)) = (
                    event.get("request_id").and_then(Value::as_str),
                    event.get("stage"),
                ) else {
                    return;
                };
                if let Some(entry) = gates.get_mut(request_id).and_then(Value::as_object_mut) {
                    entry.insert("sla_stage".to_string(), stage.clone());
                }
            }
            Some("human_gate_resolved") => {
                if let Some(request_id) = event.get("request_id").and_then(Value::as_str) {
                    gates.remove(request_id);
                }
            }
            Some("run_finished") => {
                if let Some(run_id) = event.get("run_id").and_then(Value::as_str) {
                    gates.retain(|_, g| g.get("run_id").and_then(Value::as_str) != Some(run_id));
                }
            }
            _ => {}
        }
    }

    fn list_pending_gates(&self) -> Vec<Value> {
        let mut list: Vec<Value> = self
            .pending_gates
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        // Gates kept in the history whose run is not waiting in this process (it was interrupted,
        // or belongs to another process sharing the data directory) can still be answered.
        if let Some(Ok(stored)) = crate::runstore::with_current(|store| store.pending_gates()) {
            for gate in stored {
                let known = list.iter().any(|g| {
                    g.get("request_id").and_then(Value::as_str) == Some(gate.request_id.as_str())
                });
                if known {
                    continue;
                }
                list.push(json!({
                    "request_id": gate.request_id,
                    "run_id": gate.run_id,
                    "node_id": gate.node_id,
                    "node_title": gate.node_title,
                    "iteration": gate.iteration,
                    "message": gate.message,
                    "git_diff": gate.preview,
                    "external_channels": gate.channels,
                    "created_at": gate.created_ms / 1000,
                    "deadline_ms": gate.deadline_ms,
                    "form_schema": gate.form_schema,
                    "form_initial": gate.form_initial,
                    "four_eyes": gate.four_eyes,
                    "reminded_ms": gate.reminded_ms,
                    "escalated_ms": gate.escalated_ms,
                    "sla_stage": if gate.escalated_ms.is_some() { json!("escalated") } else if gate.reminded_ms.is_some() { json!("reminder") } else { Value::Null },
                    "stored": true,
                }));
            }
        }
        list.sort_by_key(|g| g.get("created_at").and_then(Value::as_u64).unwrap_or(0));
        list
    }

    fn forget_pending_gate(&self, request_id: &str) {
        if let Ok(mut gates) = self.pending_gates.lock() {
            gates.remove(request_id);
        }
    }
}

use crate::gateway::{ConnInfo, ParsedRequest, Reply, ReplyBody};

#[cfg(test)]
mod tests;
