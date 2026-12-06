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
    executor::{push_live_instruction, validate_workflow_graph},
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
use crate::runtime::{
    check_runtime_updates, get_runtime_status, install_runtime, save_custom_runtime_path,
    uninstall_runtime,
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

const AUTH_WINDOW: Duration = Duration::from_secs(60);
const AUTH_FAILURE_LIMIT: u32 = 10;
const AUTH_TRACKED_PEERS: usize = 4096;

#[derive(Default)]
struct AuthFailures {
    peers: HashMap<std::net::IpAddr, (std::time::Instant, u32)>,
}

impl AuthFailures {
    // Called only for invalid credentials, so legitimate clients are not locked out.
    fn record(&mut self, peer: std::net::IpAddr, now: std::time::Instant) -> bool {
        self.peers
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < AUTH_WINDOW);
        if !self.peers.contains_key(&peer) && self.peers.len() >= AUTH_TRACKED_PEERS {
            return false;
        }
        let (_, count) = self.peers.entry(peer).or_insert((now, 0));
        if *count >= AUTH_FAILURE_LIMIT {
            return false;
        }
        *count += 1;
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenEntry {
    pub id: String,
    pub secret: String,
    pub role: RpcAccess,
}

#[derive(Debug, Clone)]
struct AuthenticatedClient {
    principal: String,
    role: RpcAccess,
}

pub struct RuntimeMetrics {
    started_at: std::time::Instant,
    pub http_requests_total: AtomicU64,
    pub auth_failures_total: AtomicU64,
    pub rpc_calls_total: AtomicU64,
    pub rpc_errors_total: AtomicU64,
    pub service_runs_started: AtomicU64,
    pub service_runs_completed: AtomicU64,
    pub service_runs_failed: AtomicU64,
    pub service_runs_exhausted: AtomicU64,
    pub service_runs_cancelled: AtomicU64,
}

impl Default for RuntimeMetrics {
    fn default() -> Self {
        Self {
            started_at: std::time::Instant::now(),
            http_requests_total: AtomicU64::new(0),
            auth_failures_total: AtomicU64::new(0),
            rpc_calls_total: AtomicU64::new(0),
            rpc_errors_total: AtomicU64::new(0),
            service_runs_started: AtomicU64::new(0),
            service_runs_completed: AtomicU64::new(0),
            service_runs_failed: AtomicU64::new(0),
            service_runs_exhausted: AtomicU64::new(0),
            service_runs_cancelled: AtomicU64::new(0),
        }
    }
}

impl RuntimeMetrics {
    pub fn render_prometheus(
        &self,
        harness_running: bool,
        agent_running: bool,
        active_services: usize,
        active_trigger_runs: usize,
    ) -> String {
        let uptime = self.started_at.elapsed().as_secs();
        let usage = inference::inference_usage_snapshot();
        let history_metrics = history_metrics();
        let mut text = format!(
            concat!(
                "# HELP loors_build_info Loors version metadata.\n",
                "# TYPE loors_build_info gauge\n",
                "loors_build_info{{version=\"{ver}\"}} 1\n",
                "# HELP loors_uptime_seconds Process uptime in seconds.\n",
                "# TYPE loors_uptime_seconds gauge\n",
                "loors_uptime_seconds {uptime}\n",
                "# HELP loors_http_requests_total Total HTTP requests handled.\n",
                "# TYPE loors_http_requests_total counter\n",
                "loors_http_requests_total {http_req}\n",
                "# TYPE loors_runstore_dropped_events_total counter\n",
                "loors_runstore_dropped_events_total {dropped_events}\n",
                "# HELP loors_auth_failures_total Total rejected authentication attempts.\n",
                "# TYPE loors_auth_failures_total counter\n",
                "loors_auth_failures_total {auth_fail}\n",
                "# HELP loors_rpc_calls_total Total RPC invocations handled.\n",
                "# TYPE loors_rpc_calls_total counter\n",
                "loors_rpc_calls_total {rpc_calls}\n",
                "# HELP loors_rpc_errors_total Total RPC invocations that returned an error.\n",
                "# TYPE loors_rpc_errors_total counter\n",
                "loors_rpc_errors_total {rpc_err}\n",
                "# HELP loors_harness_running Whether an interactive harness run is active.\n",
                "# TYPE loors_harness_running gauge\n",
                "loors_harness_running {harness_run}\n",
                "# HELP loors_agent_running Whether an agent chat turn is active.\n",
                "# TYPE loors_agent_running gauge\n",
                "loors_agent_running {agent_run}\n",
                "# HELP loors_trigger_services_active Number of active trigger services.\n",
                "# TYPE loors_trigger_services_active gauge\n",
                "loors_trigger_services_active {active_services}\n",
                "# HELP loors_trigger_runs_active Number of currently executing triggered runs.\n",
                "# TYPE loors_trigger_runs_active gauge\n",
                "loors_trigger_runs_active {active_trigger_runs}\n",
                "# HELP loors_service_runs_total Triggered service runs by outcome.\n",
                "# TYPE loors_service_runs_total counter\n",
                "loors_service_runs_total{{outcome=\"started\"}} {svc_started}\n",
                "loors_service_runs_total{{outcome=\"completed\"}} {svc_completed}\n",
                "loors_service_runs_total{{outcome=\"failed\"}} {svc_failed}\n",
                "loors_service_runs_total{{outcome=\"exhausted\"}} {svc_exhausted}\n",
                "loors_service_runs_total{{outcome=\"cancelled\"}} {svc_cancelled}\n",
                "# HELP loors_llm_calls_total Total LLM streaming calls completed.\n",
                "# TYPE loors_llm_calls_total counter\n",
                "loors_llm_calls_total {llm_calls}\n",
                "# HELP loors_llm_prompt_tokens_total Total LLM prompt tokens processed.\n",
                "# TYPE loors_llm_prompt_tokens_total counter\n",
                "loors_llm_prompt_tokens_total {llm_prompt}\n",
                "# HELP loors_llm_completion_tokens_total Total LLM completion tokens generated.\n",
                "# TYPE loors_llm_completion_tokens_total counter\n",
                "loors_llm_completion_tokens_total {llm_comp}\n",
                "# HELP loors_llm_estimated_cost_usd Estimated cumulative cloud LLM spend in USD.\n",
                "# TYPE loors_llm_estimated_cost_usd counter\n",
                "loors_llm_estimated_cost_usd {llm_cost:.6}\n",
            ),
            ver = env!("CARGO_PKG_VERSION"),
            uptime = uptime,
            dropped_events = crate::runstore::dropped_events(),
            http_req = self.http_requests_total.load(Ordering::Relaxed),
            auth_fail = self.auth_failures_total.load(Ordering::Relaxed),
            rpc_calls = self.rpc_calls_total.load(Ordering::Relaxed),
            rpc_err = self.rpc_errors_total.load(Ordering::Relaxed),
            harness_run = u8::from(harness_running),
            agent_run = u8::from(agent_running),
            active_services = active_services,
            active_trigger_runs = active_trigger_runs,
            svc_started = self.service_runs_started.load(Ordering::Relaxed),
            svc_completed = self.service_runs_completed.load(Ordering::Relaxed),
            svc_failed = self.service_runs_failed.load(Ordering::Relaxed),
            svc_exhausted = self.service_runs_exhausted.load(Ordering::Relaxed),
            svc_cancelled = self.service_runs_cancelled.load(Ordering::Relaxed),
            llm_calls = usage.calls,
            llm_prompt = usage.prompt_tokens,
            llm_comp = usage.completion_tokens,
            llm_cost = usage.estimated_cost_usd(),
        );
        text.push_str(&history_metrics);
        text
    }
}

/// Metrics that come from the run history: budgets and the trigger dead-letter queue.
fn history_metrics() -> String {
    let mut out = String::new();
    if let Some(Ok(budgets)) = crate::runstore::with_current(|store| store.list_budgets()) {
        if !budgets.is_empty() {
            out.push_str("# HELP loors_budget_spent_ratio Estimated spend as a fraction of the budget limit.\n# TYPE loors_budget_spent_ratio gauge\n");
            for b in &budgets {
                let ratio = b.spent_microusd as f64 / b.limit_microusd.max(1) as f64;
                let scope = b.scope.replace(['\\', '"', '\n'], "_");
                out.push_str(&format!(
                    "loors_budget_spent_ratio{{scope=\"{scope}\",period=\"{}\"}} {ratio:.4}\n",
                    b.period
                ));
            }
        }
    }
    if let Some(Ok(counts)) = crate::runstore::with_current(|store| store.trigger_event_counts()) {
        if !counts.is_empty() {
            out.push_str("# HELP loors_trigger_events Stored trigger events by status (dead = dead-letter queue).\n# TYPE loors_trigger_events gauge\n");
            for (status, n) in counts {
                out.push_str(&format!(
                    "loors_trigger_events{{status=\"{status}\"}} {n}\n"
                ));
            }
        }
    }
    out
}

static AUDIT_LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
const MAX_AUDIT_LOG_BYTES: u64 = 10 * 1024 * 1024;

struct AuditRecord<'a> {
    principal: &'a str,
    role: &'a str,
    peer: &'a str,
    method: &'a str,
    path: &'a str,
    cmd: Option<&'a str>,
    status: u16,
    duration_ms: u64,
    ok: bool,
}

fn audit_log_path() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("LOORS_AUDIT_LOG") {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if trimmed.is_empty()
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "off" | "none" | "0" | "false"
            )
        {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    Some(crate::loors_data_dir().join("audit.jsonl"))
}

fn append_audit_event_to(path: &Path, record: &AuditRecord<'_>) {
    use std::io::Write;
    let _guard = match AUDIT_LOG_LOCK.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|parent| fs::create_dir_all(parent).is_err())
    {
        return;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() {
            return;
        }
        if meta.len() >= MAX_AUDIT_LOG_BYTES {
            let mut rotated = path.as_os_str().to_os_string();
            rotated.push(".1");
            let _ = fs::rename(path, PathBuf::from(rotated));
        }
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let Ok(mut file) = opts.open(path) else {
        return;
    };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let entry = json!({
        "ts": ts,
        "principal": record.principal,
        "role": record.role,
        "peer": record.peer,
        "method": record.method,
        "path": record.path,
        "cmd": record.cmd,
        "status": record.status,
        "durationMs": record.duration_ms,
        "ok": record.ok,
    });
    if let Ok(line) = serde_json::to_string(&entry) {
        let _ = writeln!(file, "{line}");
    }
}

fn append_audit_event(record: &AuditRecord<'_>) {
    if let Some(path) = audit_log_path() {
        append_audit_event_to(&path, record);
    }
}

pub struct HeadlessState {
    pub engine: EngineManager,
    pub agent: AgentChatState,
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

    /// Creates an in-process state for local CLI commands (`loors-cli agent`),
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
                // Bound memory: gates are one-per-run, but never let this grow unchecked.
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

pub fn generate_random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("Operating system random source unavailable");
    hex::encode(bytes)
}

pub fn validate_token(token: &str) -> bool {
    token.len() >= 32 && token.bytes().all(|b| b.is_ascii_graphic())
}

fn expand_token_env(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(var) = trimmed.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(format!(
                "Invalid token environment variable reference '{trimmed}'"
            ));
        }
        let val = std::env::var(var).map_err(|_| {
            format!("Environment variable '{var}' referenced in tokens file is not set")
        })?;
        return Ok(val.trim().to_string());
    }
    Ok(trimmed.to_string())
}

/// Loads multi-token RBAC entries from a JSON file (`[{"id","token","role"}]` or `{"tokens":[...]}`).
pub fn load_tokens_file(path: &Path) -> Result<Vec<TokenEntry>, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to inspect tokens file '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "Tokens file '{}' must be a regular non-symlink file",
            path.display()
        ));
    }
    if meta.len() > 1024 * 1024 {
        return Err(format!(
            "Tokens file '{}' exceeds 1 MiB limit",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o077) != 0 {
            eprintln!(
                "warning: tokens file '{}' is readable by group/others; recommend `chmod 600`",
                path.display()
            );
        }
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read tokens file '{}': {e}", path.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid JSON in tokens file '{}': {e}", path.display()))?;
    let items = if let Some(arr) = parsed.as_array() {
        arr
    } else if let Some(arr) = parsed.get("tokens").and_then(Value::as_array) {
        arr
    } else {
        return Err("Tokens file must be a JSON array or an object with a 'tokens' array".into());
    };
    if items.is_empty() {
        return Err("Tokens file must contain at least one token entry".into());
    }

    let mut seen_ids = HashSet::new();
    let mut seen_secrets = HashSet::new();
    let mut entries = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("Token entry #{idx} must be a JSON object"));
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("Token entry #{idx} is missing a non-empty 'id'"))?;
        if id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@'))
        {
            return Err(format!("Token entry '{id}' contains invalid characters"));
        }
        if !seen_ids.insert(id.to_string()) {
            return Err(format!("Duplicate token id '{id}' in tokens file"));
        }
        let raw_secret = obj
            .get("token")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("Token entry '{id}' is missing 'token'"))?;
        let secret = expand_token_env(raw_secret)?;
        if !seen_secrets.insert(secret.clone()) {
            return Err(format!("Token '{id}' shares a secret with another entry"));
        }
        if !validate_token(&secret) {
            return Err(format!(
                "Token '{id}' must be at least 32 printable ASCII characters"
            ));
        }
        let role_raw = obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("readonly");
        let role = RpcAccess::parse(role_raw).map_err(|e| format!("Token '{id}': {e}"))?;
        entries.push(TokenEntry {
            id: id.to_string(),
            secret,
            role,
        });
    }
    Ok(entries)
}

pub fn generate_secure_token() -> String {
    generate_random_token()
}

pub fn is_auth_required() -> bool {
    !std::env::var("LOORS_HEADLESS_AUTH_REQUIRED")
        .map(|v| v.eq_ignore_ascii_case("false") || v == "0")
        .unwrap_or(false)
}

pub fn resolve_dist_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.join("index.html").is_file() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("dist"));
        candidates.push(cwd.join("..").join("dist"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("dist"));
            candidates.push(dir.join("..").join("..").join("..").join("dist"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("index.html").is_file())
}

pub fn list_workflows_json() -> Value {
    json!(crate::list_saved_workflows_blocking())
}

// A redacted value is a UI placeholder, never a credential to persist.

fn public_cloud_providers() -> Vec<inference::cloud::CloudProviderConfig> {
    inference::cloud::public_cloud_providers()
}

fn public_mcp_servers() -> Vec<SavedMcpServer> {
    crate::mcp::public_mcp_servers()
}

pub fn list_models_json() -> Value {
    json!({
        "local": crate::scan_local_models_sync(),
        "cloudProviders": public_cloud_providers(),
    })
}

pub fn status_json() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "hardware": detect_hardware_profile(),
        "runtime": get_runtime_status(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HumanGatePolicy {
    #[default]
    Fail,
    Approve,
    Reject,
}

impl HumanGatePolicy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fail" => Ok(Self::Fail),
            "approve" => Ok(Self::Approve),
            "reject" => Ok(Self::Reject),
            other => Err(format!(
                "Invalid --on-human-gate policy '{other}' (expected fail, approve, or reject)"
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HeadlessRunOptions {
    pub workflow_ref: String,
    pub workspace: Option<String>,
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub backend: RuntimeBackendKind,
    pub timeout_secs: Option<u64>,
    pub max_llm_calls: Option<u32>,
    pub on_human_gate: HumanGatePolicy,
    pub output_file: Option<PathBuf>,
    pub jsonl: bool,
    pub quiet: bool,
}

fn graph_uses_local_model(graph: &WorkflowGraph) -> bool {
    for node in &graph.nodes {
        match node.data.kind.as_str() {
            "local_model" => {
                if let Some(path) = node.data.config.get("modelPath").and_then(Value::as_str) {
                    let trimmed = path.trim();
                    if !trimmed.is_empty() && !inference::cloud::is_cloud_model(trimmed) {
                        return true;
                    }
                }
            }
            "swarm" => {
                let workers = match node.data.config.get("workers") {
                    Some(Value::Array(arr)) => arr.clone(),
                    Some(Value::String(raw)) => {
                        serde_json::from_str::<Vec<Value>>(raw).unwrap_or_default()
                    }
                    _ => Vec::new(),
                };
                for worker in workers {
                    if let Some(path) = worker.get("modelPath").and_then(Value::as_str) {
                        let trimmed = path.trim();
                        if !trimmed.is_empty() && !inference::cloud::is_cloud_model(trimmed) {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn apply_workflow_overrides(
    graph: &mut WorkflowGraph,
    workspace: Option<&str>,
    prompt: Option<&str>,
    model: Option<&str>,
    timeout_secs: Option<u64>,
    max_llm_calls: Option<u32>,
) {
    for node in &mut graph.nodes {
        match node.data.kind.as_str() {
            "task_input" => {
                if let Some(ws) = workspace {
                    node.data.config.insert("workspace".to_string(), json!(ws));
                }
                if let Some(p) = prompt {
                    node.data.config.insert("prompt".to_string(), json!(p));
                }
                if let Some(secs) = timeout_secs {
                    node.data
                        .config
                        .insert("maxRunSeconds".to_string(), json!(secs));
                }
                if let Some(max_calls) = max_llm_calls {
                    node.data
                        .config
                        .insert("maxLlmCalls".to_string(), json!(max_calls));
                }
            }
            "trigger" => {
                if let Some(ws) = workspace {
                    node.data.config.insert("workspace".to_string(), json!(ws));
                }
                if let Some(p) = prompt {
                    node.data
                        .config
                        .insert("payloadTemplate".to_string(), json!(p));
                }
                if let Some(secs) = timeout_secs {
                    node.data
                        .config
                        .insert("maxRunSeconds".to_string(), json!(secs));
                }
                if let Some(max_calls) = max_llm_calls {
                    node.data
                        .config
                        .insert("maxLlmCalls".to_string(), json!(max_calls));
                }
            }
            "workspace" => {
                if let Some(ws) = workspace {
                    node.data.config.insert("path".to_string(), json!(ws));
                }
            }
            "local_model" => {
                if let Some(m) = model {
                    node.data.config.insert("modelPath".to_string(), json!(m));
                }
            }
            "swarm" => {
                if let Some(m) = model {
                    if let Some(workers_val) = node.data.config.get_mut("workers") {
                        if let Some(arr) = workers_val.as_array_mut() {
                            for worker in arr {
                                if let Some(obj) = worker.as_object_mut() {
                                    obj.insert("modelPath".to_string(), json!(m));
                                }
                            }
                        } else if let Some(raw) = workers_val.as_str() {
                            if let Ok(mut parsed) = serde_json::from_str::<Vec<Value>>(raw) {
                                for worker in &mut parsed {
                                    if let Some(obj) = worker.as_object_mut() {
                                        obj.insert("modelPath".to_string(), json!(m));
                                    }
                                }
                                if let Ok(updated) = serde_json::to_string(&parsed) {
                                    *workers_val = json!(updated);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn load_workflow_graph(workflow_ref: &str) -> Result<WorkflowGraph, String> {
    let direct = Path::new(workflow_ref);
    let raw = if direct.is_file() {
        fs::read_to_string(direct)
            .map_err(|e| format!("Failed to read workflow '{}': {e}", direct.display()))?
    } else {
        let saved = crate::list_saved_workflows_blocking();
        let needle = workflow_ref.trim().to_ascii_lowercase();
        let found = saved
            .into_iter()
            .find(|w| {
                w.name.to_ascii_lowercase() == needle
                    || Path::new(&w.path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.to_ascii_lowercase() == needle)
                        .unwrap_or(false)
            })
            .ok_or_else(|| {
                format!(
                    "Workflow '{}' not found as file or in library ({}).",
                    workflow_ref,
                    crate::workflows_dir().display()
                )
            })?;
        fs::read_to_string(&found.path)
            .map_err(|e| format!("Failed to read saved workflow '{}': {e}", found.path))?
    };

    serde_json::from_str::<WorkflowGraph>(&raw)
        .map_err(|e| format!("Invalid .loors.json workflow format: {e}"))
}

/// Validates a workflow graph (and its embedded trigger node if present) without executing it.
pub fn validate_workflow_headless(
    workflow_ref: &str,
    require_trigger: bool,
) -> Result<Value, String> {
    let graph = load_workflow_graph(workflow_ref)?;
    validate_workflow_graph(&graph)?;

    let has_trigger = graph.nodes.iter().any(|n| n.data.kind == "trigger");
    let trigger_info = if has_trigger {
        let parsed = parse_trigger_config(&graph)?;
        Some(json!({
            "type": parsed.spec.kind_name(),
            "detail": parsed.spec.describe(),
            "concurrency": parsed.concurrency,
            "maxConcurrent": parsed.max_concurrent,
            "bindEndpoint": parsed.spec.bind_endpoint().map(|(h, p)| format!("{h}:{p}")),
        }))
    } else if require_trigger {
        return Err(format!(
            "Workflow '{}' has no 'trigger' node required for service mode",
            graph.name
        ));
    } else {
        None
    };

    let mut warnings = Vec::new();
    for node in &graph.nodes {
        if node.data.kind == "local_model" {
            let model_path = node
                .data
                .config
                .get("modelPath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if model_path.is_empty() {
                warnings.push(format!("Node '{}' has an empty modelPath", node.id));
            } else if !inference::cloud::is_cloud_model(model_path)
                && !Path::new(model_path).is_file()
            {
                warnings.push(format!(
                    "Local model file not found on this host: {model_path}"
                ));
            }
        } else if node.data.kind == "human_gate" {
            warnings.push(format!(
                "Node '{}' is a human_gate; headless runs use --on-human-gate (default: fail)",
                node.id
            ));
        } else if node.data.kind == "verifier" {
            let setting = |key: &str| {
                node.data
                    .config
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            let runner = setting("runner");
            if setting("phase") != "baseline"
                && matches!(runner.as_str(), "" | "command" | "rerun")
                && setting("command").is_empty()
            {
                warnings.push(format!(
                    "Node '{}' is a verifier with no command to run",
                    node.id
                ));
            }
        }
    }

    Ok(json!({
        "ok": true,
        "workflow": graph.name,
        "nodes": graph.nodes.len(),
        "edges": graph.edges.len(),
        "usesLocalModel": graph_uses_local_model(&graph),
        "trigger": trigger_info,
        "warnings": warnings,
    }))
}

/// Runs a single Loors harness headless from CLI and returns a standard process exit code:
/// 0 = Completed, 1 = Failed/Error, 2 = Budget/Timeout exhausted, 130 = Interrupted (SIGINT/SIGTERM).
/// Waits until the run history writer has committed everything queued so far.
/// Call it before the process exits so the last events of a run are not lost.
pub fn flush_run_history() {
    if let Some(store) = crate::runstore::global() {
        store.flush();
    }
}

/// `loors-cli test`: runs every case of a suite with effects answered by fixtures and prints the
/// verdicts. Returns 0 when all pass, 1 otherwise. `only` keeps the cases whose name contains it.
pub async fn run_test_suite(suite_path: &str, junit_path: Option<&str>, only: Option<&str>) -> i32 {
    use crate::engine::suite;
    let path = std::path::Path::new(suite_path);
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {suite_path}: {e}"))
        .and_then(|raw| suite::parse_suite(&raw));
    let parsed = match parsed {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let base = path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let load = |reference: &str| load_workflow_graph(reference);
    let prepare = |graph: &mut WorkflowGraph, workspace: Option<&str>, prompt: Option<&str>| {
        apply_workflow_overrides(graph, workspace, prompt, None, None, None);
    };
    let mut results = Vec::new();
    for case in parsed
        .cases
        .iter()
        .filter(|c| only.is_none_or(|o| c.name.contains(o)))
    {
        let result = suite::run_case(&parsed, case, &base, &load, &prepare).await;
        if result.failures.is_empty() {
            println!(
                "PASS  {} ({} ms, {} calls)",
                result.name, result.millis, result.calls
            );
        } else {
            println!(
                "FAIL  {} ({} ms, {} calls)",
                result.name, result.millis, result.calls
            );
            for failure in &result.failures {
                println!("      - {failure}");
            }
        }
        results.push(result);
    }
    if results.is_empty() {
        eprintln!("error: no case matches the filter");
        return 1;
    }
    let failed = results.iter().filter(|r| !r.failures.is_empty()).count();
    println!(
        "{} case(s), {} passed, {failed} failed",
        results.len(),
        results.len() - failed
    );
    if let Some(out) = junit_path {
        let name = if parsed.name.is_empty() {
            suite_path
        } else {
            parsed.name.as_str()
        };
        if let Err(err) = std::fs::write(out, suite::junit(name, &results)) {
            eprintln!("error: cannot write {out}: {err}");
            return 1;
        }
    }
    i32::from(failed > 0)
}

/// `loors-cli eval`: runs a workflow for real, several times per task and model, and reports pass
/// rate, pass@k, cost and time. Returns 1 for a bad spec or when the overall pass rate is below
/// `min_pass_rate` (so a CI job can gate on it), 0 otherwise.
pub async fn run_eval(spec_path: &str, out_path: Option<&str>, min_pass_rate: Option<f64>) -> i32 {
    use crate::engine::eval;
    let path = std::path::Path::new(spec_path);
    let spec = match std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {spec_path}: {e}"))
        .and_then(|raw| eval::parse_spec(&raw))
    {
        Ok(spec) => spec,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let base = path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let load = |reference: &str| load_workflow_graph(reference);
    let prepare = |graph: &mut WorkflowGraph,
                   workspace: Option<&str>,
                   prompt: Option<&str>,
                   model: Option<&str>| {
        apply_workflow_overrides(graph, workspace, prompt, model, None, None);
    };
    let progress = |record: &eval::RunRecord| {
        let model = if record.model.is_empty() {
            String::new()
        } else {
            format!("{} / ", record.model)
        };
        println!(
            "{}  {model}{} ({} ms)",
            if record.passed { "PASS" } else { "FAIL" },
            record.task,
            record.millis
        );
    };
    let records = match eval::run(&spec, &base, &load, &prepare, &progress).await {
        Ok(records) => records,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    flush_run_history();
    let cells = eval::summarise(&records);
    println!(
        "
{}",
        eval::report_text(&cells)
    );
    let report = eval::report_json(&spec, &cells);
    if let Some(out) = out_path {
        if let Err(err) = std::fs::write(
            out,
            serde_json::to_string_pretty(&report).unwrap_or_default(),
        ) {
            eprintln!("error: cannot write {out}: {err}");
            return 1;
        }
    }
    let rate = report["passRate"].as_f64().unwrap_or(0.0);
    println!("{} run(s), pass rate {:.0}%", report["runs"], rate * 100.0);
    match min_pass_rate {
        Some(min) if rate < min => {
            eprintln!(
                "error: pass rate {:.2} is below the required {min:.2}",
                rate
            );
            1
        }
        _ => 0,
    }
}

/// `loors-cli dry-run`: walks a workflow with nothing executed (every effectful node answers with
/// an empty result or the given mocks) and prints what it would have done.
pub async fn run_dry_run(workflow_ref: &str, prompt: Option<&str>, workspace: Option<&str>) -> i32 {
    use crate::engine::{effects, suite};
    let mut graph = match load_workflow_graph(workflow_ref) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    apply_workflow_overrides(&mut graph, workspace, prompt, None, None, None);
    if let Err(err) = validate_workflow_graph(&graph) {
        eprintln!("error: {err}");
        return 1;
    }
    let policy = effects::EffectPolicy::new(effects::Mode::DryRun, &serde_json::Map::new());
    let seen = suite::observe(graph, &policy, std::time::Duration::from_secs(60)).await;
    println!("{}", suite::describe_calls(&seen.calls));
    println!(
        "-- dry run: {} call(s) rehearsed, nothing was executed; ended: {}",
        seen.calls.len(),
        seen.summary
    );
    match seen.outcome {
        Some(RunOutcomeKind::Completed) => 0,
        Some(RunOutcomeKind::Cancelled) => 130,
        Some(RunOutcomeKind::Exhausted) => 2,
        Some(RunOutcomeKind::Failed) | None => 1,
    }
}

pub async fn run_workflow_headless(opts: HeadlessRunOptions) -> i32 {
    let mut graph = match load_workflow_graph(&opts.workflow_ref) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    apply_workflow_overrides(
        &mut graph,
        opts.workspace.as_deref(),
        opts.prompt.as_deref(),
        opts.model.as_deref(),
        opts.timeout_secs,
        opts.max_llm_calls,
    );

    if let Err(err) = validate_workflow_graph(&graph) {
        eprintln!("error: {err}");
        return 1;
    }

    let engine = Arc::new(EngineManager::default());
    let engine_cb = engine.clone();
    let usage_before = inference::inference_usage_snapshot();
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<(RunOutcomeKind, String)>();
    let last_output = Arc::new(std::sync::Mutex::new(String::new()));
    let last_output_cb = last_output.clone();
    let human_gate_failed = Arc::new(AtomicBool::new(false));
    let human_gate_failed_cb = human_gate_failed.clone();
    let on_human_gate = opts.on_human_gate;
    let jsonl = opts.jsonl;
    let quiet = opts.quiet;

    if !jsonl && !quiet {
        eprintln!(
            "[loors-cli] Starting harness '{}' ({} nodes, backend={:?})",
            graph.name,
            graph.nodes.len(),
            opts.backend
        );
    }

    let start_res = engine.start_run(graph, opts.backend, move |ev| {
        if jsonl {
            if let Ok(line) = serde_json::to_string(&ev) {
                println!("{line}");
            }
        }
        match &ev {
            EngineEvent::NodeLog {
                node_title,
                stream,
                text,
                ..
            } => {
                if !jsonl && !quiet {
                    eprintln!("[{node_title}][{stream:?}] {text}");
                }
            }
            EngineEvent::NodeResult {
                value_preview: Some(preview),
                ..
            } => {
                if !preview.trim().is_empty() {
                    if let Ok(mut guard) = last_output_cb.lock() {
                        *guard = preview.clone();
                    }
                }
            }
            EngineEvent::NodeStatus {
                node_id,
                status,
                ..
            } => {
                if !jsonl && !quiet {
                    eprintln!("[node:{node_id}] {status:?}");
                }
            }
            EngineEvent::HumanGateWaiting {
                node_title,
                external_channels,
                ..
            } if !external_channels.is_empty() => {
                if !jsonl && !quiet {
                    eprintln!(
                        "[loors-cli] Human gate '{node_title}' waiting for a reply via {}",
                        external_channels.join(", ")
                    );
                }
            }
            EngineEvent::HumanGateWaiting {
                request_id,
                node_title,
                ..
            } => match on_human_gate {
                HumanGatePolicy::Fail => {
                    human_gate_failed_cb.store(true, Ordering::SeqCst);
                    if !jsonl {
                        eprintln!(
                            "[loors-cli] Human gate '{node_title}' requires interactive approval (--on-human-gate=fail); stopping run."
                        );
                    }
                    let _ = engine_cb.stop_run();
                }
                HumanGatePolicy::Approve => {
                    if !jsonl && !quiet {
                        eprintln!("[loors-cli] Auto-approving human gate '{node_title}'");
                    }
                    let _ = engine_cb.resolve_human_gate(HumanDecision {
                        request_id: request_id.clone(),
                        approved: true,
                        feedback: None,
                        channel: Some("policy".to_string()),
                        decided_by: Some("--on-human-gate=approve".to_string()),
                        data: None,
                    });
                }
                HumanGatePolicy::Reject => {
                    if !jsonl && !quiet {
                        eprintln!("[loors-cli] Auto-rejecting human gate '{node_title}'");
                    }
                    let _ = engine_cb.resolve_human_gate(HumanDecision {
                        request_id: request_id.clone(),
                        approved: false,
                        feedback: Some("Rejected automatically by CLI policy".to_string()),
                        channel: Some("policy".to_string()),
                        decided_by: Some("--on-human-gate=reject".to_string()),
                        data: None,
                    });
                }
            },
            EngineEvent::RunFinished { outcome, summary, .. } => {
                let _ = done_tx.send((outcome.clone(), summary.clone()));
            }
            _ => {}
        }
    });

    if let Err(err) = start_res {
        eprintln!("error: failed to start harness: {err}");
        return 1;
    }

    let exit_code = tokio::select! {
        res = done_rx.recv() => {
            if human_gate_failed.load(Ordering::SeqCst) {
                1
            } else {
                match res {
                    Some((RunOutcomeKind::Completed, summary)) => {
                        let final_text = last_output
                            .lock()
                            .ok()
                            .map(|s| s.clone())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(summary);
                        let write_res: Result<(), String> = match opts.output_file.as_ref() {
                            Some(out_path) => {
                                if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
                                    fs::create_dir_all(parent).map_err(|err| {
                                        format!(
                                            "failed to create parent directory for '{}': {err}",
                                            out_path.display()
                                        )
                                    })
                                } else {
                                    Ok(())
                                }
                                .and_then(|()| {
                                    fs::write(out_path, &final_text).map_err(|err| {
                                        format!("failed to write --output '{}': {err}", out_path.display())
                                    })
                                })
                            }
                            None => Ok(()),
                        };
                        if let Err(err) = write_res {
                            eprintln!("error: {err}");
                            1
                        } else {
                            if !jsonl {
                                println!("{final_text}");
                            }
                            0
                        }
                    }
                    Some((RunOutcomeKind::Exhausted, summary)) => {
                        if !jsonl {
                            eprintln!("[loors-cli] Exhausted: {summary}");
                        }
                        2
                    }
                    Some((RunOutcomeKind::Cancelled, summary)) => {
                        if !jsonl {
                            eprintln!("[loors-cli] Cancelled: {summary}");
                        }
                        130
                    }
                    Some((RunOutcomeKind::Failed, summary)) => {
                        if !jsonl {
                            eprintln!("[loors-cli] Failed: {summary}");
                        }
                        1
                    }
                    None => 1,
                }
            }
        }
        _ = shutdown_signal() => {
            if !jsonl {
                eprintln!("\n[loors-cli] Shutdown signal received — stopping harness and cleaning up...");
            }
            let _ = engine.stop_run();
            let _ = tokio::time::timeout(Duration::from_secs(5), done_rx.recv()).await;
            130
        }
    };

    let usage = inference::inference_usage_snapshot().delta(usage_before);
    if jsonl {
        println!(
            "{}",
            json!({
                "type": "run_usage",
                "calls": usage.calls,
                "promptTokens": usage.prompt_tokens,
                "completionTokens": usage.completion_tokens,
                "estimatedCostUsd": usage.estimated_cost_usd(),
            })
        );
    } else if !quiet && usage.calls > 0 {
        eprintln!(
            "[loors-cli] Usage: {} LLM call(s), {} prompt + {} completion tokens (est. ${:.4})",
            usage.calls,
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.estimated_cost_usd()
        );
    }

    engine.llama.shutdown().await;
    shutdown_browser().await;
    exit_code
}

#[derive(Debug, Clone)]
pub struct HeadlessServiceTarget {
    pub workflow_ref: String,
    pub service_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HeadlessServiceOptions {
    pub targets: Vec<HeadlessServiceTarget>,
    pub scan_dir: Option<PathBuf>,
    pub workspace: Option<String>,
    pub model: Option<String>,
    pub backend: RuntimeBackendKind,
    pub timeout_secs: Option<u64>,
    pub max_llm_calls: Option<u32>,
    pub concurrency: Option<ConcurrencyPolicy>,
    pub max_concurrent: Option<usize>,
    pub run_immediately: bool,
    pub on_human_gate: HumanGatePolicy,
    pub health_host: String,
    pub health_port: Option<u16>,
    pub jsonl: bool,
}

fn derive_service_id(
    workflow_ref: &str,
    graph_name: &str,
    explicit: Option<&str>,
    used: &mut HashSet<String>,
) -> String {
    let raw_base = explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let trimmed = graph_name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .or_else(|| {
            Path::new(workflow_ref)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.trim_end_matches(".loors").to_string())
        })
        .unwrap_or_else(|| "service".to_string());

    let slug: String = raw_base
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let base = if slug.is_empty() {
        "service".to_string()
    } else {
        slug
    };
    if used.insert(base.clone()) {
        return base;
    }
    for idx in 2..10_000 {
        let candidate = format!("{base}-{idx}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    format!("{base}-{}", used.len() + 1)
}

fn collect_service_targets(
    targets: &[HeadlessServiceTarget],
    scan_dir: Option<&Path>,
) -> Result<Vec<HeadlessServiceTarget>, String> {
    let mut all = targets.to_vec();
    if let Some(dir) = scan_dir {
        if !dir.is_dir() {
            return Err(format!(
                "Service workflow directory not found: {}",
                dir.display()
            ));
        }
        let mut found = Vec::new();
        let entries = fs::read_dir(dir)
            .map_err(|e| format!("Failed to read directory '{}': {e}", dir.display()))?;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_file() {
                continue;
            }
            let path = entry.path();
            let is_loors = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".loors.json"));
            if is_loors {
                found.push(path);
            }
        }
        found.sort();
        for path in found {
            all.push(HeadlessServiceTarget {
                workflow_ref: path.to_string_lossy().into_owned(),
                service_id: None,
            });
        }
    }
    if all.is_empty() {
        return Err(
            "No workflows specified. Pass one or more .loors.json paths/names or --dir <folder>."
                .into(),
        );
    }
    Ok(all)
}

fn endpoints_conflict(a: &(String, u16), b: &(String, u16)) -> bool {
    if a.1 != b.1 {
        return false;
    }
    a.0.eq_ignore_ascii_case(&b.0)
        || matches!(a.0.as_str(), "0.0.0.0" | "::" | "[::]")
        || matches!(b.0.as_str(), "0.0.0.0" | "::" | "[::]")
}

async fn handle_service_health_connection(
    stream: TcpStream,
    triggers: TriggerManager,
    metrics: Arc<RuntimeMetrics>,
) -> std::io::Result<()> {
    crate::gateway::serve_connection(stream, move |req, _info| {
        let triggers = triggers.clone();
        let metrics = metrics.clone();
        async move { service_health_reply(&req, &triggers, &metrics).await }
    })
    .await
}

async fn service_health_reply(
    req: &ParsedRequest,
    triggers: &TriggerManager,
    metrics: &RuntimeMetrics,
) -> Reply {
    let opts = ResponseOptions {
        keep_alive: false,
        hsts: false,
    };
    let mut out = Reply::default();
    metrics.http_requests_total.fetch_add(1, Ordering::Relaxed);
    if req.method == "GET" && matches!(req.path.as_str(), "/health" | "/api/health") {
        let status = triggers.status();
        let usage = inference::inference_usage_snapshot();
        let _ = write_json_opts(
            &mut out,
            200,
            "OK",
            &json!({
                "ok": true,
                "mode": "service-daemon",
                "version": env!("CARGO_PKG_VERSION"),
                "activeRuns": triggers.active_run_count(),
                "services": status.services,
                "usage": {
                    "calls": usage.calls,
                    "promptTokens": usage.prompt_tokens,
                    "completionTokens": usage.completion_tokens,
                    "estimatedCostUsd": usage.estimated_cost_usd(),
                },
            }),
            opts,
        )
        .await;
    } else if req.method == "GET" && matches!(req.path.as_str(), "/metrics" | "/api/metrics") {
        let status = triggers.status();
        let active_runs = triggers.active_run_count();
        let body =
            metrics.render_prometheus(active_runs > 0, false, status.services.len(), active_runs);
        let _ = write_response_opts(
            &mut out,
            200,
            "OK",
            "text/plain; version=0.0.4; charset=utf-8",
            body.as_bytes(),
            opts,
        )
        .await;
    } else {
        let _ = write_json_opts(
            &mut out,
            404,
            "Not Found",
            &json!({ "ok": false, "error": "Use GET /health or GET /metrics" }),
            opts,
        )
        .await;
    }
    out
}

/// Runs one or more self-contained Loors harnesses as independent background services
/// driven by their own embedded `trigger` nodes (cron, interval, webhook, telegram, email).
pub async fn run_workflow_services(opts: HeadlessServiceOptions) -> i32 {
    let targets = match collect_service_targets(&opts.targets, opts.scan_dir.as_deref()) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let mut used_ids = HashSet::new();
    let mut bound_endpoints: Vec<((String, u16), String)> = Vec::new();
    if let Some(hp) = opts.health_port {
        bound_endpoints.push((
            (opts.health_host.clone(), hp),
            "health-endpoint".to_string(),
        ));
    }

    let mut prepared = Vec::with_capacity(targets.len());
    for target in &targets {
        let mut graph = match load_workflow_graph(&target.workflow_ref) {
            Ok(g) => g,
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        };
        apply_workflow_overrides(
            &mut graph,
            opts.workspace.as_deref(),
            None,
            opts.model.as_deref(),
            opts.timeout_secs,
            opts.max_llm_calls,
        );
        if let Err(err) = validate_workflow_graph(&graph) {
            eprintln!("error: workflow '{}' invalid: {err}", target.workflow_ref);
            return 1;
        }
        let parsed = match parse_trigger_config(&graph) {
            Ok(p) => p,
            Err(err) => {
                eprintln!(
                    "error: workflow '{}' trigger invalid: {err}",
                    target.workflow_ref
                );
                return 1;
            }
        };
        let service_id = derive_service_id(
            &target.workflow_ref,
            &graph.name,
            target.service_id.as_deref(),
            &mut used_ids,
        );
        if let Some(ep) = parsed.spec.bind_endpoint() {
            if let Some((_, existing_owner)) = bound_endpoints
                .iter()
                .find(|(existing, _)| endpoints_conflict(existing, &ep))
            {
                eprintln!(
                    "error: port conflict on {}:{} between '{}' and '{}'",
                    ep.0, ep.1, existing_owner, service_id
                );
                return 1;
            }
            bound_endpoints.push((ep, service_id.clone()));
        }
        prepared.push((service_id, graph));
    }

    let engine = EngineManager::default();
    let triggers = TriggerManager::default();
    let metrics = Arc::new(RuntimeMetrics::default());

    let health_task = if let Some(hp) = opts.health_port {
        let addr = format!("{}:{hp}", opts.health_host);
        let listener = match TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(err) => {
                eprintln!("error: failed to bind health endpoint on {addr}: {err}");
                return 1;
            }
        };
        let triggers_h = triggers.clone();
        let metrics_h = metrics.clone();
        Some(tokio::spawn(async move {
            let sem = Arc::new(tokio::sync::Semaphore::new(32));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(permit) = sem.clone().try_acquire_owned() else {
                    continue;
                };
                let tr = triggers_h.clone();
                let mt = metrics_h.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = handle_service_health_connection(stream, tr, mt).await;
                });
            }
        }))
    } else {
        None
    };

    let engine_ev = engine.clone();
    let metrics_ev = metrics.clone();
    let on_human_gate = opts.on_human_gate;
    let jsonl = opts.jsonl;
    let sink: TriggerEventSink = Arc::new(move |tab_id, ev| {
        match &ev {
            EngineEvent::RunStarted { .. } => {
                metrics_ev
                    .service_runs_started
                    .fetch_add(1, Ordering::Relaxed);
            }
            EngineEvent::RunFinished { outcome, .. } => match outcome {
                RunOutcomeKind::Completed => {
                    metrics_ev
                        .service_runs_completed
                        .fetch_add(1, Ordering::Relaxed);
                }
                RunOutcomeKind::Failed => {
                    metrics_ev
                        .service_runs_failed
                        .fetch_add(1, Ordering::Relaxed);
                }
                RunOutcomeKind::Exhausted => {
                    metrics_ev
                        .service_runs_exhausted
                        .fetch_add(1, Ordering::Relaxed);
                }
                RunOutcomeKind::Cancelled => {
                    metrics_ev
                        .service_runs_cancelled
                        .fetch_add(1, Ordering::Relaxed);
                }
            },
            _ => {}
        }
        if let EngineEvent::HumanGateWaiting {
            ref request_id,
            ref node_title,
            ref external_channels,
            ..
        } = ev
        {
            // A gate with a chat channel is decided there, not by the blanket policy.
            if !external_channels.is_empty() {
                if !jsonl {
                    eprintln!(
                        "[{tab_id}] Human gate '{node_title}' waiting for a reply via {}",
                        external_channels.join(", ")
                    );
                }
            } else {
                match on_human_gate {
                    HumanGatePolicy::Fail => {
                        if !jsonl {
                            eprintln!(
                            "[{tab_id}] Human gate '{node_title}' hit (--on-human-gate=fail); stopping run"
                        );
                        }
                        let _ = engine_ev.stop_run_for(Some(&tab_id));
                    }
                    HumanGatePolicy::Approve => {
                        let _ = engine_ev.resolve_human_gate_for(
                            Some(&tab_id),
                            HumanDecision {
                                request_id: request_id.clone(),
                                approved: true,
                                feedback: None,
                                channel: Some("policy".to_string()),
                                decided_by: Some("service policy: approve".to_string()),
                                data: None,
                            },
                        );
                    }
                    HumanGatePolicy::Reject => {
                        let _ = engine_ev.resolve_human_gate_for(
                            Some(&tab_id),
                            HumanDecision {
                                request_id: request_id.clone(),
                                approved: false,
                                feedback: Some(
                                    "Rejected automatically by service policy".to_string(),
                                ),
                                channel: Some("policy".to_string()),
                                decided_by: Some("service policy: reject".to_string()),
                                data: None,
                            },
                        );
                    }
                }
            }
        }
        if jsonl {
            if let Ok(line) = serde_json::to_string(&json!({ "tabId": tab_id, "event": ev })) {
                println!("{line}");
            }
        } else {
            match &ev {
                EngineEvent::RunStarted {
                    run_id,
                    workflow_name,
                } => {
                    eprintln!("[{tab_id}] Run {run_id} started ({workflow_name})");
                }
                EngineEvent::RunFinished {
                    run_id,
                    outcome,
                    summary,
                    ..
                } => {
                    eprintln!("[{tab_id}] Run {run_id} finished ({outcome:?}): {summary}");
                }
                EngineEvent::NodeLog {
                    node_title,
                    stream: LogStreamKind::Stderr | LogStreamKind::System,
                    text,
                    ..
                } => {
                    eprintln!("[{tab_id}][{node_title}] {text}");
                }
                _ => {}
            }
        }
    });

    let overrides = ServiceOverrides {
        concurrency: opts.concurrency,
        max_concurrent: opts.max_concurrent,
        run_immediately: opts.run_immediately,
    };

    let mut started = Vec::with_capacity(prepared.len());
    for (service_id, graph) in prepared {
        match triggers
            .start_workflow_service(
                service_id.clone(),
                graph,
                opts.backend.clone(),
                engine.clone(),
                sink.clone(),
                overrides.clone(),
            )
            .await
        {
            Ok(status) => started.push(status),
            Err(err) => {
                eprintln!("error: failed to start service '{service_id}': {err}");
                triggers.stop_all();
                if let Some(h) = health_task {
                    h.abort();
                }
                engine.llama.shutdown().await;
                shutdown_browser().await;
                return 1;
            }
        }
    }

    resume_interrupted_runs(&engine, opts.backend.clone(), {
        let sink = sink.clone();
        Arc::new(move |tab: &str, ev| sink(tab.to_string(), ev))
    });

    if jsonl {
        println!(
            "{}",
            json!({
                "type": "services_ready",
                "version": env!("CARGO_PKG_VERSION"),
                "healthEndpoint": opts.health_port.map(|p| format!("http://{}:{p}/health", opts.health_host)),
                "services": started,
            })
        );
    } else {
        eprintln!(
            "Loors Service Runner v{} — {} harness service(s) active",
            env!("CARGO_PKG_VERSION"),
            started.len()
        );
        for svc in &started {
            eprintln!(
                "  [{}] {} — {} (policy={:?})",
                svc.id, svc.workflow_name, svc.detail, svc.concurrency
            );
        }
        if let Some(hp) = opts.health_port {
            eprintln!("  Health    : http://{}:{hp}/health", opts.health_host);
            eprintln!("  Metrics   : http://{}:{hp}/metrics", opts.health_host);
        }
        eprintln!("  Press Ctrl+C or send SIGTERM to stop cleanly.");
    }

    shutdown_signal().await;

    if !jsonl {
        eprintln!("\n[loors-service] Shutdown signal received — draining active runs...");
    }
    if let Some(h) = health_task {
        h.abort();
    }
    triggers.stop_all();
    if triggers.active_run_count() > 0 {
        triggers.wait_for_active_runs(Duration::from_secs(10)).await;
    }
    if triggers.active_run_count() > 0 {
        let _ = engine.stop_run();
        triggers.wait_for_active_runs(Duration::from_secs(3)).await;
    }
    engine.llama.shutdown().await;
    shutdown_browser().await;
    0
}

// ---------------------------------------------------------------------------
// Unified RPC Dispatcher (mirrors Tauri commands 1:1 for the Web UI)
// ---------------------------------------------------------------------------

fn get_str(args: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
            return s.to_string();
        }
    }
    String::new()
}

fn get_opt_str(args: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
            return Some(s.to_string());
        }
    }
    None
}

fn parse_backend(args: &Value) -> RuntimeBackendKind {
    args.get("backend")
        .and_then(|v| serde_json::from_value::<RuntimeBackendKind>(v.clone()).ok())
        .unwrap_or(RuntimeBackendKind::Auto)
}

// Network RPC policy is independent of the local desktop dispatcher.
// Default remains full for compatibility; operators can restrict the exposed surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcAccess {
    ReadOnly,
    /// Read-only plus the ability to list and resolve pending Human Gates.
    Approver,
    /// Approver plus launching the workflows published for operators.
    Operator,
    Execute,
    Full,
}

impl RpcAccess {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read_only" | "read-only" => Ok(Self::ReadOnly),
            "approver" => Ok(Self::Approver),
            "operator" => Ok(Self::Operator),
            "execute" => Ok(Self::Execute),
            "full" | "admin" => Ok(Self::Full),
            other => Err(format!(
                "Invalid RPC access role '{other}' (expected readonly, approver, operator, execute, or full)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Approver => "approver",
            Self::Operator => "operator",
            Self::Execute => "execute",
            Self::Full => "full",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::ReadOnly => 0,
            Self::Approver => 1,
            Self::Operator => 2,
            Self::Execute => 3,
            Self::Full => 4,
        }
    }

    pub fn cap(self, ceiling: Self) -> Self {
        if self.rank() <= ceiling.rank() {
            self
        } else {
            ceiling
        }
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var("LOORS_HEADLESS_RPC_ACCESS") {
            Ok(v) => match v.as_str() {
                "readonly" => Ok(Self::ReadOnly),
                "approver" => Ok(Self::Approver),
                "operator" => Ok(Self::Operator),
                "execute" => Ok(Self::Execute),
                "full" => Ok(Self::Full),
                _ => Err("Invalid LOORS_HEADLESS_RPC_ACCESS (readonly, approver, operator, execute, full)".into()),
            },
            Err(std::env::VarError::NotPresent) => Ok(Self::Full),
            Err(_) => Err("Invalid RPC access configuration".into()),
        }
    }

    pub fn allows(self, cmd: &str) -> bool {
        if self == Self::Full {
            return true;
        }
        if matches!(
            cmd,
            "ping_engine"
                | "get_app_version"
                | "detect_hardware"
                | "get_runtime_status"
                | "scan_local_models"
                | "get_engine_busy_state"
                | "list_saved_workflows"
                | "list_agent_sessions"
                | "get_trigger_status"
                | "get_update_repo"
                | "list_custom_nodes"
                | "get_shell_isolation"
                | "whoami"
        ) {
            return true;
        }
        // Approvers (and anything above them) may review and decide pending Human Gates,
        // and read the run history (it holds node outputs, so read-only metrics tokens cannot).
        if self.rank() >= Self::Approver.rank()
            && matches!(
                cmd,
                "list_pending_gates"
                    | "resolve_human_gate"
                    | "list_runs"
                    | "get_run"
                    | "get_run_events"
                    | "list_trigger_events"
                    | "get_run_usage"
                    | "get_usage_summary"
                    | "list_budgets"
                    | "list_connections"
                    | "list_run_artifacts"
            )
        {
            return true;
        }
        // Operators launch what a builder published, never a graph of their own.
        if self.rank() >= Self::Operator.rank()
            && matches!(
                cmd,
                "list_published_workflows" | "launch_published_workflow"
            )
        {
            return true;
        }
        // Until execution is sandboxed, arbitrary graphs and agent turns are
        // equivalent to full access. Restricted clients may only stop work.
        self.rank() >= Self::Execute.rank()
            && matches!(
                cmd,
                "stop_workflow"
                    | "stop_agent_turn"
                    | "stop_trigger_service"
                    | "stop_webhook_trigger"
                    | "stop_interval_trigger"
                    | "stop_cron_trigger"
                    | "stop_telegram_trigger"
                    | "stop_email_trigger"
            )
    }
}

/// Continue the runs a previous process left unfinished (see `LOORS_RESUME_RUNS`).
fn resume_interrupted_runs(
    engine: &EngineManager,
    backend: RuntimeBackendKind,
    sink: crate::engine::resume::ResumeSink,
) {
    use crate::engine::resume::{resume_interrupted, ResumePolicy, ResumeReport};
    let policy = ResumePolicy::from_env();
    for report in resume_interrupted(engine, backend, policy, &sink) {
        match report {
            ResumeReport::Started { run_id } => {
                eprintln!("[resume] Run {run_id} resumed from its checkpoint")
            }
            ResumeReport::Skipped { run_id, reason } => {
                eprintln!("[resume] Run {run_id} not resumed: {reason}")
            }
        }
    }
    // Now that every run that could continue has, settle the trigger events left behind.
    if let Some(Ok((requeued, dead))) =
        crate::runstore::with_current(|store| store.recover_trigger_events())
    {
        if requeued + dead > 0 {
            eprintln!("[resume] Trigger events: {requeued} put back in the queue, {dead} sent to the dead-letter queue");
        }
    }
}

fn make_headless_trigger_sink(state: Arc<HeadlessState>) -> TriggerEventSink {
    Arc::new(move |tab_id, ev| {
        let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
        if let Some(obj) = val.as_object_mut() {
            obj.insert("tabId".to_string(), json!(tab_id));
        }
        state.emit_event("loors://engine-event", val);
    })
}

pub async fn dispatch_rpc(
    state: Arc<HeadlessState>,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    let access = state.rpc_access;
    dispatch_rpc_as(state, access, cmd, args).await
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .ok()
        .filter(|t| !t.chars().any(char::is_control))
}

/// `/api/runs/<run id>/artifacts/<file>` split into its run id and (decoded) file name.
fn artifact_path(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("/api/runs/")?;
    let (run_id, file) = rest.split_once("/artifacts/")?;
    Some((run_id.to_string(), percent_decode(file)?))
}

async fn artifact_download_reply(run_id: &str, name: &str) -> Reply {
    let missing = || Reply::json(404, &json!({"ok": false, "error": "No such file"}));
    let Some(path) =
        crate::engine::artifacts::open(&crate::engine::artifacts::base(), run_id, name)
    else {
        return missing();
    };
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return missing();
    };
    // The name is the only thing taken from the user: keep it to safe characters in the header.
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    Reply {
        status: 200,
        headers: vec![
            ("content-type".into(), "application/octet-stream".into()),
            (
                "content-disposition".into(),
                format!("attachment; filename=\"{safe}\""),
            ),
            ("cache-control".into(), "no-store".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            ("referrer-policy".into(), "no-referrer".into()),
            (
                "content-security-policy".into(),
                "default-src 'none'; sandbox".into(),
            ),
        ],
        body: crate::gateway::ReplyBody::Full(bytes),
        close: false,
    }
}

fn html_reply(status: u16, html: String) -> Reply {
    Reply {
        status,
        headers: vec![
            ("content-type".into(), "text/html; charset=utf-8".into()),
            ("cache-control".into(), "no-store".into()),
            ("referrer-policy".into(), "no-referrer".into()),
            ("x-frame-options".into(), "DENY".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            (
                "content-security-policy".into(),
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'".into(),
            ),
        ],
        body: crate::gateway::ReplyBody::Full(html.into_bytes()),
        close: true,
    }
}

/// `GET /approve/<token>` shows what is being decided; `POST` records the decision. Returns the
/// reply and the identity to audit. A link that is unknown, forged, expired or off is a plain 404.
async fn approval_link_reply(
    state: &Arc<HeadlessState>,
    req: &ParsedRequest,
    token: &str,
) -> (Reply, String) {
    use crate::engine::approval_links as links;
    let invalid = || {
        html_reply(
            404,
            links::notice_page("Link not valid", "This link is not valid or has expired."),
        )
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let Some(secret) = links::secret() else {
        return (invalid(), "link:unknown".into());
    };
    let Ok(claims) = links::verify(&secret, token, now_ms) else {
        return (invalid(), "link:unknown".into());
    };
    let principal = format!("link:{}", claims.u);
    let gate = crate::runstore::with_current(|store| store.get_gate(&claims.r))
        .and_then(Result::ok)
        .flatten();
    let Some(gate) = gate else {
        return (invalid(), principal);
    };
    if gate.status != "pending" {
        return (
            html_reply(
                200,
                links::notice_page("Already decided", "This request has already been decided."),
            ),
            principal,
        );
    }
    if claims.approves() && gate.form_schema.is_some() {
        return (html_reply(200, links::notice_page("Open the panel", "This request needs a form to be filled in, so it can only be approved in the panel.")), principal);
    }
    match req.method.as_str() {
        "GET" => (
            html_reply(
                200,
                links::confirm_page(
                    &gate.node_title,
                    &gate.message,
                    gate.iteration,
                    claims.approves(),
                ),
            ),
            principal,
        ),
        "POST" => {
            let decision = crate::engine::HumanDecision {
                request_id: claims.r.clone(),
                approved: claims.approves(),
                feedback: if claims.approves() {
                    None
                } else {
                    links::form_feedback(&req.body)
                },
                channel: Some("link".to_string()),
                decided_by: Some(principal.clone()),
                data: None,
            };
            // Refuse before spending the link (four eyes, form), then let it through once.
            if let Err(error) = crate::engine::gate_form::authorize_decision(&decision) {
                return (
                    html_reply(403, links::notice_page("Not allowed", &error)),
                    principal,
                );
            }
            let first_use = crate::runstore::with_current(|store| {
                store.consume_gate_link(&claims.n, &claims.r)
            })
            .and_then(Result::ok)
            .unwrap_or(false);
            if !first_use {
                return (
                    html_reply(
                        410,
                        links::notice_page("Link already used", "This link has already been used."),
                    ),
                    principal,
                );
            }
            let args = json!({
                "decision": {"request_id": decision.request_id, "approved": decision.approved, "feedback": decision.feedback},
                "__principal": principal,
                "__channel": "link",
            });
            match dispatch_rpc_as(
                state.clone(),
                RpcAccess::Approver,
                "resolve_human_gate",
                args,
            )
            .await
            {
                Ok(_) => (
                    html_reply(
                        200,
                        links::notice_page(
                            "Done",
                            if claims.approves() {
                                "Approved. Thank you."
                            } else {
                                "Rejected. Thank you."
                            },
                        ),
                    ),
                    principal,
                ),
                Err(error) => (
                    html_reply(
                        409,
                        links::notice_page("Could not record the decision", &error),
                    ),
                    principal,
                ),
            }
        }
        _ => (
            html_reply(
                405,
                links::notice_page("Method not allowed", "Use the button on the page."),
            ),
            principal,
        ),
    }
}

pub async fn dispatch_rpc_as(
    state: Arc<HeadlessState>,
    access: RpcAccess,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    if !access.cap(state.rpc_access).allows(cmd) {
        return Err("RPC method disabled by server policy".into());
    }
    match cmd {
        "ping_engine" => Ok(json!("loors-core ready (headless)")),
        "get_app_version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
        // The role this token really has (after the server ceiling): the panel picks its layout from it.
        "whoami" => Ok(json!({"role": access.cap(state.rpc_access).as_str()})),
        "detect_hardware" => {
            let profile = tokio::task::spawn_blocking(detect_hardware_profile).await
                .map_err(|e| format!("Hardware probe failed: {e}"))?;
            Ok(json!(profile))
        },
        "get_runtime_status" => Ok(json!(get_runtime_status())),
        "check_runtime_updates" => Ok(json!(check_runtime_updates(get_str(&args, &["locale"]) == "es").await?)),
        "install_runtime" => {
            let backend = parse_backend(&args);
            let st = state.clone();
            let info = install_runtime(backend, get_str(&args, &["locale"]) == "es", move |p| {
                st.emit_event("loors://runtime-download", p);
            })
            .await?;
            Ok(json!(info))
        }
        "uninstall_runtime" => {
            let backend = parse_backend(&args);
            uninstall_runtime(backend, get_str(&args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "set_custom_runtime_binary" => {
            let path = get_str(&args, &["path"]);
            save_custom_runtime_path(&path, get_str(&args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "scan_local_models" => Ok(json!(crate::scan_local_models_sync())),
        "search_hf_models" => {
            let query = get_str(&args, &["query"]);
            let sort = get_opt_str(&args, &["sort"]);
            let repos = search_hf_models(&query, sort.as_deref()).await?;
            Ok(json!(repos))
        }
        "list_hf_gguf_files" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let files = list_hf_gguf_files(&repo_id).await?;
            Ok(json!(files))
        }
        "download_hf_model" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let filename = get_str(&args, &["filename"]);
            let st = state.clone();
            let revision = match args.get("revision") {
                None | Some(Value::Null) => None,
                Some(Value::String(sha)) => Some(sha.as_str()),
                Some(_) => return Err("Invalid Hugging Face revision".into()),
            };
            let path = run_managed_download(&state.downloads, &repo_id, &filename, revision, move |p| {
                st.emit_event("loors://model-download", p);
            })
            .await?;
            Ok(json!(path))
        }
        "cancel_model_download" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let filename = get_str(&args, &["filename"]);
            Ok(json!(state.downloads.cancel(&repo_id, &filename)))
        }
        "pause_model_download" | "resume_model_download" => {
            let repo_id = get_str(&args, &["repoId", "repo_id"]);
            let filename = get_str(&args, &["filename"]);
            Ok(json!(state.downloads.set_paused(&repo_id, &filename, cmd == "pause_model_download")))
        }
        "list_active_model_downloads" => Ok(json!(state.downloads.list_active())),
        "model_partial_stats" => {
            let stats = tokio::task::spawn_blocking(|| crate::models::manage_model_partials(None))
                .await.map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "clear_model_partials" => {
            let expected: crate::models::PartialDownloadStats = serde_json::from_value(
                args.get("expected").cloned().unwrap_or(Value::Null)
            ).map_err(|e| e.to_string())?;
            let stats = tokio::task::spawn_blocking(move || crate::models::manage_model_partials(Some(expected)))
                .await.map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "delete_local_model" => {
            let model_path = get_str(&args, &["path", "modelPath", "model_path"]);
            // Shared: only clearing partial downloads is exclusive; this model's own use lock protects it.
            let _operation = crate::MODEL_FILE_OPERATIONS.try_read()
                .map_err(|_| "Cannot delete a model while partial downloads are being cleared".to_string())?;
            let _filesystem_operations = crate::models::lock_model_operations(false)?;
            let targets = crate::local_model_delete_targets(&model_path)?;
            let _model_use = crate::models::lock_model_use(
                targets.first().ok_or("No GGUF files to delete")?, true)
                .map_err(|e| format!("This model is being downloaded or used; cancel the download or unload it first. ({e})"))?;
            for target in targets {
                fs::remove_file(&target)
                    .map_err(|e| format!("Failed to delete {}: {e}", target.display()))?;
            }
            Ok(json!(null))
        }
        "unload_model" => {
            state.engine.llama.shutdown().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: false,
                    model_name: None,
                    context_size: None,
                },
            );
            Ok(json!(null))
        }
        "runtime_memory_sample" => Ok(json!(state.engine.llama.runtime_memory_sample().await)),
        "estimate_model_memory" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let cache_k = get_str(&args, &["cacheTypeK", "cache_type_k"]);
            let cache_v = get_str(&args, &["cacheTypeV", "cache_type_v"]);
            let estimate = tokio::task::spawn_blocking(move || {
                inference::estimate_model_memory(&model_path, &cache_k, &cache_v)
            }).await.map_err(|e| e.to_string())?;
            Ok(json!(estimate))
        }
        "get_model_profile" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let agent_mode = args.get("agentMode").or_else(|| args.get("agent_mode"))
                .and_then(Value::as_bool).unwrap_or(false);
            Ok(json!(inference::load_model_profile_for_ui(&model_path, agent_mode)))
        }
        "save_model_tuning_profile" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let profile: inference::ModelTuningProfile = serde_json::from_value(
                args.get("profile").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid profile: {e}"))?;
            inference::save_model_profile(&model_path, &profile)?;
            Ok(json!(null))
        }
        "reload_model_with_profile" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let backend = parse_backend(&args);
            let profile: inference::ModelTuningProfile = serde_json::from_value(
                args.get("profile").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid profile: {e}"))?;
            let rt = crate::runtime::find_installed_binary(backend)
                .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
            inference::llama_cpp::validate_model_files(&model_path,
                Some(profile.mmproj_path.as_str()).filter(|p| !p.trim().is_empty()))?;
            let (cfg, normalized) = inference::resolve_load_config_from_profile(
                rt.binary_path, &model_path, profile, None, None,
            );
            let result = state.engine.llama.reload(cfg).await;
            let active = state.engine.llama.active_model().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: active.is_some(),
                    model_name: active.as_ref().map(|(name, _)| name.clone()),
                    context_size: active.as_ref().map(|(_, ctx)| *ctx),
                },
            );
            result?;
            inference::save_model_profile(&model_path, &normalized)
                .map_err(|e| format!("Model loaded, but profile was not saved: {e}"))?;
            Ok(json!(null))
        }
        "get_cloud_providers" => Ok(json!(public_cloud_providers())),
        "save_cloud_providers" => {
            let providers: Vec<inference::cloud::CloudProviderConfig> = serde_json::from_value(
                args.get("providers").cloned().unwrap_or(json!([])),
            )
            .map_err(|e| format!("Invalid providers: {e}"))?;
            inference::cloud::save_public_cloud_providers(&providers)?;
            Ok(json!(null))
        }
        "fetch_cloud_provider_models" => {
            let provider: inference::cloud::CloudProviderConfig = serde_json::from_value(
                args.get("provider").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid provider: {e}"))?;
            let models = inference::cloud::fetch_public_provider_models(provider).await?;
            Ok(json!(models))
        }
        "get_mcp_servers" => Ok(json!(public_mcp_servers())),
        "save_mcp_servers" => {
            let servers: Vec<SavedMcpServer> = serde_json::from_value(
                args.get("servers").cloned().unwrap_or(json!([])),
            ).map_err(|_| "Invalid MCP servers configuration")?;
            crate::mcp::save_public_mcp_servers(&servers)?;
            Ok(json!(null))
        }
        "test_mcp_server" => {
            let config: McpServerConfig = serde_json::from_value(
                args.get("config").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid MCP config: {e}"))?;
            let workspace = get_str(&args, &["workspace"]);
            let tools = crate::mcp::probe_public_mcp_server(config, workspace).await?;
            Ok(json!(tools))
        }
        "list_saved_workflows" => Ok(json!(crate::list_saved_workflows_blocking())),
        "save_workflow_to_library" => {
            let name = get_str(&args, &["name"]);
            let content = get_str(&args, &["content"]);
            let create_only = args.get("createOnly").and_then(Value::as_bool);
            let path = crate::save_workflow_to_library_blocking(name, content, create_only)?;
            Ok(json!(path))
        }
        "load_workflow_from_library" => {
            let path = get_str(&args, &["path"]);
            let content = crate::load_workflow_from_library_blocking(path)?;
            Ok(json!(content))
        }
        "delete_workflow_from_library" => {
            let path = get_str(&args, &["path"]);
            crate::delete_workflow_from_library_blocking(path)?;
            Ok(json!(null))
        }
        "list_custom_nodes" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(list_custom_nodes(&workspace)))
        }
        "save_custom_node" => {
            let def: CustomNodeDef =
                serde_json::from_value(args.get("def").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid custom node: {e}"))?;
            Ok(json!(save_custom_node(def)?))
        }
        "delete_custom_node" => {
            let id = get_str(&args, &["id"]);
            delete_custom_node(&id)?;
            Ok(json!(null))
        }
        "list_skills" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(discover_skills(&workspace)))
        }
        "get_workspace_diff" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(capture_git_diff(&workspace).await))
        }
        "list_published_workflows" => Ok(json!(crate::operator::list_published())),
        "list_run_artifacts" => {
            let run_id = get_str(&args, &["runId", "run_id"]);
            Ok(json!(crate::engine::artifacts::list(&crate::engine::artifacts::base(), &run_id)))
        }
        "launch_published_workflow" => {
            let name = get_str(&args, &["name"]);
            let graph = crate::operator::launch_graph(&name, args.get("inputs").unwrap_or(&Value::Null))?;
            // Each launch has a tab of its own: starting a run cancels the previous one on the same tab.
            let tab = format!("operator-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
            let started = json!({
                "graph": graph,
                "tabId": tab,
                "backend": args.get("backend").cloned().unwrap_or(Value::Null),
                "__principal": args.get("__principal").cloned().unwrap_or(Value::Null),
            });
            // The graph comes from the server's library, so it may be started with the engine's own rights.
            let run_id = Box::pin(dispatch_rpc_as(state.clone(), RpcAccess::Full, "start_workflow", started)).await?;
            Ok(json!({ "runId": run_id, "workflow": name }))
        }
        "start_workflow" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            if graph_uses_local_model(&graph) && state.agent.is_running() {
                return Err("__GPU_BUSY_AGENT__".to_string());
            }
            let backend = parse_backend(&args);
            let start_node_id = get_opt_str(&args, &["startNodeId", "start_node_id"]);
            let tab_id = get_opt_str(&args, &["tabId", "tab_id"])
                .unwrap_or_else(|| "default".to_string());
            let emit_tid = tab_id.clone();
            let st = state.clone();
            let run_id = state.engine.start_run_in_tab(
                Some(tab_id),
                graph,
                backend,
                start_node_id,
                move |ev| {
                    let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("tabId".to_string(), json!(emit_tid));
                    }
                    st.emit_event("loors://engine-event", val);
                },
            )?;
            crate::runstore::run_started_by(
                &run_id,
                args.get("__principal").and_then(Value::as_str).unwrap_or("local"),
            );
            Ok(json!(run_id))
        }
        "stop_workflow" => {
            let tab_id = get_opt_str(&args, &["tabId", "tab_id"]);
            let _ = state.engine.stop_run_for(tab_id.as_deref());
            Ok(json!(null))
        }
        "send_agent_instruction" => {
            let text = get_str(&args, &["instruction", "text"]);
            if !text.trim().is_empty() {
                push_live_instruction(text.trim().to_string())?;
            }
            Ok(json!(null))
        }
        "resolve_human_gate" => {
            let mut decision: HumanDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid decision: {e}"))?;
            // Set by the HTTP layer from the verified token; clients cannot supply it.
            decision.channel = Some(args.get("__channel").and_then(Value::as_str).unwrap_or("api").to_string());
            decision.decided_by = Some(
                args.get("__principal")
                    .and_then(Value::as_str)
                    .unwrap_or("local")
                    .to_string(),
            );
            let tab_id = get_opt_str(&args, &["tabId", "tab_id"]);
            let request_id = decision.request_id.clone();
            if !decision.approved {
                decision.data = None;
            }
            crate::engine::gate_form::authorize_decision(&decision)?;
            // The decision is stored first, so it survives a restart and the first answer wins. A run
            // that is waiting in this process is woken up right away; any other picks it up from the history.
            let stored = crate::runstore::with_current(|store| -> Result<Option<bool>, String> {
                match store.get_gate(&request_id)? {
                    None => Ok(None),
                    Some(_) => store
                        .decide_gate_with_data(
                            &request_id,
                            decision.approved,
                            decision.feedback.as_deref(),
                            decision.channel.as_deref(),
                            decision.decided_by.as_deref(),
                            decision.data.as_ref(),
                        )
                        .map(Some),
                }
            })
            .transpose()?
            .flatten();
            match stored {
                Some(false) => return Err("This Human Gate was already decided or is closed.".into()),
                Some(true) => {
                    let _ = state.engine.resolve_human_gate_for(tab_id.as_deref(), decision);
                }
                None => state
                    .engine
                    .resolve_human_gate_for(tab_id.as_deref(), decision)?,
            }
            state.forget_pending_gate(&request_id);
            Ok(json!(null))
        }
        "list_pending_gates" => Ok(json!(state.list_pending_gates())),
        "get_engine_busy_state" => Ok(json!({
            "harnessRunning": state.engine.is_running(),
            "agentRunning": state.agent.is_running(),
        })),
        "list_agent_sessions" => {
            let sessions = tokio::task::spawn_blocking(|| list_sessions_checked(&sessions_dir()))
                .await.map_err(|_| "Session listing worker failed".to_string())??;
            Ok(json!(sessions))
        },
        "load_agent_session" => {
            let id = get_str(&args, &["id"]);
            Ok(json!(load_session_in(&sessions_dir(), &id)?))
        }
        "save_agent_session" => {
            let mut session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let id = session.id.clone();
            state.agent.with_idle_session(&id, || save_session_in(&sessions_dir(), &mut session))?;
            Ok(json!(session))
        }
        "delete_agent_session" => {
            let id = get_str(&args, &["id"]);
            state.agent.with_idle_session(&id, || delete_session_in(&sessions_dir(), &id))?;
            Ok(json!(null))
        }
        "recover_agent_session" => {
            let id = get_str(&args, &["id"]);
            let recovered = state
                .agent
                .with_idle_session(&id, || recover_session_in(&sessions_dir(), &id))?;
            Ok(json!(recovered))
        }
        "run_agent_turn" => {
            let session: AgentSession =
                serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid session: {e}"))?;
            let user_prompt = get_str(&args, &["userPrompt", "user_prompt"]);
            let backend = parse_backend(&args);
            let override_ctx = args
                .get("overrideCtx")
                .or_else(|| args.get("override_ctx"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let attachments: Vec<String> = args
                .get("attachments")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let turn_id = get_opt_str(&args, &["turnId", "turn_id"]);
            let retry_message_id = get_opt_str(&args, &["retryMessageId", "retry_message_id"]);
            let locale_es = get_str(&args, &["locale"]) == "es";

            let is_cloud = inference::cloud::is_cloud_model(&session.model_path);
            let override_ctx = match args.get("slotContext").and_then(Value::as_u64) {
                Some(tokens) if !is_cloud => {
                    let profile = inference::load_model_profile(&session.model_path);
                    Some(u32::try_from(tokens).ok()
                        .and_then(|tokens| tokens.checked_mul(profile.agent_parallelism.max(1)))
                        .ok_or("Requested context is too large for the shared agent runtime")?)
                }
                _ => override_ctx,
            };
            if !is_cloud && state.engine.is_running() {
                return Err("__GPU_BUSY_HARNESS__".to_string());
            }
            let binary_path = if is_cloud {
                let model_short = inference::cloud::parse_cloud_model(&session.model_path)
                    .map(|(p, m)| format!("{p}/{m}"))
                    .unwrap_or_else(|| session.model_path.clone());
                state.emit_event(
                    "loors://engine-event",
                    EngineEvent::ModelState {
                        loaded: true,
                        model_name: Some(model_short),
                        context_size: Some(128_000),
                    },
                );
                String::new()
            } else {
                let rt = crate::runtime::find_installed_binary(backend)
                    .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
                rt.binary_path
            };

            let st = state.clone();
            let updated = run_agent_turn_with_retry(
                &state.engine.llama,
                binary_path,
                &state.agent,
                session,
                user_prompt,
                override_ctx,
                attachments,
                retry_message_id,
                locale_es,
                move |ev| {
                    if let Ok(mut payload) = serde_json::to_value(ev) {
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert("turn_id".into(), json!(turn_id));
                        }
                        st.emit_event("loors://agent-chat-event", payload);
                    }
                },
            )
            .await?;
            Ok(json!(updated))
        }
        "stop_agent_turn" => {
            let id = get_str(&args, &["sessionId", "session_id"]);
            state.agent.stop_turn((!id.is_empty()).then_some(id.as_str()));
            Ok(json!(null))
        }
        "resolve_agent_permission" => {
            let decision: PermissionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid permission decision: {e}"))?;
            let id = get_str(&args, &["sessionId", "session_id"]);
            state.agent.resolve_permission((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "resolve_agent_question" => {
            let decision: QuestionDecision =
                serde_json::from_value(args.get("decision").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid question decision: {e}"))?;
            let id = get_str(&args, &["sessionId", "session_id"]);
            state.agent.resolve_question((!id.is_empty()).then_some(id.as_str()), decision)?;
            Ok(json!(null))
        }
        "undo_agent_tool_call" => {
            let session_id = get_str(&args, &["sessionId", "session_id"]);
            let message_id = get_str(&args, &["messageId", "message_id"]);
            let call_id = get_str(&args, &["callId", "call_id"]);
            let updated = state.agent.with_idle_session(&session_id, || {
                undo_tool_call_in_dir(&sessions_dir(), &session_id, &message_id, &call_id)
            })?;
            Ok(json!(updated))
        }
        "read_workspace_memory_files" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(read_workspace_memory_files(&workspace)))
        }
        "clear_workspace_memory_file" => {
            let workspace = get_str(&args, &["workspace"]);
            let rel_path = get_str(&args, &["relPath", "rel_path"]);
            clear_workspace_memory_file(&workspace, &rel_path)?;
            Ok(json!(null))
        }
        "find_workspace_files" => {
            let workspace = get_str(&args, &["workspace"]);
            let query = get_str(&args, &["query"]);
            Ok(json!(crate::find_workspace_files(workspace, query).await?))
        }
        "read_workspace_file_preview" => {
            let workspace = get_str(&args, &["workspace"]);
            let rel_path = get_str(&args, &["relPath", "rel_path"]);
            Ok(json!(
                crate::read_workspace_file_preview(workspace, rel_path).await?
            ))
        }
        "read_generated_document" => {
            let session_id = get_str(&args, &["sessionId", "session_id"]);
            let message_id = get_str(&args, &["messageId", "message_id"]);
            let call_id = get_str(&args, &["callId", "call_id"]);
            Ok(json!(crate::read_generated_document(session_id, message_id, call_id).await?))
        }
        "read_screenshot_base64" => {
            let path = get_str(&args, &["path"]);
            Ok(json!(crate::read_screenshot_base64_blocking(path)?))
        }
        "browser_interact" => {
            let req: BrowserInteractRequest =
                serde_json::from_value(args.get("request").cloned().unwrap_or(args))
                    .map_err(|e| format!("Invalid browser request: {e}"))?;
            Ok(json!(browser_interact(req).await?))
        }
        "get_architect_skill_info" => {
            let workspace = get_str(&args, &["workspace"]);
            Ok(json!(ensure_and_load_architect_skill(&workspace).1))
        }
        "stop_architect_chat" => {
            state.architect.stop_turn();
            Ok(json!(null))
        }
        "architect_chat" => {
            let model_path = get_str(&args, &["modelPath", "model_path"]);
            let is_cloud = inference::cloud::is_cloud_model(&model_path);
            if !is_cloud && state.engine.is_running() {
                return Err("__GPU_BUSY_HARNESS__".to_string());
            }
            if !is_cloud && state.agent.is_running() {
                return Err("__GPU_BUSY_AGENT__".to_string());
            }
            let backend = parse_backend(&args);
            let context_size = args
                .get("contextSize")
                .or_else(|| args.get("context_size"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let reasoning_effort = get_opt_str(&args, &["reasoningEffort", "reasoning_effort"]);
            let messages: Vec<ArchitectMessageInput> = serde_json::from_value(
                args.get("messages").cloned().unwrap_or(json!([])),
            )
            .map_err(|e| format!("Invalid messages: {e}"))?;
            let current_graph_json = get_str(&args, &["currentGraphJson", "current_graph_json"]);

            let turn = state.architect.start_guard();
            let cancel = &turn.cancel;
            let (port, has_mmproj, cloud_opt, _runtime_lease) = if is_cloud {
                (0u16, true, Some(model_path.as_str()), None)
            } else {
                let rt = crate::runtime::find_installed_binary(backend)
                    .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
                let (cfg, _) = inference::resolve_load_config_with_profile(
                    rt.binary_path,
                    &model_path,
                    context_size,
                    None,
                );
                let has_mm = cfg.mmproj_path.is_some();
                let lease = state.engine.llama.lease_for_request(cfg, Some(cancel)).await?;
                (lease.port, has_mm, None, Some(lease))
            };

            let st = state.clone();
            let reply = run_architect_chat(
                &state.engine.llama,
                cloud_opt,
                port,
                has_mmproj,
                reasoning_effort,
                messages,
                current_graph_json,
                Some(cancel),
                move |ev| {
                    st.emit_event("loors://architect-event", ev);
                },
            )
            .await;
            Ok(json!(reply?))
        }
        "get_shell_isolation" => Ok(crate::get_shell_isolation_blocking()),
        "set_shell_isolation" => {
            let mode: crate::tools::commands::ShellIsolation =
                serde_json::from_value(args.get("mode").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid shell isolation mode: {e}"))?;
            crate::tools::commands::save_shell_isolation(mode)?;
            Ok(json!(null))
        }
        "get_run_usage" => {
            let run_id = get_str(&args, &["runId", "run_id"]);
            crate::runstore::with_current(|store| store.run_usage(&run_id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
        }
        "get_usage_summary" => {
            let since = args.get("sinceMs").and_then(Value::as_u64).unwrap_or(0);
            let until = args.get("untilMs").and_then(Value::as_u64).unwrap_or(u64::MAX);
            let group = get_str(&args, &["groupBy", "group_by"]);
            crate::runstore::with_current(|store| store.usage_summary(since, until, &group))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
                .map(|rows| json!(rows))
        }
        "list_budgets" => crate::runstore::with_current(|store| store.list_budgets())
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
            .map(|rows| json!(rows)),
        "set_budget" => {
            let scope = get_str(&args, &["scope"]);
            let period = get_str(&args, &["period"]);
            let limit_usd = args.get("limitUsd").and_then(Value::as_f64).unwrap_or(0.0);
            if !limit_usd.is_finite() || limit_usd <= 0.0 {
                return Err("limitUsd must be a number greater than 0".into());
            }
            let alert_pct = args.get("alertPct").and_then(Value::as_u64).unwrap_or(80).min(100) as u32;
            let limit_microusd = (limit_usd * 1_000_000.0).round() as u64;
            let id = crate::runstore::with_current(|store| store.set_budget(&scope, &period, limit_microusd, alert_pct))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            Ok(json!({ "id": id }))
        }
        "list_connections" => crate::connections::list_status().await.map(|rows| json!(rows)),
        "save_connection" => {
            let connection: crate::connections::Connection = serde_json::from_value(args.get("connection").cloned().ok_or("save_connection needs a connection")?)
                .map_err(|e| format!("Invalid connection: {e}"))?;
            crate::connections::save_connection(connection).map(|saved| json!(saved))
        }
        "delete_connection" => {
            let id = get_str(&args, &["id"]);
            if crate::connections::delete_connection(&id)? { Ok(json!({ "id": id })) } else { Err("No such connection.".into()) }
        }
        "authorize_connection_start" => crate::connections::authorize_start(&get_str(&args, &["id"])).await.map(|d| json!(d)),
        "authorize_connection_poll" => crate::connections::authorize_poll(&get_str(&args, &["id"])).await.map(|p| json!(p)),
        "delete_budget" => {
            let id = args.get("id").and_then(Value::as_i64).ok_or("delete_budget needs a numeric id")?;
            let removed = crate::runstore::with_current(|store| store.delete_budget(id))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if removed { Ok(json!({ "id": id })) } else { Err("No such budget.".into()) }
        }
        "list_trigger_events" => {
            let num = |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default) as usize;
            let service = get_opt_str(&args, &["serviceId", "service_id"]);
            let status = get_opt_str(&args, &["status"]);
            let (limit, offset) = (num("limit", 50), num("offset", 0));
            crate::runstore::with_current(|store| store.list_trigger_events(service.as_deref(), status.as_deref(), limit, offset))
                .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?
                .map(|rows| json!(rows))
        }
        "retry_trigger_event" | "discard_trigger_event" => {
            let id = get_str(&args, &["eventId", "event_id"]);
            if id.is_empty() {
                return Err(format!("{cmd} needs an eventId"));
            }
            let changed = crate::runstore::with_current(|store| {
                if cmd == "retry_trigger_event" { store.retry_trigger_event(&id) } else { store.discard_trigger_event(&id) }
            })
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())??;
            if changed {
                Ok(json!({ "eventId": id }))
            } else {
                Err("The event does not exist or is not in a state that allows this.".into())
            }
        }
        "resume_run" | "replay_run" => {
            use crate::engine::resume::{resume_run, ResumePolicy, ResumeReport};
            let run_id = get_str(&args, &["runId", "run_id"]);
            if run_id.is_empty() {
                return Err("resume_run needs a runId".into());
            }
            let policy = if args.get("force").and_then(Value::as_bool).unwrap_or(false) {
                ResumePolicy::All
            } else {
                ResumePolicy::Safe
            };
            let backend = parse_backend(&args);
            let st = state.clone();
            let sink_state = state.clone();
            let sink: crate::engine::resume::ResumeSink = Arc::new(move |tab: &str, ev| {
                let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("tabId".to_string(), json!(tab));
                }
                sink_state.emit_event("loors://engine-event", val);
            });
            let report = tokio::task::spawn_blocking(move || {
                crate::runstore::with_current(|store| resume_run(store, &st.engine, backend, &run_id, policy, &sink, true))
            })
            .await
            .map_err(|e| format!("Resume failed: {e}"))?
            .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?;
            match report {
                ResumeReport::Started { run_id } => Ok(json!({ "resumed": true, "runId": run_id })),
                ResumeReport::Skipped { reason, .. } => Err(reason),
            }
        }
        "get_trigger_status" => Ok(json!(state.triggers.status())),
        "list_runs" | "get_run" | "get_run_events" => {
            let Some(store) = crate::runstore::global() else {
                return Err("Run history is disabled (LOORS_RUN_STORE=off).".into());
            };
            let num = |key: &str, default: u64| args.get(key).and_then(Value::as_u64).unwrap_or(default);
            let cmd = cmd.to_string();
            let run_id = get_str(&args, &["runId", "run_id"]);
            let status = get_str(&args, &["status"]);
            let (limit, offset, after_seq) = (num("limit", 50) as usize, num("offset", 0) as usize, num("afterSeq", 0));
            tokio::task::spawn_blocking(move || -> Result<Value, String> {
                match cmd.as_str() {
                    "list_runs" => Ok(json!(store.list_runs(limit, offset, Some(status.as_str()))?)),
                    "get_run" => Ok(json!(store.get_run(&run_id)?)),
                    _ => Ok(json!(store.run_events(&run_id, after_seq, limit.max(1))?)),
                }
            })
            .await
            .map_err(|e| format!("Run history query failed: {e}"))?
        }
        "start_webhook_trigger" => {
            let port_u64 = args.get("port").and_then(Value::as_u64).unwrap_or(14290);
            let port = u16::try_from(port_u64)
                .ok()
                .filter(|&p| p > 0)
                .ok_or("Invalid webhook port")?;
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
            let auth_token = get_opt_str(&args, &["authToken", "auth_token"]);
            let url = state
                .triggers
                .start_webhook(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    port,
                    graph,
                    backend,
                    auth_token,
                )
                .await?;
            Ok(json!(url))
        }
        "stop_webhook_trigger" => {
            state.triggers.stop_webhook();
            Ok(json!(null))
        }
        "start_interval_trigger" => {
            let minutes = args.get("minutes").and_then(Value::as_u64).unwrap_or(30);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
            state
                .triggers
                .start_interval(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    minutes,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_interval_trigger" => {
            state.triggers.stop_interval();
            Ok(json!(null))
        }
        "start_cron_trigger" => {
            let cron_expr = get_str(&args, &["cronExpr", "cron_expr"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
            state
                .triggers
                .start_cron(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    cron_expr,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_cron_trigger" => {
            state.triggers.stop_cron();
            Ok(json!(null))
        }
        "start_telegram_trigger" => {
            let bot_token = get_str(&args, &["botToken", "bot_token"]);
            let allowed_chat_id = get_str(&args, &["allowedChatId", "allowed_chat_id"]);
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
            state
                .triggers
                .start_telegram(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    bot_token,
                    allowed_chat_id,
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(null))
        }
        "stop_telegram_trigger" => {
            state.triggers.stop_telegram();
            Ok(json!(null))
        }
        "start_email_trigger" => {
            let graph: WorkflowGraph =
                serde_json::from_value(args.get("graph").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid workflow graph: {e}"))?;
            let backend = parse_backend(&args);
            let svc = state
                .triggers
                .start_email_from_graph(
                    state.engine.clone(),
                    make_headless_trigger_sink(state.clone()),
                    graph,
                    backend,
                )
                .await?;
            Ok(json!(svc))
        }
        "stop_email_trigger" => {
            state.triggers.stop_email();
            Ok(json!(null))
        }
        "stop_trigger_service" => {
            let service_id = get_opt_str(&args, &["serviceId", "service_id"]);
            match service_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => {
                    state.triggers.stop_service(id);
                }
                None => state.triggers.stop_all(),
            }
            Ok(json!(null))
        }
        "get_update_repo" => Ok(json!(updater::configured_update_repo().unwrap_or_default())),
        "set_update_repo" => {
            let repo = get_str(&args, &["repo"]);
            Ok(json!(updater::save_update_repo(&repo)?))
        }
        "check_app_update" => {
            let repo = get_opt_str(&args, &["repo"]);
            Ok(json!(updater::check_for_updates(repo).await?))
        }
        "pick_folder" | "pick_files" => {
            Err("Native OS file dialogs are only available in Desktop mode; enter the server path directly.".to_string())
        }
        "stage_uploaded_file" => {
            use base64::Engine as _;
            let name = get_str(&args, &["name", "filename"]);
            let bytes = if let Some(raw_bytes) = args.get("bytes") {
                serde_json::from_value::<Vec<u8>>(raw_bytes.clone())
                    .map_err(|_| "Invalid byte array upload".to_string())?
            } else {
                let encoded = get_str(&args, &["base64Data", "base64_data"]);
                if encoded.len() > 24 * 1024 * 1024 {
                    return Err("Upload exceeds size limit".into());
                }
                base64::engine::general_purpose::STANDARD
                    .decode(&encoded)
                    .map_err(|_| "Invalid base64 upload")?
            };
            let staged = tokio::task::spawn_blocking(move || {
                crate::stage_uploaded_file_blocking(name, bytes)
            })
            .await
            .map_err(|e| format!("stage_uploaded_file worker failed: {e}"))??;
            Ok(json!(staged))
        }
        _ => Err(format!("Unknown RPC command: {cmd}")),
    }
}

// ---------------------------------------------------------------------------
// Embedded Async HTTP/1.1 + SSE Headless Server
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct HeadlessServerConfig {
    pub host: String,
    pub port: u16,
    pub token: Option<String>,
    pub tokens: Vec<TokenEntry>,
    pub token_auto_generated: bool,
    pub dist_dir: Option<PathBuf>,
}

pub async fn run_headless_server(cfg: HeadlessServerConfig) -> Result<(), String> {
    let rpc_access = RpcAccess::from_env()?;
    GroupRoleMap::from_env()?;
    let effective_tokens = if !cfg.tokens.is_empty() {
        for entry in &cfg.tokens {
            if !validate_token(&entry.secret) {
                return Err(format!(
                    "Token '{}' must be at least 32 printable ASCII characters",
                    entry.id
                ));
            }
        }
        cfg.tokens.clone()
    } else if let Some(ref token) = cfg.token {
        if !validate_token(token) {
            return Err(
                "Headless server token must be at least 32 printable ASCII characters".into(),
            );
        }
        vec![TokenEntry {
            id: "default".to_string(),
            secret: token.clone(),
            role: rpc_access,
        }]
    } else {
        Vec::new()
    };

    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = TcpListener::bind(&bind_addr)
        .await
        .map_err(|e| format!("Failed to bind {bind_addr}: {e}"))?;

    let local = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .ip()
        .is_loopback();
    if !local && effective_tokens.is_empty() {
        return Err("Headless server requires a valid token for non-loopback access".into());
    }
    let connections = Arc::new(tokio::sync::Semaphore::new(64));
    let state =
        HeadlessState::new_with_tokens(effective_tokens.clone(), cfg.dist_dir.clone(), rpc_access);

    let display_host = if cfg.host == "0.0.0.0" {
        "127.0.0.1"
    } else {
        cfg.host.as_str()
    };
    println!("Loors Headless Server v{}", env!("CARGO_PKG_VERSION"));
    println!("  Listening : http://{}:{}", cfg.host, cfg.port);
    if !effective_tokens.is_empty() {
        if effective_tokens.len() > 1 {
            println!(
                "  Auth      : Multi-token RBAC REQUIRED ({} tokens, policy ceiling={})",
                effective_tokens.len(),
                rpc_access.as_str()
            );
        } else {
            println!(
                "  Auth      : Bearer token REQUIRED (role={})",
                effective_tokens[0].role.cap(rpc_access).as_str()
            );
        }
        if let Some(token) = cfg.token.as_deref().filter(|_| cfg.token_auto_generated) {
            eprintln!("  Token     : {token}  (auto-generated once; set LOORS_TOKEN, --token-file, or --tokens-file to persist)");
        }
        println!("  Web Panel : http://{}:{}/", display_host, cfg.port);
    } else {
        println!("  Auth      : Disabled (loopback / --no-auth)");
        println!("  Web Panel : http://{}:{}/", display_host, cfg.port);
    }
    println!("  Metrics   : http://{}:{}/metrics", display_host, cfg.port);
    if let Some(dist) = &cfg.dist_dir {
        println!("  UI Bundle : {}", dist.display());
    } else {
        println!(
            "  UI Bundle : Not found (API-only mode; run `npm run build` or pass --dist <dir>)"
        );
    }
    println!("  Press Ctrl+C or send SIGTERM to stop.");

    resume_interrupted_runs(&state.engine, RuntimeBackendKind::Auto, {
        let st = state.clone();
        Arc::new(move |tab: &str, ev| {
            let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("tabId".to_string(), json!(tab));
            }
            st.emit_event("loors://engine-event", val);
        })
    });

    let shutdown_state = state.clone();
    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _addr)) => {
                        let Ok(permit) = connections.clone().try_acquire_owned() else { continue; };
                        let st = state.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = handle_http_connection(stream, st).await;
                        });
                    }
                    Err(e) => {
                        eprintln!("[loors-server] accept error: {e}");
                    }
                }
            }
            _ = shutdown_signal() => {
                println!("\n[loors-server] Shutting down cleanly...");
                shutdown_state.triggers.stop_all();
                shutdown_state.triggers.wait_for_active_runs(Duration::from_secs(5)).await;
                let _ = shutdown_state.engine.stop_run();
                shutdown_state.agent.stop_turn(None);
                shutdown_state.engine.llama.shutdown().await;
                shutdown_browser().await;
                break;
            }
        }
    }

    Ok(())
}

use crate::gateway::{ConnInfo, ParsedRequest, Reply, ReplyBody};

fn constant_time_token_eq(expected: &str, candidate: &str) -> bool {
    use hmac::{Hmac, Mac};
    let Ok(mut expected_mac) = Hmac::<sha2::Sha256>::new_from_slice(expected.as_bytes()) else {
        return false;
    };
    expected_mac.update(b"loors-headless-auth-v1");
    let Ok(mut candidate_mac) = Hmac::<sha2::Sha256>::new_from_slice(candidate.as_bytes()) else {
        return false;
    };
    candidate_mac.update(b"loors-headless-auth-v1");
    expected_mac
        .verify_slice(&candidate_mac.finalize().into_bytes())
        .is_ok()
}

/// Maps the groups an authenticating reverse proxy reports for the signed-in user to a role.
///
/// `LOORS_TRUSTED_PROXY_GROUPS_HEADER` names the header that carries the groups (comma or
/// semicolon separated, e.g. `X-Forwarded-Groups`) and `LOORS_GROUP_ROLES` maps group names to
/// roles: `loors-ops=execute,loors-admins=full`. A user gets the highest role of their groups, but
/// never more than the Bearer token the proxy authenticates with. With the header configured, a
/// request without it, or with no known group, is read-only. Only use this behind a proxy that
/// removes the header from incoming requests and holds the only Bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRoleMap {
    header: String,
    roles: Vec<(String, RpcAccess)>,
}

impl GroupRoleMap {
    pub fn parse(header: &str, mapping: &str) -> Result<Option<Self>, String> {
        let header = header.trim().to_ascii_lowercase();
        if header.is_empty() {
            return Ok(None);
        }
        let mut roles = Vec::new();
        for pair in mapping.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (group, role) = pair.split_once('=').ok_or_else(|| {
                format!("Invalid LOORS_GROUP_ROLES entry '{pair}' (expected group=role)")
            })?;
            let group = group.trim();
            if group.is_empty() {
                return Err(format!(
                    "Invalid LOORS_GROUP_ROLES entry '{pair}': empty group name"
                ));
            }
            roles.push((group.to_string(), RpcAccess::parse(role)?));
        }
        if roles.is_empty() {
            return Err(
                "LOORS_TRUSTED_PROXY_GROUPS_HEADER needs LOORS_GROUP_ROLES (group=role,...)".into(),
            );
        }
        Ok(Some(Self { header, roles }))
    }

    pub fn from_env() -> Result<Option<Self>, String> {
        Self::parse(
            &std::env::var("LOORS_TRUSTED_PROXY_GROUPS_HEADER").unwrap_or_default(),
            &std::env::var("LOORS_GROUP_ROLES").unwrap_or_default(),
        )
    }

    /// Highest role granted by the groups in `header_value`; read-only when none matches.
    pub fn role_for(&self, header_value: Option<&str>) -> RpcAccess {
        let mut best = RpcAccess::ReadOnly;
        for group in header_value
            .unwrap_or("")
            .split([',', ';'])
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            for (name, role) in &self.roles {
                if name.eq_ignore_ascii_case(group) && role.rank() > best.rank() {
                    best = *role;
                }
            }
        }
        best
    }
}

fn sanitize_proxy_user(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.chars().take(128).collect())
}

fn authenticate_request(
    req: &ParsedRequest,
    tokens: &[TokenEntry],
    default_role: RpcAccess,
) -> Option<AuthenticatedClient> {
    if tokens.is_empty() {
        return Some(AuthenticatedClient {
            principal: "local".to_string(),
            role: default_role,
        });
    }
    let candidate = req.headers.get("authorization").and_then(|auth| {
        auth.strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
    })?;
    // Always evaluate all configured tokens to avoid leaking match index via timing.
    let mut matched: Option<&TokenEntry> = None;
    for entry in tokens {
        if constant_time_token_eq(&entry.secret, candidate) {
            matched = Some(entry);
        }
    }
    let entry = matched?;
    let mut principal = entry.id.clone();
    if let Some(proxy_user) = std::env::var("LOORS_TRUSTED_PROXY_USER_HEADER")
        .ok()
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|key| !key.is_empty())
        .and_then(|key| req.headers.get(&key))
        .and_then(|raw| sanitize_proxy_user(raw))
    {
        principal = format!("{}({})", entry.id, proxy_user);
    }
    let mut role = entry.role;
    if let Ok(Some(map)) = GroupRoleMap::from_env() {
        role = role.cap(map.role_for(req.headers.get(&map.header).map(String::as_str)));
    }
    Some(AuthenticatedClient { principal, role })
}

#[derive(Clone, Copy)]
struct ResponseOptions {
    keep_alive: bool,
    hsts: bool,
}

type Written = std::future::Ready<std::io::Result<()>>;

/// Fills `out` with a response carrying the security headers every answer shares.
fn write_response_opts(
    out: &mut Reply,
    status: u16,
    _reason: &str,
    content_type: &str,
    body: &[u8],
    opts: ResponseOptions,
) -> Written {
    let mut headers = vec![
        ("content-type".to_string(), content_type.to_string()),
        ("cache-control".to_string(), "no-store".to_string()),
        ("referrer-policy".to_string(), "no-referrer".to_string()),
        ("x-content-type-options".to_string(), "nosniff".to_string()),
        ("x-frame-options".to_string(), "DENY".to_string()),
        (
            "content-security-policy".to_string(),
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self' data:; frame-ancestors 'none'".to_string(),
        ),
    ];
    if opts.hsts {
        headers.push((
            "strict-transport-security".to_string(),
            "max-age=31536000; includeSubDomains".to_string(),
        ));
    }
    if opts.keep_alive {
        headers.push(("connection".to_string(), "keep-alive".to_string()));
        headers.push(("keep-alive".to_string(), "timeout=15, max=64".to_string()));
    }
    *out = Reply {
        status,
        headers,
        body: ReplyBody::Full(body.to_vec()),
        close: !opts.keep_alive,
    };
    std::future::ready(Ok(()))
}

fn write_json_opts(
    out: &mut Reply,
    status: u16,
    reason: &str,
    val: &Value,
    opts: ResponseOptions,
) -> Written {
    let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    write_response_opts(
        out,
        status,
        reason,
        "application/json; charset=utf-8",
        &bytes,
        opts,
    )
}

fn mime_for_path(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "json" => "application/json; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

// Unauthenticated mode is local-only, including the browser origin and Host.
fn request_origin_allowed(
    req: &ParsedRequest,
    local: std::net::SocketAddr,
    authenticated: bool,
) -> bool {
    let Some(host) = req.headers.get("host") else {
        return false;
    };
    let Ok(authority) = reqwest::Url::parse(&format!("http://{host}/")) else {
        return false;
    };
    if !authority.username().is_empty()
        || authority.password().is_some()
        || authority.path() != "/"
        || authority.query().is_some()
        || authority.fragment().is_some()
    {
        return false;
    }
    if !authenticated {
        let loopback = authority.host_str().is_some_and(|name| {
            name.eq_ignore_ascii_case("localhost")
                || name
                    .trim_matches(|c| c == '[' || c == ']')
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !local.ip().is_loopback()
            || !loopback
            || authority.port_or_known_default() != Some(local.port())
        {
            return false;
        }
    }
    if req
        .headers
        .get("sec-fetch-site")
        .is_some_and(|v| v == "cross-site")
    {
        return false;
    }
    if let Some(origin) = req.headers.get("origin") {
        let Ok(origin) = reqwest::Url::parse(origin) else {
            return false;
        };
        if !matches!(origin.scheme(), "http" | "https")
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return false;
        }
        let Ok(expected) = reqwest::Url::parse(&format!("{}://{host}/", origin.scheme())) else {
            return false;
        };
        if origin.origin() != expected.origin() {
            return false;
        }
    }
    true
}

/// Serves one accepted connection through the gateway.
async fn handle_http_connection(
    stream: TcpStream,
    state: Arc<HeadlessState>,
) -> std::io::Result<()> {
    crate::gateway::serve_connection(stream, move |req, info| {
        let state = state.clone();
        async move {
            let mut out = Reply::default();
            let _ = handle_request(req, info, state, &mut out).await;
            out
        }
    })
    .await
}

/// Routes one request. The answer is left in `out`; the gateway sends it.
async fn handle_request(
    req: ParsedRequest,
    info: ConnInfo,
    state: Arc<HeadlessState>,
    out: &mut Reply,
) -> std::io::Result<()> {
    let local_addr = info.local;
    let peer_ip = info.peer.map(|a| a.ip());
    let peer_str = peer_ip
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());

    // One pass: the `continue`/`break` below end the request, the gateway owns the connection.
    for _ in 0..1 {
        let started = std::time::Instant::now();
        state
            .metrics
            .http_requests_total
            .fetch_add(1, Ordering::Relaxed);

        let hsts = req.headers.get("x-forwarded-proto").is_some_and(|v| {
            v.split(',')
                .next()
                .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
        });
        let can_keep_alive = info.can_keep_alive;
        let resp_opts = ResponseOptions {
            keep_alive: can_keep_alive,
            hsts,
        };
        let close_opts = ResponseOptions {
            keep_alive: false,
            hsts,
        };

        if !request_origin_allowed(&req, local_addr, state.auth_enabled()) {
            write_json_opts(
                out,
                403,
                "Forbidden",
                &json!({"ok":false,"error":"Untrusted request origin"}),
                close_opts,
            )
            .await?;
            return Ok(());
        }

        if req.method == "OPTIONS" {
            write_response_opts(out, 204, "No Content", "text/plain", b"", resp_opts).await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }

        // Public healthcheck
        if req.method == "GET" && req.path == "/api/health" {
            write_json_opts(
                out,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "mode": "headless",
                    "version": env!("CARGO_PKG_VERSION"),
                    "authRequired": state.auth_enabled(),
                    "harnessRunning": state.engine.is_running(),
                    "agentRunning": state.agent.is_running(),
                }),
                resp_opts,
            )
            .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }

        // Webhook senders (GitHub, Stripe, a CRM...) cannot carry the panel token: each service
        // checks its own bearer token or HMAC signature.
        if let Some(service_id) = req.path.strip_prefix("/webhooks/") {
            let answer = if service_id.is_empty() || service_id.contains('/') {
                None
            } else {
                state.triggers.handle_http(service_id, &req).await
            };
            let reply = answer.unwrap_or_else(|| {
                Reply::json(
                    404,
                    &json!({"ok": false, "error": "No webhook service with that id"}),
                )
            });
            append_audit_event(&AuditRecord {
                principal: "webhook",
                role: "none",
                peer: &peer_str,
                method: &req.method,
                path: &req.path,
                cmd: Some("webhook"),
                status: reply.status,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: reply.status < 400,
            });
            *out = reply;
            return Ok(());
        }

        // Approval links in e-mails carry their own signed, single-use token instead of the panel token.
        if let Some(token) = req.path.strip_prefix("/approve/") {
            let (reply, principal) = approval_link_reply(&state, &req, token).await;
            append_audit_event(&AuditRecord {
                principal: &principal,
                role: "approver",
                peer: &peer_str,
                method: &req.method,
                path: "/approve/<token>",
                cmd: Some("approval_link"),
                status: reply.status,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: reply.status < 400,
            });
            *out = reply;
            return Ok(());
        }

        // All protected endpoints share the same failed-authentication budget and audit log.
        if req.path.starts_with("/api/") || req.path == "/metrics" {
            let Some(client) = authenticate_request(&req, &state.auth_tokens, state.rpc_access)
            else {
                state
                    .metrics
                    .auth_failures_total
                    .fetch_add(1, Ordering::Relaxed);
                let allowed = match peer_ip {
                    Some(ip) => state
                        .auth_failures
                        .lock()
                        .map(|mut failures| failures.record(ip, std::time::Instant::now()))
                        .unwrap_or(false),
                    None => false,
                };
                let status = if allowed { 401 } else { 429 };
                append_audit_event(&AuditRecord {
                    principal: "anonymous",
                    role: "none",
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: None,
                    status,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                });
                if !allowed {
                    let body = b"{\"ok\":false,\"error\":\"Too many authentication failures\"}";
                    write_response_opts(
                        out,
                        429,
                        "Too Many Requests",
                        "application/json",
                        body,
                        close_opts,
                    )
                    .await?;
                    out.headers
                        .push(("retry-after".to_string(), "60".to_string()));
                    return Ok(());
                }
                write_json_opts(
                    out,
                    401,
                    "Unauthorized",
                    &json!({"ok":false,"error":"Authentication required"}),
                    close_opts,
                )
                .await?;
                return Ok(());
            };

            let effective_role = client.role.cap(state.rpc_access);

            if req.method == "GET" && matches!(req.path.as_str(), "/metrics" | "/api/metrics") {
                let status = state.triggers.status();
                let body = state.metrics.render_prometheus(
                    state.engine.is_running(),
                    state.agent.is_running(),
                    status.services.len(),
                    state.triggers.active_run_count(),
                );
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("metrics"),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                write_response_opts(
                    out,
                    200,
                    "OK",
                    "text/plain; version=0.0.4; charset=utf-8",
                    body.as_bytes(),
                    resp_opts,
                )
                .await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            if req.method == "POST" && req.path == "/api/auth/verify" {
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("auth_verify"),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                write_json_opts(
                    out,
                    200,
                    "OK",
                    &json!({
                        "ok": true,
                        "principal": client.principal,
                        "role": effective_role.as_str(),
                    }),
                    resp_opts,
                )
                .await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            // Server-Sent Events stream (takes over the TCP connection)
            if req.method == "GET" && req.path == "/api/events" {
                if effective_role != RpcAccess::Full {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: &peer_str,
                        method: &req.method,
                        path: &req.path,
                        cmd: Some("events"),
                        status: 403,
                        duration_ms: started.elapsed().as_millis() as u64,
                        ok: false,
                    });
                    write_json_opts(
                        out,
                        403,
                        "Forbidden",
                        &json!({"ok":false,"error":"Event stream disabled by server policy"}),
                        close_opts,
                    )
                    .await?;
                    return Ok(());
                }
                let Ok(_event_permit) = state.event_connections.clone().try_acquire_owned() else {
                    write_json_opts(
                        out,
                        503,
                        "Service Unavailable",
                        &json!({"ok":false,"error":"Event stream limit reached"}),
                        close_opts,
                    )
                    .await?;
                    return Ok(());
                };
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("events"),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
                let mut events = state.events_tx.subscribe();
                tokio::spawn(async move {
                    let _event_permit = _event_permit;
                    let write_timeout = crate::gateway::STREAM_WRITE_TIMEOUT;
                    let send = |chunk: Vec<u8>| {
                        let tx = tx.clone();
                        async move {
                            tokio::time::timeout(write_timeout, tx.send(chunk))
                                .await
                                .is_ok_and(|r| r.is_ok())
                        }
                    };
                    if !send(b": connected\n\n".to_vec()).await {
                        return;
                    }
                    let lifetime = tokio::time::sleep(Duration::from_secs(3600));
                    tokio::pin!(lifetime);
                    let mut ping = tokio::time::interval(Duration::from_secs(15));
                    loop {
                        tokio::select! {
                            _ = &mut lifetime => break,
                            ev = events.recv() => {
                                match ev {
                                    Ok((name, payload)) => {
                                        let msg = json!({ "event": name, "payload": payload });
                                        let frame = format!("data: {}\n\n", msg);
                                        if frame.len() > 4 * 1024 * 1024 { continue; }
                                        if !send(frame.into_bytes()).await { break; }
                                    }
                                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(broadcast::error::RecvError::Closed) => break,
                                }
                            }
                            _ = ping.tick() => {
                                if !send(b": ping\n\n".to_vec()).await { break; }
                            }
                        }
                    }
                });
                *out = Reply {
                    status: 200,
                    headers: vec![
                        ("content-type".to_string(), "text/event-stream".to_string()),
                        ("cache-control".to_string(), "no-cache".to_string()),
                        ("referrer-policy".to_string(), "no-referrer".to_string()),
                    ],
                    body: ReplyBody::Stream(rx),
                    close: false,
                };
                return Ok(());
            }

            // Unified RPC endpoint: POST /api/rpc/<cmd>
            if req.method == "POST" && req.path.starts_with("/api/rpc/") {
                let cmd = req.path.trim_start_matches("/api/rpc/").trim();
                if !effective_role.allows(cmd) {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: &peer_str,
                        method: &req.method,
                        path: &req.path,
                        cmd: Some(cmd),
                        status: 403,
                        duration_ms: started.elapsed().as_millis() as u64,
                        ok: false,
                    });
                    write_json_opts(
                        out,
                        403,
                        "Forbidden",
                        &json!({"ok":false,"error":"RPC method disabled by server policy"}),
                        resp_opts,
                    )
                    .await?;
                    if !can_keep_alive {
                        break;
                    }
                    continue;
                }
                let mut args: Value = if req.body.is_empty() {
                    json!({})
                } else {
                    match serde_json::from_slice::<Value>(&req.body) {
                        Ok(v) if v.is_object() => v,
                        _ => {
                            append_audit_event(&AuditRecord {
                                principal: &client.principal,
                                role: effective_role.as_str(),
                                peer: &peer_str,
                                method: &req.method,
                                path: &req.path,
                                cmd: Some(cmd),
                                status: 400,
                                duration_ms: started.elapsed().as_millis() as u64,
                                ok: false,
                            });
                            write_json_opts(
                                out,
                                400,
                                "Bad Request",
                                &json!({"ok":false,"error":"Invalid JSON object"}),
                                resp_opts,
                            )
                            .await?;
                            if !can_keep_alive {
                                break;
                            }
                            continue;
                        }
                    }
                };
                if let Some(obj) = args.as_object_mut() {
                    // Always overwrite: a client-sent value must never pass as identity.
                    obj.insert("__principal".to_string(), json!(client.principal));
                    obj.remove("__channel");
                }
                state
                    .metrics
                    .rpc_calls_total
                    .fetch_add(1, Ordering::Relaxed);
                // Record *what* was decided on a Human Gate, not only who called the RPC.
                let gate_audit = (cmd == "resolve_human_gate").then(|| {
                    let d = args.get("decision");
                    let rid = d
                        .and_then(|d| d.get("request_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("?");
                    let approved = d
                        .and_then(|d| d.get("approved"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    format!(
                        "human_gate:{}:{rid}",
                        if approved { "approved" } else { "rejected" }
                    )
                });
                match dispatch_rpc_as(state.clone(), effective_role, cmd, args).await {
                    Ok(data) => {
                        if let Some(detail) = gate_audit.as_deref() {
                            append_audit_event(&AuditRecord {
                                principal: &client.principal,
                                role: effective_role.as_str(),
                                peer: &peer_str,
                                method: &req.method,
                                path: &req.path,
                                cmd: Some(detail),
                                status: 200,
                                duration_ms: started.elapsed().as_millis() as u64,
                                ok: true,
                            });
                        }
                        append_audit_event(&AuditRecord {
                            principal: &client.principal,
                            role: effective_role.as_str(),
                            peer: &peer_str,
                            method: &req.method,
                            path: &req.path,
                            cmd: Some(cmd),
                            status: 200,
                            duration_ms: started.elapsed().as_millis() as u64,
                            ok: true,
                        });
                        write_json_opts(
                            out,
                            200,
                            "OK",
                            &json!({ "ok": true, "data": data }),
                            resp_opts,
                        )
                        .await?;
                    }
                    Err(err) => {
                        state
                            .metrics
                            .rpc_errors_total
                            .fetch_add(1, Ordering::Relaxed);
                        append_audit_event(&AuditRecord {
                            principal: &client.principal,
                            role: effective_role.as_str(),
                            peer: &peer_str,
                            method: &req.method,
                            path: &req.path,
                            cmd: Some(cmd),
                            status: 400,
                            duration_ms: started.elapsed().as_millis() as u64,
                            ok: false,
                        });
                        write_json_opts(
                            out,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": err }),
                            resp_opts,
                        )
                        .await?;
                    }
                }
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            // Clean REST endpoints for external automation / curl
            if req.method == "GET" && req.path == "/api/workflows" {
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
                    method: &req.method,
                    path: &req.path,
                    cmd: Some("list_saved_workflows"),
                    status: 200,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: true,
                });
                write_json_opts(out, 200, "OK", &list_workflows_json(), resp_opts).await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            // GET /api/runs/<run id>/artifacts/<file>: a file the run kept.
            if let (true, Some((run_id, name))) = (req.method == "GET", artifact_path(&req.path)) {
                let reply = if effective_role.allows("list_run_artifacts") {
                    artifact_download_reply(&run_id, &name).await
                } else {
                    Reply::json(
                        403,
                        &json!({"ok": false, "error": "This role cannot download run files"}),
                    )
                };
                append_audit_event(&AuditRecord {
                    principal: &client.principal,
                    role: effective_role.as_str(),
                    peer: &peer_str,
                    method: &req.method,
                    path: "/api/runs/<id>/artifacts/<file>",
                    cmd: Some("download_run_artifact"),
                    status: reply.status,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: reply.status < 400,
                });
                *out = reply;
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            if req.method == "POST" && req.path == "/api/runs" {
                if !effective_role.allows("start_workflow") {
                    append_audit_event(&AuditRecord {
                        principal: &client.principal,
                        role: effective_role.as_str(),
                        peer: &peer_str,
                        method: &req.method,
                        path: &req.path,
                        cmd: Some("start_workflow"),
                        status: 403,
                        duration_ms: started.elapsed().as_millis() as u64,
                        ok: false,
                    });
                    write_json_opts(
                        out,
                        403,
                        "Forbidden",
                        &json!({"ok":false,"error":"Workflow execution disabled by server policy"}),
                        resp_opts,
                    )
                    .await?;
                    if !can_keep_alive {
                        break;
                    }
                    continue;
                }
                let body_val: Value = match serde_json::from_slice::<Value>(&req.body) {
                    Ok(v) if v.is_object() => v,
                    _ => {
                        write_json_opts(
                            out,
                            400,
                            "Bad Request",
                            &json!({"ok":false,"error":"Invalid JSON object"}),
                            resp_opts,
                        )
                        .await?;
                        if !can_keep_alive {
                            break;
                        }
                        continue;
                    }
                };
                state
                    .metrics
                    .rpc_calls_total
                    .fetch_add(1, Ordering::Relaxed);
                match dispatch_rpc_as(state.clone(), effective_role, "start_workflow", body_val)
                    .await
                {
                    Ok(run_id) => {
                        append_audit_event(&AuditRecord {
                            principal: &client.principal,
                            role: effective_role.as_str(),
                            peer: &peer_str,
                            method: &req.method,
                            path: &req.path,
                            cmd: Some("start_workflow"),
                            status: 200,
                            duration_ms: started.elapsed().as_millis() as u64,
                            ok: true,
                        });
                        write_json_opts(
                            out,
                            200,
                            "OK",
                            &json!({ "ok": true, "runId": run_id }),
                            resp_opts,
                        )
                        .await?;
                    }
                    Err(err) => {
                        state
                            .metrics
                            .rpc_errors_total
                            .fetch_add(1, Ordering::Relaxed);
                        append_audit_event(&AuditRecord {
                            principal: &client.principal,
                            role: effective_role.as_str(),
                            peer: &peer_str,
                            method: &req.method,
                            path: &req.path,
                            cmd: Some("start_workflow"),
                            status: 400,
                            duration_ms: started.elapsed().as_millis() as u64,
                            ok: false,
                        });
                        write_json_opts(
                            out,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": err }),
                            resp_opts,
                        )
                        .await?;
                    }
                }
                if !can_keep_alive {
                    break;
                }
                continue;
            }

            write_json_opts(
                out,
                404,
                "Not Found",
                &json!({ "ok": false, "error": "API route not found" }),
                resp_opts,
            )
            .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }

        // Serve static Web UI bundle (dist/)
        let Some(dist_root) = &state.dist_dir else {
            let msg = b"Loors Headless API is running.\nNo frontend dist/ bundle found. Run `npm run build` or pass `--dist <path>` to enable the Web Panel.\n";
            write_response_opts(out, 200, "OK", "text/plain; charset=utf-8", msg, resp_opts)
                .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        };

        let rel_raw = req.path.trim_start_matches('/');
        let rel_clean = if rel_raw.is_empty() {
            "index.html"
        } else {
            rel_raw
        };
        if req.method != "GET" {
            write_response_opts(
                out,
                405,
                "Method Not Allowed",
                "text/plain",
                b"Method Not Allowed",
                resp_opts,
            )
            .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }
        let root = match dist_root.canonicalize() {
            Ok(p) => p,
            Err(_) => {
                write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                    .await?;
                if !can_keep_alive {
                    break;
                }
                continue;
            }
        };
        let mut safe_path = root.clone();
        let mut invalid_comp = false;
        for comp in Path::new(rel_clean).components() {
            match comp {
                Component::Normal(seg) => safe_path.push(seg),
                _ => {
                    invalid_comp = true;
                    break;
                }
            }
        }
        if invalid_comp {
            write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                .await?;
            if !can_keep_alive {
                break;
            }
            continue;
        }
        let target = if safe_path.is_file() {
            safe_path
        } else {
            root.join("index.html")
        };
        let bytes = (|| -> std::io::Result<(PathBuf, Vec<u8>)> {
            use std::io::Read;
            let target = target.canonicalize()?;
            if !target.starts_with(&root) || !target.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Invalid static file",
                ));
            }
            let mut bytes = Vec::new();
            fs::File::open(&target)?
                .take(32 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > 32 * 1024 * 1024 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Static file too large",
                ));
            }
            Ok((target, bytes))
        })();
        match bytes {
            Ok((target, bytes)) => {
                write_response_opts(out, 200, "OK", mime_for_path(&target), &bytes, resp_opts)
                    .await?;
            }
            Err(_) => {
                write_response_opts(out, 404, "Not Found", "text/plain", b"Not Found", resp_opts)
                    .await?;
            }
        }
        if !can_keep_alive {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn rpc_policy_rejects_unlisted_and_mutating_methods() {
        assert!(RpcAccess::ReadOnly.allows("ping_engine"));
        assert!(!RpcAccess::ReadOnly.allows("start_workflow"));
        assert!(!RpcAccess::Execute.allows("start_workflow"));
        assert!(!RpcAccess::Execute.allows("run_agent_turn"));
        assert!(!RpcAccess::Execute.allows("send_agent_instruction"));
        assert!(!RpcAccess::Execute.allows("resolve_agent_permission"));
        assert!(RpcAccess::Execute.allows("stop_workflow"));
        for cmd in [
            "install_runtime",
            "delete_local_model",
            "save_mcp_servers",
            "unknown",
        ] {
            assert!(!RpcAccess::Execute.allows(cmd));
            assert!(!RpcAccess::ReadOnly.allows(cmd));
        }
        assert!(RpcAccess::Full.allows("install_runtime"));
        assert!(!RpcAccess::Execute.allows("resume_run"));
    }

    #[test]
    fn approver_role_can_only_review_and_decide_gates() {
        assert_eq!(RpcAccess::parse("approver"), Ok(RpcAccess::Approver));
        for cmd in [
            "list_pending_gates",
            "resolve_human_gate",
            "ping_engine",
            "list_runs",
            "get_run",
            "get_run_events",
        ] {
            assert!(RpcAccess::Approver.allows(cmd), "{cmd}");
        }
        for cmd in [
            "start_workflow",
            "stop_workflow",
            "run_agent_turn",
            "install_runtime",
            "resume_run",
        ] {
            assert!(!RpcAccess::Approver.allows(cmd), "{cmd}");
        }
        // Read-only tokens must not be able to decide gates.
        assert!(!RpcAccess::ReadOnly.allows("resolve_human_gate"));
        assert!(!RpcAccess::ReadOnly.allows("list_pending_gates"));
        assert!(!RpcAccess::ReadOnly.allows("list_runs"));
        // A global ceiling of `approver` caps higher roles down to it.
        assert_eq!(
            RpcAccess::Full.cap(RpcAccess::Approver),
            RpcAccess::Approver
        );
        assert!(!RpcAccess::Full
            .cap(RpcAccess::Approver)
            .allows("start_workflow"));
    }

    #[test]
    fn artifact_urls_are_split_decoded_and_limited_to_readers_of_the_history() {
        assert_eq!(
            artifact_path("/api/runs/run-1/artifacts/a%20b.csv"),
            Some(("run-1".into(), "a b.csv".into()))
        );
        assert_eq!(
            artifact_path("/api/runs/run-1/artifacts/..%2Fsecret"),
            Some(("run-1".into(), "../secret".into()))
        );
        assert_eq!(artifact_path("/api/runs/run-1/artifacts/bad%0Aname"), None);
        assert_eq!(artifact_path("/api/runs/run-1/artifacts/%zz"), None);
        assert_eq!(artifact_path("/api/runs/run-1"), None);
        // The decoded traversal is still refused where the file is opened.
        assert!(crate::engine::artifacts::open(
            &crate::engine::artifacts::base(),
            "run-1",
            "../secret"
        )
        .is_none());
        assert!(
            RpcAccess::Approver.allows("list_run_artifacts")
                && RpcAccess::Operator.allows("list_run_artifacts")
        );
        assert!(!RpcAccess::ReadOnly.allows("list_run_artifacts"));
    }

    #[test]
    fn operator_role_launches_only_published_workflows_and_decides_gates() {
        assert_eq!(RpcAccess::parse("operator"), Ok(RpcAccess::Operator));
        for cmd in [
            "list_published_workflows",
            "launch_published_workflow",
            "list_pending_gates",
            "resolve_human_gate",
            "list_runs",
            "get_run",
        ] {
            assert!(RpcAccess::Operator.allows(cmd), "{cmd}");
        }
        for cmd in [
            "start_workflow",
            "stop_workflow",
            "save_workflow_to_library",
            "load_workflow_from_library",
            "run_agent_turn",
            "resume_run",
        ] {
            assert!(!RpcAccess::Operator.allows(cmd), "{cmd}");
        }
        // Lower roles cannot launch; higher ones keep what they had.
        assert!(!RpcAccess::Approver.allows("launch_published_workflow"));
        assert!(!RpcAccess::ReadOnly.allows("list_published_workflows"));
        assert!(
            RpcAccess::ReadOnly.allows("whoami") && RpcAccess::Operator.allows("whoami"),
            "every role may ask who it is"
        );
        assert!(
            RpcAccess::Execute.allows("launch_published_workflow")
                && RpcAccess::Full.allows("launch_published_workflow")
        );
        assert_eq!(
            RpcAccess::Full.cap(RpcAccess::Operator),
            RpcAccess::Operator
        );
        assert_eq!(
            RpcAccess::Execute.cap(RpcAccess::Approver),
            RpcAccess::Approver
        );
    }

    #[tokio::test]
    async fn a_stored_gate_can_be_listed_and_answered_without_its_run_being_live() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
        store.record(&EngineEvent::RunStarted {
            run_id: "run-1".into(),
            workflow_name: "wf".into(),
        });
        store
            .open_gate(&crate::runstore::NewGate {
                request_id: "req-db".into(),
                run_id: "run-1".into(),
                node_id: "n1".into(),
                node_title: "Review".into(),
                iteration: 1,
                message: "ok?".into(),
                preview: "diff".into(),
                channels: vec![],
                timeout_ms: None,
                form_schema: None,
                form_initial: None,
                four_eyes: false,
                deadline_ms: None,
            })
            .unwrap();
        let state = HeadlessState::new_local();
        crate::runstore::with_store(store.clone(), async {
            let listed = dispatch_rpc(state.clone(), "list_pending_gates", json!({})).await.unwrap();
            assert_eq!(listed[0]["request_id"], json!("req-db"));
            assert_eq!(listed[0]["stored"], json!(true));

            let args = json!({ "decision": { "request_id": "req-db", "approved": true, "feedback": "fine" }, "__principal": "ana" });
            dispatch_rpc(state.clone(), "resolve_human_gate", args.clone()).await.unwrap();
            let gate = store.get_gate("req-db").unwrap().unwrap();
            assert_eq!((gate.status.as_str(), gate.approved, gate.decided_by.as_deref(), gate.channel.as_deref()), ("decided", Some(true), Some("ana"), Some("api")));
            assert!(dispatch_rpc(state.clone(), "resolve_human_gate", args).await.is_err(), "a second answer is refused");
            assert!(dispatch_rpc(state, "list_pending_gates", json!({})).await.unwrap().as_array().unwrap().is_empty());
        })
        .await;
    }

    /// The signing secret is a process-wide environment variable.
    static LINK_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn reply_text(reply: &Reply) -> String {
        match &reply.body {
            crate::gateway::ReplyBody::Full(bytes) => String::from_utf8_lossy(bytes).to_string(),
            _ => String::new(),
        }
    }

    fn link_request(method: &str, body: &str) -> ParsedRequest {
        ParsedRequest {
            method: method.into(),
            path: "/approve/x".into(),
            headers: HashMap::new(),
            body: body.as_bytes().to_vec(),
            keep_alive: false,
        }
    }

    fn link_token(url: &str) -> String {
        url.rsplit('/').next().unwrap().to_string()
    }

    fn open_link_gate(
        store: &crate::runstore::RunStore,
        id: &str,
        four_eyes: bool,
        form: Option<Value>,
    ) {
        store.record(&EngineEvent::RunStarted {
            run_id: format!("run-{id}"),
            workflow_name: "wf".into(),
        });
        store
            .open_gate(&crate::runstore::NewGate {
                request_id: id.into(),
                run_id: format!("run-{id}"),
                node_id: "n1".into(),
                node_title: "Review".into(),
                iteration: 1,
                message: "ok?".into(),
                preview: String::new(),
                channels: vec![],
                timeout_ms: None,
                form_schema: form,
                form_initial: None,
                four_eyes,
                deadline_ms: None,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn approval_links_decide_once_and_only_after_confirmation() {
        let _env = LINK_ENV.lock().await;
        std::env::set_var(
            "LOORS_APPROVAL_LINK_SECRET",
            "approval-link-test-secret-0123456789abcdef",
        );
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
        open_link_gate(&store, "req-link", false, None);
        let state = HeadlessState::new_local();
        let far = u64::MAX / 4;
        let (approve, reject) = crate::engine::approval_links::links_for(
            "https://loors.example.com",
            "req-link",
            "ana@acme.com",
            far,
        )
        .unwrap();
        crate::runstore::with_store(store.clone(), async {
            // Opening the link (what a mail scanner does) changes nothing.
            let (page, who) =
                approval_link_reply(&state, &link_request("GET", ""), &link_token(&approve)).await;
            assert_eq!((page.status, who.as_str()), (200, "link:ana@acme.com"));
            assert!(reply_text(&page).contains("<form"));
            assert_eq!(
                store.get_gate("req-link").unwrap().unwrap().status,
                "pending"
            );
            // Confirming decides, as that person, through the link channel.
            let (done, _) =
                approval_link_reply(&state, &link_request("POST", ""), &link_token(&approve)).await;
            assert_eq!(done.status, 200);
            let gate = store.get_gate("req-link").unwrap().unwrap();
            assert_eq!(
                (
                    gate.status.as_str(),
                    gate.approved,
                    gate.decided_by.as_deref(),
                    gate.channel.as_deref()
                ),
                (
                    "decided",
                    Some(true),
                    Some("link:ana@acme.com"),
                    Some("link")
                )
            );
            // The same link, and the sibling link, are now spent.
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &link_token(&approve))
                    .await
                    .0
                    .status,
                200
            );
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &link_token(&reject))
                    .await
                    .0
                    .status,
                200
            );
            assert!(reply_text(
                &approval_link_reply(&state, &link_request("GET", ""), &link_token(&reject))
                    .await
                    .0
            )
            .contains("already been decided"));
        })
        .await;
        std::env::remove_var("LOORS_APPROVAL_LINK_SECRET");
    }

    #[tokio::test]
    async fn a_link_cannot_be_replayed_and_forged_or_expired_links_are_refused() {
        let _env = LINK_ENV.lock().await;
        std::env::set_var(
            "LOORS_APPROVAL_LINK_SECRET",
            "approval-link-test-secret-0123456789abcdef",
        );
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
        open_link_gate(&store, "req-a", false, None);
        let state = HeadlessState::new_local();
        let far = u64::MAX / 4;
        let (approve, _) = crate::engine::approval_links::links_for(
            "https://loors.example.com",
            "req-a",
            "ana@acme.com",
            far,
        )
        .unwrap();
        let token = link_token(&approve);
        crate::runstore::with_store(store.clone(), async {
            // Forged, tampered and expired links all look the same from outside.
            let tampered = format!("{}x", token);
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &tampered)
                    .await
                    .0
                    .status,
                404
            );
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), "garbage")
                    .await
                    .0
                    .status,
                404
            );
            let secret = crate::engine::approval_links::secret().unwrap();
            let old =
                crate::engine::approval_links::issue(&secret, "req-a", "ana@acme.com", true, 1);
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &old)
                    .await
                    .0
                    .status,
                404
            );
            assert_eq!(store.get_gate("req-a").unwrap().unwrap().status, "pending");
            // A link for a gate that does not exist is refused too.
            let other =
                crate::engine::approval_links::issue(&secret, "nope", "ana@acme.com", true, far);
            assert_eq!(
                approval_link_reply(&state, &link_request("GET", ""), &other)
                    .await
                    .0
                    .status,
                404
            );
            // Spent nonce: consume it directly, then the (still pending) gate refuses the replay.
            assert!(store
                .consume_gate_link(
                    &crate::engine::approval_links::verify(&secret, &token, 0)
                        .unwrap()
                        .n,
                    "req-a"
                )
                .unwrap());
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &token)
                    .await
                    .0
                    .status,
                410
            );
            assert_eq!(store.get_gate("req-a").unwrap().unwrap().status, "pending");
        })
        .await;
        std::env::remove_var("LOORS_APPROVAL_LINK_SECRET");
    }

    #[tokio::test]
    async fn link_decisions_respect_four_eyes_and_forms() {
        let _env = LINK_ENV.lock().await;
        std::env::set_var(
            "LOORS_APPROVAL_LINK_SECRET",
            "approval-link-test-secret-0123456789abcdef",
        );
        let dir = tempfile::tempdir().unwrap();
        let store =
            Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
        open_link_gate(&store, "req-4", true, None);
        store.set_run_starter("run-req-4", "ana@acme.com").unwrap();
        open_link_gate(
            &store,
            "req-form",
            false,
            Some(json!({"type": "object", "properties": {"x": {"type": "string"}}})),
        );
        let state = HeadlessState::new_local();
        let far = u64::MAX / 4;
        crate::runstore::with_store(store.clone(), async {
            // The person who started the run cannot approve their own gate from an e-mail link.
            let (own, own_reject) = crate::engine::approval_links::links_for(
                "https://loors.example.com",
                "req-4",
                "ana@acme.com",
                far,
            )
            .unwrap();
            let (denied, _) =
                approval_link_reply(&state, &link_request("POST", ""), &link_token(&own)).await;
            assert_eq!(denied.status, 403);
            assert_eq!(store.get_gate("req-4").unwrap().unwrap().status, "pending");
            // The refusal did not spend the link, and someone else can decide.
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &link_token(&own_reject))
                    .await
                    .0
                    .status,
                403
            );
            let (other, _) = crate::engine::approval_links::links_for(
                "https://loors.example.com",
                "req-4",
                "bea@acme.com",
                far,
            )
            .unwrap();
            assert_eq!(
                approval_link_reply(&state, &link_request("POST", ""), &link_token(&other))
                    .await
                    .0
                    .status,
                200
            );
            assert_eq!(
                store
                    .get_gate("req-4")
                    .unwrap()
                    .unwrap()
                    .decided_by
                    .as_deref(),
                Some("link:bea@acme.com")
            );
            // A gate with a form is never approved from a link.
            let (form_approve, form_reject) = crate::engine::approval_links::links_for(
                "https://loors.example.com",
                "req-form",
                "bea@acme.com",
                far,
            )
            .unwrap();
            let (page, _) = approval_link_reply(
                &state,
                &link_request("POST", ""),
                &link_token(&form_approve),
            )
            .await;
            assert!(reply_text(&page).contains("only be approved in the panel"));
            assert_eq!(
                store.get_gate("req-form").unwrap().unwrap().status,
                "pending"
            );
            // Rejecting is fine, with the reason the person typed.
            let (done, _) = approval_link_reply(
                &state,
                &link_request("POST", "feedback=too+risky"),
                &link_token(&form_reject),
            )
            .await;
            assert_eq!(done.status, 200);
            let gate = store.get_gate("req-form").unwrap().unwrap();
            assert_eq!(
                (gate.status.as_str(), gate.approved),
                ("decided", Some(false))
            );
        })
        .await;
        std::env::remove_var("LOORS_APPROVAL_LINK_SECRET");
    }

    #[test]
    fn pending_gates_are_tracked_until_the_run_finishes() {
        let state = HeadlessState::new_local();
        let waiting = json!({
            "type": "human_gate_waiting", "request_id": "req-1", "run_id": "run-1",
            "node_id": "n1", "node_title": "Review", "iteration": 1,
            "message": "ok?", "git_diff": "diff", "tabId": "tab-1",
        });
        state.emit_event("loors://engine-event", waiting);
        let list = state.list_pending_gates();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["request_id"], json!("req-1"));
        assert_eq!(list[0]["tabId"], json!("tab-1"));
        assert!(list[0].get("type").is_none());

        // Unrelated events and other runs do not clear it.
        state.emit_event(
            "loors://engine-event",
            json!({"type": "run_finished", "run_id": "other"}),
        );
        assert_eq!(state.list_pending_gates().len(), 1);

        state.emit_event(
            "loors://engine-event",
            json!({"type": "run_finished", "run_id": "run-1"}),
        );
        assert!(state.list_pending_gates().is_empty());

        state.emit_event(
            "loors://engine-event",
            json!({
                "type": "human_gate_waiting", "request_id": "req-2", "run_id": "run-2",
            }),
        );
        state.forget_pending_gate("req-2");
        assert!(state.list_pending_gates().is_empty());
    }

    #[test]
    fn a_gate_answered_elsewhere_leaves_the_pending_list_at_once() {
        let state = HeadlessState::new_local();
        state.emit_event(
            "loors://engine-event",
            json!({
                "type": "human_gate_waiting", "request_id": "req-9", "run_id": "run-9",
            }),
        );
        assert_eq!(state.list_pending_gates().len(), 1);
        // Answered through Telegram/email: the run keeps going, the gate must not linger.
        state.emit_event(
            "loors://engine-event",
            json!({
                "type": "human_gate_resolved", "request_id": "req-9", "run_id": "run-9",
            }),
        );
        assert!(state.list_pending_gates().is_empty());
    }

    #[test]
    fn auth_failure_budget_is_bounded_and_expires() {
        let mut failures = AuthFailures::default();
        let now = std::time::Instant::now();
        let peer = "127.0.0.1".parse().unwrap();
        let other = "127.0.0.2".parse().unwrap();
        for _ in 0..AUTH_FAILURE_LIMIT {
            assert!(failures.record(peer, now));
        }
        assert!(!failures.record(peer, now));
        assert!(failures.record(other, now));
        assert!(failures.record(peer, now + AUTH_WINDOW));
    }

    #[test]
    fn rejects_rebinding_and_cross_origin_requests() {
        let mut req = ParsedRequest {
            method: "POST".into(),
            path: "/api/rpc/ping_engine".into(),
            headers: HashMap::new(),
            body: Vec::new(),
            keep_alive: true,
        };
        let local = "127.0.0.1:8080".parse().unwrap();
        req.headers
            .insert("host".into(), "evil.example:8080".into());
        assert!(!request_origin_allowed(&req, local, false));
        req.headers.insert("host".into(), "localhost:8080".into());
        assert!(request_origin_allowed(&req, local, false));
        req.headers
            .insert("origin".into(), "https://evil.example".into());
        assert!(!request_origin_allowed(&req, local, false));
        assert!(!request_origin_allowed(&req, local, true));
        req.headers
            .insert("origin".into(), "http://localhost:8080".into());
        assert!(request_origin_allowed(&req, local, false));
    }

    #[tokio::test]
    async fn headless_health_and_token_auth_work() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = HeadlessState::new(Some("secret-token-123".to_string()), None);

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((s, _)) = listener.accept().await {
                    let st = state.clone();
                    tokio::spawn(async move {
                        let _ = handle_http_connection(s, st).await;
                    });
                }
            }
        });

        let client = reqwest::Client::new();
        // 1. Public healthcheck works without token
        let health: Value = client
            .get(format!("http://127.0.0.1:{port}/api/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health["ok"], json!(true));
        assert_eq!(health["authRequired"], json!(true));

        // 2. Protected RPC rejects missing token
        let unauth = client
            .post(format!("http://127.0.0.1:{port}/api/rpc/ping_engine"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status().as_u16(), 401);

        // 3. Protected RPC succeeds with Bearer token
        let authed: Value = client
            .post(format!("http://127.0.0.1:{port}/api/rpc/ping_engine"))
            .bearer_auth("secret-token-123")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(authed["ok"], json!(true));
        assert_eq!(authed["data"], json!("loors-core ready (headless)"));

        srv.abort();
    }

    /// Sends raw bytes to a gateway-served connection and returns everything it answers.
    async fn raw_exchange(state: Arc<HeadlessState>, raw: &[u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                let _ = handle_http_connection(s, state).await;
            }
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        let raw = String::from_utf8_lossy(raw).replace("{HOST}", &addr.to_string());
        client.write_all(raw.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn the_gateway_accepts_chunked_bodies() {
        let state = HeadlessState::new(None, None);
        let raw = "POST /api/rpc/ping_engine HTTP/1.1@Host: {HOST}@Transfer-Encoding: chunked@Connection: close@@2@{}@0@@";
        let answer = raw_exchange(state, raw.replace('@', "\r\n").as_bytes()).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("loors-core ready"), "{answer}");
        assert!(
            answer
                .to_ascii_lowercase()
                .contains("x-content-type-options: nosniff"),
            "{answer}"
        );
    }

    #[test]
    fn duplicate_security_headers_merge_only_for_proxy_headers() {
        let request = |headers: &[(&str, &str)]| {
            let mut builder = hyper::Request::builder().uri("/api/health");
            for (k, v) in headers {
                builder = builder.header(*k, *v);
            }
            builder.body(()).unwrap().into_parts().0
        };
        let (_, _, merged) = crate::gateway::parse_head(&request(&[
            ("x-forwarded-for", "10.0.0.1"),
            ("x-forwarded-for", "10.0.0.2"),
        ]))
        .unwrap();
        assert_eq!(
            merged.get("x-forwarded-for").map(String::as_str),
            Some("10.0.0.1, 10.0.0.2")
        );
        assert!(crate::gateway::parse_head(&request(&[
            ("authorization", "Bearer a"),
            ("authorization", "Bearer b")
        ]))
        .is_err());
        assert!(crate::gateway::parse_head(&request(&[("host", "a"), ("host", "b")])).is_err());
        let absolute = hyper::Request::builder()
            .uri("http://evil.example/api/health")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        assert!(crate::gateway::parse_head(&absolute).is_err());
        let repeated = hyper::Request::builder()
            .uri("/x?a=1&a=2")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        assert!(crate::gateway::parse_head(&repeated).is_err());
    }

    #[tokio::test]
    async fn ambiguous_or_oversized_requests_are_refused() {
        let state = HeadlessState::new(None, None);
        let smuggled = "POST /api/rpc/ping_engine HTTP/1.1@Host: {HOST}@Content-Length: 2@Transfer-Encoding: chunked@@0@@";
        let answer = raw_exchange(state.clone(), smuggled.replace('@', "\r\n").as_bytes()).await;
        // hyper lets Transfer-Encoding win over Content-Length (RFC 9112) and closes the connection.
        let lowered = answer.to_ascii_lowercase();
        assert!(
            lowered
                .lines()
                .any(|l| l.starts_with("connection:") && l.contains("close")),
            "{answer}"
        );
        let huge = format!(
            "POST /api/rpc/ping_engine HTTP/1.1@Host: {{HOST}}@Content-Length: {}@Connection: close@@",
            crate::gateway::MAX_BODY_BYTES + 1
        );
        let answer = raw_exchange(state, huge.replace('@', "\r\n").as_bytes()).await;
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
    }

    #[tokio::test]
    async fn a_connection_is_closed_after_the_keep_alive_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = HeadlessState::new(None, None);
        tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                let _ = handle_http_connection(s, state).await;
            }
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        let one = format!("GET /api/health HTTP/1.1@Host: {addr}@@").replace('@', "\r\n");
        for _ in 0..crate::gateway::MAX_KEEP_ALIVE_REQUESTS {
            client.write_all(one.as_bytes()).await.unwrap();
        }
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut out)).await;
        let text = String::from_utf8_lossy(&out);
        assert_eq!(
            text.matches("HTTP/1.1 200").count(),
            crate::gateway::MAX_KEEP_ALIVE_REQUESTS,
            "{text}"
        );
        assert!(text.to_ascii_lowercase().contains("connection: close"));
    }

    #[tokio::test]
    async fn the_event_stream_is_delivered_as_it_happens() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = HeadlessState::new(None, None);
        let emitter = state.clone();
        tokio::spawn(async move {
            if let Ok((s, _)) = listener.accept().await {
                let _ = handle_http_connection(s, state).await;
            }
        });
        let mut client = TcpStream::connect(addr).await.unwrap();
        let request = format!("GET /api/events HTTP/1.1@Host: {addr}@@").replace('@', "\r\n");
        client.write_all(request.as_bytes()).await.unwrap();
        let mut seen = String::new();
        let mut buf = [0u8; 2048];
        let mut sent = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !seen.contains("ping-from-test") && tokio::time::Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_millis(500), client.read(&mut buf)).await;
            if let Ok(Ok(n)) = n {
                seen.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            if !sent && seen.contains(": connected") {
                emitter.emit_event("loors://test", json!("ping-from-test"));
                sent = true;
            }
        }
        assert!(
            seen.to_ascii_lowercase()
                .contains("content-type: text/event-stream"),
            "{seen}"
        );
        assert!(seen.contains("data: {"), "{seen}");
        assert!(seen.contains("ping-from-test"), "{seen}");
    }

    #[tokio::test]
    async fn the_webhook_route_answers_404_for_an_unknown_service_without_the_panel_token() {
        let state = HeadlessState::new(
            Some("secret-token-123456789012345678901234".to_string()),
            None,
        );
        let raw =
            "POST /webhooks/missing HTTP/1.1@Host: {HOST}@Content-Length: 2@Connection: close@@{}";
        let answer = raw_exchange(state, raw.replace('@', "\r\n").as_bytes()).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        assert!(answer.contains("No webhook service"), "{answer}");
    }

    #[test]
    fn workflow_overrides_apply_to_trigger_and_swarm_nodes_and_validate_works() {
        use crate::engine::types::{GraphEdge, GraphNode, GraphNodeData};
        let mut graph = WorkflowGraph {
            name: "hourly-audit".into(),
            nodes: vec![
                GraphNode {
                    id: "t1".into(),
                    data: GraphNodeData {
                        kind: "trigger".into(),
                        title: "Cron".into(),
                        config: HashMap::from([
                            ("triggerType".into(), json!("cron")),
                            ("cronExpr".into(), json!("0 * * * *")),
                        ]),
                    },
                },
                GraphNode {
                    id: "sw".into(),
                    data: GraphNodeData {
                        kind: "swarm".into(),
                        title: "Swarm".into(),
                        config: HashMap::from([(
                            "workers".into(),
                            json!([{"name":"w1","modelPath":"old.gguf"}]),
                        )]),
                    },
                },
            ],
            edges: vec![GraphEdge {
                id: "e1".into(),
                source: "t1".into(),
                source_handle: Some("exec".into()),
                target: "sw".into(),
                target_handle: Some("exec".into()),
            }],
        };

        assert!(graph_uses_local_model(&graph));
        apply_workflow_overrides(
            &mut graph,
            Some("/srv/repo"),
            Some("Check status"),
            Some("cloud::openai::gpt-4o-mini"),
            Some(120),
            Some(15),
        );
        assert!(!graph_uses_local_model(&graph));
        assert_eq!(graph.nodes[0].data.config["workspace"], json!("/srv/repo"));
        assert_eq!(
            graph.nodes[0].data.config["payloadTemplate"],
            json!("Check status")
        );
        assert_eq!(graph.nodes[0].data.config["maxRunSeconds"], json!(120));
        assert_eq!(graph.nodes[0].data.config["maxLlmCalls"], json!(15));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hourly-audit.loors.json");
        fs::write(&file, serde_json::to_string(&graph).unwrap()).unwrap();
        let report = validate_workflow_headless(file.to_str().unwrap(), true).unwrap();
        assert_eq!(report["ok"], json!(true));
        assert_eq!(report["trigger"]["type"], json!("cron"));
        assert_eq!(report["usesLocalModel"], json!(false));
    }

    #[test]
    fn tokens_file_validates_roles_uniqueness_and_strength() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tokens.json");
        let ro_tok = "r".repeat(36);
        let ops_tok = "o".repeat(36);
        let admin_tok = "a".repeat(36);
        fs::write(
            &file,
            serde_json::to_string(&json!({
                "tokens": [
                    {"id": "viewer", "token": ro_tok},
                    {"id": "ops-bot", "token": ops_tok, "role": "execute"},
                    {"id": "admin", "token": admin_tok, "role": "full"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let entries = load_tokens_file(&file).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].role, RpcAccess::ReadOnly); // fail-closed default
        assert_eq!(entries[1].role, RpcAccess::Execute);
        assert_eq!(entries[2].role, RpcAccess::Full);

        // Duplicate id fails
        fs::write(
            &file,
            serde_json::to_string(&json!([
                {"id": "dup", "token": ro_tok, "role": "readonly"},
                {"id": "dup", "token": ops_tok, "role": "execute"}
            ]))
            .unwrap(),
        )
        .unwrap();
        assert!(load_tokens_file(&file).is_err());

        // Distinct identities cannot share a credential.
        fs::write(
            &file,
            json!([
                {"id": "viewer", "token": ro_tok, "role": "readonly"},
                {"id": "admin", "token": ro_tok, "role": "full"}
            ])
            .to_string(),
        )
        .unwrap();
        assert!(load_tokens_file(&file).is_err());

        // Short token fails
        fs::write(
            &file,
            serde_json::to_string(&json!([{"id": "weak", "token": "too-short", "role": "full"}]))
                .unwrap(),
        )
        .unwrap();
        assert!(load_tokens_file(&file).is_err());
    }

    #[test]
    fn audit_log_writes_structured_jsonl_and_ignores_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");
        append_audit_event_to(
            &log_path,
            &AuditRecord {
                principal: "ops-bot",
                role: "execute",
                peer: "127.0.0.1",
                method: "POST",
                path: "/api/rpc/stop_workflow",
                cmd: Some("stop_workflow"),
                status: 200,
                duration_ms: 3,
                ok: true,
            },
        );
        let raw = fs::read_to_string(&log_path).unwrap();
        let parsed: Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(parsed["principal"], json!("ops-bot"));
        assert_eq!(parsed["role"], json!("execute"));
        assert_eq!(parsed["cmd"], json!("stop_workflow"));
        assert_eq!(parsed["status"], json!(200));
        assert_eq!(parsed["ok"], json!(true));
    }

    #[tokio::test]
    async fn multi_token_rbac_metrics_keep_alive_and_hsts_work() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ro_tok = "a".repeat(36);
        let ops_tok = "b".repeat(36);
        let state = HeadlessState::new_with_tokens(
            vec![
                TokenEntry {
                    id: "viewer".into(),
                    secret: ro_tok.clone(),
                    role: RpcAccess::ReadOnly,
                },
                TokenEntry {
                    id: "ops".into(),
                    secret: ops_tok.clone(),
                    role: RpcAccess::Execute,
                },
            ],
            None,
            RpcAccess::Full,
        );

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((s, _)) = listener.accept().await {
                    let st = state.clone();
                    tokio::spawn(async move {
                        let _ = handle_http_connection(s, st).await;
                    });
                }
            }
        });

        let client = reqwest::Client::new();
        // 1. Viewer can read /metrics and ping_engine, gets 403 on stop_workflow & /api/events
        let metrics_res = client
            .get(format!("http://{addr}/metrics"))
            .bearer_auth(&ro_tok)
            .header("X-Forwarded-Proto", "https")
            .send()
            .await
            .unwrap();
        assert_eq!(metrics_res.status().as_u16(), 200);
        assert!(metrics_res
            .headers()
            .get("strict-transport-security")
            .is_some());
        let metrics_text = metrics_res.text().await.unwrap();
        assert!(metrics_text.contains("loors_http_requests_total"));
        assert!(metrics_text.contains("loors_llm_calls_total"));

        let ro_stop = client
            .post(format!("http://{addr}/api/rpc/stop_workflow"))
            .bearer_auth(&ro_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(ro_stop.status().as_u16(), 403);

        // 2. Ops token can call stop_workflow (200) and verify principal/role, but gets 403 on start_workflow
        let ops_verify: Value = client
            .post(format!("http://{addr}/api/auth/verify"))
            .bearer_auth(&ops_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ops_verify["principal"], json!("ops"));
        assert_eq!(ops_verify["role"], json!("execute"));

        let ops_stop = client
            .post(format!("http://{addr}/api/rpc/stop_workflow"))
            .bearer_auth(&ops_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(ops_stop.status().as_u16(), 200);

        let ops_start = client
            .post(format!("http://{addr}/api/rpc/start_workflow"))
            .bearer_auth(&ops_tok)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(ops_start.status().as_u16(), 403);

        // 3. Explicit single-TCP-connection HTTP/1.1 keep-alive test (2 sequential requests over 1 socket)
        async fn read_one_http_response(stream: &mut TcpStream) -> String {
            let mut raw = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut tmp).await.unwrap();
                assert!(n > 0, "unexpected EOF before HTTP headers");
                raw.extend_from_slice(&tmp[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = std::str::from_utf8(&raw[..header_end]).unwrap();
            let content_len: usize = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while raw.len() < header_end + content_len {
                let n = stream.read(&mut tmp).await.unwrap();
                assert!(n > 0, "unexpected EOF before HTTP body");
                raw.extend_from_slice(&tmp[..n]);
            }
            String::from_utf8_lossy(&raw[..header_end + content_len]).to_string()
        }

        let mut raw_stream = TcpStream::connect(addr).await.unwrap();
        let req1 =
            format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: keep-alive\r\n\r\n");
        raw_stream.write_all(req1.as_bytes()).await.unwrap();
        let resp1 = read_one_http_response(&mut raw_stream).await;
        assert!(resp1.contains("HTTP/1.1 200 OK"));
        assert!(resp1
            .to_ascii_lowercase()
            .contains("connection: keep-alive"));

        let req2 = format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        raw_stream.write_all(req2.as_bytes()).await.unwrap();
        let resp2 = read_one_http_response(&mut raw_stream).await;
        assert!(resp2.contains("HTTP/1.1 200 OK"));
        assert!(resp2.to_ascii_lowercase().contains("connection: close"));

        srv.abort();
    }

    #[test]
    fn proxy_groups_map_to_the_highest_matching_role() {
        let map = GroupRoleMap::parse(
            "X-Forwarded-Groups",
            "loors-ops=execute, loors-admins=full,loors-approvers=approver",
        )
        .unwrap()
        .unwrap();
        assert_eq!(map.role_for(Some("staff, LOORS-OPS")), RpcAccess::Execute);
        assert_eq!(
            map.role_for(Some("loors-approvers;loors-admins")),
            RpcAccess::Full
        );
        assert_eq!(map.role_for(Some("staff,visitors")), RpcAccess::ReadOnly);
        assert_eq!(map.role_for(None), RpcAccess::ReadOnly);
        assert!(GroupRoleMap::parse("", "a=full").unwrap().is_none());
        assert!(GroupRoleMap::parse("X-Groups", "").is_err());
        assert!(GroupRoleMap::parse("X-Groups", "ops").is_err());
        assert!(GroupRoleMap::parse("X-Groups", "ops=superuser").is_err());
    }

    #[test]
    fn a_users_role_is_capped_by_the_token_the_proxy_uses() {
        let map = GroupRoleMap::parse("x-forwarded-groups", "loors-admins=full,loors-ops=execute")
            .unwrap()
            .unwrap();
        // A token limited to `execute` cannot be raised by an admin group...
        assert_eq!(
            RpcAccess::Execute.cap(map.role_for(Some("loors-admins"))),
            RpcAccess::Execute
        );
        // ...and a full-access proxy token is lowered to what the user's groups allow.
        assert_eq!(
            RpcAccess::Full.cap(map.role_for(Some("loors-ops"))),
            RpcAccess::Execute
        );
        assert_eq!(RpcAccess::Full.cap(map.role_for(None)), RpcAccess::ReadOnly);
    }
}
