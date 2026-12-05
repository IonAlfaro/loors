use crate::engine::types::{
    BranchSummary, EngineEvent, ExecutionContext, GraphEdge, GraphNode, HumanDecision, LogStreamKind,
    NodeStatusKind, RunCheckpoint, RunOutcomeKind, WorkflowGraph,
};
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{
    resolve_image_path, resolve_load_config_with_profile, ChatMessage, ChatRequest, ToolCall,
    ToolCallFunction,
};
use crate::knowledge::{
    build_knowledge_tree, build_or_update_index, KnowledgeIndex,
};
use crate::mcp::{mcp_prefixed_tool_name, McpServerConfig, McpSession};
use crate::runtime::find_installed_binary;
use crate::skills::{load_skill_file, LoadedSkill};
use crate::tools::{execute_tool_result_cancellable, tool_definitions, ToolResult, ToolStatus};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::oneshot;

const MAX_SAFETY_STEPS: u32 = 50_000;

pub type GateSlot = Arc<Mutex<Option<(String, oneshot::Sender<HumanDecision>)>>>;
pub type EventEmitter = Arc<dyn Fn(EngineEvent) + Send + Sync>;

type LiveQueue = Arc<Mutex<Vec<String>>>;
static LIVE_INSTRUCTIONS: OnceLock<Mutex<HashMap<String, LiveQueue>>> = OnceLock::new();

/// Outcome message of an agent whose final answer was cut off; routed to its `error` edge when it has one.
const AGENT_SYNTHESIS_TRUNCATED: &str = "Final synthesis truncated.";

fn live_instructions_queue() -> &'static Mutex<HashMap<String, LiveQueue>> {
    LIVE_INSTRUCTIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn push_live_instruction(text: String) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > 16384 { return Err("Invalid live instruction size".into()); }
    let queues = live_instructions_queue().lock().map_err(|_| "Instruction lock poisoned")?;
    if queues.len() != 1 { return Err("Live instruction requires exactly one active workflow".into()); }
    let mut queue = queues.values().next().ok_or("No active workflow")?.lock().map_err(|_| "Instruction queue poisoned")?;
    if queue.len() >= 64 { return Err("Live instruction queue full".into()); }
    queue.push(text);
    Ok(())
}

fn drain_live_instructions(run_id: &str) -> Vec<String> {
    live_instructions_queue().lock().ok()
        .and_then(|queues| queues.get(run_id).cloned())
        .and_then(|queue| queue.lock().ok().map(|mut q| std::mem::take(&mut *q)))
        .unwrap_or_default()
}

struct LiveQueueGuard(String);
impl Drop for LiveQueueGuard {
    fn drop(&mut self) {
        if let Ok(mut queues) = live_instructions_queue().lock() { queues.remove(&self.0); }
    }
}

struct ActiveRun {
    cancel: Arc<AtomicBool>,
    pending_gate: GateSlot,
}

type ResumeSlot = Arc<Mutex<Option<LastRunSnapshot>>>;
struct ResumeEntry { fingerprint: [u8; 32], created: std::time::Instant, slot: ResumeSlot }

#[derive(Clone)]
pub struct EngineManager {
    resume: Arc<Mutex<HashMap<String, ResumeEntry>>>,
    runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pub llama: LlamaCppManager,
}

impl Default for EngineManager {
    fn default() -> Self {
        Self {
            resume: Arc::new(Mutex::new(HashMap::new())),
            runs: Arc::new(Mutex::new(HashMap::new())),
            llama: LlamaCppManager::new(),
        }
    }
}

#[derive(Clone, Default)]
struct LastRunSnapshot {
    workspace: String,
    node_outputs: HashMap<String, String>,
    last_agent_output: String,
    last_stdout: String,
    last_stderr: String,
    last_custom_output: String,
    last_http_response: String,
    last_db_result: String,
    last_db_row_count: usize,
    last_gate_code: String,
    last_gate_request_id: String,
    last_gate_recipients: String,
    last_gate_sent_at: String,
    last_gate_outcome: String,
    last_gate_channel: String,
    last_gate_decided_by: String,
    last_gate_feedback: String,
    last_gate_data: String,
    last_gate_diff: String,
    last_memory: String,
    last_rag_context: String,
    last_git_diff: String,
    last_judge_reason: String,
    last_dispatch_route: String,
    last_dispatch_reason: String,
    last_email_output: String,
    last_email_from: String,
    last_email_subject: String,
    last_email_message_id: String,
    last_email_attachments: String,
    last_exit_code: Option<i32>,
    last_verdict: String,
    current_item: String,
    current_item_index: usize,
    current_item_total: usize,
}

impl LastRunSnapshot {
    fn from_ctx(ctx: &ExecutionContext) -> Self {
        Self {
            workspace: ctx.workspace.clone(),
            node_outputs: ctx.node_outputs.clone(),
            last_agent_output: ctx.last_agent_output.clone(),
            last_stdout: ctx.last_stdout.clone(),
            last_stderr: ctx.last_stderr.clone(),
            last_custom_output: ctx.last_custom_output.clone(),
            last_http_response: ctx.last_http_response.clone(),
            last_db_result: ctx.last_db_result.clone(),
            last_db_row_count: ctx.last_db_row_count,
            last_gate_code: ctx.last_gate_code.clone(),
            last_gate_request_id: ctx.last_gate_request_id.clone(),
            last_gate_recipients: ctx.last_gate_recipients.clone(),
            last_gate_sent_at: ctx.last_gate_sent_at.clone(),
            last_gate_outcome: ctx.last_gate_outcome.clone(),
            last_gate_channel: ctx.last_gate_channel.clone(),
            last_gate_decided_by: ctx.last_gate_decided_by.clone(),
            last_gate_feedback: ctx.last_gate_feedback.clone(),
            last_gate_data: ctx.last_gate_data.clone(),
            last_gate_diff: ctx.last_gate_diff.clone(),
            last_memory: ctx.last_memory.clone(),
            last_rag_context: ctx.last_rag_context.clone(),
            last_git_diff: ctx.last_git_diff.clone(),
            last_judge_reason: ctx.last_judge_reason.clone(),
            last_dispatch_route: ctx.last_dispatch_route.clone(),
            last_dispatch_reason: ctx.last_dispatch_reason.clone(),
            last_email_output: ctx.last_email_output.clone(),
            last_email_from: ctx.last_email_from.clone(),
            last_email_subject: ctx.last_email_subject.clone(),
            last_email_message_id: ctx.last_email_message_id.clone(),
            last_email_attachments: ctx.last_email_attachments.clone(),
            last_exit_code: ctx.last_exit_code,
            last_verdict: ctx.last_verdict.clone(),
            current_item: ctx.current_item.clone(),
            current_item_index: ctx.current_item_index,
            current_item_total: ctx.current_item_total,
        }
    }

    fn hydrate_into(&self, ctx: &mut ExecutionContext) {
        ctx.workspace = self.workspace.clone();
        ctx.node_outputs = self.node_outputs.clone();
        ctx.last_agent_output = self.last_agent_output.clone();
        ctx.last_stdout = self.last_stdout.clone();
        ctx.last_stderr = self.last_stderr.clone();
        ctx.last_custom_output = self.last_custom_output.clone();
        ctx.last_http_response = self.last_http_response.clone();
        ctx.last_db_result = self.last_db_result.clone();
        ctx.last_db_row_count = self.last_db_row_count;
        ctx.last_gate_code = self.last_gate_code.clone();
        ctx.last_gate_request_id = self.last_gate_request_id.clone();
        ctx.last_gate_recipients = self.last_gate_recipients.clone();
        ctx.last_gate_sent_at = self.last_gate_sent_at.clone();
        ctx.last_gate_outcome = self.last_gate_outcome.clone();
        ctx.last_gate_channel = self.last_gate_channel.clone();
        ctx.last_gate_decided_by = self.last_gate_decided_by.clone();
        ctx.last_gate_feedback = self.last_gate_feedback.clone();
        ctx.last_gate_data = self.last_gate_data.clone();
        ctx.last_gate_diff = self.last_gate_diff.clone();
        ctx.last_memory = self.last_memory.clone();
        ctx.last_rag_context = self.last_rag_context.clone();
        ctx.last_git_diff = self.last_git_diff.clone();
        ctx.last_judge_reason = self.last_judge_reason.clone();
        ctx.last_dispatch_route = self.last_dispatch_route.clone();
        ctx.last_dispatch_reason = self.last_dispatch_reason.clone();
        ctx.last_email_output = self.last_email_output.clone();
        ctx.last_email_from = self.last_email_from.clone();
        ctx.last_email_subject = self.last_email_subject.clone();
        ctx.last_email_message_id = self.last_email_message_id.clone();
        ctx.last_email_attachments = self.last_email_attachments.clone();
        ctx.last_exit_code = self.last_exit_code;
        ctx.last_verdict = self.last_verdict.clone();
        ctx.current_item = self.current_item.clone();
        ctx.current_item_index = self.current_item_index;
        ctx.current_item_total = self.current_item_total;
    }
}

pub(super) const LLM_BUDGET_EXHAUSTED: &str = "Global model call limit reached.";

pub(super) struct RunLlmBudget {
    limit: usize,
    remaining: Mutex<usize>,
}

tokio::task_local! {
    pub(super) static RUN_LLM_BUDGET: Arc<RunLlmBudget>;
}

pub(super) fn reserve_run_llm_call() -> Result<(), String> {
    RUN_LLM_BUDGET.try_with(|budget| {
        if budget.limit == 0 {
            return Ok(());
        }
        let mut remaining = budget.remaining.lock().map_err(|_| LLM_BUDGET_EXHAUSTED)?;
        *remaining = remaining.checked_sub(1).ok_or(LLM_BUDGET_EXHAUSTED)?;
        Ok(())
    }).unwrap_or(Ok(())).map_err(str::to_string)
}

/// Calls left in the run-wide model call budget; `None` when the run has no such limit
/// (or when called outside a run). Stored in checkpoints so a resumed run keeps its budget.
pub(super) fn run_llm_budget_remaining() -> Option<u64> {
    RUN_LLM_BUDGET
        .try_with(|budget| (budget.limit > 0).then(|| budget.remaining.lock().map(|r| *r as u64).ok()).flatten())
        .ok()
        .flatten()
}

/// SHA-256 of the graph's canonical JSON. Identifies the exact workflow a run started with.
pub(super) fn graph_fingerprint(graph: &WorkflowGraph) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    let value = serde_json::to_value(graph).map_err(|_| "Cannot fingerprint workflow".to_string())?;
    Ok(Sha256::digest(serde_json::to_vec(&value).map_err(|_| "Cannot fingerprint workflow".to_string())?).into())
}

/// Hands the run's state to the history store so the run can be resumed from this point.
/// Does nothing unless the store is active (see `runstore`).
fn write_checkpoint(
    run_id: &str,
    graph_hash: &str,
    ctx: &ExecutionContext,
    next_node: Option<&str>,
    steps: u32,
    started: tokio::time::Instant,
) {
    let checkpoint = super::types::RunCheckpointRef {
        schema_version: super::types::CHECKPOINT_SCHEMA_VERSION,
        run_id,
        graph_hash,
        next_node,
        steps,
        elapsed_ms: started.elapsed().as_millis() as u64,
        llm_budget_remaining: run_llm_budget_remaining(),
        ctx,
    };
    if let Ok(json) = checkpoint.to_json() {
        crate::runstore::record_checkpoint(run_id, steps, next_node, json);
    }
}

fn reserve_llm_call(ctx: &mut ExecutionContext) -> Result<(), NodeStepOutcome> {
    if ctx.max_llm_calls > 0 && ctx.llm_call_count >= ctx.max_llm_calls {
        return Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Exhausted,
            format!("Run budget reached: {}/{} LLM calls.", ctx.llm_call_count, ctx.max_llm_calls),
        ));
    }
    reserve_run_llm_call().map_err(|message| NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message))?;
    crate::runstore::check_budgets().map_err(|message| NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message))?;
    ctx.llm_call_count += 1;
    Ok(())
}

fn format_duration_ms(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

impl EngineManager {
    pub fn is_running(&self) -> bool {
        self.runs
            .lock()
            .map(|m| !m.is_empty())
            .unwrap_or(false)
    }

    pub fn start_run<F>(
        &self,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_in_tab(None, graph, backend, None, emit)
    }

    pub fn start_run_from<F>(
        &self,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        start_node_id: Option<String>,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_in_tab(None, graph, backend, start_node_id, emit)
    }

    pub fn start_run_in_tab<F>(
        &self,
        tab_id: Option<String>,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        start_node_id: Option<String>,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_inner(tab_id, graph, backend, start_node_id, None, emit)
    }

    /// Continues an interrupted run from its checkpoint in its own tab slot, keeping `run_id`.
    /// The caller has already checked that repeating the checkpoint's next node is acceptable.
    pub fn resume_run_in_tab<F>(
        &self,
        tab_id: Option<String>,
        run_id: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        checkpoint: RunCheckpoint,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_inner(tab_id, graph, backend, None, Some((run_id, checkpoint)), emit)
    }

    fn start_run_inner<F>(
        &self,
        tab_id: Option<String>,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        start_node_id: Option<String>,
        resume: Option<(String, RunCheckpoint)>,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        let tab_key = tab_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".to_string());

        let nodes: HashMap<String, &GraphNode> = graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
        validate_graph_connections(&graph, &nodes)?;
        if start_node_id.as_deref().is_some_and(|id| !id.trim().is_empty() && !nodes.contains_key(id.trim())) {
            return Err("Requested start node does not exist".into());
        }
        let fingerprint = graph_fingerprint(&graph)?;
        let resume_slot = Arc::new(Mutex::new(None));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let gate_slot: GateSlot = Arc::new(Mutex::new(None));

        {
            let mut guard = self
                .runs
                .lock()
                .map_err(|_| "Engine lock poisoned".to_string())?;
            // Cancel only a previous run on this exact tab, leaving all other tabs running in parallel
            let had_active_run = guard.contains_key(&tab_key);
            if let Some(prev) = guard.remove(&tab_key) {
                prev.cancel.store(true, Ordering::SeqCst);
                if let Ok(mut g) = prev.pending_gate.lock() {
                    g.take();
                }
            }
            {
                let mut cache = self.resume.lock().map_err(|_| "Resume cache poisoned")?;
                cache.retain(|_, entry| entry.created.elapsed().as_secs() < 1800);
                if start_node_id.is_some() && !had_active_run {
                    if let Some(entry) = cache.get(&tab_key).filter(|entry| entry.fingerprint == fingerprint) {
                        if let Ok(mut old) = entry.slot.lock() {
                            if let Ok(mut new) = resume_slot.lock() { *new = old.take(); }
                        }
                    }
                }
                if cache.len() >= 16 && !cache.contains_key(&tab_key) {
                    if let Some(key) = cache.iter().min_by_key(|(_, e)| e.created).map(|(k, _)| k.clone()) { cache.remove(&key); }
                }
                cache.insert(tab_key.clone(), ResumeEntry { fingerprint, created: std::time::Instant::now(), slot: resume_slot.clone() });
            }
            guard.insert(
                tab_key.clone(),
                ActiveRun {
                    cancel: cancel_flag.clone(),
                    pending_gate: gate_slot.clone(),
                },
            );
        }


        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let (run_id, checkpoint) = match resume {
            Some((run_id, checkpoint)) => (run_id, Some(checkpoint)),
            None => (format!("run-{now_ms}-{}", crate::headless::generate_random_token()), None),
        };
        let run_id_clone = run_id.clone();
        let llama = self.llama.clone();
        let runs_map = self.runs.clone();
        let cancel_for_cleanup = cancel_flag.clone();

        // Prepare live log file in %LOCALAPPDATA%/loors/logs/latest.log
        let log_file = open_run_log_file(&run_id, checkpoint.is_some());

        let task = async move {
            struct CleanupRun {
                runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
                tab_key: String,
                cancel: Arc<AtomicBool>,
            }
            impl Drop for CleanupRun {
                fn drop(&mut self) {
                    if let Ok(mut m) = self.runs.lock() {
                        let is_same = m
                            .get(&self.tab_key)
                            .map(|r| Arc::ptr_eq(&r.cancel, &self.cancel))
                            .unwrap_or(false);
                        if is_same {
                            m.remove(&self.tab_key);
                        }
                    }
                }
            }
            let _guard = CleanupRun {
                runs: runs_map,
                tab_key,
                cancel: cancel_for_cleanup,
            };
            let log_file_arc = Arc::new(Mutex::new(log_file));
            let emitter: EventEmitter = Arc::new(move |ev| {
                write_event_to_log(&log_file_arc, &ev);
                crate::runstore::record_event(&ev);
                emit(ev);
            });
            execute_graph_inner(
                run_id_clone,
                graph,
                backend,
                llama,
                gate_slot,
                cancel_flag,
                emitter,
                0,
                start_node_id,
                Some(resume_slot),
                checkpoint,
            )
            .await;
        };
        // Work spawned by a test keeps using the run history that test installed.
        #[cfg(test)]
        let task = {
            let store = crate::runstore::current_override();
            async move {
                match store {
                    Some(store) => crate::runstore::with_store(store, task).await,
                    None => task.await,
                }
            }
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(task);
        } else {
            #[cfg(feature = "desktop")]
            {
                tauri::async_runtime::spawn(task);
            }
            #[cfg(not(feature = "desktop"))]
            {
                std::thread::spawn(move || {
                    if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        rt.block_on(task);
                    }
                });
            }
        }

        Ok(run_id)
    }

    pub fn stop_run(&self) -> Result<(), String> {
        self.stop_run_for(None)
    }

    pub fn stop_run_for(&self, tab_id: Option<&str>) -> Result<(), String> {
        let mut guard = self
            .runs
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?;
        if let Some(tid) = tab_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(run) = guard.remove(tid) {
                run.cancel.store(true, Ordering::SeqCst);
                if let Ok(mut gate) = run.pending_gate.lock() {
                    gate.take();
                }
            }
        } else {
            for (_, run) in guard.drain() {
                run.cancel.store(true, Ordering::SeqCst);
                if let Ok(mut gate) = run.pending_gate.lock() {
                    gate.take();
                }
            }
        }
        Ok(())
    }

    pub fn resolve_human_gate(&self, decision: HumanDecision) -> Result<(), String> {
        self.resolve_human_gate_for(None, decision)
    }

    pub fn resolve_human_gate_for(
        &self,
        tab_id: Option<&str>,
        mut decision: HumanDecision,
    ) -> Result<(), String> {
        if !decision.approved {
            decision.data = None;
        }
        super::gate_form::authorize_decision(&decision)?;
        let guard = self
            .runs
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?;
        if let Some(tid) = tab_id.map(str::trim).filter(|s| !s.is_empty()) {
            let Some(run) = guard.get(tid) else {
                return Err("No Human Gate is waiting for a response in this tab.".to_string());
            };
            let mut gate = run
                .pending_gate
                .lock()
                .map_err(|_| "Gate lock poisoned".to_string())?;
            if gate.as_ref().map(|(id, _)| id.as_str()) != Some(decision.request_id.as_str()) { return Err("Human Gate request mismatch".into()); }
            let Some((_, tx)) = gate.take() else {
                return Err("No Human Gate is waiting for a response.".to_string());
            };
            return tx
                .send(decision)
                .map_err(|_| "El Human Gate ya no estaba activo.".to_string());
        }
        if guard.len() != 1 {
            return Err("Human Gate requires an explicit tab when multiple workflows are active".into());
        }
        for run in guard.values() {
            if let Ok(mut gate) = run.pending_gate.lock() {
                if gate.as_ref().map(|(id, _)| id.as_str()) != Some(decision.request_id.as_str()) { continue; }
                if let Some((_, tx)) = gate.take() {
                    return tx.send(decision).map_err(|_| "Human Gate is no longer active".into());
                }
            }
        }
        Err("No Human Gate is waiting for a response.".to_string())
    }
}

#[allow(dead_code)]
pub async fn execute_graph(
    run_id: String,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    gate_slot: GateSlot,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
) -> RunOutcomeKind {
    execute_graph_with_depth(run_id, graph, backend, llama, gate_slot, cancel, emit, 0, None, None).await
}

/// Continues an interrupted run from `checkpoint`, keeping its `run_id`. The caller must pass the
/// graph the run started with (its hash is in the checkpoint) and decide whether repeating the
/// checkpoint's next node is acceptable (see `engine::resume`).
#[allow(clippy::too_many_arguments)]
pub fn resume_graph(
    run_id: String,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    gate_slot: GateSlot,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
    checkpoint: RunCheckpoint,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> {
    execute_graph_inner(run_id, graph, backend, llama, gate_slot, cancel, emit, 0, None, None, Some(checkpoint))
}

#[allow(clippy::too_many_arguments)]
fn execute_graph_with_depth(
    run_id: String,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    gate_slot: GateSlot,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
    depth: u8,
    start_node_id: Option<String>,
    resume_slot: Option<ResumeSlot>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> {
    execute_graph_inner(run_id, graph, backend, llama, gate_slot, cancel, emit, depth, start_node_id, resume_slot, None)
}

#[allow(clippy::too_many_arguments)]
fn execute_graph_inner(
    run_id: String,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    gate_slot: GateSlot,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
    depth: u8,
    start_node_id: Option<String>,
    resume_slot: Option<ResumeSlot>,
    checkpoint: Option<RunCheckpoint>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> {
    let root_budget = (depth == 0).then(|| {
        let limit = graph.nodes.iter()
            .find(|node| matches!(node.data.kind.as_str(), "task_input" | "trigger"))
            .map_or(0, |node| config_u64(node, "maxLlmCalls", 0) as usize);
        // A resumed run keeps the calls it had left, so a restart cannot be used to reset the budget.
        let remaining = checkpoint
            .as_ref()
            .and_then(|cp| cp.llm_budget_remaining)
            .map_or(limit, |left| (left as usize).min(limit));
        Arc::new(RunLlmBudget { limit, remaining: Mutex::new(remaining) })
    });
    let usage_run_id = run_id.clone();
    // Files the run should keep (entry node `artifacts`), collected once it ends.
    let keep_files = (depth == 0)
        .then(|| {
            let entry = graph.nodes.iter().find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))?;
            let patterns = super::artifacts::parse_patterns(&config_str(entry, "artifacts", ""));
            (!patterns.is_empty()).then(|| (patterns, config_str(entry, "workspace", "."), run_id.clone(), std::time::SystemTime::now()))
        })
        .flatten();
    // Shared research state (see `research_store`): one store per run or campaign, found by
    // every node and branch of the run, wherever its worktree is.
    let research = (depth == 0)
        .then(|| {
            let entry = graph.nodes.iter().find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))?;
            let dir = super::research_store::campaign_dir(
                &config_str(entry, "workspace", "."),
                &config_str(entry, "researchCampaign", ""),
                &run_id,
            );
            Some(Arc::new(super::research_store::Store::new(dir)))
        })
        .flatten();
    let run_inner = async move {
    let _live_guard = if depth == 0 {
        if let Ok(mut queues) = live_instructions_queue().lock() {
            queues.insert(run_id.clone(), Arc::new(Mutex::new(Vec::new())));
        }
        Some(LiveQueueGuard(run_id.clone()))
    } else { None };
    match &checkpoint {
        Some(cp) => emit(EngineEvent::RunResumed {
            run_id: run_id.clone(),
            workflow_name: graph.name.clone(),
            from_node: cp.next_node.clone(),
            step: cp.steps,
        }),
        None => emit(EngineEvent::RunStarted {
            run_id: run_id.clone(),
            workflow_name: graph.name.clone(),
        }),
    }

    let node_map: HashMap<String, &GraphNode> =
        graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
    if let Err(summary) = validate_graph_connections(&graph, &node_map) {
        emit(EngineEvent::RunFinished {
            run_id,
            outcome: RunOutcomeKind::Failed,
            total_iterations: 0,
            summary,
        });
        return RunOutcomeKind::Failed;
    }

    let requested_start = start_node_id
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|id| node_map.get(id).copied());

    if start_node_id.as_deref().is_some_and(|id| !id.trim().is_empty()) && requested_start.is_none() {
        emit(EngineEvent::RunFinished { run_id, outcome: RunOutcomeKind::Failed, total_iterations: 0, summary: "Requested start node does not exist".into() });
        return RunOutcomeKind::Failed;
    }
    let start_node = if let Some(cp) = &checkpoint {
        cp.next_node.as_deref().and_then(|id| node_map.get(id).copied())
    } else {
        requested_start
            .or_else(|| graph.nodes.iter().find(|n| n.data.kind == "trigger"))
            .or_else(|| graph.nodes.iter().find(|n| n.data.kind == "task_input"))
            .or_else(|| graph.nodes.first())
    };

    let Some(start) = start_node else {
        emit(EngineEvent::RunFinished {
            run_id,
            outcome: RunOutcomeKind::Failed,
            total_iterations: 0,
            summary: if checkpoint.is_some() {
                "The checkpoint points at a node that does not exist in the graph.".to_string()
            } else {
                "The graph has no nodes.".to_string()
            },
        });
        return RunOutcomeKind::Failed;
    };

    let mut ctx = match &checkpoint {
        Some(cp) => cp.ctx.clone(),
        None => ExecutionContext { iteration: 1, ..Default::default() },
    };
    if checkpoint.is_some() && !ctx.workspace.is_empty() && !Path::new(&ctx.workspace).is_dir() {
        emit(EngineEvent::RunFinished {
            run_id,
            outcome: RunOutcomeKind::Failed,
            total_iterations: ctx.iteration,
            summary: "The working folder of the interrupted run is no longer available.".into(),
        });
        return RunOutcomeKind::Failed;
    }

    // Read global run budget from task_input or trigger node (a resumed run already carries it)
    if let Some(entry_node) = graph
        .nodes
        .iter()
        .find(|n| (n.data.kind == "task_input" || n.data.kind == "trigger") && checkpoint.is_none())
    {
        ctx.max_llm_calls = config_u64(entry_node, "maxLlmCalls", 0) as usize;
        let explicit_secs = config_u64(entry_node, "maxRunSeconds", 0);
        ctx.max_run_secs = if explicit_secs > 0 {
            explicit_secs
        } else {
            config_u64(entry_node, "maxRunMinutes", 0).saturating_mul(60)
        };
        if requested_start.is_some() {
            ctx.branch_index = config_u64(entry_node, "branchIndex", 0) as usize;
            ctx.branch_total = config_u64(entry_node, "branchTotal", 0) as usize;
            ctx.variant = config_str(entry_node, "variant", "");
            ctx.workspace = config_str(entry_node, "workspace", ".");
            let p = config_str(entry_node, "prompt", "");
            if !p.is_empty() {
                ctx.initial_prompt = p.clone();
                ctx.current_prompt = p;
            }
        }
    }

    if requested_start.is_some() {
        if let Some(slot) = &resume_slot {
            if let Ok(snapshot) = slot.lock() {
                if let Some(snapshot) = snapshot.as_ref() {
                    if !snapshot.workspace.is_empty() && !Path::new(&snapshot.workspace).is_dir() {
                        emit(EngineEvent::RunFinished {
                            run_id,
                            outcome: RunOutcomeKind::Failed,
                            total_iterations: 0,
                            summary: "The saved working folder is no longer available.".into(),
                        });
                        return RunOutcomeKind::Failed;
                    }
                    snapshot.hydrate_into(&mut ctx);
                }
            }
        }
    }

    // A resumed run keeps counting the time it had already used, so a restart does not reset `maxRunSeconds`.
    let run_started = {
        let now = tokio::time::Instant::now();
        checkpoint
            .as_ref()
            .and_then(|cp| now.checked_sub(std::time::Duration::from_millis(cp.elapsed_ms)))
            .unwrap_or(now)
    };
    let run_deadline = (ctx.max_run_secs > 0)
        .then(|| run_started.checked_add(std::time::Duration::from_secs(ctx.max_run_secs)))
        .flatten();
    let mut current_id: Option<String> = Some(start.id.clone());
    let mut safety_steps: u32 = checkpoint.as_ref().map_or(0, |cp| cp.steps);

    // Only top-level runs are checkpointed: a sub-harness or a worker re-runs with its parent.
    let checkpoint_hash: Option<String> = if depth == 0 && crate::runstore::enabled() {
        match (graph_fingerprint(&graph), serde_json::to_string(&graph)) {
            (Ok(hash), Ok(json)) => {
                let hash = hex::encode(hash);
                crate::runstore::record_graph(&run_id, &hash, json);
                write_checkpoint(&run_id, &hash, &ctx, Some(&start.id), safety_steps, run_started);
                Some(hash)
            }
            _ => None,
        }
    } else {
        None
    };

    while let Some(node_id) = current_id {
        if cancel.load(Ordering::SeqCst) {
            emit(EngineEvent::RunFinished {
                run_id,
                outcome: RunOutcomeKind::Cancelled,
                total_iterations: ctx.iteration,
                summary: "Run stopped by the user.".to_string(),
            });
            return RunOutcomeKind::Cancelled;
        }

        if ctx.max_run_secs > 0 && run_started.elapsed().as_secs() >= ctx.max_run_secs {
            let mins = ctx.max_run_secs / 60;
            let msg = format!("Run budget timeout reached ({mins} min).");
            emit(EngineEvent::RunFinished {
                run_id,
                outcome: RunOutcomeKind::Exhausted,
                total_iterations: ctx.iteration,
                summary: msg,
            });
            return RunOutcomeKind::Exhausted;
        }

        safety_steps += 1;
        if safety_steps > MAX_SAFETY_STEPS {
            emit(EngineEvent::RunFinished {
                run_id,
                outcome: RunOutcomeKind::Failed,
                total_iterations: ctx.iteration,
                summary: format!(
                    "Safety limit reached ({MAX_SAFETY_STEPS} steps). Use a Loop Guard node to control cycles."
                ),
            });
            return RunOutcomeKind::Failed;
        }

        let Some(node) = node_map.get(&node_id).copied() else {
            emit(EngineEvent::RunFinished {
                run_id,
                outcome: RunOutcomeKind::Failed,
                total_iterations: ctx.iteration,
                summary: format!("Nodo no encontrado: {node_id}"),
            });
            return RunOutcomeKind::Failed;
        };

        emit(EngineEvent::NodeStatus {
            run_id: run_id.clone(),
            node_id: node.id.clone(),
            status: NodeStatusKind::Running,
            iteration: ctx.iteration,
            message: None,
        });

        crate::runstore::set_current_node(&node.id);
        let step_iteration = ctx.iteration;
        let node_started = std::time::Instant::now();
        let step = run_node(
            &run_id,
            node,
            &graph,
            &node_map,
            &backend,
            &llama,
            &gate_slot,
            depth,
            &mut ctx,
            &cancel,
            &emit,
        );
        let step_result = if let Some(run_deadline) = run_deadline {
            match tokio::time::timeout_at(run_deadline, step).await {
                Ok(result) => result,
                Err(_) => {
                    if let Ok(mut gate) = gate_slot.lock() {
                        gate.take();
                    }
                    NodeStepOutcome::Finish(
                        RunOutcomeKind::Exhausted,
                        "Run budget timeout reached.".into(),
                    )
                }
            }
        } else {
            step.await
        };
        let elapsed_label = format_duration_ms(node_started.elapsed().as_millis());

        // A node that fails but has an `error` edge hands the failure to that branch, so one
        // bad item in a loop does not end the whole run. Budget exhaustion and cancellation still end it.
        let step_result = match step_result {
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, message)
                if find_next_node(&graph.edges, &node.id, "error").is_some() =>
            {
                ctx.last_stderr = message;
                NodeStepOutcome::Continue("error".to_string())
            }
            // An agent whose final answer was cut off is a failure of that item, not of the run.
            // Only that explicit local outcome is routed: every run-wide budget or timeout
            // exhaustion (LLM calls, tokens, time) keeps ending the run.
            NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message)
                if message == AGENT_SYNTHESIS_TRUNCATED
                    && find_next_node(&graph.edges, &node.id, "error").is_some() =>
            {
                ctx.last_stderr = message;
                NodeStepOutcome::Continue("error".to_string())
            }
            other => other,
        };

        match step_result {
            NodeStepOutcome::Continue(out_port) => {
                record_node_output(&mut ctx, node);
                let value = match node.data.kind.as_str() {
                    "agent" => Some(("response", ctx.last_agent_output.as_str())),
                    "shell" => Some(("stderr", ctx.last_stderr.as_str())),
                    "email" => Some((out_port.as_str(), ctx.last_email_output.as_str())),
                    "data_transform" | "llm_dispatcher" | "compare_documents" => ctx.node_outputs.get(&node.id).map(|value| (out_port.as_str(), value.as_str())),
                    "create_excel" | "create_csv" | "create_word" | "create_pdf" | "read_document" => {
                        ctx.node_outputs.get(&node.id).map(|value| ("exec", value.as_str()))
                    }
                    _ => None,
                };
                const PREVIEW_CHARS: usize = 2000;
                let (value_preview, value_truncated) = value.map_or((None, false), |(_, text)| {
                    let mut chars = text.chars();
                    let preview = chars.by_ref().take(PREVIEW_CHARS).collect();
                    (Some(preview), chars.next().is_some())
                });
                emit(EngineEvent::NodeResult {
                    run_id: run_id.clone(),
                    node_id: node.id.clone(),
                    status: NodeStatusKind::Success,
                    iteration: step_iteration,
                    step: safety_steps,
                    out_port: Some(out_port.clone()),
                    value_port: value.map(|(port, _)| port.into()),
                    value_preview,
                    value_truncated,
                });
                emit(EngineEvent::NodeStatus {
                    run_id: run_id.clone(),
                    node_id: node.id.clone(),
                    status: NodeStatusKind::Success,
                    iteration: ctx.iteration,
                    message: Some(elapsed_label),
                });
                if !cancel.load(Ordering::SeqCst) {
                    if let Some(slot) = &resume_slot {
                        if let Ok(mut saved) = slot.lock() {
                            let size = ctx.node_outputs.iter().fold(0usize, |n,(k,v)| n.saturating_add(k.len()).saturating_add(v.len()));
                            let extra = [&ctx.workspace,&ctx.last_agent_output,&ctx.last_stdout,&ctx.last_stderr,&ctx.last_custom_output,&ctx.last_http_response,&ctx.last_memory,&ctx.last_rag_context,&ctx.last_git_diff,&ctx.last_judge_reason,&ctx.current_item].iter().fold(0usize, |n,v| n.saturating_add(v.len()));
                            *saved = if size.saturating_add(extra) <= 4 * 1024 * 1024 { Some(LastRunSnapshot::from_ctx(&ctx)) } else { None };
                        }
                    }
                }
                current_id = find_next_node(&graph.edges, &node.id, &out_port);
                if let Some(hash) = &checkpoint_hash {
                    write_checkpoint(&run_id, hash, &ctx, current_id.as_deref(), safety_steps, run_started);
                }
            }
            NodeStepOutcome::Finish(outcome, summary) => {
                let node_status = match outcome {
                    RunOutcomeKind::Completed => NodeStatusKind::Success,
                    RunOutcomeKind::Exhausted => NodeStatusKind::Paused,
                    RunOutcomeKind::Failed | RunOutcomeKind::Cancelled => NodeStatusKind::Error,
                };
                emit(EngineEvent::NodeResult {
                    run_id: run_id.clone(),
                    node_id: node.id.clone(),
                    status: node_status.clone(),
                    iteration: step_iteration,
                    step: safety_steps,
                    out_port: None,
                    value_port: None,
                    value_preview: None,
                    value_truncated: false,
                });
                emit(EngineEvent::NodeStatus {
                    run_id: run_id.clone(),
                    node_id: node.id.clone(),
                    status: node_status,
                    iteration: ctx.iteration,
                    message: Some(summary.clone()),
                });
                emit(EngineEvent::RunFinished {
                    run_id,
                    outcome: outcome.clone(),
                    total_iterations: ctx.iteration,
                    summary,
                });
                return outcome;
            }
        }
    }

    emit(EngineEvent::RunFinished {
        run_id,
        outcome: RunOutcomeKind::Completed,
        total_iterations: ctx.iteration,
        summary: format!("Flow finished in {} iteration(s).", ctx.iteration),
    });
    RunOutcomeKind::Completed
    };
    let run = async move {
        let outcome = run_inner.await;
        if let Some((patterns, workspace, id, since)) = keep_files {
            let base = super::artifacts::base();
            let kept = tokio::task::spawn_blocking(move || super::artifacts::collect(&base, &id, &workspace, &patterns, since)).await;
            if let Ok(Err(err)) = kept {
                eprintln!("[artifacts] {err}");
            }
        }
        outcome
    };
    // Kernel sessions (see `kernel`): one set per run, shared by its branches, killed with the run.
    let run: std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> = if depth == 0 {
        Box::pin(super::kernel::scope(super::kernel::Sessions::new(), run))
    } else {
        Box::pin(run)
    };
    let run: std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> = match research {
        Some(store) => Box::pin(super::research_store::scope(store, run)),
        None => Box::pin(run),
    };
    match root_budget {
        Some(budget) => Box::pin(RUN_LLM_BUDGET.scope(budget, crate::runstore::with_run_scope(usage_run_id, run))),
        None => run,
    }
}

enum NodeStepOutcome {
    Continue(String),
    Finish(RunOutcomeKind, String),
}

#[allow(clippy::too_many_arguments)]
/// Runs one node, unless a test or rehearsal policy (see `engine::effects`) answers for it.
#[allow(clippy::too_many_arguments)]
async fn run_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    depth: u8,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
) -> NodeStepOutcome {
    match super::effects::before(node, ctx) {
        Some(super::effects::Intercept::Port(port)) => {
            emit(EngineEvent::NodeLog {
                run_id: run_id.to_string(),
                node_id: node.id.clone(),
                node_title: node.data.title.clone(),
                iteration: ctx.iteration,
                stream: LogStreamKind::System,
                text: format!("[test] '{}' answered by a fixture ({port}).", node.data.title),
            });
            return NodeStepOutcome::Continue(port);
        }
        Some(super::effects::Intercept::Fail(reason)) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, reason),
        None => {}
    }
    let outcome = run_node_live(run_id, node, graph, node_map, backend, llama, gate_slot, depth, ctx, cancel, emit).await;
    if let NodeStepOutcome::Continue(port) = &outcome {
        super::effects::after(node, ctx, Some(port));
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn run_node_live(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    depth: u8,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
) -> NodeStepOutcome {
    let log = |iteration: u32, stream: LogStreamKind, text: String| {
        emit(EngineEvent::NodeLog {
            run_id: run_id.to_string(),
            node_id: node.id.clone(),
            node_title: node.data.title.clone(),
            iteration,
            stream,
            text,
        });
    };

    if let Err(reason) = isolated_workflow_node_policy(node) {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, reason);
    }

    match node.data.kind.as_str() {
        "trigger" => {
            let trigger_type = config_str(node, "triggerType", "webhook");
            let ws = config_str(node, "workspace", "");
            if !ws.trim().is_empty() && (ctx.workspace.trim().is_empty() || ctx.workspace == ".") {
                ctx.workspace = ws.trim().to_string();
            }
            let payload = config_str(node, "payloadTemplate", "");
            if !payload.trim().is_empty() && ctx.initial_prompt.is_empty() {
                ctx.initial_prompt = payload.clone();
                ctx.current_prompt = payload.clone();
            }
            let e_from = config_str(node, "lastEmailFrom", "");
            if !e_from.is_empty() { ctx.last_email_from = e_from; }
            let e_subj = config_str(node, "lastEmailSubject", "");
            if !e_subj.is_empty() { ctx.last_email_subject = e_subj; }
            let e_mid = config_str(node, "lastEmailMessageId", "");
            if !e_mid.is_empty() { ctx.last_email_message_id = e_mid; }
            let e_att = config_str(node, "lastEmailAttachments", "");
            if !e_att.is_empty() { ctx.last_email_attachments = e_att; }
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!("Trigger ({trigger_type}) disparado."),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }

        "task_input" => {
            let workspace = config_str(node, "workspace", ".");
            let prompt = config_str(node, "prompt", "");
            ctx.workspace = workspace.clone();
            let merged_prompt = if !ctx.initial_prompt.is_empty() && ctx.initial_prompt != prompt {
                format!("{prompt}\n\n{}", ctx.initial_prompt)
            } else {
                prompt.clone()
            };
            if merged_prompt.trim().is_empty()
                && node
                    .data
                    .config
                    .get("requirePrompt")
                    .and_then(|value| value.as_bool())
                    == Some(true)
            {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    "Introduce el encargo en el nodo de entrada.".to_string(),
                );
            }
            ctx.initial_prompt = merged_prompt.clone();
            ctx.current_prompt = merged_prompt;
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!("Workspace: {workspace} | Prompt: {prompt}"),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }

        "workspace" => {
            let raw_path = config_str(node, "path", "");
            let rendered = ctx.render_template(raw_path.trim());
            let iter = ctx.iteration;
            if rendered.trim().is_empty() {
                let msg = "Nodo Workspace sin carpeta configurada.".to_string();
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }
            ctx.workspace = rendered.trim().to_string();
            log(
                iter,
                LogStreamKind::System,
                format!("📁 Workspace activo cambiado a: {}", ctx.workspace),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }

        "agent" => {
            let connected_model = find_connected_model_node(graph, node_map, &node.id);
            let installed_runtime = find_installed_binary(backend.clone());
            let iter = ctx.iteration;
            let node_ws = effective_workspace(graph, node_map, node, ctx);

            if let Some(model_node) = connected_model {
                let model_path = config_str(model_node, "modelPath", "");
                let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
                if is_cloud || (installed_runtime.is_some() && Path::new(&model_path).exists()) {
                    let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
                    let (load_cfg_opt, model_profile, context_size, has_mmproj, rt_version) =
                        if is_cloud {
                            let prof = crate::inference::ModelTuningProfile::default();
                            (None, prof, if raw_ctx > 0 { raw_ctx } else { 128_000 }, true, "Cloud API".to_string())
                        } else {
                            let rt = installed_runtime.unwrap();
                            let (cfg, prof) = resolve_load_config_with_profile(
                                rt.binary_path,
                                &model_path,
                                if raw_ctx > 0 { Some(raw_ctx) } else { None },
                                opt_config_str(model_node, "mmprojPath"),
                            );
                            let ctx_sz = cfg.context_size;
                            let mm = cfg.mmproj_path.is_some();
                            (Some(cfg), prof, ctx_sz, mm, rt.version)
                        };
                    let temperature = config_f32(model_node, "temperature", model_profile.temperature);
                    let top_p = Some(config_f32(model_node, "topP", model_profile.top_p));
                    let max_tokens_raw = config_u64(model_node, "maxTokens", 0) as u32;
                    let max_tokens = if max_tokens_raw > 0 {
                        Some(max_tokens_raw)
                    } else if !is_cloud && model_profile.max_tokens > 0 {
                        Some(model_profile.max_tokens)
                    } else {
                        None
                    };
                    let min_p = Some(model_profile.min_p);
                    let repeat_penalty = Some(model_profile.repeat_penalty);
                    let seed = Some(model_profile.seed);
                    let mut system_prompt = ctx.render_template(&config_str(
                        node,
                        "systemPrompt",
                        "Eres un ingeniero de software experto.",
                    ));
                    let raw_max_steps = config_u64(node, "maxSteps", 0) as usize;
                    let auto_steps = raw_max_steps == 0;
                    let max_steps = if auto_steps { 10_000 } else { raw_max_steps };
                    let mut enabled_tools = config_str_list(node, "tools");
                    let isolated_mode = crate::tools::commands::isolated_tools_required();
                    if isolated_mode {
                        let allowed_dir = std::env::var_os("LOORS_ISOLATED_WORKSPACE")
                            .filter(|v| !v.is_empty())
                            .map(std::path::PathBuf::from)
                            .ok_or_else(|| {
                                "LOORS_ISOLATED_WORKSPACE is required in isolated workflow mode"
                                    .to_string()
                            });
                        let checked = allowed_dir.and_then(|allowed_path| {
                            let ws_canon = std::fs::canonicalize(&node_ws)
                                .map_err(|_| "Agent workspace directory is unavailable".to_string())?;
                            let allowed_canon = std::fs::canonicalize(&allowed_path)
                                .map_err(|_| "LOORS_ISOLATED_WORKSPACE is unavailable".to_string())?;
                            isolated_workflow_workspace(&ws_canon, &allowed_canon)
                        });
                        if let Err(err) = checked {
                            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                        }
                        enabled_tools.retain(|tool| isolated_agent_tool_allowed(tool));
                    }

                    // 1. Load connected Skill nodes (inject vs on_demand)
                    let skill_nodes = if isolated_mode {
                        Vec::new()
                    } else {
                        find_connected_nodes_by_handle(graph, node_map, &node.id, "skill_ref")
                    };
                    let mut on_demand_skills: HashMap<String, LoadedSkill> = HashMap::new();
                    for sn in skill_nodes {
                        let mode = config_str(sn, "mode", "inject");
                        let skill_path = config_str(sn, "skillPath", "");
                        let inline_body = config_str(sn, "inlineInstructions", "");
                        let loaded = if !skill_path.trim().is_empty() && Path::new(&skill_path).exists() {
                            load_skill_file(Path::new(&skill_path)).ok()
                        } else if !inline_body.trim().is_empty() {
                            Some(LoadedSkill {
                                name: sn.data.title.clone(),
                                description: config_str(sn, "description", "Skill inline"),
                                body: inline_body,
                                path: "inline".to_string(),
                            })
                        } else {
                            None
                        };

                        if let Some(sk) = loaded {
                            if mode == "on_demand" {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    format!("Skill '{}' registrada (on_demand).", sk.name),
                                );
                                system_prompt.push_str(&format!(
                                    "\n\n[Skill disponible bajo demanda: '{}' — {} (usa load_skill para leerla)]",
                                    sk.name, sk.description
                                ));
                                on_demand_skills.insert(sk.name.clone(), sk);
                            } else {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    format!("Skill '{}' inyectada en el system prompt.", sk.name),
                                );
                                system_prompt.push_str(&format!(
                                    "\n\n### Skill: {}\n{}\n",
                                    sk.name, sk.body
                                ));
                            }
                        }
                    }

                    // 2. Connect plugged MCP Server nodes (stdio JSON-RPC 2.0)
                    let mcp_nodes = if isolated_mode {
                        Vec::new()
                    } else {
                        find_connected_nodes_by_handle(graph, node_map, &node.id, "mcp_ref")
                    };
                    let mut mcp_sessions: Vec<McpSession> = Vec::new();
                    let mut mcp_routes: HashMap<String, (usize, String)> = HashMap::new();
                    let mut tool_defs = tool_definitions(&enabled_tools);

                    if !on_demand_skills.is_empty() {
                        tool_defs.push(serde_json::json!({
                            "type": "function",
                            "function": {
                                "name": "load_skill",
                                "description": "Carga las instrucciones completas de una skill disponible bajo demanda.",
                                "parameters": {
                                    "type": "object",
                                    "properties": {
                                        "name": { "type": "string", "description": "Nombre exacto de la skill" }
                                    },
                                    "required": ["name"]
                                }
                            }
                        }));
                    }

                    // Connected Knowledge / RAG nodes (via knowledge_ref handle)
                    let knowledge_nodes = if isolated_mode {
                        Vec::new()
                    } else {
                        find_connected_nodes_by_handle(
                            graph,
                            node_map,
                            &node.id,
                            "knowledge_ref",
                        )
                    };
                    let mut knowledge_index: Option<KnowledgeIndex> = None;
                    let mut knowledge_max_chars: usize = 6000;
                    let mut knowledge_top_k: usize = 5;
                    let mut knowledge_ws = String::new();
                    let mut knowledge_embedding_model = String::new();
                    if let Some(kn) = knowledge_nodes.first() {
                        let k_ws = effective_workspace(graph, node_map, kn, ctx);
                        let k_sub = config_str(kn, "subpath", "");
                        knowledge_top_k = config_u64(kn, "topK", 5) as usize;
                        knowledge_max_chars = config_u64(kn, "maxChars", 6000) as usize;
                        knowledge_ws = k_ws.clone();
                        knowledge_embedding_model = config_str(kn, "embeddingModel", "");
                        match build_or_update_index(&k_ws, &k_sub) {
                            Ok((idx, stats)) => {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    format!(
                                        "Knowledge / RAG conectado ({} archivos, {} chunks, {} reindexados) -> herramientas search_knowledge y knowledge_tree activas.",
                                        stats.total_files, stats.total_chunks, stats.reindexed_files
                                    ),
                                );
                                knowledge_index = Some(idx);
                                system_prompt.push_str(
                                    "\n\n[Base de conocimiento RAG / Árbol conectada]\nTienes disponibles `search_knowledge(query, top_k)` para buscar fragmentos relevantes por BM25 y `knowledge_tree(path)` para ver el mapa compacto de archivos y símbolos. Úsalas primero para ahorrar contexto.",
                                );
                                tool_defs.push(serde_json::json!({
                                    "type": "function",
                                    "function": {
                                        "name": "search_knowledge",
                                        "description": "Busca fragmentos de código o documentación relevantes en el índice RAG local (BM25).",
                                        "parameters": {
                                            "type": "object",
                                            "properties": {
                                                "query": { "type": "string", "description": "Consulta técnica, símbolo o concepto a buscar" },
                                                "top_k": { "type": "integer", "description": "Número máximo de fragmentos (por defecto 5)" }
                                            },
                                            "required": ["query"]
                                        }
                                    }
                                }));
                                tool_defs.push(serde_json::json!({
                                    "type": "function",
                                    "function": {
                                        "name": "knowledge_tree",
                                        "description": "Devuelve el árbol de conocimiento compacto (archivos y símbolos principales) del repositorio o subcarpeta.",
                                        "parameters": {
                                            "type": "object",
                                            "properties": {
                                                "path": { "type": "string", "description": "Subcarpeta opcional para filtrar el árbol" }
                                            }
                                        }
                                    }
                                }));
                            }
                            Err(err) => {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("No se pudo inicializar Knowledge / RAG: {err}"),
                                );
                            }
                        }
                    }

                    for mn in mcp_nodes {
                        let mcp_cfg = mcp_config_from_node(mn);
                        log(
                            iter,
                            LogStreamKind::System,
                            format!(
                                "Conectando servidor MCP '{}'...",
                                mcp_cfg.name
                            ),
                        );
                        match McpSession::connect(&mcp_cfg, &node_ws).await {
                            Ok(mut session) => {
                                match session.list_tools(&mcp_cfg.allowed_tools).await {
                                    Ok(tools) => {
                                        let session_idx = mcp_sessions.len();
                                        let count = tools.len();
                                        for t in tools {
                                            let prefixed = mcp_prefixed_tool_name(
                                                &session.server_name,
                                                &t.name,
                                            );
                                            if mcp_routes.contains_key(&prefixed) || tool_defs.iter().any(|d| d["function"]["name"].as_str() == Some(prefixed.as_str())) { continue; }
                                            tool_defs.push(serde_json::json!({
                                                "type": "function",
                                                "function": {
                                                    "name": prefixed,
                                                    "description": format!("[MCP:{}] {}", session.server_name, t.description),
                                                    "parameters": t.input_schema
                                                }
                                            }));
                                            mcp_routes.insert(prefixed, (session_idx, t.name));
                                        }
                                        log(
                                            iter,
                                            LogStreamKind::System,
                                            format!(
                                                "MCP '{}' conectado ({count} tools disponibles).",
                                                session.server_name
                                            ),
                                        );
                                        mcp_sessions.push(session);
                                    }
                                    Err(err) => {
                                        log(iter, LogStreamKind::Stderr, err);
                                    }
                                }
                            }
                            Err(err) => {
                                log(iter, LogStreamKind::Stderr, err);
                            }
                        }
                    }

                    let model_short = if is_cloud {
                        crate::inference::cloud::parse_cloud_model(&model_path)
                            .map(|(p, m)| format!("{p}/{m}"))
                            .unwrap_or_else(|| model_path.clone())
                    } else {
                        Path::new(&model_path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&model_path)
                            .to_string()
                    };

                    let runtime_lease = if let Some(load_cfg) = load_cfg_opt {
                        emit(EngineEvent::NodeStatus {
                            run_id: run_id.to_string(),
                            node_id: node.id.clone(),
                            status: NodeStatusKind::Running,
                            iteration: iter,
                            message: Some(format!("Cargando {model_short}...")),
                        });
                        log(
                            iter,
                            LogStreamKind::System,
                            format!(
                                "Cargando modelo GGUF '{}' en llama.cpp ({})...",
                                model_short, rt_version
                            ),
                        );

                        match llama.lease_for_request(load_cfg, Some(cancel)).await {
                            Ok(lease) => {
                                emit(EngineEvent::ModelState {
                                    loaded: true,
                                    model_name: Some(model_short.clone()),
                                    context_size: Some(context_size),
                                });
                                Some(lease)
                            }
                            Err(err) if err == "__CANCELLED__" => {
                                return NodeStepOutcome::Finish(
                                    RunOutcomeKind::Cancelled,
                                    "Run stopped immediately by the user.".to_string(),
                                );
                            }
                            Err(err) => {
                                log(iter, LogStreamKind::Stderr, err.clone());
                                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                            }
                        }
                    } else {
                        emit(EngineEvent::ModelState {
                            loaded: true,
                            model_name: Some(model_short.clone()),
                            context_size: Some(context_size),
                        });
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Usando proveedor Cloud/API '{model_short}'..."),
                        );
                        None
                    };

                    let port = runtime_lease.as_ref().map(|lease| lease.port);
                    let image_paths: Vec<String> = opt_config_str(node, "imagePath")
                        .map(|raw| ctx.render_template(&raw))
                        .and_then(|p| {
                            if isolated_mode {
                                crate::tools::resolve_safe_path(&node_ws, &p)
                                    .ok()
                                    .filter(|path| path.is_file())
                                    .map(|path| path.to_string_lossy().into_owned())
                            } else {
                                resolve_image_path(&node_ws, &p)
                            }
                        })
                        .into_iter()
                        .collect();
                    if !image_paths.is_empty() {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Adjuntando imagen multimodal: {}", image_paths[0]),
                        );
                    }

                    let mut messages = vec![
                        ChatMessage {
                            role: "system".into(),
                            content: Some(system_prompt),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        },
                        ChatMessage {
                            role: "user".into(),
                            content: Some(ctx.current_prompt.clone()),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths,
                        },
                    ];

                    let mut final_output = String::new();
                    let mut last_call_sig = String::new();
                    let mut repeat_call_count: u32 = 0;

                    let compact_budget = if port.is_some() {
                        local_compaction_threshold(context_size, model_profile.compact_at_tokens, max_tokens)
                    } else {
                        compaction_threshold(context_size, model_profile.compact_at_tokens)
                    };
                    let tool_bytes = chat_tool_bytes(&tool_defs);

                    for step in 1..=max_steps {
                        if cancel.load(Ordering::SeqCst) {
                            return NodeStepOutcome::Finish(
                                RunOutcomeKind::Cancelled,
                                "Cancelado durante Agent Node.".to_string(),
                            );
                        }

                        let step_tag = if auto_steps {
                            format!("Paso {step} (auto)")
                        } else {
                            format!("Paso {step}/{max_steps}")
                        };

                        // Inject any live instructions sent by the user from the chat drawer
                        for inst in drain_live_instructions(run_id) {
                            log(
                                iter,
                                LogStreamKind::System,
                                format!("💬 Instrucción en vivo del usuario: {inst}"),
                            );
                            ctx.current_prompt = format!("{}\n\n[Instrucción del usuario]: {}", ctx.current_prompt, inst);
                            messages.push(ChatMessage {
                                role: "user".into(),
                                content: Some(format!(
                                    "[INSTRUCCIÓN EN VIVO DEL USUARIO — PRIORIDAD ALTA]: {inst}"
                                )),
                                tool_calls: None,
                                tool_call_id: None,
                                image_paths: Vec::new(),
                            });
                        }

                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Agent {step_tag} (llama.cpp local)..."),
                        );

                        let mut req_messages = messages.clone();
                        crate::agent_chat::context::deduplicate_file_reads(&mut req_messages);
                        let compacted = if port.is_some() {
                            compact_local_agent_messages(&mut req_messages, tool_bytes, compact_budget)
                        } else {
                            compact_agent_messages(&mut req_messages, tool_bytes, compact_budget)
                        };
                        if compacted {
                            if port.is_some() {
                                compact_local_agent_messages(&mut messages, tool_bytes, compact_budget);
                            } else {
                                compact_agent_messages(&mut messages, tool_bytes, compact_budget);
                            }
                            log(
                                iter,
                                LogStreamKind::System,
                                "Automatic context compaction applied to avoid exceeding ctx_size.".to_string(),
                            );
                        }

                        let mut token_line = String::new();
                        let mut thinking_line = String::new();
                        let mut notified_thinking = false;
                        let mut notified_writing = false;

                        emit(EngineEvent::NodeStatus {
                            run_id: run_id.to_string(),
                            node_id: node.id.clone(),
                            status: NodeStatusKind::Running,
                            iteration: iter,
                            message: Some(format!("{step_tag}: pensando...")),
                        });

                        if let Err(outcome) = reserve_llm_call(ctx) { return outcome; }

                        let agent_req = ChatRequest {
                            messages: req_messages,
                            tools: tool_defs.clone(),
                            temperature,
                            top_p,
                            max_tokens,
                            min_p,
                            repeat_penalty,
                            seed,
                            reasoning_effort: opt_config_str(node, "reasoningEffort"),
                        };
                        let mut handle_tok = |is_thinking: bool, tok: &str| {
                            if is_thinking {
                                if !notified_thinking {
                                    notified_thinking = true;
                                    emit(EngineEvent::NodeStatus {
                                        run_id: run_id.to_string(),
                                        node_id: node.id.clone(),
                                        status: NodeStatusKind::Running,
                                        iteration: iter,
                                        message: Some(format!("{step_tag}: razonando...")),
                                    });
                                }
                                thinking_line.push_str(tok);
                                while let Some(nl) = thinking_line.find('\n') {
                                    let line = thinking_line[..nl].trim_end().to_string();
                                    thinking_line.drain(..=nl);
                                    if !line.trim().is_empty() {
                                        log(iter, LogStreamKind::Thinking, line);
                                    }
                                }
                                if thinking_line.len() >= 140 {
                                    if let Some(sp) = thinking_line.rfind(' ') {
                                        let chunk = thinking_line[..sp].to_string();
                                        thinking_line.drain(..=sp);
                                        if !chunk.trim().is_empty() {
                                            log(iter, LogStreamKind::Thinking, chunk);
                                        }
                                    }
                                }
                            } else {
                                if !notified_writing {
                                    notified_writing = true;
                                    emit(EngineEvent::NodeStatus {
                                        run_id: run_id.to_string(),
                                        node_id: node.id.clone(),
                                        status: NodeStatusKind::Running,
                                        iteration: iter,
                                        message: Some(format!("{step_tag}: escribiendo...")),
                                    });
                                }
                                token_line.push_str(tok);
                                while let Some(nl) = token_line.find('\n') {
                                    let line = token_line[..nl].trim_end().to_string();
                                    token_line.drain(..=nl);
                                    if !line.trim().is_empty() {
                                        log(iter, LogStreamKind::Agent, line);
                                    }
                                }
                                if token_line.len() >= 140 {
                                    if let Some(sp) = token_line.rfind(' ') {
                                        let chunk = token_line[..sp].to_string();
                                        token_line.drain(..=sp);
                                        if !chunk.trim().is_empty() {
                                            log(iter, LogStreamKind::Agent, chunk);
                                        }
                                    }
                                }
                            }
                        };
                        let chat_res = if let Some(p) = port {
                            let retry_req = agent_req.clone();
                            let first = llama.chat_stream(p, agent_req, Some(cancel), &mut handle_tok).await;
                            match first {
                                Err(ref err) if err.contains("Failed to parse tool call arguments as JSON") => {
                                    let bumped_rp = (retry_req.repeat_penalty.unwrap_or(1.0) + 0.10).clamp(1.08, 1.18);
                                    let bumped_temp = retry_req.temperature.max(0.55);
                                    log(
                                        iter,
                                        LogStreamKind::System,
                                        format!(
                                            "Tool call JSON truncated by a repetition loop; retrying automatically with repeat_penalty={bumped_rp:.2}, temperature={bumped_temp:.2}..."
                                        ),
                                    );
                                    let mut adjusted = retry_req;
                                    adjusted.repeat_penalty = Some(bumped_rp);
                                    adjusted.temperature = bumped_temp;
                                    if let Err(outcome) = reserve_llm_call(ctx) { return outcome; }
                                    llama.chat_stream(p, adjusted, Some(cancel), &mut handle_tok).await
                                }
                                other => other,
                            }
                        } else {
                            crate::inference::cloud::chat_stream_cloud(
                                &model_path,
                                agent_req,
                                Some(cancel),
                                &mut handle_tok,
                            )
                            .await
                        };
                        let resp = match chat_res {
                            Ok(r) => r,
                            Err(err) if err == "__CANCELLED__" => {
                                return NodeStepOutcome::Finish(
                                    RunOutcomeKind::Cancelled,
                                    "Run stopped immediately by the user.".to_string(),
                                );
                            }
                            Err(err) => {
                                log(iter, LogStreamKind::Stderr, err.clone());
                                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                            }
                        };

                        if !thinking_line.trim().is_empty() {
                            log(iter, LogStreamKind::Thinking, thinking_line.trim().to_string());
                        }
                        if !token_line.trim().is_empty() {
                            log(iter, LogStreamKind::Agent, token_line.trim().to_string());
                        }

                        let truncated = resp.finish_reason.as_deref() == Some("length");
                        let mut effective_tool_calls = if truncated { Vec::new() } else { resp.tool_calls.clone() };
                        if !truncated && effective_tool_calls.is_empty() && resp.content.contains("<tool_call>") {
                            let rescued = parse_inline_tool_calls(&resp.content);
                            if !rescued.is_empty() {
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    format!("Auto-repair: recovered {} <tool_call> calls from text.", rescued.len()),
                                );
                                effective_tool_calls = rescued;
                            }
                        }

                        if effective_tool_calls.is_empty() {
                            let truncated = truncated || resp.content.trim().is_empty()
                                || matches!(resp.finish_reason.as_deref(), Some("tool_calls" | "function_call"));
                            if truncated && step < max_steps && repeat_call_count < 3 {
                                repeat_call_count += 1;
                                log(
                                    iter,
                                    LogStreamKind::System,
                                    "The turn ended during the reasoning block (or at the output token limit); auto-continuing to complete the action or report...".to_string(),
                                );
                                if !resp.content.trim().is_empty() {
                                    messages.push(ChatMessage {
                                        role: "assistant".into(),
                                        content: Some(resp.content.clone()),
                                        tool_calls: None,
                                        tool_call_id: None,
                                        image_paths: Vec::new(),
                                    });
                                }
                                messages.push(ChatMessage {
                                    role: "user".into(),
                                    content: Some(
                                        "Tu respuesta anterior se cortó antes de emitir la llamada a herramienta o el informe final. Ejecuta ahora la herramienta necesaria (ej. read_file / write_file) o escribe la conclusión directamente."
                                            .into(),
                                    ),
                                    tool_calls: None,
                                    tool_call_id: None,
                                    image_paths: Vec::new(),
                                });
                                continue;
                            }
                            if truncated {
                                return NodeStepOutcome::Finish(
                                    RunOutcomeKind::Exhausted,
                                    "The agent exhausted its retries without a complete response.".into(),
                                );
                            }
                            final_output = resp.content;
                            break;
                        }

                        messages.push(ChatMessage {
                            role: "assistant".into(),
                            content: if resp.content.is_empty() {
                                None
                            } else {
                                Some(resp.content.clone())
                            },
                            tool_calls: Some(effective_tool_calls.clone()),
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        });

                        let step_sig: String = effective_tool_calls
                            .iter()
                            .map(|c| format!("{}:{}", c.function.name, c.function.arguments))
                            .collect::<Vec<_>>()
                            .join("|");

                        let mut screenshot_to_attach: Option<String> = None;

                        for tc in effective_tool_calls {
                            if !tool_defs.iter().any(|tool| {
                                tool["function"]["name"].as_str() == Some(tc.function.name.as_str())
                            }) {
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Herramienta deshabilitada: {}", tc.function.name),
                                );
                                messages.push(ChatMessage {
                                    role: "tool".into(),
                                    content: Some(format!(
                                        "The tool '{}' is not enabled for this node.",
                                        tc.function.name
                                    )),
                                    tool_calls: None,
                                    tool_call_id: Some(tc.id),
                                    image_paths: Vec::new(),
                                });
                                continue;
                            }

                            emit(EngineEvent::NodeStatus {
                                run_id: run_id.to_string(),
                                node_id: node.id.clone(),
                                status: NodeStatusKind::Running,
                                iteration: iter,
                                message: Some(format!("Tool: {}", tc.function.name)),
                            });
                            log(
                                iter,
                                LogStreamKind::System,
                                format!("Tool call -> {}", tc.function.name),
                            );

                            if cancel.load(std::sync::atomic::Ordering::SeqCst) { break; }
                            let parsed_res = if tc.function.arguments.trim().is_empty() {
                                Ok(serde_json::json!({}))
                            } else {
                                serde_json::from_str::<serde_json::Value>(&tc.function.arguments)
                            };

                            let result = match parsed_res {
                                Err(parse_err) => ToolResult::failed(format!(
                                    "Error de sintaxis JSON en arguments para '{}': {parse_err}. Recibido: {}. Corrige el JSON y reintenta.",
                                    tc.function.name,
                                    truncate(&tc.function.arguments, 240)
                                )),
                                Ok(parsed_args) if !parsed_args.is_object() => ToolResult::failed("Tool arguments must be a JSON object"),
                                Ok(parsed_args) => {
                                    if tc.function.name == "load_skill" {
                                        let name = parsed_args
                                            .get("name")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        on_demand_skills
                                            .get(name)
                                            .map(|s| ToolResult::success(format!("# Skill: {}\n{}", s.name, s.body)))
                                            .unwrap_or_else(|| ToolResult::failed(format!("Skill '{name}' no encontrada.")))
                                    } else if tc.function.name == "search_knowledge" {
                                        if let Some(idx) = &knowledge_index {
                                            let q = parsed_args
                                                .get("query")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("");
                                            let k = parsed_args
                                                .get("top_k")
                                                .and_then(|v| v.as_u64())
                                                .map(|v| v as usize)
                                                .unwrap_or(knowledge_top_k);
                                            let llama_bin = find_installed_binary(backend.clone()).map(|r| PathBuf::from(r.binary_path));
                                            let (query_vec, vectors) = crate::knowledge::knowledge_vectors(
                                                idx, &knowledge_ws, q, &knowledge_embedding_model, llama_bin.as_deref(),
                                            ).await;
                                            let out_text = crate::knowledge::search_hybrid_with_vectors(
                                                idx, q, k, knowledge_max_chars, query_vec.as_deref(), vectors.as_ref(),
                                            );
                                            ToolResult::success(out_text)
                                        } else {
                                            ToolResult::failed("No Knowledge / RAG index is connected.")
                                        }
                                    } else if tc.function.name == "knowledge_tree" {
                                        if let Some(idx) = &knowledge_index {
                                            let sub = parsed_args.get("path").and_then(|v| v.as_str());
                                            ToolResult::success(build_knowledge_tree(idx, sub, knowledge_max_chars))
                                        } else {
                                            ToolResult::failed("No Knowledge / RAG index is connected.")
                                        }
                                    } else if let Some((idx, orig_name)) = mcp_routes.get(&tc.function.name)
                                    {
                                        match mcp_sessions[*idx].call_tool(orig_name, parsed_args).await {
                                            Ok(out) => ToolResult::success(out),
                                            Err(err) => ToolResult::failed(format!("Error MCP: {err}")),
                                        }
                                    } else {
                                        let out = execute_tool_result_cancellable(&node_ws, &tc.function.name, &parsed_args, Some(cancel)).await;
                                        if tc.function.name == "browser_action" && has_mmproj && out.status == ToolStatus::Success {
                                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out.output) {
                                                if let Some(shot) = v.get("screenshot").and_then(|s| s.as_str()) {
                                                    if Path::new(shot).exists() {
                                                        screenshot_to_attach = Some(shot.to_string());
                                                    }
                                                }
                                            }
                                        }
                                        out
                                    }
                                }
                            };
                            log(
                                iter,
                                LogStreamKind::Stdout,
                                format!("Tool {}: {} ({} bytes)", tc.function.name, result.status.record_status(), result.output.len()),
                            );
                            let result = result.into_model_message();
                            messages.push(ChatMessage {
                                role: "tool".into(),
                                content: Some(truncate(&result, 8000)),
                                tool_calls: None,
                                tool_call_id: Some(tc.id),
                                image_paths: Vec::new(),
                            });
                        }

                        if let Some(shot_path) = screenshot_to_attach {
                            messages.push(ChatMessage {
                                role: "user".into(),
                                content: Some("[Captura actual del navegador adjunta para inspección visual VLM]".into()),
                                tool_calls: None,
                                tool_call_id: None,
                                image_paths: vec![shot_path],
                            });
                        }

                        // Stall / repetitive tool-call detector (especially useful in Auto mode)
                        if step_sig == last_call_sig {
                            repeat_call_count += 1;
                        } else {
                            last_call_sig = step_sig;
                            repeat_call_count = 1;
                        }
                        if repeat_call_count >= 3 {
                            log(
                                iter,
                                LogStreamKind::System,
                                "Detector de atasco: llamada repetida 3 veces seguidas; indicando al agente cambiar de enfoque o concluir.".to_string(),
                            );
                            messages.push(ChatMessage {
                                role: "user".into(),
                                content: Some(
                                    "Aviso del motor: has repetido exactamente la misma llamada a herramienta 3 veces seguidas sin nuevos resultados. Cambia de archivo/enfoque o concluye ya tu informe final sin llamar más herramientas."
                                        .into(),
                                ),
                                tool_calls: None,
                                tool_call_id: None,
                                image_paths: Vec::new(),
                            });
                            repeat_call_count = 0;
                        }
                    }

                    // If the agent spent all max_steps calling tools without producing a final text answer,
                    // give it 1 final synthesis turn (without tools) so downstream nodes (e.g. LLM Judge) get a real summary.
                    if final_output.trim().is_empty() && !cancel.load(Ordering::SeqCst) {
                        log(
                            iter,
                            LogStreamKind::System,
                            "Tool step limit reached — generating final synthesis...".to_string(),
                        );
                        messages.push(ChatMessage {
                            role: "user".into(),
                            content: Some("Has alcanzado el límite de pasos de herramientas. NO emitas etiquetas <tool_call> ni intentes llamar funciones; responde directamente en Markdown limpio resumiendo tus hallazgos concretos.".into()),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        });
                        let synth_req = ChatRequest {
                            messages,
                            tools: Vec::new(),
                            temperature,
                            top_p,
                            max_tokens,
                            min_p,
                            repeat_penalty,
                            seed,
                            reasoning_effort: opt_config_str(node, "reasoningEffort"),
                        };
                        if let Err(outcome) = reserve_llm_call(ctx) { return outcome; }
                        let synth_res = if let Some(p) = port {
                            llama.chat_stream(p, synth_req, Some(cancel), |_, _| {}).await
                        } else {
                            crate::inference::cloud::chat_stream_cloud(
                                &model_path,
                                synth_req,
                                Some(cancel),
                                |_, _| {},
                            )
                            .await
                        };
                        match synth_res {
                            Ok(resp) if resp.finish_reason.as_deref() == Some("length") => {
                                return NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, AGENT_SYNTHESIS_TRUNCATED.into());
                            }
                            Ok(resp) if !resp.content.trim().is_empty() && resp.tool_calls.is_empty()
                                && !matches!(resp.finish_reason.as_deref(), Some("tool_calls" | "function_call")) =>
                            {
                                final_output = resp.content;
                                log(iter, LogStreamKind::Agent, truncate(&final_output, 800));
                            }
                            Ok(_) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Final synthesis is invalid or empty.".into()),
                            Err(err) if err == "__CANCELLED__" => return NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Final synthesis cancelled.".into()),
                            Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
                        }
                    }

                    ctx.last_agent_output = final_output;
                    return NodeStepOutcome::Continue("exec".to_string());
                } else {
                    let msg = format!(
                        "GGUF model not found at '{}'. Select a valid GGUF model in the Local Model node (or scan your local models).",
                        model_path
                    );
                    log(iter, LogStreamKind::Stderr, msg.clone());
                    return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
                }
            } else {
                log(
                    iter,
                    LogStreamKind::System,
                    "The llama.cpp runtime is not installed yet (open 'Runtime' to download it) or no Local Model is connected. Using MockAgent.".to_string(),
                );
            }

            log(
                iter,
                LogStreamKind::Agent,
                format!("Contexto recibido: {}", truncate(&ctx.current_prompt, 240)),
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
            if cancel.load(Ordering::SeqCst) {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Cancelado durante Agent Node.".to_string(),
                );
            }
            let response = format!(
                "[MockAgent iter {}] Install llama.cpp in Runtime and point the Local Model node to a valid .gguf for real inference.",
                iter
            );
            ctx.last_agent_output = response.clone();
            log(iter, LogStreamKind::Agent, response);
            NodeStepOutcome::Continue("exec".to_string())
        }

        "shell" => {
            let command_str = ctx.render_template(&config_str(node, "command", ""));
            let timeout_sec = config_u64(node, "timeoutSec", 120);
            let docker_image = config_str(node, "dockerImage", "");

            if command_str.trim().is_empty() {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    "Shell Node sin comando configurado.".to_string(),
                );
            }

            let iter = ctx.iteration;
            let node_ws = effective_workspace(graph, node_map, node, ctx);
            let effective_cmd = sandboxed_command(&command_str, &docker_image, &node_ws, false);

            log(
                iter,
                LogStreamKind::System,
                if !docker_image.trim().is_empty() {
                    format!("Docker Sandbox ({}) $ {}", docker_image.trim(), command_str)
                } else {
                    format!("Ejecutando en '{}': $ {}", node_ws, command_str)
                },
            );

            match run_shell_command(
                &effective_cmd,
                &node_ws,
                timeout_sec,
                cancel,
                |stream, line| log(iter, stream, line),
            )
            .await
            {
                Ok((exit_code, stdout, stderr)) => {
                    ctx.last_exit_code = Some(exit_code);
                    ctx.last_stdout = stdout;
                    ctx.last_stderr = stderr;
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Comando finalizado con exit_code = {exit_code}"),
                    );
                    NodeStepOutcome::Continue("exec".to_string())
                }
                Err(ShellRunError::Cancelled) => NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Comando detenido por el usuario.".to_string(),
                ),
                Err(ShellRunError::Failed(msg)) => {
                    ctx.last_exit_code = Some(-1);
                    ctx.last_stderr = msg.clone();
                    log(iter, LogStreamKind::Stderr, msg.clone());
                    NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg)
                }
            }
        }

        "condition" => {
            let expr = config_str(node, "expression", "exit_code == 0");
            let passed = evaluate_condition(&expr, ctx);
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!(
                    "Evaluando '{}' (exit_code={:?}, iter={}) => {}",
                    expr, ctx.last_exit_code, ctx.iteration, passed
                ),
            );
            NodeStepOutcome::Continue(if passed { "true" } else { "false" }.to_string())
        }

        "loop_guard" => {
            let max_iterations = config_u64(node, "maxIterations", 0) as u32;
            let infinite_loop = max_iterations == 0;
            let template = config_str(
                node,
                "feedbackTemplate",
                "Intento anterior fallido:\n{{stderr}}",
            );

            let count = ctx.loop_counts.entry(node.id.clone()).or_insert(0);
            *count += 1;
            let attempts_so_far = *count;

            ctx.loop_ledger.push(format!(
                "- Ciclo #{}: Judge={} | Resumen={}",
                ctx.iteration,
                truncate(&ctx.last_judge_reason, 120),
                truncate(&ctx.last_agent_output, 160)
            ));
            if ctx.loop_ledger.len() > 25 {
                ctx.loop_ledger.remove(0);
            }

            // Stagnation (see `research_store::stagnation`): the verifier scores of this run or
            // campaign have stopped improving, so another cycle would only spend more budget.
            let window = config_u64(node, "stagnationWindow", 0) as usize;
            if window > 0 {
                let min_improvement = node.data.config.get("minImprovement").and_then(Value::as_f64).unwrap_or(0.0);
                let stalled = super::research_store::current()
                    .and_then(|store| super::research_store::stagnation(&store.scores(), window, min_improvement));
                if let Some(reason) = stalled {
                    log(ctx.iteration, LogStreamKind::System, format!("Loop Guard stalled. {reason}"));
                    ctx.last_judge_reason = reason.clone();
                    return if find_next_node(&graph.edges, &node.id, "stalled").is_some() {
                        NodeStepOutcome::Continue("stalled".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, format!("Loop Guard stalled. {reason}"))
                    };
                }
            }

            if infinite_loop || attempts_so_far < max_iterations {
                ctx.iteration = attempts_so_far + 1;
                let feedback = ctx.render_template(&template);
                ctx.current_prompt = feedback.clone();

                emit(EngineEvent::IterationChanged {
                    run_id: run_id.to_string(),
                    iteration: ctx.iteration,
                    max_iterations,
                });
                log(
                    ctx.iteration,
                    LogStreamKind::System,
                    if infinite_loop {
                        format!(
                            "Continuous cycle #{}: advancing to the next autonomous cycle.",
                            ctx.iteration
                        )
                    } else {
                        format!(
                            "Retrying loop: iteration {}/{} — injecting feedback.",
                            ctx.iteration, max_iterations
                        )
                    },
                );
                NodeStepOutcome::Continue("retry".to_string())
            } else {
                let msg = format!(
                    "Loop Guard exhausted: reached the maximum of {max_iterations} iterations."
                );
                log(ctx.iteration, LogStreamKind::System, msg.clone());
                if find_next_node(&graph.edges, &node.id, "exhausted").is_some() {
                    NodeStepOutcome::Continue("exhausted".to_string())
                } else {
                    let summary = if ctx.last_judge_reason.is_empty() {
                        msg
                    } else {
                        format!("{msg} Last evaluation: {}", ctx.last_judge_reason)
                    };
                    NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, summary)
                }
            }
        }

        "git_checkpoint" => {
            let mode = config_str(node, "mode", "diff");
            let iter = ctx.iteration;
            let node_ws = effective_workspace(graph, node_map, node, ctx);

            match mode.as_str() {
                "delivery_branch" => {
                    let plan = validate_json_output(&ctx.last_agent_output, "object", &[])
                        .and_then(|json| {
                            serde_json::from_str::<super::delivery::DeliveryPlan>(&json)
                                .map_err(|err| format!("Faltan datos para crear la rama: {err}"))
                        });
                    let plan = match plan {
                        Ok(plan) => plan,
                        Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
                    };
                    let remote = config_str(node, "remote", "origin");
                    match super::delivery::prepare(Path::new(&node_ws), plan, remote.trim()).await {
                        Ok(delivery) => {
                            ctx.workspace = delivery.workspace.to_string_lossy().into_owned();
                            ctx.node_outputs.insert(
                                node.id.clone(),
                                serde_json::to_string(&delivery).expect("UTF-8 delivery workspace"),
                            );
                            log(
                                iter,
                                LogStreamKind::System,
                                format!("Rama {} creada en {}", delivery.branch, ctx.workspace),
                            );
                        }
                        Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
                    }
                }
                "delivery_publish" => {
                    let branch_node = config_str(node, "branchNodeId", "");
                    let delivery = ctx.node_outputs.get(&branch_node).and_then(|value| {
                        serde_json::from_str::<super::delivery::DeliveryBranch>(value).ok()
                    });
                    let Some(delivery) = delivery else {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Failed,
                            "Falta el worktree de la rama de entrega.".to_string(),
                        );
                    };
                    match super::delivery::publish(&delivery).await {
                        Ok(summary) => {
                            log(iter, LogStreamKind::System, summary.clone());
                            ctx.node_outputs.insert(node.id.clone(), summary);
                        }
                        Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err),
                    }
                }
                "rollback" => {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Git Rollback: restaurando cambios no confirmados en '{}'...", node_ws),
                    );
                    let out = run_git(&node_ws, &["checkout", "--", "."]).await;
                    log(iter, LogStreamKind::System, out);
                    ctx.last_git_diff = capture_git_diff(&node_ws).await;
                }
                "snapshot" => {
                    let hash = run_git(&node_ws, &["stash", "create"]).await;
                    let diff = capture_git_diff(&node_ws).await;
                    ctx.last_git_diff = diff;
                    let label = if hash.trim().is_empty() {
                        "working tree limpio (sin cambios)".to_string()
                    } else {
                        format!("snapshot {}", hash.trim())
                    };
                    log(iter, LogStreamKind::System, format!("Git Checkpoint: {label}"));
                }
                _ => {
                    let diff = capture_git_diff(&node_ws).await;
                    let lines = diff.lines().count();
                    ctx.last_git_diff = diff;
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Git Diff captured ({lines} lines) available in {{{{git_diff}}}}."),
                    );
                }
            }
            NodeStepOutcome::Continue("exec".to_string())
        }

        "context_compactor" => {
            let template = config_str(
                node,
                "template",
                "Objetivo: {{prompt}}\nIteración: {{iteration}}\nÚltimo error:\n{{stderr}}\nDiff actual:\n{{git_diff}}",
            );
            let max_chars = config_u64(node, "maxChars", 4000) as usize;
            let rendered = ctx.render_template(&template);
            let compacted = truncate(&rendered, max_chars);
            ctx.current_prompt = compacted.clone();
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!(
                    "Context Compactor: contexto compactado a {} caracteres.",
                    compacted.chars().count()
                ),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }

        "human_gate" => {
            let prompt_msg = ctx.render_template(&config_str(
                node,
                "message",
                "Review the changes and decide whether to approve or request another iteration.",
            ));
            let preview_tpl = config_str(node, "previewTemplate", "");
            let timeout_mins = config_u64(node, "timeoutMinutes", 0);
            let iter = ctx.iteration;
            let preview_content = if !preview_tpl.trim().is_empty() {
                ctx.render_template(&preview_tpl)
            } else {
                let diff = capture_git_diff(&ctx.workspace).await;
                ctx.last_git_diff = diff.clone();
                if diff.trim().is_empty() && !ctx.last_agent_output.trim().is_empty() {
                    ctx.last_agent_output.clone()
                } else {
                    diff
                }
            };

            let form_schema = match super::gate_form::parse_schema(&config_str(node, "formSchema", "")) {
                Ok(schema) => schema,
                Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Human Gate: {err}")),
            };
            let form_initial = form_schema
                .as_ref()
                .and_then(|_| super::gate_form::parse_initial(&ctx.render_template(&config_str(node, "formDefaults", ""))));
            let four_eyes = node.data.config.get("fourEyes").and_then(Value::as_bool).unwrap_or(false);
            let sla = match super::gate_sla::GateSla::from_config(
                |key| node.data.config.get(key).and_then(Value::as_f64),
                |key| expand_env_vars(&config_str(node, key, "")),
            ) {
                Ok(sla) => sla,
                Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Human Gate: {err}")),
            };

            let telegram_cfg = super::gate_channels::TelegramGateConfig::from_values(
                &expand_env_vars(&config_str(node, "telegramBotToken", "")),
                &expand_env_vars(&config_str(node, "telegramChatId", "")),
                node.data
                    .config
                    .get("includeDiffInMessage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            );
            let email_cfg = gate_email_config(node);
            let sla_mail = email_cfg.clone();
            // Chat and email replies carry no form data, so a gate with a form is answered in the panel.
            let (telegram_cfg, email_cfg) = if form_schema.is_some() && (telegram_cfg.is_some() || email_cfg.is_some()) {
                log(iter, LogStreamKind::System, "Human Gate con formulario: se responde en el panel; Telegram y correo no se usan.".to_string());
                (None, None)
            } else {
                (telegram_cfg, email_cfg)
            };
            let mut external_channels: Vec<String> = Vec::new();
            if telegram_cfg.is_some() {
                external_channels.push("telegram".to_string());
            }
            if email_cfg.is_some() {
                external_channels.push("email".to_string());
            }
            // The gate is stored before anybody is told about it. After a restart the same node of
            // the same run finds its gate again: same request id, same absolute deadline, and the
            // decision if one was made while the process was down.
            let now_ms = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
            let fresh_request_id = crate::headless::generate_random_token();
            let stored_gate = crate::runstore::gate_open(&crate::runstore::NewGate {
                request_id: fresh_request_id.clone(),
                run_id: run_id.to_string(),
                node_id: node.id.clone(),
                node_title: node.data.title.clone(),
                iteration: iter,
                message: prompt_msg.clone(),
                preview: preview_content.clone(),
                channels: external_channels.clone(),
                timeout_ms: (timeout_mins > 0).then(|| timeout_mins.saturating_mul(60_000)),
                form_schema: form_schema.clone(),
                form_initial: form_initial.clone(),
                four_eyes,
                // With a working calendar the expiry is counted in working time too.
                deadline_ms: sla.calendar.as_ref().filter(|_| timeout_mins > 0).map(|c| c.add_working_seconds(now_ms(), timeout_mins.saturating_mul(60))),
            })
            .and_then(|res| match res {
                Ok(gate) => Some(gate),
                Err(err) => {
                    eprintln!("Human Gate could not be stored durably: {err}");
                    None
                }
            });
            let request_id = stored_gate.as_ref().map(|g| g.request_id.clone()).unwrap_or(fresh_request_id);
            let deadline_ms: Option<u64> = match &stored_gate {
                Some(gate) => gate.deadline_ms,
                None => (timeout_mins > 0).then(|| now_ms().saturating_add(timeout_mins.saturating_mul(60_000))),
            };
            // Waiting itself uses the runtime clock; only the stored deadline is wall-clock time.
            // Approval links need this server's public address and a signing secret, and a gate
            // without a form (a form can only be filled in in the panel).
            let link_base = {
                let configured = expand_env_vars(&config_str(node, "approvalLinkBaseUrl", ""));
                if configured.trim().is_empty() { std::env::var("LOORS_PUBLIC_URL").unwrap_or_default() } else { configured }
            };
            let link_plan = (form_schema.is_none() && !link_base.trim().is_empty() && super::approval_links::secret().is_some())
                .then(|| super::gate_channels::LinkPlan {
                    base_url: link_base.trim().to_string(),
                    expires_ms: deadline_ms.unwrap_or_else(|| now_ms().saturating_add(24 * 3_600_000)),
                });
            let wait_deadline = deadline_ms.map(|d| {
                tokio::time::Instant::now() + std::time::Duration::from_millis(d.saturating_sub(now_ms()))
            });
            let predecided: Option<HumanDecision> = stored_gate
                .as_ref()
                .filter(|g| g.status == "decided")
                .and_then(|g| {
                    Some(HumanDecision {
                        request_id: g.request_id.clone(),
                        approved: g.approved?,
                        feedback: g.feedback.clone(),
                        channel: g.channel.clone(),
                        decided_by: g.decided_by.clone(),
                        data: g.form_data.clone(),
                    })
                });
            let (tx, mut rx) = oneshot::channel::<HumanDecision>();
            if predecided.is_none() {
                if let Ok(mut slot) = gate_slot.lock() {
                    if slot.is_some() {
                        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Another Human Gate is already pending".into());
                    }
                    *slot = Some((request_id.clone(), tx));
                }
            }

            emit(EngineEvent::NodeStatus {
                run_id: run_id.to_string(),
                node_id: node.id.clone(),
                status: NodeStatusKind::Paused,
                iteration: iter,
                message: Some(prompt_msg.clone()),
            });
            // Variables for the nodes that follow ({{gate_code}}, {{gate_decided_by}}...): a
            // database node can log what was sent, to whom, with which code and the outcome.
            ctx.last_gate_code = super::gate_channels::short_code(&request_id);
            ctx.last_gate_request_id = request_id.clone();
            ctx.last_gate_sent_at = super::gate_audit::iso_utc(
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
            );
            ctx.last_gate_recipients = {
                let mut r: Vec<String> = Vec::new();
                if let Some(c) = &email_cfg {
                    r.extend(c.to.iter().cloned());
                }
                if let Some(c) = &telegram_cfg {
                    r.extend(c.chat_ids.iter().map(|id| format!("telegram:{id}")));
                }
                r.join(", ")
            };
            ctx.last_gate_outcome = "pending".to_string();
            ctx.last_gate_channel.clear();
            ctx.last_gate_decided_by.clear();
            ctx.last_gate_feedback.clear();
            ctx.last_gate_data.clear();
            ctx.last_gate_diff.clear();
            if predecided.is_none() {
            emit(EngineEvent::HumanGateWaiting {
                request_id: request_id.clone(),
                run_id: run_id.to_string(),
                node_id: node.id.clone(),
                node_title: node.data.title.clone(),
                iteration: iter,
                message: prompt_msg.clone(),
                git_diff: preview_content.clone(),
                external_channels,
                form_schema: stored_gate.as_ref().and_then(|g| g.form_schema.clone()).or_else(|| form_schema.clone()),
                form_initial: stored_gate.as_ref().and_then(|g| g.form_initial.clone()).or_else(|| form_initial.clone()),
                four_eyes,
            });
            }
            log(
                iter,
                LogStreamKind::System,
                format!("Human Gate en pausa: {prompt_msg}"),
            );
            if let Some(cfg) = email_cfg.filter(|_| predecided.is_none()) {
                match super::gate_channels::notify_email(
                    &cfg,
                    gate_slot.clone(),
                    &request_id,
                    &node.data.title,
                    iter,
                    &prompt_msg,
                    &preview_content,
                    link_plan.as_ref(),
                )
                .await
                {
                    Ok(code) => log(
                        iter,
                        LogStreamKind::System,
                        format!("Correo enviado a {}. Se espera la respuesta «aprobar {code}» o «rechazar {code}».", cfg.to.join(", ")),
                    ),
                    Err(e) => log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("No se pudo avisar por correo: {e}. El gate sigue esperando otra respuesta o la caducidad."),
                    ),
                }
            }
            if let Some(cfg) = telegram_cfg.filter(|_| predecided.is_none()) {
                match super::gate_channels::notify_telegram(
                    &cfg,
                    gate_slot.clone(),
                    &request_id,
                    &node.data.title,
                    iter,
                    &prompt_msg,
                    &preview_content,
                )
                .await
                {
                    Ok(code) => log(
                        iter,
                        LogStreamKind::System,
                        format!("Aviso enviado a Telegram. Se espera la respuesta «aprobar {code}» o «rechazar {code}»."),
                    ),
                    Err(e) => log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("No se pudo avisar por Telegram: {e}. El gate sigue esperando otra respuesta o la caducidad."),
                    ),
                }
            }

            let response = if let Some(decision) = predecided.clone() {
                Ok(Ok(decision))
            } else {
                let mut ticks: u32 = 0;
                // Service levels are measured from when the gate was first opened, so a restart
                // neither repeats a notice that went out nor forgets one that is overdue.
                let created_ms = stored_gate.as_ref().map(|g| g.created_ms).unwrap_or_else(now_ms);
                let (remind_at, escalate_at) = (sla.remind_at(created_ms), sla.escalate_at(created_ms));
                let mut reminded = stored_gate.as_ref().is_some_and(|g| g.reminded_ms.is_some());
                let mut escalated = stored_gate.as_ref().is_some_and(|g| g.escalated_ms.is_some());
                loop {
                    tokio::select! {
                        res = &mut rx => break Ok(res),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                            if cancel.load(Ordering::SeqCst) {
                                break Err("cancelled");
                            }
                            if wait_deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                                break Err("expired");
                            }
                            if let Some(stage) = super::gate_sla::due_stage(now_ms(), remind_at, escalate_at, reminded, escalated) {
                                match stage {
                                    super::gate_sla::SlaStage::Reminder => reminded = true,
                                    super::gate_sla::SlaStage::Escalated => { reminded = true; escalated = true; }
                                }
                                // Only the process that records the stage sends the notice.
                                if crate::runstore::gate_sla_mark(&request_id, stage.name()) {
                                    let is_escalation = stage == super::gate_sla::SlaStage::Escalated;
                                    emit(EngineEvent::HumanGateSla {
                                        request_id: request_id.clone(),
                                        run_id: run_id.to_string(),
                                        node_id: node.id.clone(),
                                        node_title: node.data.title.clone(),
                                        stage: stage.name().to_string(),
                                        message: prompt_msg.clone(),
                                    });
                                    log(iter, LogStreamKind::System, format!(
                                        "Human Gate {}: lleva {} min esperando una decisión.",
                                        if is_escalation { "ESCALADO" } else { "recordatorio" },
                                        now_ms().saturating_sub(created_ms) / 60_000,
                                    ));
                                    super::gate_audit::record(&super::gate_audit::GateAuditEntry {
                                        run_id,
                                        node_id: &node.id,
                                        node_title: &node.data.title,
                                        iteration: iter,
                                        request_id: &request_id,
                                        outcome: stage.name(),
                                        channel: None,
                                        decided_by: None,
                                        feedback: None,
                                        message: &prompt_msg,
                                        preview: &preview_content,
                                        data: None,
                                        diff: None,
                                    });
                                    if let Some(cfg) = &sla_mail {
                                        let to = if is_escalation && !sla.escalate_to.is_empty() { sla.escalate_to.clone() } else { cfg.to.clone() };
                                        if let Err(err) = super::gate_channels::notify_sla_email(
                                            cfg, to, &request_id, &node.data.title, is_escalation, &prompt_msg,
                                            now_ms().saturating_sub(created_ms) / 60_000, link_plan.as_ref(),
                                        ).await {
                                            log(iter, LogStreamKind::Stderr, format!("No se pudo enviar el aviso de SLA por correo: {err}"));
                                        }
                                    }
                                }
                            }
                            // An answer can also arrive through the history (another process, or the
                            // API while this run was not the one holding the gate).
                            ticks = ticks.wrapping_add(1);
                            if ticks % 8 == 0 {
                                if let Some(Ok(Some(gate))) = crate::runstore::with_current(|store| store.get_gate(&request_id)) {
                                    if let (true, Some(approved)) = (gate.status == "decided", gate.approved) {
                                        break Ok(Ok(HumanDecision {
                                            request_id: gate.request_id.clone(),
                                            approved,
                                            feedback: gate.feedback.clone(),
                                            channel: gate.channel.clone(),
                                            decided_by: gate.decided_by.clone(),
                                            data: gate.form_data.clone(),
                                        }));
                                    }
                                }
                            }
                        }
                    }
                }
            };
            if let Ok(mut slot) = gate_slot.lock() {
                if slot.as_ref().map(|(id, _)| id.as_str()) == Some(request_id.as_str()) { slot.take(); }
            }
            if predecided.is_none() {
                emit(EngineEvent::HumanGateResolved {
                    request_id: request_id.clone(),
                    run_id: run_id.to_string(),
                });
            }
            // What the reviewer submitted and how it differs from the pre-filled values (approvals only).
            let (gate_data_text, gate_diff_text) = match &response {
                Ok(Ok(d)) if d.approved && d.data.is_some() => {
                    let data = d.data.clone().unwrap_or(Value::Null);
                    let initial = stored_gate.as_ref().and_then(|g| g.form_initial.clone()).or_else(|| form_initial.clone());
                    (Some(data.to_string()), Some(super::gate_form::diff(initial.as_ref(), &data).to_string()))
                }
                _ => (None, None),
            };
            let audit = |outcome: &str, d: Option<&HumanDecision>| {
                super::gate_audit::record(&super::gate_audit::GateAuditEntry {
                    run_id,
                    node_id: &node.id,
                    node_title: &node.data.title,
                    iteration: iter,
                    request_id: &request_id,
                    outcome,
                    channel: d.and_then(|d| d.channel.as_deref()),
                    decided_by: d.and_then(|d| d.decided_by.as_deref()),
                    feedback: d.and_then(|d| d.feedback.as_deref()),
                    message: &prompt_msg,
                    preview: &preview_content,
                    data: gate_data_text.as_deref(),
                    diff: gate_diff_text.as_deref(),
                });
            };
            ctx.last_gate_outcome = match &response {
                Err("expired") => "expired".to_string(),
                Err(_) | Ok(Err(_)) => "cancelled".to_string(),
                Ok(Ok(d)) if d.approved => "approved".to_string(),
                Ok(Ok(_)) => "rejected".to_string(),
            };
            if let Ok(Ok(d)) = &response {
                crate::runstore::gate_decide(&request_id, d.approved, d.feedback.as_deref(), d.channel.as_deref(), d.decided_by.as_deref(), d.data.as_ref());
            }
            crate::runstore::gate_close(&request_id, &ctx.last_gate_outcome);
            if let Ok(Ok(d)) = &response {
                ctx.last_gate_channel = d.channel.clone().unwrap_or_default();
                ctx.last_gate_decided_by = d.decided_by.clone().unwrap_or_default();
                ctx.last_gate_feedback = d.feedback.clone().unwrap_or_default();
                ctx.last_gate_data = gate_data_text.clone().unwrap_or_default();
                ctx.last_gate_diff = gate_diff_text.clone().unwrap_or_default();
            }
            match response {
                Err("expired") => {
                    audit("expired", None);
                    NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Human Gate approval expired".into())
                }
                Err(_) => {
                    audit("cancelled", None);
                    NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Human Gate cancelado.".into())
                }
                Ok(Ok(decision)) => {
                    let who = decision.decided_by.clone().unwrap_or_else(|| "desconocido".to_string());
                    audit(if decision.approved { "approved" } else { "rejected" }, Some(&decision));
                    if decision.approved {
                        log(iter, LogStreamKind::System, format!("Human Gate: APROBADO por {who}."));
                        NodeStepOutcome::Continue("approved".to_string())
                    } else {
                        let fb = decision
                            .feedback
                            .unwrap_or_else(|| "El usuario solicitó ajustes en los cambios.".to_string());
                        ctx.current_prompt = format!(
                            "Feedback humano (iteración {iter}):\n{fb}\n\nObjetivo original:\n{}",
                            ctx.initial_prompt
                        );
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Human Gate: RECHAZADO por {who} con feedback -> {}", truncate(&fb, 180)),
                        );
                        NodeStepOutcome::Continue("rejected".to_string())
                    }
                }
                Ok(Err(_)) => NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Human Gate cancelado.".to_string(),
                ),
            }
        }

        "knowledge_rag" if config_str(node, "mode", "") == "external" => {
            // The company's own search service, declared by the administrator in rag-collections.json.
            let iter = ctx.iteration;
            let name = config_str(node, "collection", "");
            let query = ctx.render_template(&config_str(node, "queryTemplate", "{{current_prompt}}"));
            let principal = crate::runstore::with_current(|store| store.run_starter(run_id))
                .and_then(Result::ok)
                .flatten()
                .unwrap_or_else(|| "local".to_string());
            let found = match crate::knowledge::external::load_collection(name.trim()) {
                Ok(collection) => crate::knowledge::external::search(&collection, &principal, &query, config_u64(node, "topK", 5) as usize, config_u64(node, "maxChars", 6000) as usize).await,
                Err(err) => Err(err),
            };
            match found {
                Ok(content) => {
                    log(iter, LogStreamKind::System, format!("Knowledge / RAG (external '{}'): {} chars available in {{{{rag_context}}}}.", name.trim(), content.len()));
                    ctx.last_rag_context = content;
                    NodeStepOutcome::Continue("exec".to_string())
                }
                Err(err) => {
                    log(iter, LogStreamKind::Stderr, err.clone());
                    NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)
                }
            }
        }

        "knowledge_rag" => {
            let mode = config_str(node, "mode", "hybrid");
            let subpath = config_str(node, "subpath", "");
            let query_tpl = config_str(node, "queryTemplate", "{{current_prompt}}");
            let query = ctx.render_template(&query_tpl);
            let top_k = config_u64(node, "topK", 5) as usize;
            let max_chars = config_u64(node, "maxChars", 6000) as usize;
            let mut embedding_model = config_str(node, "embeddingModel", "");
            if embedding_model.trim().is_empty() {
                if let Some(model_node) = find_connected_model_node(graph, node_map, &node.id) {
                    embedding_model = config_str(model_node, "modelPath", "");
                }
            }
            let llama_bin = find_installed_binary(backend.clone()).map(|rt| PathBuf::from(rt.binary_path));
            let node_ws = effective_workspace(graph, node_map, node, ctx);
            let iter = ctx.iteration;

            match crate::knowledge::query_knowledge_with_embeddings(
                &node_ws,
                &subpath,
                &mode,
                &query,
                top_k,
                max_chars,
                (!embedding_model.trim().is_empty()).then_some(embedding_model.trim()),
                llama_bin.as_deref(),
            )
            .await
            {
                Ok((content, stats)) => {
                    let chars = content.len();
                    ctx.last_rag_context = content;
                    log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Knowledge / RAG ({mode}): {} archivos ({} reindexados, {} chunks) -> {} chars disponibles en {{{{rag_context}}}}.",
                            stats.total_files, stats.reindexed_files, stats.total_chunks, chars
                        ),
                    );
                    NodeStepOutcome::Continue("exec".to_string())
                }
                Err(err) => {
                    log(iter, LogStreamKind::Stderr, err.clone());
                    NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)
                }
            }
        }

        "memory_file" => {
            let mode = config_str(node, "mode", "read");
            let rel_path = ctx.render_template(&config_str(node, "filePath", ".loors/BACKLOG.md"));
            let template = config_str(
                node,
                "template",
                "## Iteración {{iteration}}\n- Resultado: {{agent_output}}\n- Evaluación: {{judge_reason}}\n",
            );
            let iter = ctx.iteration;
            let node_ws = effective_workspace(graph, node_map, node, ctx);

            let target = match resolve_workspace_file(&node_ws, &rel_path) {
                Ok(p) => p,
                Err(err) => {
                    log(iter, LogStreamKind::Stderr, err.clone());
                    return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
                }
            };

            match mode.as_str() {
                "write" => {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let rendered = ctx.render_template(&template);
                    if let Err(e) = std::fs::write(&target, &rendered) {
                        let msg = format!("Error escribiendo memoria '{}': {e}", rel_path);
                        log(iter, LogStreamKind::Stderr, msg.clone());
                        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
                    }
                    ctx.last_memory = rendered;
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Memory File escrito: '{rel_path}'."),
                    );
                }
                "append" => {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let existing = std::fs::read_to_string(&target).unwrap_or_default();
                    let rendered = ctx.render_template(&template);
                    let combined = if existing.is_empty() {
                        rendered
                    } else {
                        format!("{existing}\n{rendered}")
                    };
                    if let Err(e) = std::fs::write(&target, &combined) {
                        let msg = format!("Error appending to memory '{}': {e}", rel_path);
                        log(iter, LogStreamKind::Stderr, msg.clone());
                        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
                    }
                    ctx.last_memory = combined;
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Memory File actualizado (append): '{rel_path}'."),
                    );
                }
                _ => {
                    let content = std::fs::read_to_string(&target).unwrap_or_default();
                    ctx.last_memory = content.clone();
                    log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Memory File read ('{rel_path}', {} bytes) available in {{{{memory}}}}.",
                            content.len()
                        ),
                    );
                }
            }
            NodeStepOutcome::Continue("exec".to_string())
        }

        "llm_judge" => {
            let rubric = config_str(
                node,
                "rubric",
                "Evalúa si el cambio actual resuelve el objetivo sin regresiones. Responde JSON: {\"decision\":\"pass\"|\"fail\",\"reason\":\"...\"}",
            );
            let input_tpl = config_str(
                node,
                "inputTemplate",
                "Objetivo: {{prompt}}\nExit code: {{exit_code}}\nStderr:\n{{stderr}}\nDiff:\n{{git_diff}}\nMemoria:\n{{memory}}",
            );
            let iter = ctx.iteration;
            let mut eval_input = ctx.render_template(&input_tpl);
            if !input_tpl.contains("{{agent_output}}")
                && !ctx.last_agent_output.trim().is_empty()
                && eval_input.trim().len() < 80
            {
                eval_input.push_str(&format!(
                    "\n\nEvidencia automática del agente:\n{}",
                    truncate(&ctx.last_agent_output, 2500)
                ));
            }
            if !input_tpl.contains("{{loop_ledger}}") && !ctx.loop_ledger.is_empty() {
                eval_input.push_str(&format!(
                    "\n\nHistorial de ciclos previos:\n{}",
                    ctx.loop_ledger.join("\n")
                ));
            }

            let connected_model = find_connected_model_node(graph, node_map, &node.id);
            let installed_runtime = find_installed_binary(backend.clone());
            let strict_verdict = node
                .data
                .config
                .get("strictVerdict")
                .and_then(|value| value.as_bool())
                .unwrap_or(true);

            let (passed, reason) = if let Some(model_node) = connected_model {
                let model_path = config_str(model_node, "modelPath", "");
                let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
                if is_cloud || (installed_runtime.is_some() && Path::new(&model_path).exists()) {
                    let judge_images: Vec<String> = opt_config_str(node, "imagePath")
                        .map(|raw| ctx.render_template(&raw))
                        .and_then(|p| {
                            if crate::tools::commands::isolated_tools_required() {
                                crate::tools::resolve_safe_path(&ctx.workspace, &p)
                                    .ok()
                                    .and_then(|safe| safe.to_str().map(str::to_string))
                            } else {
                                resolve_image_path(&ctx.workspace, &p)
                            }
                        })
                        .into_iter()
                        .collect();

                    let (port_res, model_profile) = if is_cloud {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("LLM Judge evaluando con Cloud/API '{}'...", model_path),
                        );
                        (Ok(None), crate::inference::ModelTuningProfile::default())
                    } else {
                        let rt = installed_runtime.unwrap();
                        let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
                        let (load_cfg, prof) = resolve_load_config_with_profile(
                            rt.binary_path,
                            &model_path,
                            if raw_ctx > 0 { Some(raw_ctx) } else { None },
                            opt_config_str(model_node, "mmprojPath"),
                        );
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("LLM Judge evaluando con '{}'...", model_path),
                        );
                        (llama.lease_for_request(load_cfg, Some(cancel)).await.map(Some), prof)
                    };

                    match port_res {
                        Ok(port_opt) => {
                            let req = ChatRequest {
                                messages: vec![
                                    ChatMessage {
                                        role: "system".into(),
                                        content: Some(format!(
                                            "{rubric}\nResponde EXCLUSIVAMENTE un objeto JSON válido con las claves \"decision\" (\"pass\" o \"fail\") y \"reason\" (string breve)."
                                        )),
                                        tool_calls: None,
                                        tool_call_id: None,
                                        image_paths: Vec::new(),
                                    },
                                    ChatMessage {
                                        role: "user".into(),
                                        content: Some(eval_input),
                                        tool_calls: None,
                                        tool_call_id: None,
                                        image_paths: judge_images,
                                    },
                                ],
                                tools: Vec::new(),
                                temperature: 0.1,
                                top_p: Some(model_profile.top_p),
                                max_tokens: None,
                                min_p: Some(model_profile.min_p),
                                repeat_penalty: Some(model_profile.repeat_penalty),
                                seed: Some(model_profile.seed),
                                reasoning_effort: opt_config_str(node, "reasoningEffort")
                                    .or_else(|| Some("low".to_string())),
                            };
                            if let Err(outcome) = reserve_llm_call(ctx) { return outcome; }
                            let judge_res = if let Some(lease) = port_opt.as_ref() {
                                llama.chat_stream(lease.port, req, Some(cancel), |_, _| {}).await
                            } else {
                                crate::inference::cloud::chat_stream_cloud(
                                    &model_path,
                                    req,
                                    Some(cancel),
                                    |_, _| {},
                                )
                                .await
                            };
                            match judge_res {
                                Ok(resp) => {
                                    if resp.finish_reason.as_deref() == Some("length") {
                                        return judge_unavailable("respuesta truncada");
                                    }
                                    match structured_verdict(&resp.content, strict_verdict) {
                                        Some(verdict) => verdict,
                                        None => return judge_unavailable("invalid verdict"),
                                    }
                                }
                                Err(err) if err == "__CANCELLED__" => {
                                    return NodeStepOutcome::Finish(
                                        RunOutcomeKind::Cancelled,
                                        "Run stopped during LLM Judge.".to_string(),
                                    );
                                }
                                Err(err) => return judge_unavailable(&err),
                            }
                        }
                        Err(err) => return judge_unavailable(&err),
                    }
                } else {
                    return judge_unavailable("modelo o runtime no encontrado");
                }
            } else {
                return judge_unavailable("conecta un modelo al juez");
            };

            ctx.last_judge_reason = reason.clone();
            log(
                iter,
                LogStreamKind::Agent,
                format!(
                    "LLM Judge => {} | {}",
                    if passed { "PASS" } else { "FAIL" },
                    reason
                ),
            );
            if !passed && find_next_node(&graph.edges, &node.id, "fail").is_none() {
                NodeStepOutcome::Finish(RunOutcomeKind::Failed, reason)
            } else {
                NodeStepOutcome::Continue(if passed { "pass" } else { "fail" }.to_string())
            }
        }

        "llm_dispatcher" => {
            let routes = parse_dispatcher_routes(node.data.config.get("routes"));
            let instructions = ctx.render_template(&config_str(
                node,
                "instructions",
                "Clasifica el contenido en la ruta más adecuada según la descripción de cada destino.",
            ));
            let input_tpl = config_str(node, "inputTemplate", "{{current_prompt}}");
            let iter = ctx.iteration;
            let mut eval_input = ctx.render_template(&input_tpl);
            if !input_tpl.contains("{{agent_output}}")
                && !ctx.last_agent_output.trim().is_empty()
                && eval_input.trim().len() < 80
            {
                eval_input.push_str(&format!(
                    "\n\nContexto del agente:\n{}",
                    truncate(&ctx.last_agent_output, 2500)
                ));
            }

            let connected_model = find_connected_model_node(graph, node_map, &node.id);
            let installed_runtime = find_installed_binary(backend.clone());
            let Some(model_node) = connected_model else {
                return judge_unavailable("conecta un modelo al dispatcher");
            };
            let model_path = config_str(model_node, "modelPath", "");
            let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
            if !is_cloud && (installed_runtime.is_none() || !Path::new(&model_path).exists()) {
                return judge_unavailable("modelo o runtime no encontrado");
            }

            let (port_res, model_profile) = if is_cloud {
                log(iter, LogStreamKind::System, format!("LLM Dispatcher clasificando con Cloud/API '{}'...", model_path));
                (Ok(None), crate::inference::ModelTuningProfile::default())
            } else {
                let rt = installed_runtime.unwrap();
                let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
                let (load_cfg, prof) = resolve_load_config_with_profile(
                    rt.binary_path,
                    &model_path,
                    if raw_ctx > 0 { Some(raw_ctx) } else { None },
                    opt_config_str(model_node, "mmprojPath"),
                );
                log(iter, LogStreamKind::System, format!("LLM Dispatcher clasificando con '{}'...", model_path));
                (llama.lease_for_request(load_cfg, Some(cancel)).await.map(Some), prof)
            };

            let port_opt = match port_res {
                Ok(p) => p,
                Err(err) => return judge_unavailable(&err),
            };

            let mut route_lines = String::new();
            for r in &routes {
                route_lines.push_str(&format!("- \"{}\": {} — {}\n", r.id, r.label, r.description));
            }
            route_lines.push_str("- \"fallback\": Solo si ninguna ruta anterior encaja.\n");

            let req = ChatRequest {
                messages: vec![
                    ChatMessage {
                        role: "system".into(),
                        content: Some(format!(
                            "{instructions}\n\nRutas disponibles:\n{route_lines}\nResponde EXCLUSIVAMENTE un objeto JSON válido con las claves \"route\" (uno de los IDs exactos anteriores o \"fallback\") y \"reason\" (explicación breve)."
                        )),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    },
                    ChatMessage {
                        role: "user".into(),
                        content: Some(eval_input),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    },
                ],
                tools: Vec::new(),
                temperature: 0.1,
                top_p: Some(model_profile.top_p),
                max_tokens: None,
                min_p: Some(model_profile.min_p),
                repeat_penalty: Some(model_profile.repeat_penalty),
                seed: Some(model_profile.seed),
                reasoning_effort: opt_config_str(node, "reasoningEffort")
                    .or_else(|| Some("low".to_string())),
            };
            if let Err(outcome) = reserve_llm_call(ctx) { return outcome; }
            let disp_res = if let Some(lease) = port_opt.as_ref() {
                llama.chat_stream(lease.port, req, Some(cancel), |_, _| {}).await
            } else {
                crate::inference::cloud::chat_stream_cloud(&model_path, req, Some(cancel), |_, _| {}).await
            };

            let (chosen_route, reason) = match disp_res {
                Ok(resp) => {
                    if resp.finish_reason.as_deref() == Some("length") {
                        return judge_unavailable("respuesta truncada");
                    }
                    match parse_dispatcher_verdict(&resp.content, &routes) {
                        Some(v) => v,
                        None => return judge_unavailable("invalid route returned"),
                    }
                }
                Err(err) if err == "__CANCELLED__" => {
                    return NodeStepOutcome::Finish(
                        RunOutcomeKind::Cancelled,
                        "Run stopped during LLM Dispatcher.".to_string(),
                    );
                }
                Err(err) => return judge_unavailable(&err),
            };

            ctx.last_dispatch_route = chosen_route.clone();
            ctx.last_dispatch_reason = reason.clone();
            let summary_json = serde_json::json!({
                "route": chosen_route,
                "reason": reason,
            }).to_string();
            ctx.node_outputs.insert(node.id.clone(), summary_json.clone());
            ctx.node_outputs.insert(node.data.title.clone(), summary_json);

            log(
                iter,
                LogStreamKind::Agent,
                format!("LLM Dispatcher => {} | {}", chosen_route, reason),
            );
            if find_next_node(&graph.edges, &node.id, &chosen_route).is_some() {
                NodeStepOutcome::Continue(chosen_route)
            } else if chosen_route != "fallback"
                && find_next_node(&graph.edges, &node.id, "fallback").is_some()
            {
                log(iter, LogStreamKind::System, format!("Ruta '{chosen_route}' sin salida conectada; usando 'fallback'."));
                NodeStepOutcome::Continue("fallback".to_string())
            } else {
                NodeStepOutcome::Continue(chosen_route)
            }
        }

        "email" => {
            let action = config_str(node, "action", "send").to_ascii_lowercase();
            let iter = ctx.iteration;
            let workspace = effective_workspace(graph, node_map, node, ctx);

            let email_res: Result<NodeStepOutcome, String> = async {
                match action.as_str() {
                    "fetch" => {
                        let imap = crate::email::ImapConfig {
                            host: expand_env_vars(&config_str(node, "imapHost", "")).trim().to_string(),
                            port: email_port(node, "imapPort", 993)?,
                            tls: node.data.config.get("imapTls").and_then(Value::as_bool).unwrap_or(true),
                            username: expand_env_vars(&config_str(node, "imapUser", "")).trim().to_string(),
                            password: expand_env_vars(&config_str(node, "imapPassword", "")),
                            connection: config_str(node, "connection", "").trim().to_string(),
                        };
                        let mailbox = config_str(node, "mailbox", "INBOX");
                        let search_query = ctx.render_template(&config_str(node, "searchQuery", "UNSEEN"));
                        let max_msgs = config_u64(node, "maxMessages", 10) as usize;
                        let mark_seen = node.data.config.get("markSeen").and_then(Value::as_bool).unwrap_or(false);
                        let attach_dir = Path::new(&workspace).join(".loors").join("email").join(run_id);

                        let messages = crate::email::fetch_imap_messages(
                            &imap,
                            &mailbox,
                            &search_query,
                            max_msgs,
                            mark_seen,
                            &attach_dir,
                            Path::new(&workspace),
                            None,
                            |_, _| true,
                        ).await?;
                        ctx.last_email_from.clear();
                        ctx.last_email_subject.clear();
                        ctx.last_email_message_id.clear();
                        ctx.last_email_attachments = "[]".into();
                        if let Some(first) = messages.first() {
                            ctx.last_email_from = first.from.clone();
                            ctx.last_email_subject = first.subject.clone();
                            ctx.last_email_message_id = first.message_id.clone();
                            ctx.last_email_attachments = serde_json::to_string(&first.attachments)
                                .unwrap_or_else(|_| "[]".to_string());
                        }
                        let json_out = serde_json::to_string(&messages).unwrap_or_else(|_| "[]".to_string());
                        ctx.last_email_output = json_out.clone();
                        ctx.node_outputs.insert(node.id.clone(), json_out.clone());
                        ctx.node_outputs.insert(node.data.title.clone(), json_out);
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Email Fetch: {} message(s) read from '{}'.", messages.len(), mailbox),
                        );
                        Ok(NodeStepOutcome::Continue("ok".to_string()))
                    }
                    "draft" | "send" => {
                        let from = ctx.render_template(&expand_env_vars(&config_str(node, "from", ""))).trim().to_string();
                        let to = parse_email_list(&ctx.render_template(&expand_env_vars(&config_str(node, "to", ""))));
                        let cc = parse_email_list(&ctx.render_template(&expand_env_vars(&config_str(node, "cc", ""))));
                        let subject = ctx.render_template(&config_str(node, "subject", "(sin asunto)"));
                        let body = ctx.render_template(&config_str(node, "bodyTemplate", "{{agent_output}}"));
                        let html = node.data.config.get("html").and_then(Value::as_bool).unwrap_or(false);
                        let in_reply_to = {
                            let r = ctx.render_template(&config_str(node, "inReplyTo", ""));
                            if r.trim().is_empty() { None } else { Some(r.trim().to_string()) }
                        };
                        let att_raw = ctx.render_template(&config_str(node, "attachmentsTemplate", ""));
                        let attachment_paths = parse_attachment_paths(&att_raw, &workspace)?;

                        let outbound = crate::email::OutboundEmail {
                            from: if from.is_empty() {
                                expand_env_vars(&config_str(node, "smtpUser", &config_str(node, "imapUser", "loors@localhost")))
                            } else {
                                from
                            },
                            to: to.clone(),
                            cc,
                            subject: subject.clone(),
                            body,
                            html,
                            in_reply_to,
                            attachment_paths: attachment_paths.clone(),
                        };
                        let raw_rfc5322 = crate::email::build_rfc5322_email(&outbound)?;

                        if action == "send" {
                            let smtp = crate::email::SmtpConfig {
                                host: expand_env_vars(&config_str(node, "smtpHost", "")).trim().to_string(),
                                port: email_port(node, "smtpPort", 587)?,
                                tls_mode: config_str(node, "smtpTlsMode", "starttls"),
                                username: expand_env_vars(&config_str(node, "smtpUser", "")).trim().to_string(),
                                password: expand_env_vars(&config_str(node, "smtpPassword", "")),
                                connection: config_str(node, "connection", "").trim().to_string(),
                            };
                            let smtp_resp = crate::email::send_smtp_email(&smtp, &outbound, &raw_rfc5322).await?;
                            let out = serde_json::json!({
                                "status": "sent",
                                "to": to,
                                "subject": subject,
                                "attachments": attachment_paths.len(),
                                "server": smtp_resp,
                            }).to_string();
                            ctx.last_email_output = out.clone();
                            ctx.node_outputs.insert(node.id.clone(), out.clone());
                            ctx.node_outputs.insert(node.data.title.clone(), out);
                            log(iter, LogStreamKind::System, format!("Email enviado a {}", to.join(", ")));
                            Ok(NodeStepOutcome::Continue("ok".to_string()))
                        } else {
                            let imap_host = expand_env_vars(&config_str(node, "imapHost", "")).trim().to_string();
                            let eml_rel = config_str(node, "emlPath", "").replace("{{run_id}}", run_id);
                            let eml_rel = ctx.render_template(&eml_rel).trim().to_string();
                            if imap_host.is_empty() && eml_rel.is_empty() {
                                return Err("El modo borrador requiere configurar IMAP (Drafts) o una ruta .eml en el workspace.".into());
                            }
                            let mut saved_eml: Option<String> = None;
                            if !eml_rel.is_empty() {
                                let target = crate::tools::resolve_safe_path(&workspace, &eml_rel)?;
                                if let Some(parent) = target.parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                std::fs::write(&target, &raw_rfc5322)
                                    .map_err(|e| format!("Error guardando borrador .eml: {e}"))?;
                                saved_eml = Some(eml_rel.clone());
                            }
                            let drafts_mailbox = config_str(node, "draftsMailbox", "Drafts");
                            if !imap_host.is_empty() {
                                let imap = crate::email::ImapConfig {
                                    host: imap_host,
                                    port: email_port(node, "imapPort", 993)?,
                                    tls: node.data.config.get("imapTls").and_then(Value::as_bool).unwrap_or(true),
                                    username: expand_env_vars(&config_str(node, "imapUser", "")).trim().to_string(),
                                    password: expand_env_vars(&config_str(node, "imapPassword", "")),
                                    connection: config_str(node, "connection", "").trim().to_string(),
                                };
                                crate::email::append_imap_draft(&imap, &drafts_mailbox, &raw_rfc5322).await?;
                            }
                            let out = serde_json::json!({
                                "status": "draft",
                                "to": to,
                                "subject": subject,
                                "mailbox": drafts_mailbox,
                                "eml_path": saved_eml,
                            }).to_string();
                            ctx.last_email_output = out.clone();
                            ctx.node_outputs.insert(node.id.clone(), out.clone());
                            ctx.node_outputs.insert(node.data.title.clone(), out);
                            log(
                                iter,
                                LogStreamKind::System,
                                format!("Borrador guardado (mailbox='{}', eml={:?}).", drafts_mailbox, saved_eml),
                            );
                            Ok(NodeStepOutcome::Continue("ok".to_string()))
                        }
                    }
                    other => Err(format!("Unsupported email action: '{other}' (use fetch, send or draft).")),
                }
            }.await;

            match email_res {
                Ok(outcome) => outcome,
                Err(msg) => {
                    ctx.last_email_output = msg.clone();
                    ctx.last_stderr = msg.clone();
                    log(iter, LogStreamKind::Stderr, msg.clone());
                    if find_next_node(&graph.edges, &node.id, "error").is_some() {
                        NodeStepOutcome::Continue("error".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg)
                    }
                }
            }
        }

        "notify" => {
            let channel = config_str(node, "channel", "telegram");
            let bot_token = expand_env_vars(&config_str(node, "botToken", ""));
            let chat_id = expand_env_vars(&config_str(node, "chatId", ""));
            let webhook_url = expand_env_vars(&config_str(node, "webhookUrl", ""));
            let msg_tpl = config_str(node, "messageTemplate", "{{agent_output}}");
            let rendered_msg = ctx.render_template(&msg_tpl);
            let message = if rendered_msg.trim().is_empty() {
                "Loors harness run finished.".to_string()
            } else {
                rendered_msg
            };
            let iter = ctx.iteration;

            let client = match reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("loors-studio/0.1")
                .timeout(Duration::from_secs(20))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    log(iter, LogStreamKind::Stderr, format!("Error cliente HTTP: {e}"));
                    return NodeStepOutcome::Continue("exec".to_string());
                }
            };

            match channel.as_str() {
                "telegram" => {
                    if bot_token.trim().is_empty() || chat_id.trim().is_empty() {
                        log(
                            iter,
                            LogStreamKind::Stderr,
                            "Notify Telegram omitido: falta botToken o chatId.".to_string(),
                        );
                        return NodeStepOutcome::Continue("exec".to_string());
                    }
                    let url = format!("https://api.telegram.org/bot{}/sendMessage", bot_token.trim());
                    // Split into <= 3900 char chunks to respect Telegram's 4096 char limit
                    let chars: Vec<char> = message.chars().collect();
                    let mut sent_ok = true;
                    for chunk in chars.chunks(3900) {
                        let part: String = chunk.iter().collect();
                        let res = client
                            .post(&url)
                            .json(&serde_json::json!({
                                "chat_id": chat_id.trim(),
                                "text": part,
                                "disable_web_page_preview": false
                            }))
                            .send()
                            .await;
                        match res {
                            Ok(r) if r.status().is_success() => {}
                            Ok(r) => {
                                let status = r.status();
                                let body = r.text().await.unwrap_or_default();
                                log(
                                    iter,
                                    LogStreamKind::Stderr,
                                    format!("Telegram returned HTTP {status}: {}", truncate(&body, 220)),
                                );
                                sent_ok = false;
                            }
                            Err(e) => {
                                log(iter, LogStreamKind::Stderr, format!("Error enviando a Telegram: {e}"));
                                sent_ok = false;
                            }
                        }
                    }
                    if sent_ok {
                        log(
                            iter,
                            LogStreamKind::System,
                            format!("Mensaje enviado a Telegram (chat_id={}).", chat_id.trim()),
                        );
                    }
                }
                "slack" => {
                    // Bot token + channel posts into a channel or thread; a webhook URL is the simple fallback.
                    let thread_ts = config_str(node, "threadTs", "");
                    if !bot_token.trim().is_empty() && !chat_id.trim().is_empty() {
                        let mut body = serde_json::json!({ "channel": chat_id.trim(), "text": truncate(&message, 39_000) });
                        if !thread_ts.trim().is_empty() {
                            body["thread_ts"] = serde_json::json!(thread_ts.trim());
                        }
                        let url = format!("{}/chat.postMessage", crate::triggers::slack_api_base());
                        match client.post(&url).bearer_auth(bot_token.trim()).json(&body).send().await {
                            Ok(r) => match r.json::<serde_json::Value>().await {
                                Ok(v) if v.get("ok").and_then(|o| o.as_bool()) == Some(true) => {
                                    log(iter, LogStreamKind::System, format!("Mensaje enviado a Slack ({}).", chat_id.trim()));
                                }
                                Ok(v) => {
                                    let reason = v.get("error").and_then(|e| e.as_str()).unwrap_or("error desconocido");
                                    log(iter, LogStreamKind::Stderr, format!("Slack rechazó el mensaje: {reason}"));
                                }
                                Err(e) => log(iter, LogStreamKind::Stderr, format!("Respuesta de Slack no válida: {e}")),
                            },
                            Err(e) => log(iter, LogStreamKind::Stderr, format!("Error enviando a Slack: {e}")),
                        }
                    } else if webhook_url.trim().is_empty() {
                        log(iter, LogStreamKind::Stderr, "Notify Slack omitido: falta botToken + chatId o webhookUrl.".to_string());
                    } else if let Err(err) = validate_outbound_http_url(webhook_url.trim(), env_http_allow_private()).await {
                        log(iter, LogStreamKind::Stderr, format!("Notify Slack bloqueado por política SSRF: {err}"));
                    } else {
                        match client.post(webhook_url.trim()).json(&serde_json::json!({ "text": truncate(&message, 39_000) })).send().await {
                            Ok(r) if r.status().is_success() => {
                                log(iter, LogStreamKind::System, "Notificación enviada a Slack Webhook.".to_string());
                            }
                            Ok(r) => log(iter, LogStreamKind::Stderr, format!("Slack Webhook devolvió HTTP {}.", r.status())),
                            Err(e) => log(iter, LogStreamKind::Stderr, format!("Error enviando a Slack: {e}")),
                        }
                    }
                }
                "discord" => {
                    if webhook_url.trim().is_empty() {
                        log(iter, LogStreamKind::Stderr, "Notify Discord omitido: falta webhookUrl.".to_string());
                    } else if let Err(err) = validate_outbound_http_url(webhook_url.trim(), env_http_allow_private()).await {
                        log(iter, LogStreamKind::Stderr, format!("Notify Discord blocked by SSRF policy: {err}"));
                    } else {
                        let content = truncate(&message, 1950);
                        match client
                            .post(webhook_url.trim())
                            .json(&serde_json::json!({ "content": content }))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                log(iter, LogStreamKind::System, "Notification sent to Discord Webhook.".to_string());
                            }
                            Ok(r) => {
                                log(iter, LogStreamKind::Stderr, format!("Discord Webhook returned HTTP {}.", r.status()));
                            }
                            Err(e) => {
                                log(iter, LogStreamKind::Stderr, format!("Error enviando a Discord: {e}"));
                            }
                        }
                    }
                }
                _ => {
                    if webhook_url.trim().is_empty() {
                        log(iter, LogStreamKind::Stderr, "Notify Webhook omitido: falta webhookUrl.".to_string());
                    } else if let Err(err) = validate_outbound_http_url(webhook_url.trim(), env_http_allow_private()).await {
                        log(iter, LogStreamKind::Stderr, format!("Notify Webhook blocked by SSRF policy: {err}"));
                    } else {
                        match client
                            .post(webhook_url.trim())
                            .json(&serde_json::json!({
                                "workflow": graph.name,
                                "iteration": iter,
                                "message": message
                            }))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                log(iter, LogStreamKind::System, "Notification sent to Webhook.".to_string());
                            }
                            Ok(r) => {
                                log(iter, LogStreamKind::Stderr, format!("Webhook returned HTTP {}.", r.status()));
                            }
                            Err(e) => {
                                log(iter, LogStreamKind::Stderr, format!("Error enviando al Webhook: {e}"));
                            }
                        }
                    }
                }
            }
            NodeStepOutcome::Continue("exec".to_string())
        }

        "database" => {
            let iter = ctx.iteration;
            let workspace = effective_workspace(graph, node_map, node, ctx);
            let started = std::time::Instant::now();
            let db_res: Result<crate::db::DbResult, String> = async {
                let engine = crate::db::Engine::parse(&config_str(node, "engine", "sqlite"))?;
                let query = config_str(node, "query", "");
                if crate::db::query_has_template(&query) {
                    return Err("The query does not accept {{variables}}: use parameters (?) and paramsTemplate.".into());
                }
                // Parse the parameter list first, then render each string on its own so
                // a value can never change the JSON structure or reach the SQL text.
                let raw_params = config_str(node, "paramsTemplate", "[]");
                let parsed: Value = serde_json::from_str(raw_params.trim())
                    .map_err(|e| format!("paramsTemplate is not a valid JSON array: {e}"))?;
                let Value::Array(items) = parsed else {
                    return Err("paramsTemplate debe ser un array JSON, p. ej. [\"{{agent_output}}\", 5]".into());
                };
                let params: Vec<Value> = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| db_param(ctx, i, v))
                    .collect::<Result<_, _>>()?;
                let (path, url) = if engine == crate::db::Engine::Sqlite {
                    let rel = Some(config_str(node, "path", ""))
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| ".loors/db/loors.sqlite".to_string());
                    (crate::tools::resolve_safe_path(&workspace, &rel)?, String::new())
                } else {
                    // Only ${ENV} is expanded: the URL (and its password) never goes through templates.
                    (
                        std::path::PathBuf::new(),
                        expand_env_vars(&config_str(node, "connectionUrl", "")).trim().to_string(),
                    )
                };
                let write = config_str(node, "mode", "read").eq_ignore_ascii_case("write");
                crate::db::execute(crate::db::DbRequest {
                    engine,
                    url,
                    path,
                    write,
                    create_if_missing: node
                        .data
                        .config
                        .get("createIfMissing")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    schema_sql: config_str(node, "schemaSql", ""),
                    query,
                    params,
                    max_rows: config_u64(node, "maxRows", 200) as usize,
                    timeout: Duration::from_secs(config_u64(node, "timeoutSeconds", 30).clamp(1, 600)),
                })
                .await
            }
            .await;
            match db_res {
                Ok(result) => {
                    ctx.last_db_row_count = result.rows.len();
                    ctx.last_db_result = result.to_json();
                    log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Database ({}): {} fila(s){}{} en {} ms.",
                            config_str(node, "engine", "sqlite"),
                            result.rows.len(),
                            result
                                .affected_rows
                                .map(|n| format!(", {n} afectada(s)"))
                                .unwrap_or_default(),
                            if result.truncated { " (truncado)" } else { "" },
                            started.elapsed().as_millis()
                        ),
                    );
                    NodeStepOutcome::Continue("ok".to_string())
                }
                Err(err) => {
                    ctx.last_db_row_count = 0;
                    ctx.last_db_result = serde_json::json!({ "error": err }).to_string();
                    log(iter, LogStreamKind::Stderr, format!("Database: {err}"));
                    NodeStepOutcome::Continue("error".to_string())
                }
            }
        }

        "http_request" => {
            let method = config_str(node, "method", "GET").to_uppercase();
            let raw_url = config_str(node, "url", "");
            let url = expand_env_vars(&ctx.render_template(&raw_url));
            let headers_raw = config_str(node, "headersJson", "{}");
            let body_tpl = config_str(node, "bodyTemplate", "");
            let iter = ctx.iteration;

            if url.trim().is_empty() {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    "HTTP Connector sin URL configurada.".to_string(),
                );
            }

            let force_block_private = std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let node_allow_private = node
                .data
                .config
                .get("allowPrivateNetwork")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let allow_private =
                !force_block_private && (env_http_allow_private() || node_allow_private);

            let initial_url = match validate_outbound_http_url(&url, allow_private).await {
                Ok(u) => u,
                Err(err) => {
                    let msg = format!("Error HTTP (SSRF bloqueado): {err}");
                    ctx.last_http_status = None;
                    ctx.last_http_response = msg.clone();
                    log(iter, LogStreamKind::Stderr, msg);
                    return NodeStepOutcome::Continue("error".to_string());
                }
            };

            log(
                iter,
                LogStreamKind::System,
                format!("HTTP {method} {initial_url}"),
            );

            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("loors-studio/0.1")
                .timeout(Duration::from_secs(30))
                .build();

            let Ok(client) = client else {
                return NodeStepOutcome::Finish(
                    RunOutcomeKind::Failed,
                    "No se pudo inicializar el cliente HTTP.".to_string(),
                );
            };

            let req_method = reqwest::Method::from_bytes(method.as_bytes())
                .unwrap_or(reqwest::Method::GET);
            let expanded_headers = expand_env_vars(&ctx.render_template(&headers_raw));
            let parsed_headers: Vec<(String, String)> =
                if let Ok(serde_json::Value::Object(map)) =
                    serde_json::from_str::<serde_json::Value>(&expanded_headers)
                {
                    map.into_iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                        .collect()
                } else {
                    Vec::new()
                };
            let rendered_body =
                if !body_tpl.trim().is_empty() && method != "GET" && method != "HEAD" {
                    Some(ctx.render_template(&body_tpl))
                } else {
                    None
                };

            // A connection supplies the Authorization header (OAuth token kept server-side).
            let connection = opt_config_str(node, "connection").map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
            let mut token_retried = false;
            let mut current_url = initial_url;
            let mut current_method = req_method;
            let mut current_body = rendered_body;
            let mut hops = 0usize;
            const MAX_REDIRECT_HOPS: usize = 5;
            const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

            let outcome = loop {
                let mut req = client.request(current_method.clone(), current_url.clone());
                for (k, v) in &parsed_headers {
                    if (hops > 0 || connection.is_some()) && k.eq_ignore_ascii_case("authorization") {
                        continue;
                    }
                    req = req.header(k.as_str(), v.as_str());
                }
                if let Some(id) = &connection {
                    match crate::connections::authorization_for(id, &current_url).await {
                        Ok(Some(value)) => {
                            req = req.header("Authorization", value);
                        }
                        // After a redirect to another host the token stays home.
                        Ok(None) if hops > 0 => {}
                        Ok(None) => {
                            break Err(format!("Connection '{id}' is not allowed to send its token to {}", current_url.host_str().unwrap_or("this host")));
                        }
                        Err(err) => break Err(err),
                    }
                }
                if let Some(ref b) = current_body {
                    req = req.header("Content-Type", "application/json").body(b.clone());
                }
                match req.send().await {
                    Ok(mut resp) => {
                        let status = resp.status().as_u16();
                        if matches!(status, 301 | 302 | 303 | 307 | 308) {
                            if hops >= MAX_REDIRECT_HOPS {
                                break Err("Too many HTTP redirects".to_string());
                            }
                            let Some(loc) = resp
                                .headers()
                                .get(reqwest::header::LOCATION)
                                .and_then(|v| v.to_str().ok())
                            else {
                                break Ok((status, false, String::new()));
                            };
                            let next_url = match current_url.join(loc) {
                                Ok(u) => u,
                                Err(_) => break Err("Invalid HTTP redirect target".to_string()),
                            };
                            if let Err(err) =
                                validate_outbound_http_url(next_url.as_str(), allow_private).await
                            {
                                break Err(format!("Redirect blocked by SSRF policy: {err}"));
                            }
                            if status == 303
                                || (matches!(status, 301 | 302)
                                    && current_method == reqwest::Method::POST)
                            {
                                current_method = reqwest::Method::GET;
                                current_body = None;
                            }
                            current_url = next_url;
                            hops += 1;
                            continue;
                        }
                        if status == 401 && !token_retried {
                            if let Some(id) = &connection {
                                // The provider rejected the token: get a fresh one and try once more.
                                token_retried = true;
                                crate::connections::invalidate(id).await;
                                continue;
                            }
                        }
                        let ok = resp.status().is_success();
                        let mut bytes = Vec::new();
                        let mut overflow = false;
                        while let Ok(Some(chunk)) = resp.chunk().await {
                            if bytes.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
                                overflow = true;
                                break;
                            }
                            bytes.extend_from_slice(&chunk);
                        }
                        if overflow {
                            break Err("HTTP response exceeds 8 MiB limit".to_string());
                        }
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        break Ok((status, ok, text));
                    }
                    Err(err) => break Err(format!("Error HTTP: {err}")),
                }
            };

            match outcome {
                Ok((status, ok, text)) => {
                    ctx.last_http_status = Some(status);
                    ctx.last_http_response = text.clone();
                    if ok && ctx.current_prompt.trim().is_empty() {
                        ctx.current_prompt = text.clone();
                    }
                    log(
                        iter,
                        LogStreamKind::Stdout,
                        format!("HTTP {status} ({} bytes): {}", text.len(), truncate(&text, 220)),
                    );
                    NodeStepOutcome::Continue(if ok { "ok" } else { "error" }.to_string())
                }
                Err(msg) => {
                    ctx.last_http_status = None;
                    ctx.last_http_response = msg.clone();
                    log(iter, LogStreamKind::Stderr, msg);
                    NodeStepOutcome::Continue("error".to_string())
                }
            }
        }

        "custom" => {
            let runner = config_str(node, "runner", "shell");
            let branch_on_exit = node
                .data
                .config
                .get("branchOnExit")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let iter = ctx.iteration;

            match runner.as_str() {
                "prompt" => {
                    let tpl = config_str(node, "promptTemplate", "{{current_prompt}}");
                    let rendered = render_with_node_fields(&tpl, ctx, node);
                    let connected_model = find_connected_model_node(graph, node_map, &node.id);
                    let installed_runtime = find_installed_binary(backend.clone());

                    if let Some(model_node) = connected_model {
                        let model_path = config_str(model_node, "modelPath", "");
                        let is_cloud = crate::inference::cloud::is_cloud_model(&model_path);
                        if is_cloud || (installed_runtime.is_some() && Path::new(&model_path).exists()) {
                            let (port_res, model_profile) = if is_cloud {
                                (Ok(None), crate::inference::ModelTuningProfile::default())
                            } else {
                                let rt = installed_runtime.unwrap();
                                let raw_ctx = config_u64(model_node, "contextSize", 0) as u32;
                                let (load_cfg, prof) = resolve_load_config_with_profile(
                                    rt.binary_path,
                                    &model_path,
                                    if raw_ctx > 0 { Some(raw_ctx) } else { None },
                                    opt_config_str(model_node, "mmprojPath"),
                                );
                                (llama.lease_for_request(load_cfg, Some(cancel)).await.map(Some), prof)
                            };
                            let temperature = config_f32(model_node, "temperature", model_profile.temperature);
                            match port_res {
                                Ok(port_opt) => {
                                    let output_schema = match opt_config_str(node, "outputSchema").filter(|s| !s.trim().is_empty()) {
                                        None => None,
                                        Some(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                                            Ok(schema) => Some(schema),
                                            Err(err) => {
                                                log(iter, LogStreamKind::Stderr, format!("outputSchema is not valid JSON: {err}"));
                                                return NodeStepOutcome::Continue("error".to_string());
                                            }
                                        },
                                    };
                                    let max_repairs = config_u64(node, "schemaRepairAttempts", 2).min(5) as usize;
                                    let first_prompt = match &output_schema {
                                        Some(schema) => format!(
                                            "{rendered}\n\nAnswer with only a JSON value that satisfies this JSON Schema, with no text around it:\n{schema}"
                                        ),
                                        None => rendered.clone(),
                                    };
                                    let user_message = |text: String| ChatMessage {
                                        role: "user".into(),
                                        content: Some(text),
                                        tool_calls: None,
                                        tool_call_id: None,
                                        image_paths: Vec::new(),
                                    };
                                    let mut conversation = vec![user_message(first_prompt)];
                                    let mut repairs = 0usize;
                                    let custom_res = loop {
                                        let req = ChatRequest {
                                            messages: conversation.clone(),
                                            tools: Vec::new(),
                                            temperature,
                                            top_p: Some(config_f32(model_node, "topP", model_profile.top_p)),
                                            max_tokens: None,
                                            min_p: Some(model_profile.min_p),
                                            repeat_penalty: Some(model_profile.repeat_penalty),
                                            seed: Some(model_profile.seed),
                                            reasoning_effort: opt_config_str(node, "reasoningEffort"),
                                        };
                                        if let Err(outcome) = reserve_llm_call(ctx) { return outcome; }
                                        let answer = if let Some(lease) = port_opt.as_ref() {
                                            llama.chat_stream(lease.port, req, Some(cancel), |_, _| {}).await
                                        } else {
                                            crate::inference::cloud::chat_stream_cloud(
                                                &model_path,
                                                req,
                                                Some(cancel),
                                                |_, _| {},
                                            )
                                            .await
                                        };
                                        let Some(schema) = output_schema.as_ref() else { break answer };
                                        let Ok(mut resp) = answer else { break answer };
                                        let problems = match crate::schema_check::extract_json(&resp.content) {
                                            None => vec!["the answer is not valid JSON".to_string()],
                                            Some(value) => {
                                                let problems = crate::schema_check::validate(schema, &value);
                                                if problems.is_empty() {
                                                    resp.content = value.to_string();
                                                    break Ok(resp);
                                                }
                                                problems
                                            }
                                        };
                                        if repairs >= max_repairs {
                                            log(
                                                iter,
                                                LogStreamKind::Stderr,
                                                format!("Structured output still invalid after {repairs} repair attempt(s): {}", problems.join("; ")),
                                            );
                                            return NodeStepOutcome::Continue("error".to_string());
                                        }
                                        repairs += 1;
                                        log(
                                            iter,
                                            LogStreamKind::System,
                                            format!("Structured output invalid ({}); asking the model to repair it ({repairs}/{max_repairs}).", problems.join("; ")),
                                        );
                                        conversation.push(ChatMessage {
                                            role: "assistant".into(),
                                            content: Some(resp.content),
                                            tool_calls: None,
                                            tool_call_id: None,
                                            image_paths: Vec::new(),
                                        });
                                        conversation.push(user_message(format!(
                                            "That answer does not satisfy the JSON Schema:\n- {}\nReturn only the corrected JSON value.",
                                            problems.join("\n- ")
                                        )));
                                    };
                                    match custom_res {
                                        Ok(resp) => {
                                            ctx.last_custom_output = resp.content.clone();
                                            ctx.last_agent_output = resp.content.clone();
                                            log(iter, LogStreamKind::Agent, resp.content);
                                            return NodeStepOutcome::Continue("ok".to_string());
                                        }
                                        Err(err) if err == "__CANCELLED__" => {
                                            return NodeStepOutcome::Finish(
                                                RunOutcomeKind::Cancelled,
                                                "Custom Prompt detenido por el usuario.".to_string(),
                                            );
                                        }
                                        Err(err) => {
                                            log(iter, LogStreamKind::Stderr, err);
                                            return NodeStepOutcome::Continue("error".to_string());
                                        }
                                    }
                                }
                                Err(err) => {
                                    log(iter, LogStreamKind::Stderr, err);
                                    return NodeStepOutcome::Continue("error".to_string());
                                }
                            }
                        }
                    }
                    log(
                        iter,
                        LogStreamKind::Agent,
                        format!("[Custom Prompt Mock] {}", truncate(&rendered, 240)),
                    );
                    ctx.last_custom_output = rendered;
                    NodeStepOutcome::Continue("ok".to_string())
                }

                "http" => {
                    let method = config_str(node, "httpMethod", "POST").to_uppercase();
                    let url = expand_env_vars(&render_with_node_fields(
                        &config_str(node, "httpUrl", ""),
                        ctx,
                        node,
                    ));
                    let headers_raw = expand_env_vars(&render_with_node_fields(
                        &config_str(node, "httpHeaders", "{}"),
                        ctx,
                        node,
                    ));
                    let body = render_with_node_fields(
                        &config_str(node, "httpBody", ""),
                        ctx,
                        node,
                    );
                    log(iter, LogStreamKind::System, format!("Custom HTTP {method} {url}"));

                    let Ok(client) = reqwest::Client::builder()
                        .user_agent("loors-studio/0.1")
                        .timeout(Duration::from_secs(30))
                        .build()
                    else {
                        return NodeStepOutcome::Continue("error".to_string());
                    };
                    let req_method = reqwest::Method::from_bytes(method.as_bytes())
                        .unwrap_or(reqwest::Method::POST);
                    let mut req = client.request(req_method, &url);
                    if let Ok(serde_json::Value::Object(map)) =
                        serde_json::from_str::<serde_json::Value>(&headers_raw)
                    {
                        for (k, v) in map {
                            if let Some(s) = v.as_str() {
                                req = req.header(&k, s);
                            }
                        }
                    }
                    if !body.trim().is_empty() && method != "GET" && method != "HEAD" {
                        req = req.header("Content-Type", "application/json").body(body);
                    }
                    match req.send().await {
                        Ok(resp) => {
                            let ok = resp.status().is_success();
                            let status = resp.status().as_u16();
                            let text = resp.text().await.unwrap_or_default();
                            ctx.last_http_status = Some(status);
                            ctx.last_http_response = text.clone();
                            ctx.last_custom_output = text.clone();
                            log(
                                iter,
                                LogStreamKind::Stdout,
                                format!("HTTP {status}: {}", truncate(&text, 220)),
                            );
                            NodeStepOutcome::Continue(if ok { "ok" } else { "error" }.to_string())
                        }
                        Err(err) => {
                            log(iter, LogStreamKind::Stderr, format!("Error HTTP: {err}"));
                            NodeStepOutcome::Continue("error".to_string())
                        }
                    }
                }

                _ => {
                    let cmd_tpl = config_str(node, "commandTemplate", "");
                    let cmd_str = render_with_node_fields(&cmd_tpl, ctx, node);
                    if cmd_str.trim().is_empty() {
                        log(iter, LogStreamKind::Stderr, "Custom node sin comando.".into());
                        return NodeStepOutcome::Continue("error".to_string());
                    }
                    let node_ws = effective_workspace(graph, node_map, node, ctx);
                    log(iter, LogStreamKind::System, format!("Custom CLI en '{node_ws}': $ {cmd_str}"));
                    match run_shell_command(&cmd_str, &node_ws, 120, cancel, |s, line| {
                        log(iter, s, line);
                    })
                    .await
                    {
                        Ok((code, stdout, stderr)) => {
                            ctx.last_exit_code = Some(code);
                            ctx.last_stdout = stdout.clone();
                            ctx.last_stderr = stderr;
                            ctx.last_custom_output = stdout;
                            if branch_on_exit {
                                NodeStepOutcome::Continue(
                                    if code == 0 { "ok" } else { "error" }.to_string(),
                                )
                            } else {
                                NodeStepOutcome::Continue("ok".to_string())
                            }
                        }
                        Err(ShellRunError::Cancelled) => NodeStepOutcome::Finish(
                            RunOutcomeKind::Cancelled,
                            "Custom Node detenido por el usuario.".to_string(),
                        ),
                        Err(ShellRunError::Failed(msg)) => {
                            log(iter, LogStreamKind::Stderr, msg);
                            NodeStepOutcome::Continue("error".to_string())
                        }
                    }
                }
            }
        }

        "subgraph" => {
            let iter = ctx.iteration;
            if depth >= 5 {
                let msg = "Maximum sub-harness depth reached (5).".to_string();
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }

            let wf_path = config_str(node, "workflowPath", "");
            let input_tpl = config_str(node, "inputTemplate", "{{current_prompt}}");
            if wf_path.trim().is_empty() {
                log(
                    iter,
                    LogStreamKind::Stderr,
                    "Sub-harness has no .loors.json path configured.".into(),
                );
                return NodeStepOutcome::Continue("error".to_string());
            }

            let raw = match (|| -> std::io::Result<String> {
                use std::io::Read;
                let root = std::fs::canonicalize(&ctx.workspace)?;
                let candidate = root.join(&wf_path).canonicalize()?;
                if !candidate.starts_with(&root) || !candidate.is_file() {
                    return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Subworkflow outside workspace"));
                }
                let mut raw = String::new();
                std::fs::File::open(candidate)?.take(4 * 1024 * 1024 + 1).read_to_string(&mut raw)?;
                if raw.len() > 4 * 1024 * 1024 {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Subworkflow exceeds size limit"));
                }
                Ok(raw)
            })() {
                Ok(r) => r,
                Err(e) => {
                    log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Could not read sub-harness '{}': {e}", wf_path),
                    );
                    return NodeStepOutcome::Continue("error".to_string());
                }
            };

            let mut sub_graph: WorkflowGraph = match serde_json::from_str(&raw) {
                Ok(g) => g,
                Err(e) => {
                    log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Invalid sub-harness JSON: {e}"),
                    );
                    return NodeStepOutcome::Continue("error".to_string());
                }
            };

            // Inject parent's rendered prompt and workspace into sub-harness task_input
            let injected_prompt = ctx.render_template(&input_tpl);
            if let Some(sub_in) = sub_graph.nodes.iter_mut().find(|n| n.data.kind == "task_input") {
                sub_in.data.config.insert(
                    "prompt".to_string(),
                    serde_json::Value::String(injected_prompt),
                );
                if !ctx.workspace.trim().is_empty() && ctx.workspace != "." {
                    sub_in.data.config.insert(
                        "workspace".to_string(),
                        serde_json::Value::String(ctx.workspace.clone()),
                    );
                }
            }

            log(
                iter,
                LogStreamKind::System,
                format!("Running sub-harness '{}' (level {})...", sub_graph.name, depth + 1),
            );

            let sub_run_id = format!("{run_id}-sub{}-{}", depth + 1, crate::headless::generate_random_token());
            let sub_emit = emit.clone();
            let sub_emitter: EventEmitter = Arc::new(move |ev| {
                // Forward logs and human gates from sub-harness, keep parent run lifecycle clean
                if matches!(
                    ev,
                    EngineEvent::NodeLog { .. } | EngineEvent::HumanGateWaiting { .. }
                ) {
                    sub_emit(ev);
                }
            });
            let sub_outcome = execute_graph_with_depth(
                sub_run_id,
                sub_graph,
                backend.clone(),
                llama.clone(),
                gate_slot.clone(),
                cancel.clone(),
                sub_emitter,
                depth + 1,
                None,
                None,
            )
            .await;

            match sub_outcome {
                RunOutcomeKind::Exhausted => NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, "Sub-harness exhausted.".into()),
                RunOutcomeKind::Completed => {
                    log(iter, LogStreamKind::System, "Sub-harness completed successfully.".into());
                    NodeStepOutcome::Continue("ok".to_string())
                }
                RunOutcomeKind::Cancelled => NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Sub-harness cancelled.".to_string(),
                ),
                other => {
                    log(
                        iter,
                        LogStreamKind::Stderr,
                        format!("Sub-harness finished with status {:?}.", other),
                    );
                    NodeStepOutcome::Continue("error".to_string())
                }
            }
        }

        "parallel_fanout" => {
            let iter = ctx.iteration;
            if depth >= 4 {
                log(iter, LogStreamKind::Stderr, "Maximum parallelism depth reached.".into());
                return NodeStepOutcome::Continue("merged".to_string());
            }

            let use_worktrees = node
                .data
                .config
                .get("useWorktrees")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let branch_a = find_next_node(&graph.edges, &node.id, "branch_a");
            let branch_b = find_next_node(&graph.edges, &node.id, "branch_b");

            let run_branch = |label: &'static str, start_target: Option<String>| {
                let spec = start_target.map(|target| BranchSpec {
                    label: label.to_string(),
                    run_id: format!("{run_id}-{label}"),
                    start_target: target,
                    prompt: ctx.current_prompt.clone(),
                    workspace: ctx.workspace.clone(),
                    use_worktrees,
                    entry: Vec::new(),
                });
                async move {
                    let Some(spec) = spec else {
                        return (None, format!("=== Rama {label} ===\n(no conectada)"));
                    };
                    let branch = run_branch_graph(spec, graph, backend, llama, gate_slot, cancel, emit, depth).await;
                    if let Some(note) = branch.note {
                        return (None, format!("=== Rama {label} ===\n{note}"));
                    }
                    let report = format!(
                        "=== Rama {label} (outcome: {:?}) ===\nLogs:\n{}\nDiff:\n{}",
                        branch.outcome,
                        truncate(&branch.logs, 1500),
                        truncate(&branch.diff, 2000)
                    );
                    (branch.outcome, report)
                }
            };

            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Parallel Fan-Out: ejecutando Rama A y Rama B en paralelo (git worktrees = {use_worktrees})..."
                ),
            );

            let ((outcome_a, res_a), (outcome_b, res_b)) =
                tokio::join!(run_branch("A", branch_a), run_branch("B", branch_b));
            if [outcome_a, outcome_b].into_iter().any(|outcome| matches!(outcome, Some(RunOutcomeKind::Exhausted))) {
                return NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, format!("{res_a}\n\n{res_b}"));
            }
            let merged_report = format!("{res_a}\n\n{res_b}");
            ctx.last_custom_output = merged_report.clone();
            ctx.current_prompt = format!(
                "Compara los resultados de las dos ramas ejecutadas en paralelo y elige o sintetiza la mejor solución:\n\n{merged_report}"
            );
            log(
                iter,
                LogStreamKind::System,
                "Parallel Fan-Out completado. Resultados combinados disponibles en {{custom_output}} y {{current_prompt}}.".into(),
            );
            NodeStepOutcome::Continue("merged".to_string())
        }

        "parallel_map" => {
            let iter = ctx.iteration;
            ctx.branch_results.clear();
            if depth >= 4 {
                log(iter, LogStreamKind::Stderr, "Maximum parallelism depth reached.".into());
                return NodeStepOutcome::Continue("merged".to_string());
            }
            let Some(target) = find_next_node(&graph.edges, &node.id, "each") else {
                log(iter, LogStreamKind::Stderr, "Parallel Map: connect the 'each' port to the steps every attempt runs.".into());
                return NodeStepOutcome::Continue("merged".to_string());
            };
            let variants = super::verifier::lines_of(node.data.config.get("variants"));
            let total = if variants.is_empty() { config_u64(node, "count", 3).clamp(1, 16) as usize } else { variants.len().min(16) };
            let concurrency = config_u64(node, "maxConcurrency", 2).clamp(1, 8) as usize;
            let use_worktrees = node.data.config.get("useWorktrees").and_then(Value::as_bool).unwrap_or(false);
            let calls = config_u64(node, "branchMaxLlmCalls", 0);
            let seconds = config_u64(node, "branchMaxSeconds", 0);
            let template = config_str(
                node,
                "promptTemplate",
                if variants.is_empty() { "{{current_prompt}}" } else { "{{current_prompt}}\n\nApproach for this attempt: {{variant}}" },
            );

            let mut specs = Vec::with_capacity(total);
            for index in 1..=total {
                let variant = variants.get(index - 1).cloned().unwrap_or_default();
                // Every template of the attempt sees its own number and variant.
                let mut view = ctx.clone();
                view.branch_index = index;
                view.branch_total = total;
                view.variant = variant.clone();
                let mut entry: Vec<(&'static str, Value)> = vec![
                    ("branchIndex", serde_json::json!(index)),
                    ("branchTotal", serde_json::json!(total)),
                    ("variant", serde_json::json!(variant)),
                ];
                if calls > 0 {
                    entry.push(("maxLlmCalls", serde_json::json!(calls)));
                }
                if seconds > 0 {
                    entry.push(("maxRunSeconds", serde_json::json!(seconds)));
                }
                specs.push((
                    index,
                    variant,
                    BranchSpec {
                        label: format!("m{index}"),
                        run_id: format!("{run_id}-m{index}"),
                        start_target: target.clone(),
                        prompt: view.render_template(&template),
                        workspace: ctx.workspace.clone(),
                        use_worktrees,
                        entry,
                    },
                ));
            }
            log(iter, LogStreamKind::System, format!("Parallel Map: {total} attempt(s), {concurrency} at a time."));
            use futures_util::stream::{self, StreamExt};
            let mut finished: Vec<(usize, String, BranchOutcome)> = stream::iter(specs.into_iter().map(|(index, variant, spec)| async move {
                (index, variant, run_branch_graph(spec, graph, backend, llama, gate_slot, cancel, emit, depth).await)
            }))
            .buffer_unordered(concurrency)
            .collect()
            .await;
            if cancel.load(Ordering::SeqCst) {
                return NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Run stopped by the user.".into());
            }
            finished.sort_by_key(|(index, _, _)| *index);
            let result_template = config_str(node, "resultTemplate", "{{agent_output}}");
            ctx.branch_results = finished.into_iter().map(|(index, variant, branch)| summarise_branch(index, variant, &result_template, branch)).collect();
            let count = |verdict: &str| ctx.branch_results.iter().filter(|b| b.verdict == verdict).count();
            log(
                iter,
                LogStreamKind::System,
                format!("Parallel Map finished: {} pass, {} fail, {} cheat, {} unverified.", count("pass"), count("fail"), count("cheat"), count("none")),
            );
            ctx.last_custom_output = serde_json::to_string(&ctx.branch_results).unwrap_or_default();
            NodeStepOutcome::Continue("merged".to_string())
        }

        "select" => {
            let iter = ctx.iteration;
            let strategy = config_str(node, "strategy", "best_score");
            let require_pass = node.data.config.get("requirePass").and_then(Value::as_bool).unwrap_or(true);
            let dedupe = node.data.config.get("dedupe").and_then(Value::as_bool).unwrap_or(true);
            let chosen = select_attempts(&ctx.branch_results, &strategy, require_pass, dedupe);
            ctx.last_custom_output = chosen.report.clone();
            match chosen.picked {
                Some(result) => {
                    log(iter, LogStreamKind::System, format!("Select ({strategy}): {}", chosen.summary));
                    ctx.last_agent_output = result.clone();
                    if strategy == "merge" {
                        ctx.current_prompt = result.clone();
                    }
                    ctx.node_outputs.insert(node.id.clone(), result.clone());
                    ctx.node_outputs.insert(node.data.title.clone(), result);
                    NodeStepOutcome::Continue("exec".to_string())
                }
                None => {
                    log(iter, LogStreamKind::Stderr, format!("Select ({strategy}): {}", chosen.summary));
                    ctx.last_judge_reason = chosen.summary.clone();
                    ctx.last_stderr = chosen.summary;
                    if find_next_node(&graph.edges, &node.id, "none").is_some() {
                        NodeStepOutcome::Continue("none".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Failed, ctx.last_stderr.clone())
                    }
                }
            }
        }

        "swarm" => {
            let iter = ctx.iteration;
            let node_ws = effective_workspace(graph, node_map, node, ctx);
            let connected_model = find_connected_model_node(graph, node_map, &node.id);
            let default_model_path = connected_model
                .map(|m| config_str(m, "modelPath", ""))
                .unwrap_or_default();

            let raw_objective = config_str(node, "objectiveTemplate", "{{current_prompt}}");
            let rendered_objective = ctx.render_template(&raw_objective);
            let raw_coord_prompt = config_str(
                node,
                "coordinatorPrompt",
                "Eres el coordinador del enjambre. Descompón el objetivo, asigna tareas claras con @worker, revisa sus entregas y llama a swarm_finish con la síntesis final.",
            );
            let rendered_coord_prompt = ctx.render_template(&raw_coord_prompt);

            let mut swarm_cfg = crate::engine::swarm::parse_swarm_config(
                &node.data.config,
                rendered_objective,
                rendered_coord_prompt,
            );
            for worker in &mut swarm_cfg.workers {
                if !worker.objective.trim().is_empty() {
                    worker.objective = ctx.render_template(&worker.objective);
                }
                for file in &mut worker.required_files {
                    *file = ctx.render_template(file).trim().to_string();
                }
                worker.required_files.retain(|f| !f.is_empty());
            }

            if default_model_path.trim().is_empty()
                && swarm_cfg
                    .workers
                    .iter()
                    .all(|w| w.model_path.trim().is_empty())
            {
                let msg = "El nodo Swarm necesita un nodo 'local_model' conectado al puerto 'model_ref' (o un modelo configurado en sus workers).".to_string();
                log(iter, LogStreamKind::Stderr, msg.clone());
                ctx.last_swarm_output = msg;
                if find_next_node(&graph.edges, &node.id, "error").is_some() {
                    return NodeStepOutcome::Continue("error".to_string());
                }
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, ctx.last_swarm_output.clone());
            }

            let defaults = if let Some(m) = connected_model {
                let raw_ctx = config_u64(m, "contextSize", 0) as u32;
                let max_tok = config_u64(m, "maxTokens", 0) as u32;
                crate::engine::swarm::SwarmModelDefaults {
                    model_path: default_model_path.clone(),
                    context_size: if raw_ctx > 0 { Some(raw_ctx) } else { None },
                    mmproj_path: opt_config_str(m, "mmprojPath"),
                    temperature: config_f32(m, "temperature", 0.35),
                    top_p: Some(config_f32(m, "topP", 0.95)),
                    max_tokens: if max_tok > 0 { Some(max_tok) } else { None },
                    repeat_penalty: Some(1.05),
                    reasoning_effort: opt_config_str(node, "reasoningEffort"),
                }
            } else {
                let fallback_model = swarm_cfg
                    .workers
                    .iter()
                    .find(|w| !w.model_path.trim().is_empty())
                    .map(|w| w.model_path.clone())
                    .unwrap_or_default();
                crate::engine::swarm::SwarmModelDefaults {
                    model_path: fallback_model,
                    context_size: None,
                    mmproj_path: None,
                    temperature: 0.35,
                    top_p: Some(0.95),
                    max_tokens: None,
                    repeat_penalty: Some(1.05),
                    reasoning_effort: opt_config_str(node, "reasoningEffort"),
                }
            };

            let mut extra_parts = Vec::new();
            let skill_nodes =
                find_connected_nodes_by_handle(graph, node_map, &node.id, "skill_ref");
            for sn in skill_nodes {
                let skill_path = config_str(sn, "skillPath", "");
                let inline_body = config_str(sn, "inlineInstructions", "");
                if !skill_path.trim().is_empty() && Path::new(&skill_path).exists() {
                    if let Ok(sk) = load_skill_file(Path::new(&skill_path)) {
                        extra_parts.push(format!("### Skill: {}\n{}", sk.name, sk.body));
                    }
                } else if !inline_body.trim().is_empty() {
                    extra_parts.push(format!("### Skill: {}\n{}", sn.data.title, inline_body));
                }
            }
            if !ctx.last_rag_context.trim().is_empty() {
                extra_parts.push(format!("### Contexto RAG\n{}", ctx.last_rag_context));
            }
            if !ctx.last_memory.trim().is_empty() {
                extra_parts.push(format!("### Memoria\n{}", ctx.last_memory));
            }
            let extra_context = extra_parts.join("\n\n");

            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Swarm iniciado: {} workers (maxRounds={}, maxConcurrency={}, worktrees={})...",
                    swarm_cfg.workers.len(),
                    swarm_cfg.max_rounds,
                    swarm_cfg.max_concurrency,
                    swarm_cfg.use_worktrees
                ),
            );

            match crate::engine::swarm::run_swarm_node(
                run_id,
                &node.id,
                &node.data.title,
                iter,
                &node_ws,
                swarm_cfg,
                defaults,
                &extra_context,
                backend.clone(),
                llama.clone(),
                cancel.clone(),
                emit.clone(),
            )
            .await
            {
                Ok(res) => {
                    ctx.last_swarm_output = res.output.clone();
                    ctx.last_swarm_board = res.board_transcript;
                    ctx.last_agent_output = res.output.clone();
                    ctx.node_outputs.insert(node.id.clone(), res.output.clone());
                    ctx.node_outputs.insert(node.data.title.clone(), res.output);
                    log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Swarm finalizado (converged={}). Resultado disponible en {{{{swarm_output}}}} y {{{{agent_output}}}}.",
                            res.converged
                        ),
                    );
                    if res.converged {
                        NodeStepOutcome::Continue("exec".to_string())
                    } else if find_next_node(&graph.edges, &node.id, "error").is_some() {
                        NodeStepOutcome::Continue("error".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, ctx.last_swarm_output.clone())
                    }
                }
                Err(err) if err == LLM_BUDGET_EXHAUSTED => NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, err),
                Err(err) if err == "__CANCELLED__" => NodeStepOutcome::Finish(
                    RunOutcomeKind::Cancelled,
                    "Run stopped immediately by the user.".to_string(),
                ),
                Err(err) => {
                    log(iter, LogStreamKind::Stderr, format!("Swarm error: {err}"));
                    ctx.last_swarm_output = err.clone();
                    if find_next_node(&graph.edges, &node.id, "error").is_some() {
                        NodeStepOutcome::Continue("error".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Failed, err)
                    }
                }
            }
        }

        "for_each" => {
            let iter = ctx.iteration;
            if !ctx.for_each_queues.contains_key(&node.id) {
                let raw_src = config_str(node, "itemsSource", "{{agent_output}}");
                let rendered = ctx.render_template(&raw_src);
                let split_mode = config_str(node, "splitMode", "auto");
                let max_items = config_u64(node, "maxItems", 0) as usize;
                let mut items = parse_for_each_items(&rendered, &split_mode);
                if max_items > 0 && items.len() > max_items {
                    items.truncate(max_items);
                }
                ctx.for_each_queues.insert(node.id.clone(), items);
                ctx.for_each_index.insert(node.id.clone(), 0);
            }

            let idx = *ctx.for_each_index.get(&node.id).unwrap_or(&0);
            let total = ctx
                .for_each_queues
                .get(&node.id)
                .map(|q| q.len())
                .unwrap_or(0);

            if idx < total {
                let item = ctx.for_each_queues[&node.id][idx].clone();
                ctx.for_each_index.insert(node.id.clone(), idx + 1);
                ctx.current_item = item.clone();
                ctx.current_item_index = idx + 1;
                ctx.current_item_total = total;
                ctx.current_prompt = item.clone();
                log(
                    iter,
                    LogStreamKind::System,
                    format!("For Each [{}/{total}]: {}", idx + 1, truncate(&item, 160)),
                );
                NodeStepOutcome::Continue("each".to_string())
            } else {
                ctx.for_each_queues.remove(&node.id);
                ctx.for_each_index.remove(&node.id);
                log(
                    iter,
                    LogStreamKind::System,
                    format!("For Each completed ({total} items)."),
                );
                NodeStepOutcome::Continue("done".to_string())
            }
        }

        "create_excel" | "create_csv" | "create_word" | "create_pdf" | "read_document" => {
            let workspace = effective_workspace(graph, node_map, node, ctx);
            let path_template = config_str(node, "path", "").replace("{{run_id}}", run_id);
            let path = ctx.render_template(&path_template);
            let kind = node.data.kind.as_str();
            let result = async {
                if kind == "read_document" {
                    let supported = Path::new(&path).extension().is_some_and(|ext| {
                        [
                            "docx", "odt", "xlsx", "pptx", "epub", "pdf", "csv", "txt", "md",
                            "png", "jpg", "jpeg", "webp", "bmp", "tiff", "tif",
                        ]
                        .iter()
                        .any(|format| ext.eq_ignore_ascii_case(format))
                    });
                    if !supported {
                        return Err("Formato no soportado en Leer Documento (usa .pdf, .docx, .odt, .xlsx, .pptx, .epub, .csv, .txt, .md o imagen).".into());
                    }
                    // Page images for a vision model: the output is a JSON list of image paths, which
                    // a For Each node can walk, passing `{{item}}` as the next node's image.
                    if node.data.config.get("renderPages").and_then(Value::as_bool) == Some(true) {
                        let out_dir = ctx.render_template(&config_str(node, "pagesDir", ".loors/pages/{{run_id}}").replace("{{run_id}}", run_id));
                        let pages = crate::tools::pdf_pages::render_pdf_pages(
                            &workspace, &path, out_dir.trim(), config_u64(node, "dpi", 150) as u32,
                            config_u64(node, "startPage", 0) as usize, config_u64(node, "endPage", 0) as usize,
                        ).await?;
                        return Ok(serde_json::json!(pages).to_string());
                    }
                    let input = crate::tools::resolve_safe_path(&workspace, &path)?;
                    let full_text = crate::tools::docs::read_document_or_text(&input).await?;
                    let sp = config_u64(node, "startPage", 0);
                    let ep = config_u64(node, "endPage", 0);
                    return Ok(crate::tools::docs::slice_document_pages(
                        &full_text,
                        (sp > 0).then_some(sp as usize),
                        (ep > 0).then_some(ep as usize),
                    ));
                }
                let source = ctx.render_template(&config_str(node, "sourceTemplate", "{{agent_output}}"));
                // With a template, the document is the designer's own file with the values filled in.
                let template = ctx.render_template(&config_str(node, "templatePath", "").replace("{{run_id}}", run_id));
                if matches!(kind, "create_word" | "create_excel") && !template.trim().is_empty() {
                    let data = parse_json_output(&source, "object")?;
                    let allow_missing = node.data.config.get("allowMissing").and_then(Value::as_bool) == Some(true);
                    return crate::tools::templates::fill_template(&workspace, template.trim(), &path, data, allow_missing).await;
                }
                if matches!(kind, "create_excel" | "create_csv") {
                    let rows = parse_json_output(&source, "array")?;
                    let columns: Vec<&str> = node.data.config.get("columnKeys")
                        .and_then(Value::as_str).unwrap_or_default()
                        .lines().map(str::trim).filter(|column| !column.is_empty()).collect();
                    use crate::tools::spreadsheet::{create_table, TableFormat};
                    let format = if kind == "create_csv" { TableFormat::Csv } else { TableFormat::Excel };
                    create_table(
                        &workspace, &path, rows, Some(serde_json::json!(columns)), format,
                    ).await
                } else {
                    let content = parse_json_output(&source, "object")?;
                    let format = if kind == "create_word" { "docx" } else { "pdf" };
                    crate::tools::report::create_report(&workspace, &path, format, content).await
                }
            }.await;
            match result {
                Ok(output) => {
                    ctx.node_outputs.insert(node.id.clone(), output.clone());
                    ctx.node_outputs.insert(node.data.title.clone(), output);
                    NodeStepOutcome::Continue("exec".into())
                }
                Err(error) => {
                    log(ctx.iteration, LogStreamKind::Stderr, error.clone());
                    NodeStepOutcome::Finish(RunOutcomeKind::Failed, error)
                }
            }
        }

        "compare_documents" => {
            let workspace = effective_workspace(graph, node_map, node, ctx);
            let path_a = ctx.render_template(&config_str(node, "pathA", "").replace("{{run_id}}", run_id));
            let path_b = ctx.render_template(&config_str(node, "pathB", "").replace("{{run_id}}", run_id));
            let context_lines = config_u64(node, "contextLines", 3) as usize;
            let iter = ctx.iteration;
            match crate::tools::docs::compare_documents_in_workspace(
                &workspace,
                &path_a,
                &path_b,
                context_lines,
            )
            .await
            {
                Ok(diff_text) => {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!(
                            "Compare Documents ('{}' vs '{}'): {} chars generados en {{{{node:{}}}}}.",
                            path_a.trim(),
                            path_b.trim(),
                            diff_text.len(),
                            node.id
                        ),
                    );
                    if ctx.current_prompt.trim().is_empty() {
                        ctx.current_prompt = diff_text.clone();
                    }
                    ctx.node_outputs.insert(node.id.clone(), diff_text.clone());
                    ctx.node_outputs.insert(node.data.title.clone(), diff_text);
                    NodeStepOutcome::Continue("exec".into())
                }
                Err(error) => {
                    log(iter, LogStreamKind::Stderr, error.clone());
                    NodeStepOutcome::Finish(RunOutcomeKind::Failed, error)
                }
            }
        }

        "data_transform" => {
            let source = config_str(node, "sourceTemplate", "{{agent_output}}");
            let root = config_str(node, "rootPointer", "");
            match transform_json(
                &ctx.render_template(&source),
                &root,
                node.data.config.get("fields"),
            ) {
                Ok(output) => {
                    ctx.node_outputs.insert(node.id.clone(), output.clone());
                    ctx.node_outputs.insert(node.data.title.clone(), output);
                    NodeStepOutcome::Continue("exec".into())
                }
                Err(error) => {
                    let message = format!("Transform Data: {error}");
                    log(ctx.iteration, LogStreamKind::Stderr, message.clone());
                    NodeStepOutcome::Finish(RunOutcomeKind::Failed, message)
                }
            }
        }

        "verifier" => run_verifier_node(node, graph, node_map, ctx, cancel, &log).await,

        "research_state" => run_research_state_node(node, ctx, &log),

        "kernel" => run_kernel_node(node, graph, node_map, ctx, cancel, &log).await,

        "knowledge_ingest" => run_ingest_node(node, graph, node_map, ctx, &log).await,

        "json_validator" => {
            let iter = ctx.iteration;
            let raw_src = config_str(node, "sourceTemplate", "{{agent_output}}");
            let rendered = ctx.render_template(&raw_src);
            let expect_type = config_str(node, "expectType", "object");
            let required_raw = config_str(node, "requiredKeys", "");
            let required_keys: Vec<String> = required_raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            // Deterministic checks on the values (tax ids, IBANs, totals...) run after the shape check.
            let rules = match super::data_rules::parse_rules(&config_str(node, "rules", "")) {
                Ok(rules) => rules,
                Err(err) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Invalid validation rules: {err}")),
            };
            let checked = validate_json_output(&rendered, &expect_type, &required_keys).and_then(|clean| {
                if rules.is_empty() {
                    return Ok(clean);
                }
                let data: serde_json::Value = serde_json::from_str(&clean).unwrap_or(serde_json::Value::Null);
                let failures = super::data_rules::evaluate(&data, &rules);
                if failures.is_empty() {
                    Ok(clean)
                } else {
                    // The data stays available ({{custom_output}}) so a reviewer can see and fix it.
                    ctx.last_custom_output = clean.clone();
                    ctx.node_outputs.insert(node.id.clone(), clean);
                    Err(format!("{} check(s) failed:
{}", failures.len(), super::data_rules::describe(&failures)))
                }
            });
            match checked {
                Ok(clean_json) => {
                    ctx.last_custom_output = clean_json.clone();
                    ctx.node_outputs.insert(node.id.clone(), clean_json.clone());
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("JSON valid ({} chars).", clean_json.len()),
                    );
                    NodeStepOutcome::Continue("valid".to_string())
                }
                Err(err_msg) => {
                    ctx.last_stderr = err_msg.clone();
                    ctx.last_judge_reason = err_msg.clone();
                    log(iter, LogStreamKind::Stderr, format!("JSON invalid: {err_msg}"));
                    if find_next_node(&graph.edges, &node.id, "invalid").is_some() {
                        NodeStepOutcome::Continue("invalid".to_string())
                    } else {
                        NodeStepOutcome::Finish(RunOutcomeKind::Failed, err_msg)
                    }
                }
            }
        }

        "output" => {
            let label = opt_config_str(node, "labelTemplate")
                .map(|template| ctx.render_template(&template))
                .unwrap_or_else(|| config_str(node, "label", "Completado"));
            let summary = format!(
                "{label} after {} iteration(s) (exit_code={:?}).",
                ctx.iteration, ctx.last_exit_code
            );
            log(ctx.iteration, LogStreamKind::System, summary.clone());
            NodeStepOutcome::Finish(RunOutcomeKind::Completed, summary)
        }

        other => {
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!("Node '{other}' skipped in the execution flow."),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }
    }
}

enum ShellRunError {
    Cancelled,
    Failed(String),
}

/// One attempt at running part of a graph on its own: a `parallel_fanout` branch or an attempt of a
/// `parallel_map`. The branch gets its own context and, optionally, its own git worktree; what it
/// shares with the rest of the run is the research store. It runs inside the caller's task, so
/// the effect policy (tests) and the store apply to it.
struct BranchSpec {
    label: String,
    run_id: String,
    start_target: String,
    prompt: String,
    workspace: String,
    use_worktrees: bool,
    /// Extra settings for the branch's entry node: its identity (`branchIndex`, `variant`) and its
    /// own budget (`maxLlmCalls`, `maxRunSeconds`), which the engine reads from the entry node.
    entry: Vec<(&'static str, Value)>,
}

struct BranchOutcome {
    outcome: Option<RunOutcomeKind>,
    logs: String,
    diff: String,
    snapshot: Option<LastRunSnapshot>,
    /// Set when the branch could not even start (no worktree).
    note: Option<String>,
}

#[allow(clippy::too_many_arguments)]
async fn run_branch_graph(
    spec: BranchSpec,
    graph: &WorkflowGraph,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    depth: u8,
) -> BranchOutcome {
    let label = spec.label.as_str();
    let mut worktree_dir: Option<std::path::PathBuf> = None;
    let effective_ws = if spec.use_worktrees {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        let wt = std::env::temp_dir().join(format!("loors-wt-{label}-{ts}-{}", crate::headless::generate_random_token()));
        let wt_str = wt.to_string_lossy().to_string();
        let _ = run_git(&spec.workspace, &["worktree", "add", "--detach", &wt_str, "HEAD"]).await;
        if wt.exists() {
            worktree_dir = Some(wt);
            wt_str
        } else {
            return BranchOutcome {
                outcome: None,
                logs: String::new(),
                diff: String::new(),
                snapshot: None,
                note: Some("Worktree creation failed; branch not executed".into()),
            };
        }
    } else {
        spec.workspace.clone()
    };

    let mut sub_graph = graph.clone();
    // Replace task_input so execution starts from this branch's target.
    sub_graph.nodes.retain(|n| n.data.kind != "task_input");
    let retained: HashSet<_> = sub_graph.nodes.iter().map(|node| node.id.as_str()).collect();
    sub_graph.edges.retain(|edge| retained.contains(edge.source.as_str()) && retained.contains(edge.target.as_str()));
    let synthetic_id = format!("__fanout_in_{label}");
    let mut entry_config: HashMap<String, Value> = HashMap::from([
        ("workspace".into(), serde_json::json!(effective_ws.clone())),
        ("prompt".into(), serde_json::json!(spec.prompt)),
    ]);
    entry_config.extend(spec.entry.into_iter().map(|(k, v)| (k.to_string(), v)));
    sub_graph.nodes.push(GraphNode {
        id: synthetic_id.clone(),
        data: crate::engine::types::GraphNodeData { kind: "task_input".into(), title: format!("Fan-Out {label}"), config: entry_config },
    });
    sub_graph.edges.push(GraphEdge {
        id: format!("__e_fanout_{label}"),
        source: synthetic_id.clone(),
        source_handle: Some("exec".into()),
        target: spec.start_target,
        target_handle: Some("exec".into()),
    });

    let branch_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let logs_ref = branch_logs.clone();
    let emit_clone = emit.clone();
    let sub_emitter: EventEmitter = Arc::new(move |ev| {
        if let EngineEvent::NodeLog { ref node_title, ref text, .. } = ev {
            if let Ok(mut buf) = logs_ref.lock() {
                if buf.len() >= 32 {
                    buf.remove(0);
                }
                buf.push(format!("[{}] {}", truncate(node_title, 128), truncate(text, 2048)));
            }
        }
        if matches!(ev, EngineEvent::NodeLog { .. } | EngineEvent::HumanGateWaiting { .. }) {
            emit_clone(ev);
        }
    });

    // The run fills this after each node, which is how the branch's results come back.
    let results: ResumeSlot = Arc::new(Mutex::new(None));
    let outcome = execute_graph_with_depth(
        spec.run_id,
        sub_graph,
        backend.clone(),
        llama.clone(),
        gate_slot.clone(),
        cancel.clone(),
        sub_emitter,
        depth + 1,
        Some(synthetic_id),
        Some(results.clone()),
    )
    .await;

    let diff = if worktree_dir.is_some() { capture_git_diff(&effective_ws).await } else { String::new() };
    if let Some(ref wt) = worktree_dir {
        let wt_str = wt.to_string_lossy().to_string();
        let _ = run_git(&spec.workspace, &["worktree", "remove", "--force", &wt_str]).await;
        let _ = std::fs::remove_dir_all(wt);
    }
    let logs = branch_logs
        .lock()
        .map(|b| b.iter().rev().take(8).cloned().collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    let snapshot = results.lock().ok().and_then(|slot| slot.clone());
    BranchOutcome { outcome: Some(outcome), logs, diff, snapshot, note: None }
}

const MAX_ATTEMPT_RESULT_CHARS: usize = 20_000;

/// What an attempt of a `parallel_map` came back with, in the shape `select` works on.
fn summarise_branch(index: usize, variant: String, result_template: &str, branch: BranchOutcome) -> BranchSummary {
    let outcome = match &branch.outcome {
        Some(RunOutcomeKind::Completed) => "completed",
        Some(RunOutcomeKind::Exhausted) => "exhausted",
        Some(RunOutcomeKind::Failed) => "failed",
        Some(RunOutcomeKind::Cancelled) => "cancelled",
        None => "not_run",
    };
    let snapshot = branch.snapshot.unwrap_or_default();
    let verdict: Value = serde_json::from_str(&snapshot.last_verdict).unwrap_or(Value::Null);
    // The result is whatever the node says it is, read from the attempt's final state; if that
    // comes out empty, the last thing a command printed.
    let mut view = ExecutionContext::default();
    snapshot.hydrate_into(&mut view);
    let mut result = view.render_template(result_template);
    if result.trim().is_empty() {
        result = [&snapshot.last_stdout, &snapshot.last_custom_output].into_iter().find(|t| !t.trim().is_empty()).cloned().unwrap_or_default();
    }
    BranchSummary {
        index,
        variant,
        outcome: outcome.to_string(),
        result: truncate(&result, MAX_ATTEMPT_RESULT_CHARS),
        verdict: verdict.get("verdict").and_then(Value::as_str).unwrap_or("none").to_string(),
        score: verdict.get("score").and_then(Value::as_f64),
        diff: truncate(&branch.diff, 8_000),
        note: branch.note.unwrap_or_default(),
    }
}

struct Selection {
    /// The text to carry on with, or `None` when nothing qualifies.
    picked: Option<String>,
    summary: String,
    /// JSON describing the choice.
    report: String,
}

/// The `select` node's decision. Only attempts that ended well enough qualify: never one that
/// cheated, and with `require_pass` (the default) only ones a verifier passed.
fn select_attempts(attempts: &[BranchSummary], strategy: &str, require_pass: bool, dedupe: bool) -> Selection {
    let line = |b: &BranchSummary| {
        let score = b.score.map(|s| format!(", score {s}")).unwrap_or_default();
        format!("attempt {}: {} / {}{score}", b.index, b.outcome, b.verdict)
    };
    if attempts.is_empty() {
        let summary = "There are no attempts to choose from: run a Parallel Map first.".to_string();
        return Selection { picked: None, report: serde_json::json!({ "chosen": null, "reason": summary }).to_string(), summary };
    }
    let qualifies = |b: &BranchSummary| {
        b.verdict != "cheat"
            && !b.result.trim().is_empty()
            && if require_pass { b.verdict == "pass" } else { matches!(b.outcome.as_str(), "completed" | "exhausted") }
    };
    let mut seen = HashSet::new();
    let mut duplicates = 0usize;
    let eligible: Vec<&BranchSummary> = attempts
        .iter()
        .filter(|b| qualifies(b))
        .filter(|b| {
            let fresh = !dedupe || seen.insert(b.result.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase());
            duplicates += usize::from(!fresh);
            fresh
        })
        .collect();
    if eligible.is_empty() {
        let why = if require_pass { "none passed its verifier" } else { "none finished with a result" };
        let summary = format!("No attempt qualifies: {why}.\n{}", attempts.iter().map(|b| format!("- {}", line(b))).collect::<Vec<_>>().join("\n"));
        return Selection {
            picked: None,
            report: serde_json::json!({ "chosen": null, "attempts": attempts.len(), "reason": why }).to_string(),
            summary,
        };
    }
    let best = |list: &[&BranchSummary]| -> usize {
        // Highest score first (an attempt without one ranks last), then the lowest number.
        list.iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                let (x, y) = (a.score.unwrap_or(f64::NEG_INFINITY), b.score.unwrap_or(f64::NEG_INFINITY));
                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal).then(b.index.cmp(&a.index))
            })
            .map_or(0, |(i, _)| i)
    };
    let (picked_text, chosen_index, summary) = match strategy {
        "merge" => {
            let text = eligible
                .iter()
                .map(|b| format!("=== Attempt {}{} ===\n{}", b.index, if b.variant.is_empty() { String::new() } else { format!(" ({})", b.variant) }, b.result))
                .collect::<Vec<_>>()
                .join("\n\n");
            (text, None, format!("merged {} attempt(s)", eligible.len()))
        }
        other => {
            let pick = if other == "first_pass" { 0 } else { best(&eligible) };
            let b = eligible[pick];
            (b.result.clone(), Some(b.index), format!("{} of {} attempt(s) qualified; chose {}", eligible.len(), attempts.len(), line(b)))
        }
    };
    let chosen = chosen_index.and_then(|i| attempts.iter().find(|b| b.index == i));
    let report = serde_json::json!({
        "strategy": strategy,
        "chosen": chosen_index,
        "variant": chosen.map(|b| b.variant.clone()),
        "verdict": chosen.map(|b| b.verdict.clone()),
        "score": chosen.and_then(|b| b.score),
        "eligible": eligible.len(),
        "duplicates_dropped": duplicates,
        "attempts": attempts.len(),
    })
    .to_string();
    Selection { picked: Some(picked_text), summary, report }
}

/// The command to run: as given, or inside a throwaway Docker container with the workspace
/// mounted when `docker_image` is set. `offline` also cuts the container off the network.
fn sandboxed_command(command: &str, docker_image: &str, workspace: &str, offline: bool) -> String {
    if docker_image.trim().is_empty() {
        return command.to_string();
    }
    let ws_abs = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| ".".to_string())
    } else {
        workspace.to_string()
    };
    let escaped = command.replace('"', "\\\"");
    let network = if offline { "--network none " } else { "" };
    format!(
        "docker run --rm {network}-v \"{ws_abs}:/workspace\" -w /workspace {} sh -c \"{escaped}\"",
        docker_image.trim()
    )
}

/// The `research_state` node: writes to, or reads from, the run's research store.
fn run_research_state_node(
    node: &GraphNode,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use super::research_store::{self, kind_name, Kind};
    let iter = ctx.iteration;
    let Some(store) = research_store::current() else {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "The research store is only available inside a run.".into());
    };
    let op = config_str(node, "op", "record");
    let output = match op.as_str() {
        "digest" => store.digest(config_u64(node, "chars", research_store::DEFAULT_DIGEST_CHARS as u64).clamp(200, 100_000) as usize),
        "open_claims" => store.open_claims(),
        "dead_ends" => store.dead_ends(),
        "record" => {
            let kind_text = config_str(node, "kind", "claim");
            let Some(kind) = Kind::parse(&kind_text) else {
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Unknown research kind '{kind_text}' (claim, evidence, source, dead_end, question)."));
            };
            let mut fields = serde_json::Map::new();
            for field in ["text", "status", "claim", "stance", "why", "source", "url", "path"] {
                let value = ctx.render_template(&config_str(node, field, ""));
                if !value.trim().is_empty() {
                    fields.insert(field.to_string(), Value::String(value.trim().to_string()));
                }
            }
            let key = ctx.render_template(&config_str(node, "key", ""));
            match store.record(kind, Some(&key), &node.id, fields) {
                Ok(done) => {
                    log(iter, LogStreamKind::System, format!("Research: {} '{}' {}.", kind_name(done.kind), done.key, if done.changed { "recorded" } else { "already up to date" }));
                    serde_json::json!({ "kind": kind_name(done.kind), "key": done.key, "changed": done.changed }).to_string()
                }
                Err(why) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Research store: {why}")),
            }
        }
        other => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Unknown research_state op '{other}' (record, digest, open_claims, dead_ends).")),
    };
    ctx.last_custom_output = output;
    NodeStepOutcome::Continue("exec".into())
}

/// The `knowledge_ingest` node (see `engine::ingest`): saves web pages as text in a folder of the
/// project, notes each one as a `source` in the research notebook and refreshes the knowledge
/// index over that folder. Sources that cannot be fetched are listed in the output; the node
/// leaves by `error` only when none could be ingested.
async fn run_ingest_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use super::ingest::{self, Ingested};
    use super::research_store::Kind;
    let iter = ctx.iteration;
    let sources = super::verifier::lines_of(Some(&Value::String(ctx.render_template(&config_str(node, "sources", "")))));
    if sources.is_empty() {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Knowledge Ingest has no sources (one web address or project file per line).".into());
    }
    let ws = effective_workspace(graph, node_map, node, ctx);
    let root = match Path::new(if ws.trim().is_empty() { "." } else { ws.as_str() }).canonicalize() {
        Ok(root) if root.is_dir() => root,
        _ => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Knowledge Ingest: the workspace does not exist.".into()),
    };
    let folder = config_str(node, "folder", ".loors/sources");
    let folder_path = match super::verifier::resolve_inside(&root, folder.trim()) {
        Ok(path) => path,
        Err(why) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Knowledge Ingest: {why}")),
    };
    let allow_private = config_bool(node, "allowPrivateNetwork", false) || env_http_allow_private();
    let store = super::research_store::current();
    let (mut done, mut failed): (Vec<Ingested>, Vec<(String, String)>) = (Vec::new(), Vec::new());
    for source in sources.iter().take(50) {
        let fetched_at = ingest::now_rfc3339();
        let outcome: Result<(String, Option<String>, String, bool), String> = if ingest::is_url(source) {
            match super::verifier::fetch_page(source, allow_private).await {
                Ok(html) => {
                    let text = ingest::clip(&ingest::readable_text(&html));
                    if text.trim().is_empty() {
                        Err("the page has no readable text".to_string())
                    } else {
                        let file = folder_path.join(format!("{}.md", ingest::short_id(source)));
                        let hash = ingest::sha256_hex(&text);
                        let changed = ingest::previous_hash(&file).as_deref() != Some(hash.as_str());
                        let saved = if changed {
                            std::fs::create_dir_all(&folder_path)
                                .and_then(|_| std::fs::write(&file, ingest::document(source, ingest::page_title(&html).as_deref(), &fetched_at, &text)))
                                .map_err(|e| format!("could not save it: {e}"))
                        } else {
                            Ok(())
                        };
                        saved.map(|_| (file.strip_prefix(&root).unwrap_or(&file).to_string_lossy().replace('\\', "/"), ingest::page_title(&html), text, changed))
                    }
                }
                Err(why) => Err(why),
            }
        } else {
            match super::verifier::resolve_inside(&root, source) {
                Ok(file) if file.is_file() => std::fs::read(&file)
                    .map(|bytes| (source.replace('\\', "/"), None, String::from_utf8_lossy(&bytes).into_owned(), false))
                    .map_err(|e| format!("could not read it: {e}")),
                Ok(_) => Err("no such file in the project".to_string()),
                Err(why) => Err(why),
            }
        };
        match outcome {
            Ok((path, title, text, changed)) => {
                let key = ingest::source_key(source);
                let hash = ingest::sha256_hex(&text);
                if let Some(store) = &store {
                    let mut fields = serde_json::Map::new();
                    fields.insert(if ingest::is_url(source) { "url" } else { "path" }.into(), Value::String(source.clone()));
                    fields.insert("text".into(), Value::String(title.clone().unwrap_or_else(|| source.clone())));
                    fields.insert("saved_as".into(), Value::String(path.clone()));
                    fields.insert("sha256".into(), Value::String(hash.clone()));
                    if let Err(why) = store.record(Kind::Source, Some(&key), &node.id, fields) {
                        log(iter, LogStreamKind::Stderr, format!("Knowledge Ingest: could not note {source} in the notebook: {why}"));
                    }
                }
                log(iter, LogStreamKind::System, format!("Ingested {source} ({} characters{}).", text.chars().count(), if changed { "" } else { ", unchanged" }));
                done.push(Ingested { source: source.clone(), path, key, chars: text.chars().count(), sha256: hash, changed });
            }
            Err(why) => {
                log(iter, LogStreamKind::Stderr, format!("Knowledge Ingest: {source}: {why}"));
                failed.push((source.clone(), why));
            }
        }
    }
    if config_bool(node, "index", true) && !done.is_empty() {
        let (workspace, subpath) = (root.to_string_lossy().to_string(), folder.trim().to_string());
        match tokio::task::spawn_blocking(move || crate::knowledge::build_or_update_index(&workspace, &subpath)).await {
            Ok(Ok((_, stats))) => log(iter, LogStreamKind::System, format!("Knowledge index: {} files, {} chunks.", stats.total_files, stats.total_chunks)),
            Ok(Err(why)) => log(iter, LogStreamKind::Stderr, format!("Knowledge index not refreshed: {why}")),
            Err(_) => {}
        }
    }
    ctx.last_custom_output = serde_json::json!({
        "ingested": done,
        "failed": failed.iter().map(|(source, why)| serde_json::json!({ "source": source, "why": why })).collect::<Vec<_>>(),
        "folder": folder.trim(),
    })
    .to_string();
    if done.is_empty() {
        ctx.last_stderr = failed.iter().map(|(s, w)| format!("{s}: {w}")).collect::<Vec<_>>().join("\n");
        return NodeStepOutcome::Continue("error".into());
    }
    NodeStepOutcome::Continue("ok".into())
}

/// The `kernel` node: runs Python in a session that keeps its variables between steps
/// (see `engine::kernel`). Python that raises leaves by `error` with the traceback in
/// `{{stderr}}`; the session stays alive. A session that cannot start, dies or overruns
/// the time limit is also an `error` (its variables are lost); a missing setup fails the run.
async fn run_kernel_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use super::kernel::{self, KernelError, Launch};
    let iter = ctx.iteration;
    let code = ctx.render_template(&config_str(node, "code", ""));
    if code.trim().is_empty() {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Kernel node has no code.".into());
    }
    let docker_image = config_str(node, "dockerImage", "");
    if docker_image.trim().is_empty() && !config_bool(node, "allowHost", false) {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Kernel node: set a Docker image to run isolated, or turn on 'Run on this machine' to accept running without isolation.".into(),
        );
    }
    let Some(sessions) = kernel::current() else {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Kernel sessions are only available inside a run.".into());
    };
    let session = config_str(node, "session", "default");
    let launch = Launch {
        workspace: effective_workspace(graph, node_map, node, ctx),
        docker_image,
        network: config_bool(node, "network", false),
        memory: config_str(node, "memory", "1g"),
        cpus: config_str(node, "cpus", "2"),
        interpreter: config_str(node, "interpreter", ""),
    };
    let timeout = Duration::from_secs(config_u64(node, "timeoutSec", 120).clamp(1, 3600));
    log(iter, LogStreamKind::System, format!("Kernel '{session}': running {} line(s) of Python.", code.lines().count()));
    let result = sessions.exec(&session, &launch, &code, timeout, config_bool(node, "reset", false), cancel).await;
    let failed = |ctx: &mut ExecutionContext, why: String| {
        ctx.last_exit_code = Some(-1);
        ctx.last_stdout.clear();
        ctx.last_stderr = why.clone();
        ctx.last_custom_output = why.clone();
        log(iter, LogStreamKind::Stderr, why);
        NodeStepOutcome::Continue("error".into())
    };
    match result {
        Ok(reply) => {
            for line in reply.stdout.lines().take(256) {
                log(iter, LogStreamKind::Stdout, truncate(line, 2048));
            }
            let failed_code = reply.error.is_some();
            ctx.last_stdout = reply.stdout.clone();
            ctx.last_stderr = reply.error.clone().unwrap_or(reply.stderr);
            ctx.last_exit_code = Some(i32::from(failed_code));
            ctx.last_custom_output = reply.stdout;
            if let Some(error) = &reply.error {
                log(iter, LogStreamKind::Stderr, truncate(error, 2048));
            }
            NodeStepOutcome::Continue(if failed_code { "error" } else { "ok" }.into())
        }
        Err(KernelError::TimedOut) => failed(ctx, format!("The code ran longer than {}s. The session was stopped and its variables are gone.", timeout.as_secs())),
        Err(KernelError::Failed(why)) => failed(ctx, why),
        Err(KernelError::Cancelled) => NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Kernel stopped by the user.".into()),
    }
}

/// The `verifier` node (see `engine::verifier`). Not part of `run_node_live`'s big `match`
/// because it needs several steps and keeps its own state in the research store.
#[allow(clippy::too_many_arguments)]
async fn run_verifier_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use super::research_store::{self, Kind};
    use super::verifier as v;
    let iter = ctx.iteration;
    let fail = |why: String| NodeStepOutcome::Finish(RunOutcomeKind::Failed, why);
    let ws = effective_workspace(graph, node_map, node, ctx);
    let root = std::path::PathBuf::from(if ws.trim().is_empty() { "." } else { ws.as_str() });
    let config = |key: &str| node.data.config.get(key);
    let protected = v::paths_of(config("protectedPaths"));
    let group = Some(config_str(node, "baselineGroup", "default")).filter(|g| !g.trim().is_empty()).unwrap_or_else(|| "default".into());
    let baseline_key = format!("baseline:{}", group.trim());
    let store = research_store::current();
    let store_fields = |value: Value| value.as_object().cloned().unwrap_or_default();

    // Phase "baseline": remember what the protected files look like before the agent works.
    if config_str(node, "phase", "check") == "baseline" {
        let Some(store) = store else {
            return fail("The verifier needs the run's research store to keep its baseline.".into());
        };
        if protected.is_empty() {
            return fail("A baseline needs protectedPaths.".into());
        }
        if store.state().get(Kind::Source, &baseline_key).is_some() {
            log(iter, LogStreamKind::System, format!("Baseline '{}' already recorded; kept as it was.", group.trim()));
            return NodeStepOutcome::Continue("pass".into());
        }
        return match v::snapshot(&root, &protected) {
            Ok(hashes) => {
                let count = hashes.len();
                let recorded = store.upsert(Kind::Source, &baseline_key, &node.id, store_fields(serde_json::json!({ "paths": protected, "hashes": hashes })));
                match recorded {
                    Ok(_) => {
                        log(iter, LogStreamKind::System, format!("Baseline '{}' recorded: {count} protected file(s).", group.trim()));
                        NodeStepOutcome::Continue("pass".into())
                    }
                    Err(err) => fail(err),
                }
            }
            Err(err) => fail(err),
        };
    }

    let patterns = match v::compile_patterns(&v::lines_of(config("forbiddenPatterns"))) {
        Ok(p) => p,
        Err(err) => return fail(err),
    };
    let mut notes: Vec<String> = Vec::new();
    let before = match store.as_ref().and_then(|s| s.state().get(Kind::Source, &baseline_key).and_then(|e| e.data.get("hashes").cloned())) {
        Some(value) => serde_json::from_value::<v::Hashes>(value).unwrap_or_default(),
        None => {
            if !protected.is_empty() {
                notes.push("No baseline was recorded before the agent worked, so only changes made while the verifier ran are caught.".into());
            }
            match v::snapshot(&root, &protected) {
                Ok(h) => h,
                Err(err) => return fail(err),
            }
        }
    };

    // The checking itself.
    let runner = config_str(node, "runner", "command");
    let mut runs: Vec<v::RunResult> = Vec::new();
    let mut extra: Vec<String> = Vec::new();
    let mut violations: Vec<String> = Vec::new();
    match runner.as_str() {
        "command" | "rerun" => {
            let command = ctx.render_template(&config_str(node, "command", ""));
            if command.trim().is_empty() {
                return fail("The verifier has no command to run.".into());
            }
            let times = if runner == "rerun" { config_u64(node, "repeat", 3).clamp(2, 10) } else { 1 };
            let seed = config_u64(node, "seed", 1);
            let image = config_str(node, "dockerImage", "");
            for n in 0..times {
                let concrete = command.replace("{{verify_run}}", &(n + 1).to_string()).replace("{{verify_seed}}", &(seed + n).to_string());
                let to_run = sandboxed_command(&concrete, &image, &ws, true);
                log(iter, LogStreamKind::System, format!("Verifier run {}/{times} $ {concrete}", n + 1));
                match run_shell_command(&to_run, &ws, config_u64(node, "timeoutSec", 120), cancel, |s, l| log(iter, s, l)).await {
                    Ok((exit_code, stdout, stderr)) => {
                        ctx.last_exit_code = Some(exit_code);
                        ctx.last_stdout = stdout.clone();
                        ctx.last_stderr = stderr;
                        runs.push(v::RunResult { exit_code, stdout });
                    }
                    Err(ShellRunError::Cancelled) => {
                        return NodeStepOutcome::Finish(RunOutcomeKind::Cancelled, "Verifier stopped by the user.".into());
                    }
                    Err(ShellRunError::Failed(msg)) => return fail(msg),
                }
            }
        }
        "citation" => {
            let source = ctx.render_template(&config_str(node, "citationsSource", "{{agent_output}}"));
            match v::parse_citations(&source) {
                Ok(items) => {
                    let allow_private = !std::env::var("LOORS_HTTP_BLOCK_PRIVATE").is_ok_and(|x| x == "1" || x.eq_ignore_ascii_case("true"))
                        && (env_http_allow_private() || config("allowPrivateNetwork").and_then(Value::as_bool).unwrap_or(false));
                    log(iter, LogStreamKind::System, format!("Checking {} citation(s).", items.len()));
                    let (bad, unconfirmed) = v::check_citations(&items, allow_private).await;
                    violations.extend(bad);
                    extra.extend(unconfirmed);
                }
                Err(why) => extra.push(why),
            }
        }
        "none" => {}
        other => return fail(format!("Unknown verifier runner '{other}' (use command, rerun, citation or none).")),
    }

    // What the agent produced, and the files it left.
    let subject = ctx.render_template(&config_str(node, "subjectTemplate", "{{agent_output}}"));
    violations.extend(v::find_forbidden(&subject, "the agent's output", &patterns));
    match v::scan_files(&root, &v::paths_of(config("scanPaths")), &patterns) {
        Ok(found) => violations.extend(found),
        Err(err) => return fail(err),
    }
    extra.extend(v::missing_required(&subject, &v::lines_of(config("mustContain"))));
    if !protected.is_empty() {
        match v::snapshot(&root, &protected) {
            Ok(after) => violations.extend(v::changes(&before, &after)),
            Err(err) => return fail(err),
        }
    }

    let mut verdict = v::judge(v::Judgement {
        runs: &runs,
        expect_exit_code: config("expectExitCode").and_then(Value::as_i64).unwrap_or(0) as i32,
        pass_score: config("passScore").and_then(Value::as_f64).or_else(|| config("passScore").and_then(Value::as_str).and_then(|s| s.trim().parse().ok())),
        agree: &config_str(node, "agree", "stdout"),
        violations,
        extra_diagnostics: extra,
    });
    verdict.diagnostics.extend(notes);
    log(
        iter,
        if verdict.verdict == "pass" { LogStreamKind::System } else { LogStreamKind::Stderr },
        format!("Verifier verdict: {}{}", verdict.verdict, verdict.score.map(|s| format!(" (score {s})")).unwrap_or_default()),
    );

    ctx.last_custom_output = verdict.to_json();
    ctx.last_verdict = verdict.to_json();
    ctx.last_judge_reason = verdict.feedback();
    if verdict.verdict != "pass" {
        let raw: String = ctx.last_stderr.chars().take(2000).collect();
        ctx.last_stderr = if raw.trim().is_empty() { verdict.feedback() } else { format!("{}\n\nCommand stderr:\n{raw}", verdict.feedback()) };
    }
    if let Some(store) = &store {
        let value = verdict.score.unwrap_or(if verdict.verdict == "pass" { 1.0 } else { 0.0 });
        let key = format!("{}#{}", node.data.title, ctx.iteration);
        if let Err(err) = store.upsert(Kind::Score, &key, &node.id, store_fields(serde_json::json!({ "value": value, "verdict": verdict.verdict }))) {
            log(iter, LogStreamKind::Stderr, format!("Could not record the score: {err}"));
        }
    }

    let port = verdict.port();
    if port == "pass" {
        return NodeStepOutcome::Continue("pass".into());
    }
    // A graph that only wires `fail` still handles a cheat; one that wires neither stops the run.
    let routed = [port, "fail"].into_iter().find(|p| find_next_node(&graph.edges, &node.id, p).is_some());
    match routed {
        Some(p) => NodeStepOutcome::Continue(p.into()),
        None => NodeStepOutcome::Finish(RunOutcomeKind::Failed, verdict.feedback()),
    }
}

async fn run_shell_command<F>(
    command_str: &str,
    workspace: &str,
    timeout_sec: u64,
    cancel: &Arc<AtomicBool>,
    on_line: F,
) -> Result<(i32, String, String), ShellRunError>
where
    F: Fn(LogStreamKind, String),
{
    if cancel.load(Ordering::SeqCst) {
        return Err(ShellRunError::Cancelled);
    }
    let workspace_path = if workspace.trim().is_empty() { "." } else { workspace };
    let root = Path::new(workspace_path).canonicalize()
        .map_err(|_| ShellRunError::Failed("Invalid workflow workspace".into()))?;
    if !root.is_dir() {
        return Err(ShellRunError::Failed("Workflow workspace is not a directory".into()));
    }
    if crate::tools::commands::isolated_tools_required() {
        let configured = std::env::var_os("LOORS_ISOLATED_WORKSPACE")
            .ok_or_else(|| ShellRunError::Failed("LOORS_ISOLATED_WORKSPACE is required for isolated workflow shell nodes".into()))?;
        let configured = std::path::PathBuf::from(configured);
        if !configured.is_absolute() {
            return Err(ShellRunError::Failed("LOORS_ISOLATED_WORKSPACE must be absolute".into()));
        }
        let allowed = configured.canonicalize()
            .map_err(|_| ShellRunError::Failed("Invalid operator-authorized workspace".into()))?;
        isolated_workflow_workspace(&root, &allowed).map_err(ShellRunError::Failed)?;
    }
    let mut cmd = crate::tools::commands::shell_command(&root, command_str)
        .map_err(ShellRunError::Failed)?;
    let output = crate::tools::commands::bounded_output(&mut cmd, timeout_sec.clamp(1, 900));
    tokio::pin!(output);
    let result = loop {
        tokio::select! {
            result = &mut output => break result,
            _ = tokio::time::sleep(Duration::from_millis(80)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(ShellRunError::Cancelled);
                }
            }
        }
    }.map_err(|e| ShellRunError::Failed(format!("Workflow command failed: {e}")))?;
    if cancel.load(Ordering::SeqCst) {
        return Err(ShellRunError::Cancelled);
    }
    let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    // Keep event output bounded as well as the captured process output.
    for (stream, text) in [(LogStreamKind::Stdout, &stdout), (LogStreamKind::Stderr, &stderr)] {
        for line in text.lines().take(256) {
            on_line(stream.clone(), truncate(line, 2048));
        }
        if text.lines().nth(256).is_some() {
            on_line(stream, "[Further lines omitted from workflow log]".into());
        }
    }
    Ok((result.status.code().unwrap_or(-1), stdout, stderr))
}

pub fn evaluate_condition(expr: &str, ctx: &ExecutionContext) -> bool {
    let trimmed = expr.trim();
    let code = ctx.last_exit_code.unwrap_or(-1);

    if let Some(rhs) = trimmed.strip_prefix("exit_code ==") {
        if let Ok(expected) = rhs.trim().parse::<i32>() {
            return code == expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("exit_code !=") {
        if let Ok(expected) = rhs.trim().parse::<i32>() {
            return code != expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration <=") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration <= expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration <") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration < expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("iteration >=") {
        if let Ok(expected) = rhs.trim().parse::<u32>() {
            return ctx.iteration >= expected;
        }
    }
    if let Some(rhs) = trimmed.strip_prefix("stdout contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_stdout.contains(needle);
    }
    if let Some(rhs) = trimmed.strip_prefix("stderr contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_stderr.contains(needle);
    }
    if let Some(rhs) = trimmed.strip_prefix("agent_output contains") {
        let needle = rhs.trim().trim_matches('"').trim_matches('\'');
        return ctx.last_agent_output.contains(needle);
    }

    code == 0
}

pub(crate) fn env_http_allow_private_pub() -> bool {
    env_http_allow_private()
}

fn env_http_allow_private() -> bool {
    std::env::var("LOORS_HTTP_ALLOW_PRIVATE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn is_blocked_ssrf_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        // CGNAT 100.64.0.0/10
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        // Benchmarking 198.18.0.0/15
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
}

pub(crate) fn is_blocked_ssrf_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_blocked_ssrf_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ssrf_ipv4(mapped);
            }
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique-local fc00::/7
                || (seg[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10
                || (seg[0] & 0xffc0) == 0xfe80
        }
    }
}

pub(crate) async fn validate_outbound_http_url(
    raw_url: &str,
    allow_private: bool,
) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw_url.trim())
        .map_err(|_| "Invalid outbound HTTP URL".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("Unsupported URL scheme '{}'", url.scheme()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| "Outbound URL is missing a host".to_string())?;
    if allow_private {
        return Ok(url);
    }

    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "metadata.google.internal"
        || lower == "metadata.goog"
        || lower == "instance-data"
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err(format!("Host '{host}' is blocked by SSRF protection"));
    }

    let bare_host = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = bare_host.parse::<std::net::IpAddr>() {
        if is_blocked_ssrf_ip(ip) {
            return Err(format!("IP address '{ip}' is blocked by SSRF protection"));
        }
        return Ok(url);
    }

    let port = url.port_or_known_default().unwrap_or(80);
    let resolved = tokio::net::lookup_host((bare_host, port))
        .await
        .map_err(|_| format!("Could not resolve host '{host}'"))?;
    let mut saw_any = false;
    for addr in resolved {
        saw_any = true;
        if is_blocked_ssrf_ip(addr.ip()) {
            return Err(format!(
                "Host '{host}' resolved to private/restricted IP '{}'",
                addr.ip()
            ));
        }
    }
    if !saw_any {
        return Err(format!("Host '{host}' resolved to no addresses"));
    }
    Ok(url)
}

// In isolated mode, only audited node kinds may run. Agent and LLM Judge nodes
// are admitted with strict workspace containment and audited tool filtering.
fn isolated_workflow_node_allowed(kind: &str) -> bool {
    matches!(
        kind,
        "trigger"
            | "task_input"
            | "local_model"
            | "agent"
            | "llm_judge"
            | "llm_dispatcher"
            | "shell"
            | "condition"
            | "loop_guard"
            | "for_each"
            | "data_transform"
            | "json_validator"
            | "output"
    )
}

fn isolated_agent_tool_allowed(tool: &str) -> bool {
    matches!(
        tool,
        "read_file"
            | "write_file"
            | "edit_file"
            | "delete_file"
            | "list_files"
            | "find_files"
            | "grep_search"
            | "code_symbols"
            | "run_cmd"
    )
}

fn isolated_workflow_node_policy(node: &GraphNode) -> Result<(), String> {
    if !crate::tools::commands::isolated_tools_required() {
        return Ok(());
    }
    if !isolated_workflow_node_allowed(&node.data.kind) {
        return Err(format!("Workflow node '{}' disabled by isolated tools policy", node.data.kind));
    }
    if node.data.kind == "shell" && !config_str(node, "dockerImage", "").trim().is_empty() {
        return Err("Docker shell nodes are disabled by isolated tools policy".into());
    }
    Ok(())
}

fn isolated_workflow_workspace(root: &Path, allowed: &Path) -> Result<(), String> {
    if !allowed.is_absolute() || allowed.parent().is_none() || !allowed.is_dir()
        || dirs::home_dir().and_then(|p| p.canonicalize().ok())
            .is_some_and(|home| home.starts_with(allowed)) {
        return Err("LOORS_ISOLATED_WORKSPACE must identify a specific project directory".into());
    }
    if !root.starts_with(allowed) {
        return Err("Workflow workspace is outside the operator-authorized project directory".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn isolated_workflow_policy_rejects_unreviewed_nodes_and_workspace_escape() {
    for kind in ["custom", "http_request", "database", "email", "git_checkpoint", "human_gate",
        "notify", "parallel_fanout", "subgraph", "swarm", "memory_file",
        "mcp_server", "skill", "knowledge_rag", "unknown"] {
        assert!(!isolated_workflow_node_allowed(kind), "should reject {kind}");
    }
    for kind in ["shell", "data_transform", "local_model", "agent", "llm_judge", "llm_dispatcher"] {
        assert!(isolated_workflow_node_allowed(kind), "should allow {kind}");
    }
    assert!(isolated_agent_tool_allowed("read_file"));
    assert!(isolated_agent_tool_allowed("run_cmd"));
    assert!(!isolated_agent_tool_allowed("docker_exec"));
    assert!(!isolated_agent_tool_allowed("browser_action"));
    assert!(!isolated_agent_tool_allowed("sql_query"));
    assert!(!isolated_agent_tool_allowed("web_fetch"));
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let subdir = root.join("nested");
    std::fs::create_dir(&subdir).unwrap();
    assert!(isolated_workflow_workspace(&subdir, &root).is_ok());
    assert!(isolated_workflow_workspace(&other.path().canonicalize().unwrap(), &root).is_err());
}

#[cfg(test)]
#[tokio::test]
async fn ssrf_guard_blocks_private_loopback_imds_and_bad_schemes() {
    for blocked in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1:8080/admin",
        "http://10.0.0.5/internal",
        "http://172.16.0.1/",
        "http://192.168.1.1/",
        "http://100.64.0.1/",
        "http://[::1]:7700/",
        "http://[::ffff:169.254.169.254]/",
        "http://[fc00::1]/",
        "http://[fe80::1]/",
        "http://localhost:7700/api/health",
        "http://metadata.google.internal/computeMetadata/v1/",
        "file:///etc/passwd",
    ] {
        assert!(
            validate_outbound_http_url(blocked, false).await.is_err(),
            "expected SSRF guard to block {blocked}"
        );
    }
    assert!(validate_outbound_http_url("http://127.0.0.1:8080/ok", true).await.is_ok());
    assert!(validate_outbound_http_url("https://93.184.216.34/", false).await.is_ok());
}

pub(crate) fn validate_workflow_graph(graph: &WorkflowGraph) -> Result<(), String> {
    let nodes: HashMap<String, &GraphNode> = graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
    validate_graph_connections(graph, &nodes)
}

fn validate_graph_connections(
    graph: &WorkflowGraph,
    nodes: &HashMap<String, &GraphNode>,
) -> Result<(), String> {
    if graph.nodes.len() > 512 || graph.edges.len() > 4096 {
        return Err("Workflow exceeds node or edge limit".into());
    }
    let mut config_bytes = 0usize;
    for node in &graph.nodes {
        isolated_workflow_node_policy(node)?;
        if node.data.kind == "database"
            && crate::db::query_has_template(&config_str(node, "query", ""))
        {
            return Err(format!(
                "Node '{}' uses {{{{variables}}}} inside the SQL query: use parameters (?) and paramsTemplate.",
                node.data.title
            ));
        }
        if node.id.is_empty() || node.id.len() > 256 || node.id.chars().any(char::is_control) {
            return Err("Invalid workflow node identifier".into());
        }
        let bytes = serde_json::to_vec(&node.data.config).map_err(|_| "Invalid workflow configuration")?;
        config_bytes = config_bytes.saturating_add(bytes.len());
        if config_bytes > 4 * 1024 * 1024 {
            return Err("Workflow configuration exceeds size limit".into());
        }
    }
    if nodes.len() != graph.nodes.len() {
        return Err("El grafo contiene IDs de nodo duplicados.".into());
    }
    let mut flow_outputs = HashSet::new();
    for edge in &graph.edges {
        if !nodes.contains_key(&edge.source) || !nodes.contains_key(&edge.target) {
            return Err(format!("Invalid connection: {} → {}", edge.source, edge.target));
        }
        let source = edge.source_handle.as_deref().unwrap_or("exec");
        let target = edge.target_handle.as_deref().unwrap_or("exec");
        if (source.ends_with("_ref") || target.ends_with("_ref")) && source != target {
            return Err(format!("Puertos incompatibles: {source} → {target}"));
        }
        if !source.ends_with("_ref") && !flow_outputs.insert((edge.source.as_str(), source)) {
            return Err(format!("El puerto '{source}' de '{}' tiene varias salidas.", edge.source));
        }
    }
    Ok(())
}

fn find_next_node(edges: &[GraphEdge], source_id: &str, source_handle: &str) -> Option<String> {
    edges
        .iter()
        .find(|e| {
            e.source == source_id
                && e.source_handle
                    .as_deref()
                    .map(|h| h == source_handle)
                    .unwrap_or(source_handle == "exec")
        })
        .map(|e| e.target.clone())
}

fn find_connected_model_node<'a>(
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &'a GraphNode>,
    agent_id: &str,
) -> Option<&'a GraphNode> {
    let edge = graph.edges.iter().find(|e| {
        e.target == agent_id && e.target_handle.as_deref() == Some("model_ref")
    })?;
    node_map.get(&edge.source).copied()
}

fn find_connected_nodes_by_handle<'a>(
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &'a GraphNode>,
    target_id: &str,
    target_handle: &str,
) -> Vec<&'a GraphNode> {
    graph
        .edges
        .iter()
        .filter(|e| e.target == target_id && e.target_handle.as_deref() == Some(target_handle))
        .filter_map(|e| node_map.get(&e.source).copied())
        .collect()
}

fn mcp_config_from_node(node: &GraphNode) -> McpServerConfig {
    let name = config_str(node, "serverName", &node.data.title);
    let command = config_str(node, "command", "");
    let args_raw = config_str(node, "args", "");
    let args: Vec<String> = args_raw
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let env_raw = config_str(node, "envJson", "{}");
    let env: HashMap<String, String> = serde_json::from_str::<HashMap<String, String>>(&env_raw)
        .unwrap_or_default();
    let allowed_raw = config_str(node, "allowedTools", "");
    let allowed_tools: Vec<String> = allowed_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    McpServerConfig {
        name,
        command,
        args,
        env,
        allowed_tools,
        url: config_str(node, "url", "").trim().to_string(),
        connection: config_str(node, "connection", "").trim().to_string(),
        headers: serde_json::from_str::<HashMap<String, String>>(&config_str(node, "headersJson", "{}")).unwrap_or_default(),
        allow_private_network: node.data.config.get("allowPrivateNetwork").and_then(Value::as_bool).unwrap_or(false),
    }
}

fn opt_config_str(node: &GraphNode, key: &str) -> Option<String> {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn config_str(node: &GraphNode, key: &str, default: &str) -> String {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| default.to_string())
}

fn effective_workspace(
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    node: &GraphNode,
    ctx: &ExecutionContext,
) -> String {
    // 1. Pluggable Workspace node connected via `workspace_ref` handle
    let ws_nodes = find_connected_nodes_by_handle(graph, node_map, &node.id, "workspace_ref");
    if let Some(wn) = ws_nodes.first() {
        let p = config_str(wn, "path", "");
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return ctx.render_template(trimmed);
        }
    }
    // 2. Per-node override field in config
    let custom = config_str(node, "workspace", "");
    let trimmed = custom.trim();
    if trimmed.is_empty() {
        ctx.workspace.clone()
    } else {
        ctx.render_template(trimmed)
    }
}

fn config_bool(node: &GraphNode, key: &str, default: bool) -> bool {
    node.data.config.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn config_u64(node: &GraphNode, key: &str, default: u64) -> u64 {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_u64())
        .unwrap_or(default)
}

fn config_f32(node: &GraphNode, key: &str, default: f32) -> f32 {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_f64())
        .map(|v| v as f32)
        .unwrap_or(default)
}

fn config_str_list(node: &GraphNode, key: &str) -> Vec<String> {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub async fn capture_git_diff(workspace: &str) -> String {
    // Outside a repository git prints its usage text; that is noise, not a diff.
    if run_git(workspace, &["rev-parse", "--is-inside-work-tree"]).await.trim() != "true" {
        return String::new();
    }
    let diff = run_git(workspace, &["diff", "--no-color"]).await;
    if diff.trim().is_empty() {
        run_git(workspace, &["status", "--short"]).await
    } else {
        diff
    }
}

async fn run_git(workspace: &str, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.args(args);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    if !workspace.trim().is_empty() && workspace != "." {
        cmd.current_dir(workspace);
    }
    match cmd.output().await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            if stdout.trim().is_empty() {
                String::from_utf8_lossy(&out.stderr).to_string()
            } else {
                stdout
            }
        }
        Err(e) => format!("git no disponible: {e}"),
    }
}

fn resolve_workspace_file(workspace: &str, rel: &str) -> Result<std::path::PathBuf, String> {
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().map_err(|e| format!("Error leyendo directorio actual: {e}"))?
    } else {
        std::path::PathBuf::from(workspace)
    };
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err("Memory File solo acepta rutas relativas dentro del workspace.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err("Ruta rechazada: no se permite salir del workspace con '..'.".to_string());
        }
    }
    Ok(base.join(rel_path))
}

fn judge_unavailable(reason: &str) -> NodeStepOutcome {
    NodeStepOutcome::Finish(RunOutcomeKind::Failed, format!("Evaluation unavailable: {reason}."))
}

struct DispatcherRoute {
    id: String,
    label: String,
    description: String,
}

fn sanitize_route_id(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::new();
    let mut invalid_run = false;
    for c in raw.trim().to_ascii_lowercase().chars() {
        let valid = c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        if valid || !invalid_run {
            cleaned.push(if valid { c } else { '_' });
        }
        invalid_run = !valid;
    }
    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() || trimmed == "fallback" || trimmed.ends_with("_ref") {
        fallback.to_string()
    } else {
        trimmed
    }
}

fn parse_dispatcher_routes(raw: Option<&Value>) -> Vec<DispatcherRoute> {
    let mut out = Vec::new();
    if let Some(Value::Array(arr)) = raw {
        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else { continue };
            let raw_id = obj.get("id").and_then(Value::as_str).unwrap_or("");
            let id = sanitize_route_id(raw_id, &format!("route_{}", idx + 1));
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            if !out.iter().any(|r: &DispatcherRoute| r.id == id) {
                out.push(DispatcherRoute { id, label, description });
            }
        }
    }
    if out.is_empty() {
        out.push(DispatcherRoute { id: "route_a".into(), label: "Route A".into(), description: "First option".into() });
        out.push(DispatcherRoute { id: "route_b".into(), label: "Route B".into(), description: "Second option".into() });
        out.push(DispatcherRoute { id: "route_c".into(), label: "Route C".into(), description: "Third option".into() });
    }
    out
}

fn parse_dispatcher_verdict(raw: &str, routes: &[DispatcherRoute]) -> Option<(String, String)> {
    let parsed = parse_json_output(raw, "object").ok()?;
    let route_raw = parsed.get("route")?.as_str()?.trim();
    if route_raw.is_empty() {
        return None;
    }
    let reason = parsed
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Clasificado por LLM Dispatcher")
        .to_string();

    if route_raw.eq_ignore_ascii_case("fallback") {
        return Some(("fallback".to_string(), reason));
    }
    if let Some(matched) = routes.iter().find(|r| r.id == route_raw) {
        return Some((matched.id.clone(), reason));
    }
    if let Some(matched) = routes
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(route_raw) || r.label.eq_ignore_ascii_case(route_raw))
    {
        return Some((matched.id.clone(), reason));
    }
    None
}

fn email_port(node: &GraphNode, key: &str, default: u16) -> Result<u16, String> {
    let port = config_u64(node, key, u64::from(default));
    u16::try_from(port).ok().filter(|p| *p > 0).ok_or_else(|| format!("{key}: puerto fuera de rango"))
}

/// Email channel of a Human Gate: needs recipients plus SMTP (send) and IMAP (read replies).
fn gate_email_config(node: &GraphNode) -> Option<super::gate_channels::EmailGateConfig> {
    let get = |key: &str| expand_env_vars(&config_str(node, key, "")).trim().to_string();
    let to = parse_email_list(&get("emailTo"));
    let smtp_host = get("emailSmtpHost");
    let imap_host = get("emailImapHost");
    if to.is_empty() || smtp_host.is_empty() || imap_host.is_empty() {
        return None;
    }
    let smtp_user = get("emailSmtpUser");
    let smtp_password = expand_env_vars(&config_str(node, "emailSmtpPassword", ""));
    let imap_user = Some(get("emailImapUser")).filter(|s| !s.is_empty()).unwrap_or_else(|| smtp_user.clone());
    let imap_password = Some(expand_env_vars(&config_str(node, "emailImapPassword", "")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_password.clone());
    let port = |key: &str, default: u16| {
        u16::try_from(config_u64(node, key, u64::from(default)))
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(default)
    };
    let from = Some(get("emailFrom")).filter(|s| !s.is_empty()).unwrap_or_else(|| smtp_user.clone());
    Some(super::gate_channels::EmailGateConfig {
        smtp: crate::email::SmtpConfig {
            host: smtp_host,
            port: port("emailSmtpPort", 587),
            tls_mode: Some(config_str(node, "emailSmtpTlsMode", "starttls"))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "starttls".to_string()),
            username: smtp_user,
            password: smtp_password,
            connection: String::new(),
        },
        imap: crate::email::ImapConfig {
            host: imap_host,
            port: port("emailImapPort", 993),
            tls: node.data.config.get("emailImapTls").and_then(Value::as_bool).unwrap_or(true),
            username: imap_user,
            password: imap_password,
            connection: String::new(),
        },
        from,
        to,
        include_diff: node
            .data
            .config
            .get("includeDiffInMessage")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// One entry of a database node's `paramsTemplate`. Strings are rendered on their own;
/// `{"type": "int|float|bool|text|json", "value": "{{x}}"}` converts the rendered text,
/// which is how values that arrive as text (LLM output, stdout) reach numeric columns.
fn db_param(ctx: &ExecutionContext, index: usize, item: Value) -> Result<Value, String> {
    let label = index + 1;
    match item {
        Value::String(s) => Ok(Value::String(ctx.render_template(&s))),
        Value::Object(map) => {
            let ty = map.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            let raw = match map.get("value") {
                Some(Value::String(s)) => ctx.render_template(s),
                Some(Value::Null) | None => return Ok(Value::Null),
                Some(other) => other.to_string(),
            };
            let text = raw.trim();
            let bad = |what: &str| format!("Parameter {label}: «{}» is not {what}.", truncate(text, 40));
            match ty.as_str() {
                "int" | "integer" => text.parse::<i64>().map(Value::from).map_err(|_| bad("un entero")),
                "float" | "number" | "double" => text
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
                    .ok_or_else(|| bad("a number")),
                "bool" | "boolean" => match text.to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" | "si" | "sí" => Ok(Value::Bool(true)),
                    "false" | "0" | "no" => Ok(Value::Bool(false)),
                    _ => Err(bad("un booleano")),
                },
                "text" | "string" => Ok(Value::String(raw)),
                "json" => serde_json::from_str(text).map_err(|_| bad("valid JSON")),
                other => Err(format!(
                    "Parameter {label}: invalid type '{other}' (int, float, bool, text or json)."
                )),
            }
        }
        other => Ok(other),
    }
}

fn parse_email_list(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_attachment_paths(raw: &str, workspace: &str) -> Result<Vec<std::path::PathBuf>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed).map_err(|e| format!("Invalid JSON list of attachments: {e}"))?
    } else {
        trimmed
            .split(['\n', ',', ';'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let mut paths = Vec::new();
    for item in items {
        let resolved = crate::tools::resolve_safe_path(workspace, &item)?;
        paths.push(resolved);
    }
    Ok(paths)
}

#[cfg(test)]
fn parse_judge_json(raw: &str) -> (bool, String) {
    parse_judge_verdict(raw, false)
}

#[cfg(test)]
fn parse_judge_verdict(raw: &str, strict: bool) -> (bool, String) {
    structured_verdict(raw, strict).unwrap_or_else(|| (false, "Invalid verdict".into()))
}

fn structured_verdict(raw: &str, strict: bool) -> Option<(bool, String)> {
    let trimmed = raw.trim();
    let candidate = trimmed.strip_prefix("```json")
        .and_then(|body| body.strip_suffix("```"))
        .unwrap_or(trimmed)
        .trim();
    let verdict: Value = serde_json::from_str(candidate).ok()?;
    let decision = verdict.get("decision")?.as_str()?.to_lowercase();
    let reason = verdict.get("reason")?.as_str()?.trim();
    if reason.is_empty() {
        return None;
    }
    let passed = match decision.as_str() {
        "pass" => true,
        "fail" => false,
        "keep" | "done" | "approved" | "true" if !strict => true,
        _ => return None,
    };
    Some((passed, reason.to_string()))
}

pub(crate) fn expand_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    while let Some(start) = out.find("${") {
        let Some(rel_end) = out[start + 2..].find('}') else {
            break;
        };
        let end = start + 2 + rel_end;
        let var_name = &out[start + 2..end];
        let val = std::env::var(var_name).unwrap_or_default();
        out.replace_range(start..=end, &val);
    }
    out
}

fn render_with_node_fields(template: &str, ctx: &ExecutionContext, node: &GraphNode) -> String {
    let mut out = ctx.render_template(template);
    for (k, v) in &node.data.config {
        let replacement = match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        out = out.replace(&format!("{{{{{k}}}}}"), &replacement);
    }
    out
}

fn prune_old_run_logs(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    let mut logs: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if name == "latest.log" || !name.ends_with(".log") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if logs.len() <= keep {
        return;
    }
    logs.sort_by_key(|(modified, _)| *modified);
    let remove_count = logs.len().saturating_sub(keep);
    for (_, path) in logs.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
}

/// Opens the live log (`latest.log`) and the per-run log. A resumed run appends to its own log.
fn open_run_log_file(run_id: &str, append: bool) -> Option<(std::fs::File, std::fs::File)> {
    let dir = crate::loors_data_dir().join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    prune_old_run_logs(&dir, 200);
    let latest = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join("latest.log"))
        .ok()?;
    let per_run = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(dir.join(format!("{run_id}.log")))
        .ok()?;
    Some((latest, per_run))
}

fn write_event_to_log(
    log_files: &Arc<Mutex<Option<(std::fs::File, std::fs::File)>>>,
    ev: &EngineEvent,
) {
    use std::io::Write;
    let line = match ev {
        EngineEvent::RunResumed { run_id, from_node, step, .. } => {
            format!("[RESUME] run={run_id} from={} step={step}
", from_node.as_deref().unwrap_or("-"))
        }
        EngineEvent::RunStarted { run_id, workflow_name } => {
            format!("[START] run={run_id} workflow={workflow_name}\n")
        }
        EngineEvent::NodeStatus { node_id, status, iteration, message, .. } => {
            format!(
                "[STATUS #{iteration}] {node_id} => {:?}{}\n",
                status,
                message.as_deref().map(|m| format!(" ({m})")).unwrap_or_default()
            )
        }
        EngineEvent::NodeResult { .. } => return,
        EngineEvent::NodeLog { node_title, iteration, stream, text, .. } => {
            format!("[#{iteration} | {node_title} | {:?}] {text}\n", stream)
        }
        EngineEvent::IterationChanged { iteration, max_iterations, .. } => {
            format!("[ITER] {iteration}/{max_iterations}\n")
        }
        EngineEvent::ModelState { loaded, model_name, context_size } => {
            format!("[MODEL] loaded={loaded} name={model_name:?} ctx={context_size:?}\n")
        }
        EngineEvent::HumanGateWaiting { node_title, iteration, message, .. } => {
            format!("[HUMAN_GATE #{iteration}] {node_title}: {message}\n")
        }
        EngineEvent::HumanGateResolved { .. } => return,
        EngineEvent::HumanGateSla { node_title, stage, .. } => {
            format!("[HUMAN_GATE_SLA] {node_title}: {stage}
")
        }
        EngineEvent::SwarmAgentStatus { agent_id, status, summary, .. } => {
            format!("[SWARM_STATUS @{agent_id}] {status} — {summary}\n")
        }
        EngineEvent::SwarmBoardMessage { seq, from, mentions, content, .. } => {
            let to = if mentions.is_empty() {
                String::new()
            } else {
                format!(" -> {}", mentions.iter().map(|m| format!("@{m}")).collect::<Vec<_>>().join(" "))
            };
            format!("[SWARM_BOARD #{seq} @{from}{to}] {content}\n")
        }
        EngineEvent::RunFinished { outcome, total_iterations, summary, .. } => {
            format!("[FINISH] {:?} iters={total_iterations} — {summary}\n", outcome)
        }
    };

    if let Ok(mut guard) = log_files.lock() {
        if let Some((ref mut latest, ref mut per_run)) = *guard {
            let _ = latest.write_all(line.as_bytes());
            let _ = latest.flush();
            let _ = per_run.write_all(line.as_bytes());
            let _ = per_run.flush();
        }
    }
}

fn record_node_output(ctx: &mut ExecutionContext, node: &GraphNode) {
    let val = match node.data.kind.as_str() {
        "agent" => Some(ctx.last_agent_output.clone()),
        "shell" => Some(ctx.last_stdout.clone()),
        "llm_judge" => Some(ctx.last_judge_reason.clone()),
        "email" => Some(ctx.last_email_output.clone()),
        "memory_file" => Some(ctx.last_memory.clone()),
        "knowledge_rag" => Some(ctx.last_rag_context.clone()),
        "http_request" => Some(ctx.last_http_response.clone()),
        "database" => Some(ctx.last_db_result.clone()),
        "custom" | "custom_node" | "json_validator" | "verifier" | "research_state" | "parallel_map" | "kernel" | "knowledge_ingest" => Some(ctx.last_custom_output.clone()),
        "for_each" => Some(ctx.current_item.clone()),
        "git_checkpoint" if !matches!(
            config_str(node, "mode", "diff").as_str(),
            "delivery_branch" | "delivery_publish"
        ) => Some(ctx.last_git_diff.clone()),
        _ => None,
    };
    if let Some(v) = val {
        ctx.node_outputs.insert(node.id.clone(), v.clone());
        ctx.node_outputs.insert(node.data.title.clone(), v);
    }
}

pub fn parse_inline_tool_calls(content: &str) -> Vec<ToolCall> {
    let mut out = Vec::new();
    let Ok(re) = regex::Regex::new(r"(?s)<tool_call>\s*(.*?)\s*</tool_call>") else {
        return out;
    };
    for (idx, caps) in re.captures_iter(content).enumerate() {
        let raw = caps[1].trim();
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let Some(name) = val.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let args_str = match val.get("arguments") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => "{}".to_string(),
        };
        out.push(ToolCall {
            id: format!("rescued_{idx}"),
            call_type: "function".to_string(),
            function: ToolCallFunction {
                name: name.to_string(),
                arguments: args_str,
            },
        });
    }
    out
}

pub fn compaction_threshold(context_size: u32, configured: u32) -> u32 {
    match (context_size, configured) {
        (0, tokens) => tokens,
        (context, 0) => ((u64::from(context) * 3 + 2) / 4) as u32,
        (context, tokens) => context.min(tokens),
    }
}

/// Leave room for a response even if the configured compaction trigger is
/// the entire context. Match the interactive agent's conservative reserve.
pub(crate) fn local_compaction_threshold(context_size: u32, configured: u32, output_limit: Option<u32>) -> u32 {
    let threshold = compaction_threshold(context_size, configured);
    if context_size == 0 { return threshold; }
    let quarter = (context_size / 4).max(1);
    let reserve = output_limit.filter(|&n| n > 0).map_or(quarter, |n| n.min(quarter));
    threshold.min(context_size.saturating_sub(reserve))
}

pub fn chat_tool_bytes(tools: &[Value]) -> usize {
    if tools.is_empty() {
        return 0;
    }
    serde_json::to_vec(tools).map_or(0, |bytes| bytes.len())
}

fn chat_prompt_bytes(messages: &[ChatMessage], tool_bytes: usize) -> usize {
    tool_bytes + messages.iter().map(|message| {
        let content = message.content.as_ref().map_or(0, String::len);
        let calls = message.tool_calls.as_ref().map_or(0, |calls| {
            calls.iter().map(|call| {
                call.id.len() + call.function.name.len() + call.function.arguments.len() + 24
            }).sum::<usize>()
        });
        // Allow for role markers and separators in the chat template.
        16 + content + calls + message.tool_call_id.as_ref().map_or(0, String::len)
    }).sum::<usize>()
}

pub fn chat_prompt_tokens(messages: &[ChatMessage], tool_bytes: usize) -> usize {
    chat_prompt_bytes(messages, tool_bytes).saturating_mul(10).div_ceil(26)
}

pub fn compact_agent_messages(messages: &mut [ChatMessage], tool_bytes: usize, threshold: u32) -> bool {
    compact_tool_outputs(messages, tool_bytes, threshold, |text| truncate(text, 180))
}

pub(crate) fn compact_local_agent_messages(
    messages: &mut [ChatMessage],
    tool_bytes: usize,
    threshold: u32,
) -> bool {
    compact_tool_outputs(messages, tool_bytes, threshold, |text| local_tool_preview(text, 180))
}

pub(crate) fn local_tool_preview(text: &str, head_chars: usize) -> String {
    let Some((head_end, _)) = text.char_indices().nth(head_chars) else {
        return text.to_string();
    };
    let mut tail_start = text.len().saturating_sub(320);
    if tail_start <= head_end {
        return text.to_string();
    }
    while !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!("{}\n[…]\n{}", &text[..head_end], &text[tail_start..])
}

fn compact_tool_outputs(
    messages: &mut [ChatMessage],
    tool_bytes: usize,
    threshold: u32,
    preview: impl Fn(&str) -> String,
) -> bool {
    // Estimate one token per 2.6 UTF-8 bytes and aim for 60% of the trigger.
    let trigger_budget = (threshold as usize).saturating_mul(26) / 10;
    let target_budget = trigger_budget.saturating_mul(3) / 5;
    let mut total_bytes = chat_prompt_bytes(messages, tool_bytes);
    if threshold == 0 || total_bytes <= trigger_budget {
        return false;
    }

    let recent_start = messages.len().saturating_sub(4).max(2).min(messages.len());
    let (older, recent) = messages.split_at_mut(recent_start);
    let mut compacted_any = false;
    // Preserve the initial prompt and recent conversation. Shorten recent tool output
    // only if older output alone could not bring the prompt below the trigger.
    for (candidates, budget) in [(older, target_budget), (recent, trigger_budget)] {
        for msg in candidates.iter_mut().filter(|message| message.role == "tool") {
            if total_bytes <= budget {
                break;
            }
            if let Some(text) = &mut msg.content {
                if text.contains("[salida de herramienta compactada]") {
                    continue;
                }
                let replacement =
                    format!("{}\n[salida de herramienta compactada]", preview(text));
                if replacement.len() < text.len() {
                    total_bytes -= text.len() - replacement.len();
                    *text = replacement;
                    compacted_any = true;
                }
            }
        }
        if total_bytes <= trigger_budget {
            break;
        }
    }
    compacted_any
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max).collect();
        format!("{prefix}…")
    }
}

fn parse_for_each_items(raw: &str, split_mode: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if split_mode != "lines" {
        if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']')) {
            if end > start {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                    return arr
                        .into_iter()
                        .map(|v| match v {
                            Value::String(s) => s,
                            other => other.to_string(),
                        })
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                }
            }
        }
        if split_mode == "json_array" {
            return Vec::new();
        }
    }
    trimmed
        .lines()
        .map(|l| l.trim().trim_start_matches("- ").trim_start_matches("* ").to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn parse_json_output(raw: &str, expect_type: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty output — expected valid JSON.".to_string());
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        Ok(value)
    } else {
        let obj_span = trimmed.find('{').zip(trimmed.rfind('}')).filter(|(s, e)| e > s);
        let arr_span = trimmed.find('[').zip(trimmed.rfind(']')).filter(|(s, e)| e > s);
        let chosen = match expect_type {
            "array" => arr_span.or(obj_span),
            "object" => obj_span.or(arr_span),
            _ => match (obj_span, arr_span) {
                (Some(o), Some(a)) => if o.0 <= a.0 { Some(o) } else { Some(a) },
                (Some(o), None) => Some(o),
                (None, Some(a)) => Some(a),
                (None, None) => None,
            },
        };
        let Some((s, e)) = chosen else {
            return Err("No JSON object or array found in output.".to_string());
        };
        serde_json::from_str::<Value>(&trimmed[s..=e])
            .map_err(|err| format!("Invalid JSON syntax: {err}"))
    }
}

fn transform_json(raw: &str, root: &str, fields: Option<&Value>) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Field {
        pointer: String,
        name: String,
    }

    let input = parse_json_output(raw, "any")?;
    let selected = input
        .pointer(root)
        .ok_or_else(|| format!("Root path {root:?} was not found."))?;
    let fields = match fields {
        Some(fields) => serde_json::from_value::<Vec<Field>>(fields.clone())
            .map_err(|error| format!("Invalid field rules: {error}"))?,
        None => Vec::new(),
    };
    if fields.is_empty() {
        return Ok(selected.to_string());
    }

    let mut names = HashSet::new();
    for field in &fields {
        if field.name.trim().is_empty() {
            return Err("Each field rule needs an output name.".into());
        }
        if !names.insert(&field.name) {
            return Err(format!("Duplicate output name {:?}.", field.name));
        }
        if !field.pointer.is_empty() && !field.pointer.starts_with('/') {
            return Err(format!("Field path {:?} must start with '/'.", field.pointer));
        }
    }

    let project = |value: &Value| {
        let mut output = serde_json::Map::new();
        for field in &fields {
            let value = value.pointer(&field.pointer).ok_or_else(|| {
                format!("Field path {:?} was not found for {:?}.", field.pointer, field.name)
            })?;
            output.insert(field.name.clone(), value.clone());
        }
        Ok::<_, String>(Value::Object(output))
    };
    let output = match selected {
        Value::Array(items) => Value::Array(
            items.iter().enumerate().map(|(index, item)| {
                project(item).map_err(|error| format!("Item {}: {error}", index + 1))
            }).collect::<Result<Vec<_>, _>>()?,
        ),
        value => project(value)?,
    };
    Ok(output.to_string())
}

fn validate_json_output(
    raw: &str,
    expect_type: &str,
    required_keys: &[String],
) -> Result<String, String> {
    let slice = parse_json_output(raw, expect_type)?;

    match expect_type {
        "object" if !slice.is_object() => {
            return Err("Expected a JSON object {...}.".to_string());
        }
        "array" if !slice.is_array() => {
            return Err("Expected a JSON array [...].".to_string());
        }
        _ => {}
    }

    if let Some(obj) = slice.as_object() {
        let missing: Vec<&str> = required_keys
            .iter()
            .filter(|k| match obj.get(k.as_str()) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.trim().is_empty(),
                _ => false,
            })
            .map(|k| k.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(format!("Missing required JSON keys: {}", missing.join(", ")));
        }
    } else if !required_keys.is_empty() && expect_type == "object" {
        return Err("Expected JSON object with required keys.".to_string());
    }

    serde_json::to_string(&slice).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn human_gate_resolves_routes_feedback_cancellation_and_expiry() {
        let workspace = tempfile::tempdir().unwrap();
        let graph: WorkflowGraph = serde_json::from_value(json!({
            "name": "Human Gate routing",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{
                    "workspace":workspace.path(),"prompt":"original goal"
                }}},
                {"id":"gate","data":{"kind":"human_gate","title":"Review","config":{
                    "message":"Review {{prompt}}","previewTemplate":"Preview {{prompt}}","timeoutMinutes":1
                }}},
                {"id":"approved","data":{"kind":"output","title":"Accept","config":{
                    "labelTemplate":"accepted {{gate_outcome}} {{gate_feedback}}"
                }}},
                {"id":"rejected","data":{"kind":"output","title":"Return","config":{
                    "labelTemplate":"returned {{gate_outcome}} {{gate_feedback}} | {{current_prompt}}"
                }}}
            ],
            "edges":[
                {"id":"request","source":"input","sourceHandle":"exec","target":"gate"},
                {"id":"approve","source":"gate","sourceHandle":"approved","target":"approved"},
                {"id":"reject","source":"gate","sourceHandle":"rejected","target":"rejected"}
            ]
        })).unwrap();
        for (approved, expires) in [(Some(true), false), (Some(false), false), (None, false), (None, true)] {
            let started = tokio::time::Instant::now();
            let slot: GateSlot = Arc::new(Mutex::new(None));
            let cancel = Arc::new(AtomicBool::new(false));
            let events = Arc::new(Mutex::new(Vec::new()));
            let emit: EventEmitter = {
                let slot = slot.clone();
                let cancel = cancel.clone();
                let events = events.clone();
                Arc::new(move |event| {
                    if let EngineEvent::HumanGateWaiting { request_id, message, git_diff, .. } = &event {
                        assert_eq!(message, "Review original goal");
                        assert_eq!(git_diff, "Preview original goal");
                        if let Some(approved) = approved {
                            let (id, reply) = slot.lock().unwrap().take().unwrap();
                            assert_eq!(&id, request_id);
                            reply.send(HumanDecision {
                                request_id: id, approved, feedback: Some("review feedback".into()),
                                channel: Some("desktop".into()), decided_by: Some("fixture".into()),
                                data: None,
                            }).map_err(|_| "approval receiver dropped").unwrap();
                        } else if !expires {
                            cancel.store(true, Ordering::SeqCst);
                        }
                    }
                    events.lock().unwrap().push(event);
                })
            };
            let limit = if expires { 65 } else { 5 };
            let outcome = tokio::time::timeout(Duration::from_secs(limit), execute_graph(
                format!("test-human-gate-{approved:?}-expiry-{expires}"), graph.clone(), RuntimeBackendKind::Cpu,
                LlamaCppManager::new(), slot.clone(), cancel, emit,
            )).await.expect("human gate did not resolve");
            assert!(slot.lock().unwrap().is_none());
            let events = events.lock().unwrap();
            let requests: Vec<_> = events.iter().filter_map(|event| match event {
                EngineEvent::HumanGateWaiting { request_id, .. } => Some(request_id),
                _ => None,
            }).collect();
            let resolutions: Vec<_> = events.iter().filter_map(|event| match event {
                EngineEvent::HumanGateResolved { request_id, .. } => Some(request_id),
                _ => None,
            }).collect();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests, resolutions);
            let summary = events.iter().find_map(|event| match event {
                EngineEvent::RunFinished { summary, .. } => Some(summary),
                _ => None,
            }).expect("terminal event");
            match approved {
                Some(true) => {
                    assert!(matches!(outcome, RunOutcomeKind::Completed));
                    assert!(summary.starts_with("accepted approved review feedback"), "{summary}");
                }
                Some(false) => {
                    assert!(matches!(outcome, RunOutcomeKind::Completed));
                    assert!(summary.starts_with("returned rejected review feedback"), "{summary}");
                    assert!(summary.contains("Objetivo original:\noriginal goal"), "{summary}");
                }
                None => {
                    assert!(matches!(outcome, RunOutcomeKind::Cancelled));
                    assert!(!summary.contains("review feedback"), "{summary}");
                    assert_eq!(summary.contains("approval expired"), expires, "{summary}");
                    assert!(events.iter().all(|event| !matches!(event,
                        EngineEvent::NodeStatus { node_id, status: NodeStatusKind::Running, .. }
                            if node_id == "approved" || node_id == "rejected"
                    )));
                    if expires {
                        assert!(started.elapsed() >= Duration::from_secs(60));
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn workspace_shell_and_condition_route_real_exit_codes() {
        let original = tempfile::tempdir().unwrap();
        let selected = tempfile::tempdir().unwrap();
        let node = |id: &str, kind: &str, config: Value| GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        };
        let edge = |source: &str, port: &str, target: &str| GraphEdge {
            id: format!("{source}-{port}"),
            source: source.into(),
            source_handle: Some(port.into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        };
        for (code, expected) in [(0, "pass"), (7, "fail")] {
            let marker = format!("result-{code}.txt");
            let command = if cfg!(windows) {
                format!("Set-Content -LiteralPath {marker} -Value '{{{{prompt}}}}'; exit {code}")
            } else {
                format!("printf '%s' '{{{{prompt}}}}' > {marker}; exit {code}")
            };
            let graph = WorkflowGraph {
                name: "workspace-shell-routing".into(),
                nodes: vec![
                    node("input", "task_input", json!({"workspace": original.path(), "prompt":"fixture-prompt"})),
                    node("workspace", "workspace", json!({"path":selected.path()})),
                    node("shell", "shell", json!({"command":command})),
                    node("condition", "condition", json!({"expression":"exit_code == 0"})),
                    node("pass", "output", json!({"label":"pass"})),
                    node("fail", "output", json!({"label":"fail"})),
                ],
                edges: vec![
                    edge("input", "exec", "workspace"),
                    edge("workspace", "exec", "shell"),
                    edge("shell", "exec", "condition"),
                    edge("condition", "true", "pass"),
                    edge("condition", "false", "fail"),
                ],
            };
            let summaries = Arc::new(Mutex::new(Vec::new()));
            let results = summaries.clone();
            let outcome = execute_graph(
                format!("test-shell-route-{code}"), graph, RuntimeBackendKind::Cpu,
                LlamaCppManager::new(), Arc::new(Mutex::new(None)),
                Arc::new(AtomicBool::new(false)), Arc::new(move |event| {
                    if let EngineEvent::RunFinished { summary, .. } = event {
                        results.lock().unwrap().push(summary);
                    }
                }),
            ).await;
            assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
            let summaries = summaries.lock().unwrap();
            assert_eq!(summaries.len(), 1);
            assert!(summaries[0].starts_with(expected), "{summaries:?}");
            assert!(summaries[0].contains(&format!("Some({code})")), "{summaries:?}");
            assert!(!original.path().join(&marker).exists());
            assert_eq!(std::fs::read_to_string(selected.path().join(marker)).unwrap().trim(), "fixture-prompt");
        }
    }

    #[tokio::test]
    async fn deterministic_node_ports_and_state() {
        let llama = LlamaCppManager::new();
        let gate = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let emit: EventEmitter = Arc::new(|_| {});
        let cases = [
            ("condition", json!({"expression":"exit_code == 0"}), Some(0), vec!["true"]),
            ("condition", json!({"expression":"exit_code == 0"}), Some(1), vec!["false"]),
            ("loop_guard", json!({"maxIterations":2,"feedbackTemplate":"retry: {{stderr}}"}), None, vec!["retry","exhausted"]),
            ("loop_guard", json!({"maxIterations":0}), None, vec!["retry","retry","retry"]),
            ("for_each", json!({"itemsSource":"[\"uno\",\"dos\"]","maxItems":1}), None, vec!["each","done","each"]),
            ("for_each", json!({"itemsSource":"[]"}), None, vec!["done"]),
            ("json_validator", json!({"sourceTemplate":"{\"id\":1}","requiredKeys":"id"}), None, vec!["valid"]),
            ("json_validator", json!({"sourceTemplate":"{\"other\":1}","requiredKeys":"id"}), None, vec!["invalid"]),
            ("json_validator", json!({"sourceTemplate":"[]","expectType":"object"}), None, vec!["invalid"]),
            ("json_validator", json!({"sourceTemplate":"malformed"}), None, vec!["invalid"]),
        ];
        for (kind, config, exit_code, ports) in cases {
            let node = GraphNode {
                id: kind.into(),
                data: GraphNodeData {
                    kind: kind.into(),
                    title: kind.into(),
                    config: serde_json::from_value(config.clone()).unwrap(),
                },
            };
            let graph = WorkflowGraph {
                name: kind.into(),
                nodes: vec![node],
                edges: ["invalid", "exhausted"].into_iter().map(|port| GraphEdge {
                    id: port.into(),
                    source: kind.into(),
                    source_handle: Some(port.into()),
                    target: "sink".into(),
                    target_handle: None,
                }).collect(),
            };
            let node = &graph.nodes[0];
            let nodes = HashMap::from([(node.id.clone(), node)]);
            let mut ctx = ExecutionContext::default();
            ctx.last_exit_code = exit_code;
            ctx.last_stderr = "fixture error".into();
            for expected in ports {
                let result = run_node("node-ports", node, &graph, &nodes, &RuntimeBackendKind::Cpu,
                    &llama, &gate, 0, &mut ctx, &cancel, &emit).await;
                let NodeStepOutcome::Continue(actual) = result else {
                    panic!("{kind} {config} finished instead of taking {expected}");
                };
                assert_eq!(actual, expected, "{kind} {config}");
                match (kind, expected) {
                    ("loop_guard", "retry") if config["maxIterations"] == 2 => {
                        assert_eq!(ctx.current_prompt, "retry: fixture error");
                    }
                    ("for_each", "each") => {
                        assert_eq!(ctx.current_item, "uno");
                        assert_eq!((ctx.current_item_index, ctx.current_item_total), (1, 1));
                    }
                    ("for_each", "done") => assert!(!ctx.for_each_queues.contains_key(kind)),
                    ("json_validator", "valid") => {
                        assert_eq!(serde_json::from_str::<Value>(&ctx.node_outputs[kind]).unwrap(), json!({"id":1}));
                    }
                    ("json_validator", "invalid") => {
                        assert_ne!(ctx.last_stderr, "fixture error");
                        assert!(!ctx.node_outputs.contains_key(kind));
                    }
                    _ => {}
                }
            }
        }
    }

    #[tokio::test]
    async fn json_validator_rules_route_bad_values_to_invalid_and_keep_the_data() {
        let llama = LlamaCppManager::new();
        let gate = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let emit: EventEmitter = Arc::new(|_| {});
        let rules = r#"[{"field":"nif","check":"spanish_id"},{"check":"sum","fields":["base","iva"],"equals":"total"}]"#;
        for (source, expected) in [
            (r#"{"nif":"12345678Z","base":100,"iva":21,"total":121}"#, "valid"),
            (r#"{"nif":"12345678A","base":100,"iva":21,"total":130}"#, "invalid"),
        ] {
            let node = GraphNode {
                id: "v".into(),
                data: GraphNodeData {
                    kind: "json_validator".into(),
                    title: "v".into(),
                    config: serde_json::from_value(json!({"sourceTemplate": source, "rules": rules})).unwrap(),
                },
            };
            let graph = WorkflowGraph {
                name: "v".into(),
                nodes: vec![node],
                edges: vec![GraphEdge { id: "e".into(), source: "v".into(), source_handle: Some("invalid".into()), target: "sink".into(), target_handle: None }],
            };
            let node = &graph.nodes[0];
            let nodes = HashMap::from([(node.id.clone(), node)]);
            let mut ctx = ExecutionContext::default();
            let result = run_node("rules", node, &graph, &nodes, &RuntimeBackendKind::Cpu, &llama, &gate, 0, &mut ctx, &cancel, &emit).await;
            let NodeStepOutcome::Continue(port) = result else { panic!("finished instead of routing") };
            assert_eq!(port, expected);
            assert!(ctx.last_custom_output.contains("\"nif\""), "the data stays available to a reviewer");
            if expected == "invalid" {
                assert!(ctx.last_stderr.contains("2 check(s) failed") && ctx.last_stderr.contains("NIF") && ctx.last_stderr.contains("130.00"), "{}", ctx.last_stderr);
            }
        }
        // Rules that cannot be read stop the run instead of silently checking nothing.
        let node = GraphNode { id: "v".into(), data: GraphNodeData { kind: "json_validator".into(), title: "v".into(), config: serde_json::from_value(json!({"sourceTemplate": "{}", "rules": "[{\"check\":\"nope\"}]"})).unwrap() } };
        let graph = WorkflowGraph { name: "v".into(), nodes: vec![node], edges: vec![] };
        let node = &graph.nodes[0];
        let nodes = HashMap::from([(node.id.clone(), node)]);
        let mut ctx = ExecutionContext::default();
        let result = run_node("rules", node, &graph, &nodes, &RuntimeBackendKind::Cpu, &llama, &gate, 0, &mut ctx, &cancel, &emit).await;
        assert!(matches!(result, NodeStepOutcome::Finish(RunOutcomeKind::Failed, ref m) if m.contains("unknown check")));
    }

    #[tokio::test]
    async fn document_nodes_pass_the_created_path_to_the_reader() {
        let workspace = tempfile::tempdir().unwrap();
        let node = |id: &str, kind: &str, config: Value| GraphNode {
            id: id.into(),
            data: crate::engine::types::GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        };
        let graph = WorkflowGraph {
            name: "Document round trip".into(),
            nodes: vec![
                node("input", "task_input", json!({ "workspace": workspace.path() })),
                node("excel", "create_excel", json!({
                    "path": "datos-{{run_id}}.xlsx", "sourceTemplate": "[{\"total\":42}]"
                })),
                node("reader", "read_document", json!({ "path": "{{node:excel}}" })),
                node("csv", "create_csv", json!({
                    "path": "datos.csv", "sourceTemplate": "[{\"total\":42}]"
                })),
                node("csv_reader", "read_document", json!({ "path": "{{node:csv}}" })),
                node("end", "output", json!({})),
            ],
            edges: [
                ("input", "excel"),
                ("excel", "reader"),
                ("reader", "csv"),
                ("csv", "csv_reader"),
                ("csv_reader", "end"),
            ]
                .into_iter()
                .map(|(source, target)| GraphEdge {
                    id: format!("{source}-{target}"),
                    source: source.into(),
                    source_handle: Some("exec".into()),
                    target: target.into(),
                    target_handle: Some("exec".into()),
                }).collect(),
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let outcome = execute_graph(
            "document-nodes-test".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| captured.lock().unwrap().push(event)),
        ).await;
        assert!(matches!(outcome, RunOutcomeKind::Completed));
        assert!(workspace.path().join("datos-document-nodes-test.xlsx").is_file());
        let events = events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(event,
            EngineEvent::NodeResult { node_id, value_preview: Some(preview), .. }
            if node_id == "reader" && preview.contains("| total |") && preview.contains("| 42 |")
        )));
        assert!(events.iter().any(|event| matches!(event,
            EngineEvent::NodeResult { node_id, value_preview: Some(preview), .. }
            if node_id == "csv_reader" && preview == "total\r\n42\r\n"
        )));
    }

    #[test]
    fn dispatcher_verdict_matches_route_id_label_and_fallback() {
        assert_eq!(parse_dispatcher_routes(None).len(), 3);
        assert_eq!(sanitize_route_id(" Sales /  EU ", "other"), "sales_eu");
        let routes = vec![
            DispatcherRoute { id: "facturacion".into(), label: "Facturación".into(), description: "".into() },
            DispatcherRoute { id: "soporte".into(), label: "Soporte Técnico".into(), description: "".into() },
        ];
        assert_eq!(
            parse_dispatcher_verdict(r#"{"route":"facturacion","reason":"Pide factura"}"#, &routes),
            Some(("facturacion".into(), "Pide factura".into()))
        );
        assert_eq!(
            parse_dispatcher_verdict(r#"{"route":"Soporte Técnico","reason":"Error login"}"#, &routes),
            Some(("soporte".into(), "Error login".into()))
        );
        assert_eq!(
            parse_dispatcher_verdict(r#"{"route":"fallback","reason":"Otro tema"}"#, &routes),
            Some(("fallback".into(), "Otro tema".into()))
        );
        assert_eq!(parse_dispatcher_verdict(r#"{"route":"inexistente","reason":"x"}"#, &routes), None);
    }

    #[tokio::test]
    async fn email_node_draft_writes_eml_into_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let node = |id: &str, kind: &str, config: Value| GraphNode {
            id: id.into(),
            data: crate::engine::types::GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        };
        let graph = WorkflowGraph {
            name: "Email draft test".into(),
            nodes: vec![
                node("input", "task_input", json!({ "workspace": workspace.path(), "prompt": "Hola cliente" })),
                node("draft", "email", json!({
                    "action": "draft",
                    "from": "soporte@empresa.com",
                    "to": "cliente@ejemplo.com",
                    "subject": "Re: Tu consulta",
                    "bodyTemplate": "{{prompt}}",
                    "emlPath": ".loors/drafts/reply-{{run_id}}.eml"
                })),
                node("end", "output", json!({})),
            ],
            edges: [
                ("input", "exec", "draft"),
                ("draft", "ok", "end"),
            ]
            .into_iter()
            .map(|(source, sh, target)| GraphEdge {
                id: format!("{source}-{target}"),
                source: source.into(),
                source_handle: Some(sh.into()),
                target: target.into(),
                target_handle: Some("exec".into()),
            })
            .collect(),
        };
        let outcome = execute_graph(
            "eml-test".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Completed));
        let eml = workspace.path().join(".loors/drafts/reply-eml-test.eml");
        assert!(eml.is_file());
        let raw = std::fs::read_to_string(eml).unwrap();
        assert!(raw.contains("To: cliente@ejemplo.com"));
        assert!(raw.contains("Subject: Re: Tu consulta"));
    }

    #[tokio::test]
    async fn data_transform_projects_json_and_feeds_for_each() {
        let node = |id: &str, kind: &str, config: Value| GraphNode {
            id: id.into(),
            data: crate::engine::types::GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        };
        let edge = |from: &str, port: &str, to: &str| GraphEdge {
            id: format!("{from}-{to}"),
            source: from.into(),
            source_handle: Some(port.into()),
            target: to.into(),
            target_handle: Some("exec".into()),
        };
        let graph = WorkflowGraph {
            name: "Transform data".into(),
            nodes: vec![
                node("input", "task_input", json!({})),
                node("transform", "data_transform", json!({
                    "sourceTemplate": r#"{"results":[{"id":42,"metadata":{"title":"Informe"}},{"id":43,"metadata":{"title":null}}]}"#,
                    "rootPointer": "/results",
                    "fields": [{ "pointer": "/metadata/title", "name": "label" }]
                })),
                node("iterate", "for_each", json!({
                    "itemsSource": "{{node:transform}}",
                    "splitMode": "json_array"
                })),
                node("output", "output", json!({ "labelTemplate": "{{item}}" })),
            ],
            edges: vec![
                edge("input", "exec", "transform"),
                edge("transform", "exec", "iterate"),
                edge("iterate", "each", "output"),
            ],
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let outcome = execute_graph(
            "data-transform-test".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| captured.lock().unwrap().push(event)),
        ).await;

        assert!(matches!(outcome, RunOutcomeKind::Completed));
        let events = events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(event,
            EngineEvent::NodeResult { node_id, value_preview: Some(preview), .. }
            if node_id == "transform" && preview == r#"[{"label":"Informe"},{"label":null}]"#
        )));
        assert!(events.iter().any(|event| matches!(event,
            EngineEvent::RunFinished { summary, .. } if summary.starts_with(r#"{"label":"Informe"}"#)
        )));
    }

    #[test]
    fn data_transform_reports_missing_fields_without_treating_null_as_missing() {
        let fields = json!([{ "pointer": "/title", "name": "title" }]);
        assert_eq!(
            transform_json(r#"[{"title":null},{}]"#, "", Some(&fields)).unwrap_err(),
            "Item 2: Field path \"/title\" was not found for \"title\"."
        );
        assert_eq!(
            transform_json(r#"{"results":[]}"#, "/results", None).unwrap(),
            "[]"
        );
    }

    #[test]
    fn local_compaction_reserves_generation_space() {
        assert_eq!(local_compaction_threshold(4096, 4096, None), 3072);
        assert_eq!(local_compaction_threshold(4096, 4096, Some(256)), 3840);
        assert_eq!(local_compaction_threshold(4096, 4096, Some(0)), 3072);
        assert_eq!(local_compaction_threshold(4096, 1000, Some(8192)), 1000);
        assert_eq!(local_compaction_threshold(0, 1000, None), 1000);
        assert_eq!(local_compaction_threshold(2, 2, None), 1);
    }

    #[test]
    fn resolves_compaction_threshold_in_tokens() {
        assert_eq!(compaction_threshold(4096, 0), 3072);
        assert_eq!(compaction_threshold(4096, 3500), 3500);
        assert_eq!(compaction_threshold(4096, u32::MAX), 4096);
        assert_eq!(compaction_threshold(0, 3500), 3500);
    }

    #[test]
    fn tool_schemas_can_trigger_compaction_in_a_short_history() {
        let mut messages: Vec<_> = ["system", "user", "tool"]
            .into_iter()
            .map(|role| ChatMessage {
                role: role.into(),
                content: Some(if role == "tool" { "x".repeat(1000) } else { "keep".into() }),
                tool_calls: None,
                tool_call_id: None,
                image_paths: Vec::new(),
            })
            .collect();
        assert!(!compact_agent_messages(&mut messages, 0, 500));
        assert!(compact_agent_messages(&mut messages, 500, 500));
        assert!(chat_prompt_tokens(&messages, 500) < 500);
        assert_eq!(messages[0].content.as_deref(), Some("keep"));
        assert_eq!(messages[1].content.as_deref(), Some("keep"));
        assert!(!compact_agent_messages(&mut messages, 500, 500));
    }

    #[test]
    fn local_compaction_keeps_terminal_diagnostics() {
        let output = format!(
            "exit_code: 1\n{}\nerror[E0308]: tipos incompatibles",
            "compilación de dependencias\n".repeat(500)
        );
        let mut original = vec![ChatMessage {
            role: "tool".into(),
            content: Some(local_tool_preview(&output, 7680)),
            tool_calls: None,
            tool_call_id: Some("check-1".into()),
            image_paths: Vec::new(),
        }];
        let mut local = original.clone();
        let before = chat_prompt_tokens(&original, 0);
        assert!(compact_agent_messages(&mut original, 0, 500));
        assert!(compact_local_agent_messages(&mut local, 0, 500));
        let local_tokens = chat_prompt_tokens(&local, 0);
        assert!(local_tokens < 500);
        assert!(!original[0].content.as_deref().unwrap().contains("error[E0308]"));
        let preview = local[0].content.as_deref().unwrap();
        assert!(preview.starts_with("exit_code: 1\n"));
        assert!(preview.contains("error[E0308]: tipos incompatibles"));
        assert_eq!(local[0].tool_call_id.as_deref(), Some("check-1"));
        println!("estimated prompt tokens: before={before}, current={}, local={local_tokens}",
            chat_prompt_tokens(&original, 0));
    }

    #[test]
    fn parses_for_each_json_and_lines() {
        assert_eq!(
            parse_for_each_items("Here are items:\n```json\n[\"a\", \"b\", \"c\"]\n```", "auto"),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            parse_for_each_items("- first\n- second\n", "lines"),
            vec!["first", "second"]
        );
    }

    #[test]
    fn validates_json_output_and_required_keys() {
        let ok = validate_json_output(
            "```json\n{\"title\":\"Hi\",\"url\":\"https://x.com\"}\n```",
            "object",
            &["title".to_string(), "url".to_string()],
        );
        assert!(ok.is_ok());

        let missing = validate_json_output(
            "{\"title\":\"Hi\"}",
            "object",
            &["title".to_string(), "url".to_string()],
        );
        assert!(missing.is_err());
    }
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    #[tokio::test]
    async fn cyclic_loop_guard_retries_until_exhausted() {
        let graph = WorkflowGraph {
            name: "test-loop".to_string(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(".")),
                            ("prompt".into(), json!("Fix bug")),
                        ]),
                    },
                },
                GraphNode {
                    id: "cond".into(),
                    data: GraphNodeData {
                        kind: "condition".into(),
                        title: "Always fail".into(),
                        config: HashMap::from([("expression".into(), json!("exit_code == 0"))]),
                    },
                },
                GraphNode {
                    id: "guard".into(),
                    data: GraphNodeData {
                        kind: "loop_guard".into(),
                        title: "Guard".into(),
                        config: HashMap::from([("maxIterations".into(), json!(3))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge {
                    id: "e1".into(),
                    source: "in".into(),
                    source_handle: Some("exec".into()),
                    target: "cond".into(),
                    target_handle: Some("exec".into()),
                },
                GraphEdge {
                    id: "e2".into(),
                    source: "cond".into(),
                    source_handle: Some("false".into()),
                    target: "guard".into(),
                    target_handle: Some("exec".into()),
                },
                GraphEdge {
                    id: "e3".into(),
                    source: "guard".into(),
                    source_handle: Some("retry".into()),
                    target: "cond".into(),
                    target_handle: Some("exec".into()),
                },
            ],
        };

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let events_clone = events.clone();

        let test_emitter: EventEmitter = Arc::new(move |ev| {
            events_clone.lock().unwrap().push(ev);
        });
        let outcome = execute_graph(
            "test-run".into(),
            graph,
            RuntimeBackendKind::Auto,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            test_emitter,
        )
        .await;

        assert!(matches!(outcome, RunOutcomeKind::Exhausted));
        let collected = events.lock().unwrap();
        let iter_changes = collected
            .iter()
            .filter(|e| matches!(e, EngineEvent::IterationChanged { .. }))
            .count();
        assert_eq!(iter_changes, 2); // iter 1 -> 2 -> 3, then exhausted on 3rd attempt
    }

    #[test]
    fn snapshot_keeps_database_and_gate_variables_for_resumed_runs() {
        let active = ExecutionContext {
            last_db_result: "[{\"id\":1}]".into(),
            last_db_row_count: 1,
            last_gate_code: "ABC123".into(),
            last_gate_outcome: "approved".into(),
            last_gate_decided_by: "email:ana@corp.com".into(),
            last_gate_feedback: "ok".into(),
            ..Default::default()
        };
        let mut resumed = ExecutionContext::default();
        LastRunSnapshot::from_ctx(&active).hydrate_into(&mut resumed);
        assert_eq!(resumed.last_db_row_count, 1);
        assert_eq!(
            resumed.render_template("{{db_result}} {{gate_code}} {{gate_outcome}} {{gate_decided_by}} {{gate_feedback}}"),
            "[{\"id\":1}] ABC123 approved email:ana@corp.com ok"
        );
    }

    #[test]
    fn snapshot_restores_the_workspace_selected_during_execution() {
        let active = ExecutionContext {
            workspace: "delivery-worktree".into(),
            ..Default::default()
        };
        let mut resumed = ExecutionContext {
            workspace: "original-project".into(),
            ..Default::default()
        };
        LastRunSnapshot::from_ctx(&active).hydrate_into(&mut resumed);
        assert_eq!(resumed.workspace, active.workspace);
    }

    #[tokio::test]
    async fn concurrent_workers_share_the_run_call_limit() {
        let budget = Arc::new(RunLlmBudget { limit: 1, remaining: Mutex::new(1) });
        let (first, second) = tokio::join!(
            RUN_LLM_BUDGET.scope(budget.clone(), async { reserve_run_llm_call() }),
            RUN_LLM_BUDGET.scope(budget, async { reserve_run_llm_call() }),
        );
        assert_eq!([first, second].iter().filter(|result| result.is_ok()).count(), 1);
    }

    #[tokio::test]
    async fn a_spent_budget_stops_the_run_before_its_next_model_call() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
        store.record(&EngineEvent::RunStarted { run_id: "run-b".into(), workflow_name: "wf".into() });
        store.set_budget("global", "day", 1_000, 80).unwrap();
        crate::runstore::with_store(store.clone(), async {
            crate::runstore::with_run_scope("run-b".into(), async {
                let mut ctx = ExecutionContext::default();
                assert!(reserve_llm_call(&mut ctx).is_ok());
                // The first call costs the whole budget.
                crate::runstore::record_usage("gpt-4o-mini", 1, 1, 1_000);
                store.flush();
                match reserve_llm_call(&mut ctx) {
                    Err(NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message)) => assert!(message.contains("Budget reached"), "{message}"),
                    other => panic!("expected the budget to stop the run, got {}", other.is_ok()),
                }
                assert_eq!(ctx.llm_call_count, 1, "a refused call is not counted");
            })
            .await;
        })
        .await;
    }

    #[tokio::test]
    async fn the_remaining_call_budget_can_be_read_for_checkpoints() {
        assert_eq!(run_llm_budget_remaining(), None, "outside a run there is no budget");
        let limited = Arc::new(RunLlmBudget { limit: 5, remaining: Mutex::new(5) });
        let left = RUN_LLM_BUDGET.scope(limited, async {
            reserve_run_llm_call().unwrap();
            reserve_run_llm_call().unwrap();
            run_llm_budget_remaining()
        }).await;
        assert_eq!(left, Some(3));
        let unlimited = Arc::new(RunLlmBudget { limit: 0, remaining: Mutex::new(0) });
        assert_eq!(RUN_LLM_BUDGET.scope(unlimited, async { run_llm_budget_remaining() }).await, None);
    }

    fn checkpoint_graph(ws: &std::path::Path, tail: Value) -> WorkflowGraph {
        let mut graph = json!({
            "name": "Checkpointed",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{
                    "workspace":ws,"prompt":"batch","maxLlmCalls":7
                }}},
                tail
            ],
            "edges":[{"id":"e1","source":"input","sourceHandle":"exec","target":"next"}]
        });
        graph["nodes"][1]["id"] = json!("next");
        serde_json::from_value(graph).unwrap()
    }

    async fn run_with_store(store: &Arc<crate::runstore::RunStore>, run_id: &str, graph: WorkflowGraph) -> RunOutcomeKind {
        let emitter: EventEmitter = Arc::new(|event| crate::runstore::record_event(&event));
        let outcome = crate::runstore::with_store(
            store.clone(),
            execute_graph(
                run_id.into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(),
                Arc::new(Mutex::new(None)), Arc::new(AtomicBool::new(false)), emitter,
            ),
        )
        .await;
        store.flush();
        outcome
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_that_stops_keeps_a_checkpoint_pointing_at_the_node_that_stopped_it() {
        let db = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::runstore::RunStore::open(&db.path().join("loors.db")).unwrap());
        // The gate expires, which ends the run as cancelled while it waits at `next`.
        let graph = checkpoint_graph(ws.path(), json!({"data":{"kind":"human_gate","title":"Review","config":{
            "message":"ok?","previewTemplate":"x","timeoutMinutes":1
        }}}));
        let hash = hex::encode(graph_fingerprint(&graph).unwrap());

        let outcome = run_with_store(&store, "run-stopped", graph.clone()).await;
        assert!(matches!(outcome, RunOutcomeKind::Cancelled), "{outcome:?}");

        let cp = store.latest_checkpoint("run-stopped").unwrap().expect("a stopped run keeps its checkpoint");
        assert_eq!(cp.next_node.as_deref(), Some("next"), "resume at the node that was about to run");
        assert_eq!(cp.steps, 1, "the task_input node had completed");
        assert_eq!(cp.graph_hash, hash);
        assert_eq!(cp.llm_budget_remaining, Some(7));
        assert_eq!(cp.ctx.max_llm_calls, 7);
        assert!(!cp.ctx.workspace.is_empty());

        let (stored_hash, stored_graph) = store.run_graph("run-stopped").unwrap().unwrap();
        assert_eq!(stored_hash, hash);
        let stored: WorkflowGraph = serde_json::from_str(&stored_graph).unwrap();
        assert_eq!(hex::encode(graph_fingerprint(&stored).unwrap()), hash, "the stored graph is the one that ran");
    }

    #[tokio::test]
    async fn a_completed_run_leaves_no_checkpoint_but_keeps_its_graph() {
        let db = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::runstore::RunStore::open(&db.path().join("loors.db")).unwrap());
        let graph = checkpoint_graph(ws.path(), json!({"data":{"kind":"output","title":"Done","config":{"label":"ok"}}}));

        let outcome = run_with_store(&store, "run-done", graph).await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
        assert!(store.latest_checkpoint("run-done").unwrap().is_none());
        assert!(store.run_graph("run-done").unwrap().is_some());
        assert_eq!(store.get_run("run-done").unwrap().unwrap().status, "completed");
    }

    #[tokio::test]
    async fn without_a_store_the_engine_writes_nothing_and_still_runs() {
        let ws = tempfile::tempdir().unwrap();
        let graph = checkpoint_graph(ws.path(), json!({"data":{"kind":"output","title":"Done","config":{"label":"ok"}}}));
        let emitter: EventEmitter = Arc::new(|_| {});
        let outcome = execute_graph(
            "run-nostore".into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(),
            Arc::new(Mutex::new(None)), Arc::new(AtomicBool::new(false)), emitter,
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
    }

    #[test]
    fn judge_json_parser_extracts_decision_and_reason() {
        let (ok, reason) = parse_judge_json(
            "```json\n{\"decision\": \"keep\", \"reason\": \"Tests pasan y el diff es limpio\"}\n```",
        );
        assert!(ok);
        assert_eq!(reason, "Tests pasan y el diff es limpio");

        let (ok2, reason2) = parse_judge_json("{\"decision\":\"fail\",\"reason\":\"Falta validar null\"}");
        assert!(!ok2);
        assert_eq!(reason2, "Falta validar null");
    }

    #[test]
    fn strict_judge_requires_valid_pass_and_nonempty_reason() {
        assert!(parse_judge_verdict(r#"{"decision":"pass","reason":"Tests passed"}"#, true).0);
        for invalid in [
            "PASS",
            r#"{"decision":"pass","reason":"#,
            r#"{"decision":"pass","reason":" "}"#,
            r#"{"decision":"pass"}"#,
            r#"{"decision":"keep","reason":"Looks good"}"#,
            r#"{"decision":"fail","reason":"Tests failed"}"#,
        ] {
            assert!(!parse_judge_verdict(invalid, true).0, "{invalid}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn e2e_webkit_qwen36_real_run() {
        let hw = crate::hardware::detect_hardware_profile();
        println!("[E2E] Hardware: {:?} | Recommended: {:?}", hw.gpus, hw.recommended_backend);

        let rt = crate::runtime::get_runtime_status();
        println!("[E2E] Installed runtimes: {:?}", rt.installed);
        assert!(!rt.installed.is_empty(), "No llama.cpp runtime installed");

        let hf_repos = crate::models::search_hf_models("Qwen3.6-35B-A3B", None).await;
        println!("[E2E] HF search Qwen3.6-35B-A3B => {:?}", hf_repos.as_ref().map(|v| v.len()));

        let model_path = std::env::var("LOORS_E2E_MODEL")
            .expect("Set LOORS_E2E_MODEL to a local .gguf path before running this ignored E2E test");
        assert!(Path::new(&model_path).exists(), "Model GGUF not found at {model_path}");

        let ws = std::env::var("LOORS_E2E_WORKSPACE")
            .expect("Set LOORS_E2E_WORKSPACE to a test repo directory before running this ignored E2E test");
        assert!(Path::new(&ws).exists(), "E2E test workspace not found");

        let graph = WorkflowGraph {
            name: "webkit-605-e2e".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "WebKit 605 Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(ws)),
                            (
                                "prompt".into(),
                                json!("Audita Source/JavaScriptCore/wasm en WebKit 605. Usa list_files o find_files para ver archivos, lee 1 archivo clave con read_file (usa start_line y end_line para no leer todo) y busca un posible bug de bounds-check, integer overflow o UAF. Escribe un reporte conciso en .loors/REPORT.md con write_file."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "model".into(),
                    data: GraphNodeData {
                        kind: "local_model".into(),
                        title: "Qwen3.6-35B-A3B".into(),
                        config: HashMap::from([
                            ("modelPath".into(), json!(model_path)),
                            ("contextSize".into(), json!(16384)),
                            ("gpuLayers".into(), json!(-1)),
                            ("temperature".into(), json!(0.2)),
                        ]),
                    },
                },
                GraphNode {
                    id: "skill".into(),
                    data: GraphNodeData {
                        kind: "skill".into(),
                        title: "WebKit Security Skill".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("inject")),
                            (
                                "inlineInstructions".into(),
                                json!("En WebKit WASM busca unchecked integer arithmetic, raw pointers sin RefPtr, o bounds checks faltantes. Sé breve y concreto."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "agent".into(),
                    data: GraphNodeData {
                        kind: "agent".into(),
                        title: "WebKit Auditor".into(),
                        config: HashMap::from([
                            (
                                "systemPrompt".into(),
                                json!("Eres un auditor de seguridad de WebKit/C++. Usa las herramientas de forma eficiente (máximo 5 pasos) y escribe el hallazgo en .loors/REPORT.md."),
                            ),
                            (
                                "tools".into(),
                                json!(["list_files", "find_files", "grep_search", "read_file", "write_file"]),
                            ),
                            ("maxSteps".into(), json!(6)),
                        ]),
                    },
                },
                GraphNode {
                    id: "judge".into(),
                    data: GraphNodeData {
                        kind: "llm_judge".into(),
                        title: "Judge Reporte".into(),
                        config: HashMap::from([
                            (
                                "rubric".into(),
                                json!("Aprueba (pass) si el auditor analizó código real de WebKit y produjo un análisis técnico concreto."),
                            ),
                            ("inputTemplate".into(), json!("Análisis del auditor:\n{{agent_output}}")),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Fin E2E".into(),
                        config: HashMap::from([("label".into(), json!("Auditoría WebKit completada"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge {
                    id: "e1".into(),
                    source: "in".into(),
                    source_handle: Some("exec".into()),
                    target: "agent".into(),
                    target_handle: Some("exec".into()),
                },
                GraphEdge {
                    id: "em1".into(),
                    source: "model".into(),
                    source_handle: Some("model_ref".into()),
                    target: "agent".into(),
                    target_handle: Some("model_ref".into()),
                },
                GraphEdge {
                    id: "esk".into(),
                    source: "skill".into(),
                    source_handle: Some("skill_ref".into()),
                    target: "agent".into(),
                    target_handle: Some("skill_ref".into()),
                },
                GraphEdge {
                    id: "e2".into(),
                    source: "agent".into(),
                    source_handle: Some("exec".into()),
                    target: "judge".into(),
                    target_handle: Some("exec".into()),
                },
                GraphEdge {
                    id: "em2".into(),
                    source: "model".into(),
                    source_handle: Some("model_ref".into()),
                    target: "judge".into(),
                    target_handle: Some("model_ref".into()),
                },
                GraphEdge {
                    id: "e3".into(),
                    source: "judge".into(),
                    source_handle: Some("pass".into()),
                    target: "out".into(),
                    target_handle: Some("exec".into()),
                },
            ],
        };

        let llama = LlamaCppManager::new();
        let emitter: EventEmitter = Arc::new(|ev| match ev {
            EngineEvent::NodeLog { node_title, stream, text, .. } => {
                println!("[{node_title} | {:?}] {text}", stream);
            }
            EngineEvent::RunFinished { outcome, summary, .. } => {
                println!("[FINISHED] {:?} — {summary}", outcome);
            }
            _ => {}
        });

        let outcome = execute_graph(
            "e2e-webkit".into(),
            graph,
            RuntimeBackendKind::Vulkan,
            llama.clone(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;

        llama.shutdown().await;
        println!("[E2E] Final outcome: {:?}", outcome);
        assert!(matches!(outcome, RunOutcomeKind::Completed));
    }

    #[tokio::test]
    #[ignore]
    async fn e2e_audit_qwen38_27b_full() {
        let repo_id = "unsloth/Qwen3.8-27B-GGUF";
        let filename = "Qwen3.8-27B-UD-Q4_K_M.gguf";
        let expected_path = crate::models::models_dir().join(filename);

        let model_path = if expected_path.exists() {
            println!("[AUDIT] Modelo ya descargado: {}", expected_path.display());
            expected_path.to_string_lossy().to_string()
        } else {
            println!("[AUDIT] Descargando {repo_id}/{filename} con Loors models::download_hf_model...");
            let last_pct = std::sync::atomic::AtomicU32::new(0);
            let manager = crate::models::ModelDownloadManager::default();
            crate::models::run_managed_download(&manager, repo_id, filename, None, move |ev| {
                if let Some(p) = ev.percent {
                    let bucket = (p as u32) / 10;
                    if bucket > last_pct.load(Ordering::Relaxed) {
                        last_pct.store(bucket, Ordering::Relaxed);
                        println!("[DOWNLOAD] {} ({:.0}%)", ev.message, p);
                    }
                }
            })
            .await
            .expect("Error descargando Qwen3.8-27B desde Hugging Face")
        };

        let auto_ctx = crate::inference::load_model_profile(&model_path).effective_context_size;
        println!("[AUDIT] Auto context size calculado para este equipo: {auto_ctx} tokens");

        let ws = std::env::var("LOORS_E2E_WORKSPACE")
            .expect("Set LOORS_E2E_WORKSPACE to a test repo directory before running this ignored E2E test");
        let _ = std::fs::remove_dir_all(Path::new(&ws).join(".loors"));

        let graph = WorkflowGraph {
            name: "webkit-605-qwen38-audit".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "WebKit 605 Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(ws)),
                            (
                                "prompt".into(),
                                json!("Audita Source/JavaScriptCore/wasm y Source/JavaScriptCore/dfg en AppleWebKit 605. En cada ciclo: 1) revisa la memoria para no repetir, 2) inspecciona un archivo con grep_search/read_file, 3) escribe tu hallazgo concreto en .loors/REPORT.md usando write_file, y responde un resumen breve."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "model".into(),
                    data: GraphNodeData {
                        kind: "local_model".into(),
                        title: "Qwen3.8-27B-UD-Q4_K_M".into(),
                        config: HashMap::from([
                            ("modelPath".into(), json!(model_path)),
                            ("contextSize".into(), json!(0)),
                            ("gpuLayers".into(), json!(-1)),
                            ("temperature".into(), json!(0.2)),
                            ("topP".into(), json!(0.95)),
                            ("flashAttn".into(), json!(true)),
                        ]),
                    },
                },
                GraphNode {
                    id: "skill".into(),
                    data: GraphNodeData {
                        kind: "skill".into(),
                        title: "WebKit Security Skill".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("inject")),
                            (
                                "inlineInstructions".into(),
                                json!("En WebKit/JSC busca integer overflows, bounds checks faltantes o raw pointers sin RefPtr/CheckedPtr. Usa como máximo 4 tool calls antes de escribir .loors/REPORT.md con write_file."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "mem_r".into(),
                    data: GraphNodeData {
                        kind: "memory_file".into(),
                        title: "Leer AUDITED.md".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("read")),
                            ("filePath".into(), json!(".loors/AUDITED.md")),
                        ]),
                    },
                },
                GraphNode {
                    id: "agent".into(),
                    data: GraphNodeData {
                        kind: "agent".into(),
                        title: "WebKit Auditor".into(),
                        config: HashMap::from([
                            (
                                "systemPrompt".into(),
                                json!("Eres un auditor de seguridad C++/WebKit. Memoria previa:\n{{memory}}\nNo repitas archivos ya auditados. Escribe el reporte en .loors/REPORT.md y devuelve un resumen concreto."),
                            ),
                            (
                                "tools".into(),
                                json!(["list_files", "find_files", "grep_search", "code_symbols", "read_file", "write_file"]),
                            ),
                            ("maxSteps".into(), json!(8)),
                        ]),
                    },
                },
                GraphNode {
                    id: "judge".into(),
                    data: GraphNodeData {
                        kind: "llm_judge".into(),
                        title: "Judge Reporte".into(),
                        config: HashMap::from([
                            (
                                "rubric".into(),
                                json!("Aprueba (pass) si el auditor analizó código real de WebKit citando archivo, función y líneas concretas."),
                            ),
                            ("inputTemplate".into(), json!("Análisis del auditor:\n{{agent_output}}")),
                        ]),
                    },
                },
                GraphNode {
                    id: "mem_w".into(),
                    data: GraphNodeData {
                        kind: "memory_file".into(),
                        title: "Guardar AUDITED.md".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("append")),
                            ("filePath".into(), json!(".loors/AUDITED.md")),
                            (
                                "template".into(),
                                json!("## Ciclo {{iteration}}\n- Judge: {{judge_reason}}\n- Resumen: {{agent_output}}\n"),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "guard".into(),
                    data: GraphNodeData {
                        kind: "loop_guard".into(),
                        title: "Loop Guard (2 ciclos)".into(),
                        config: HashMap::from([
                            ("maxIterations".into(), json!(2)),
                            (
                                "feedbackTemplate".into(),
                                json!("Ciclo {{iteration}}: audita OTRO archivo distinto en Source/JavaScriptCore/dfg o wasm. Evaluación anterior: {{judge_reason}}"),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Fin Auditoría".into(),
                        config: HashMap::from([("label".into(), json!("2 ciclos de auditoría completados"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge { id: "e1".into(), source: "in".into(), source_handle: Some("exec".into()), target: "mem_r".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "em1".into(), source: "model".into(), source_handle: Some("model_ref".into()), target: "agent".into(), target_handle: Some("model_ref".into()) },
                GraphEdge { id: "em2".into(), source: "model".into(), source_handle: Some("model_ref".into()), target: "judge".into(), target_handle: Some("model_ref".into()) },
                GraphEdge { id: "esk".into(), source: "skill".into(), source_handle: Some("skill_ref".into()), target: "agent".into(), target_handle: Some("skill_ref".into()) },
                GraphEdge { id: "e2".into(), source: "mem_r".into(), source_handle: Some("exec".into()), target: "agent".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e3".into(), source: "agent".into(), source_handle: Some("exec".into()), target: "judge".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e4".into(), source: "judge".into(), source_handle: Some("pass".into()), target: "mem_w".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e5".into(), source: "judge".into(), source_handle: Some("fail".into()), target: "guard".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e6".into(), source: "mem_w".into(), source_handle: Some("exec".into()), target: "guard".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e7".into(), source: "guard".into(), source_handle: Some("retry".into()), target: "mem_r".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e8".into(), source: "guard".into(), source_handle: Some("exhausted".into()), target: "out".into(), target_handle: Some("exec".into()) },
            ],
        };

        let llama = LlamaCppManager::new();
        let log_file = open_run_log_file("audit-qwen38", false);
        let log_arc = Arc::new(Mutex::new(log_file));
        let log_arc_clone = log_arc.clone();

        let emitter: EventEmitter = Arc::new(move |ev| {
            write_event_to_log(&log_arc_clone, &ev);
            match &ev {
                EngineEvent::ModelState { loaded, model_name, context_size } => {
                    println!("[MODEL_STATE] loaded={loaded} name={model_name:?} ctx={context_size:?}");
                }
                EngineEvent::NodeLog { node_title, iteration, stream, text, .. } => {
                    println!("[#{iteration} | {node_title} | {:?}] {}", stream, truncate(text, 180));
                }
                EngineEvent::RunFinished { outcome, total_iterations, summary, .. } => {
                    println!("[FINISHED] {:?} iters={total_iterations} — {summary}", outcome);
                }
                _ => {}
            }
        });

        let outcome = execute_graph(
            "audit-qwen38".into(),
            graph,
            RuntimeBackendKind::Vulkan,
            llama.clone(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;

        llama.shutdown().await;
        println!("[AUDIT] Outcome final: {:?}", outcome);
        assert!(matches!(outcome, RunOutcomeKind::Completed));
    }

    #[test]
    fn renders_node_outputs_and_loop_ledger_and_rescues_inline_tool_calls() {
        let mut ctx = ExecutionContext::default();
        ctx.node_outputs.insert("wk-auditor".into(), "Hallazgo en Foo.cpp:42".into());
        ctx.loop_ledger.push("- Ciclo #1: PASS".into());
        let rendered = ctx.render_template("A={{node:wk-auditor}} | L={{loop_ledger}}");
        assert_eq!(rendered, "A=Hallazgo en Foo.cpp:42 | L=- Ciclo #1: PASS");

        let rescued = parse_inline_tool_calls(
            "Voy a leerlo\n<tool_call>\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a.rs\"}}\n</tool_call>",
        );
        assert_eq!(rescued.len(), 1);
        assert_eq!(rescued[0].function.name, "read_file");
        assert!(rescued[0].function.arguments.contains("a.rs"));
    }

    #[tokio::test]
    async fn e2e_for_each_json_validator_retry_loop_and_metrics() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let ws = std::env::temp_dir().join(format!("loors-test-loop-{ts}"));
        std::fs::create_dir_all(&ws).unwrap();
        let ws_str = ws.to_string_lossy().to_string();

        // Worker command: emits invalid JSON (missing keys) on the first attempt for "beta",
        // then valid JSON wrapped in markdown fences for every other call.
        let worker_cmd = if cfg!(target_os = "windows") {
            "$flag = '.loors\\beta_failed'; if ('{{item}}' -eq 'beta' -and -not (Test-Path $flag)) { New-Item -ItemType Directory -Force -Path '.loors' | Out-Null; Set-Content -Path $flag -Value '1'; Write-Output '{\"item\":\"beta\"}' } else { Write-Output ('```json\n{\"item\":\"{{item}}\",\"status\":\"ok\",\"idx\":\"{{item_index}}/{{item_total}}\"}\n```') }"
        } else {
            "if [ '{{item}}' = 'beta' ] && [ ! -f .loors/beta_failed ]; then mkdir -p .loors && touch .loors/beta_failed && echo '{\"item\":\"beta\"}'; else printf '```json\\n{\"item\":\"{{item}}\",\"status\":\"ok\",\"idx\":\"{{item_index}}/{{item_total}}\"}\\n```\\n'; fi"
        };

        let gen_cmd = if cfg!(target_os = "windows") {
            "Write-Output '[\"alpha\", \"beta\", \"gamma\"]'"
        } else {
            "echo '[\"alpha\", \"beta\", \"gamma\"]'"
        };

        let graph = WorkflowGraph {
            name: "batch-json-loop-test".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(ws_str)),
                            ("prompt".into(), json!("Process batch items")),
                            ("maxLlmCalls".into(), json!(10)),
                            ("maxRunMinutes".into(), json!(5)),
                        ]),
                    },
                },
                GraphNode {
                    id: "gen".into(),
                    data: GraphNodeData {
                        kind: "shell".into(),
                        title: "Generate List".into(),
                        config: HashMap::from([("command".into(), json!(gen_cmd))]),
                    },
                },
                GraphNode {
                    id: "each".into(),
                    data: GraphNodeData {
                        kind: "for_each".into(),
                        title: "For Each".into(),
                        config: HashMap::from([
                            ("itemsSource".into(), json!("{{stdout}}")),
                            ("splitMode".into(), json!("auto")),
                            ("maxItems".into(), json!(10)),
                        ]),
                    },
                },
                GraphNode {
                    id: "worker".into(),
                    data: GraphNodeData {
                        kind: "shell".into(),
                        title: "Process Item".into(),
                        config: HashMap::from([("command".into(), json!(worker_cmd))]),
                    },
                },
                GraphNode {
                    id: "val".into(),
                    data: GraphNodeData {
                        kind: "json_validator".into(),
                        title: "Validate JSON".into(),
                        config: HashMap::from([
                            ("sourceTemplate".into(), json!("{{stdout}}")),
                            ("expectType".into(), json!("object")),
                            ("requiredKeys".into(), json!("item, status, idx")),
                        ]),
                    },
                },
                GraphNode {
                    id: "guard".into(),
                    data: GraphNodeData {
                        kind: "loop_guard".into(),
                        title: "Retry Guard".into(),
                        config: HashMap::from([
                            ("maxIterations".into(), json!(5)),
                            ("feedbackTemplate".into(), json!("Retry {{item}}: {{stderr}}")),
                        ]),
                    },
                },
                GraphNode {
                    id: "mem".into(),
                    data: GraphNodeData {
                        kind: "memory_file".into(),
                        title: "Save Valid JSON".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("append")),
                            ("filePath".into(), json!(".loors/results.jsonl")),
                            ("template".into(), json!("{{custom_output}}")),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Done".into(),
                        config: HashMap::from([("label".into(), json!("Batch complete"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge { id: "e1".into(), source: "in".into(), source_handle: Some("exec".into()), target: "gen".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e2".into(), source: "gen".into(), source_handle: Some("exec".into()), target: "each".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e3".into(), source: "each".into(), source_handle: Some("each".into()), target: "worker".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e4".into(), source: "each".into(), source_handle: Some("done".into()), target: "out".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e5".into(), source: "worker".into(), source_handle: Some("exec".into()), target: "val".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e6".into(), source: "val".into(), source_handle: Some("valid".into()), target: "mem".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e7".into(), source: "val".into(), source_handle: Some("invalid".into()), target: "guard".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e8".into(), source: "guard".into(), source_handle: Some("retry".into()), target: "worker".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e9".into(), source: "mem".into(), source_handle: Some("exec".into()), target: "each".into(), target_handle: Some("exec".into()) },
            ],
        };

        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_clone = events.clone();
        let emitter: EventEmitter = Arc::new(move |ev| {
            ev_clone.lock().unwrap().push(ev);
        });

        let outcome = execute_graph(
            "test-batch-loop".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;

        assert!(matches!(outcome, RunOutcomeKind::Completed));

        // 1. Verify all 3 items were processed and persisted as valid JSON
        let saved = std::fs::read_to_string(ws.join(".loors/results.jsonl"))
            .expect("results.jsonl should exist");
        let lines: Vec<&str> = saved.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 3, "Expected 3 validated items, got:\n{saved}");
        let parsed: Vec<Value> = lines
            .iter()
            .map(|l| serde_json::from_str::<Value>(l).expect("Each saved line must be valid JSON"))
            .collect();
        assert_eq!(parsed[0]["item"], "alpha");
        assert_eq!(parsed[0]["idx"], "1/3");
        assert_eq!(parsed[1]["item"], "beta");
        assert_eq!(parsed[1]["idx"], "2/3");
        assert_eq!(parsed[2]["item"], "gamma");
        assert_eq!(parsed[2]["idx"], "3/3");

        // 2. Verify JSON validator caught the invalid attempt and loop_guard triggered retry
        let recorded = events.lock().unwrap();
        let saw_invalid_log = recorded.iter().any(|ev| {
            matches!(ev, EngineEvent::NodeLog { node_id, text, .. } if node_id == "val" && text.contains("JSON invalid"))
        });
        assert!(saw_invalid_log, "Expected json_validator to log an invalid JSON error for beta");

        // A retry reports the iteration that chose it, before the guard advances the counter.
        let retry = recorded.iter().find_map(|event| match event {
            EngineEvent::NodeResult { node_id, iteration, step, out_port: Some(port), .. }
                if node_id == "guard" && port == "retry" => Some((*iteration, *step)),
            _ => None,
        }).expect("Expected a recorded retry decision");
        assert!(recorded.iter().any(|event| matches!(event,
            EngineEvent::NodeResult { node_id, iteration, step, .. }
                if node_id == "worker" && *iteration == retry.0 + 1 && *step > retry.1
        )));

        // 3. Verify per-node latency metrics were emitted on Success status events
        let success_durations: Vec<(String, String)> = recorded
            .iter()
            .filter_map(|ev| match ev {
                EngineEvent::NodeStatus {
                    node_id,
                    status: NodeStatusKind::Success,
                    message: Some(msg),
                    ..
                } if msg.ends_with("ms") || msg.ends_with('s') => Some((node_id.clone(), msg.clone())),
                _ => None,
            })
            .collect();
        for expected_node in ["in", "gen", "each", "worker", "val", "mem"] {
            assert!(
                success_durations.iter().any(|(id, _)| id == expected_node),
                "Expected latency metric on Success for node '{expected_node}', got: {success_durations:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn failing_node_with_an_error_edge_routes_there_and_memory_path_is_templated() {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();
        let node = |id: &str, kind: &str, cfg: Vec<(&str, Value)>| GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: cfg.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            },
        };
        let edge = |id: &str, from: &str, port: &str, to: &str| GraphEdge {
            id: id.into(),
            source: from.into(),
            source_handle: Some(port.into()),
            target: to.into(),
            target_handle: Some("exec".into()),
        };
        let graph = WorkflowGraph {
            name: "error-route-test".into(),
            nodes: vec![
                node("in", "task_input", vec![
                    ("workspace", json!(ws_str)),
                    ("prompt", json!("lote-7")),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ]),
                // Leaves the workspace, so it fails with Finish(Failed) unless an error edge catches it.
                node("bad", "memory_file", vec![
                    ("mode", json!("append")),
                    ("filePath", json!("../fuera.md")),
                    ("template", json!("x")),
                ]),
                node("ok", "memory_file", vec![
                    ("mode", json!("append")),
                    ("filePath", json!("salida-{{prompt}}.md")),
                    ("template", json!("fallo: {{stderr}}")),
                ]),
                node("out", "output", vec![("label", json!("fin"))]),
            ],
            edges: vec![
                edge("e1", "in", "exec", "bad"),
                edge("e2", "bad", "error", "ok"),
                edge("e3", "ok", "exec", "out"),
            ],
        };
        let mut unhandled = graph.clone();
        unhandled.edges.retain(|edge| edge.source_handle.as_deref() != Some("error"));
        let outcome = execute_graph(
            "test-unhandled-node-error".into(),
            unhandled,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Failed), "{outcome:?}");
        assert!(!ws.path().join("salida-lote-7.md").exists());

        let outcome = execute_graph(
            "test-error-route".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
        let written = std::fs::read_to_string(ws.path().join("salida-lote-7.md")).unwrap();
        assert!(written.starts_with("fallo: "), "{written}");
        assert!(written.len() > "fallo: ".len(), "the failure message must reach {{stderr}}");
    }

    #[tokio::test]
    async fn database_node_binds_prompt_as_a_parameter_and_routes_errors() {
        let ws = tempfile::tempdir().unwrap();
        let ws_str = ws.path().to_string_lossy().to_string();
        let evil = "x'); DROP TABLE notas; --";
        let node = |id: &str, kind: &str, title: &str, cfg: Vec<(&str, Value)>| GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: title.into(),
                config: cfg.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            },
        };
        let edge = |id: &str, from: &str, port: &str, to: &str| GraphEdge {
            id: id.into(),
            source: from.into(),
            source_handle: Some(port.into()),
            target: to.into(),
            target_handle: Some("exec".into()),
        };
        let graph = WorkflowGraph {
            name: "db-node-test".into(),
            nodes: vec![
                node("in", "task_input", "Input", vec![
                    ("workspace", json!(ws_str)),
                    ("prompt", json!(evil)),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ]),
                node("w", "database", "Guardar", vec![
                    ("mode", json!("write")),
                    ("createIfMissing", json!(true)),
                    ("schemaSql", json!("CREATE TABLE notas (id INTEGER PRIMARY KEY, texto TEXT);")),
                    ("query", json!("INSERT INTO notas (texto) VALUES (?)")),
                    ("paramsTemplate", json!("[\"{{prompt}}\"]")),
                ]),
                node("r", "database", "Leer", vec![
                    ("query", json!("SELECT texto FROM notas")),
                ]),
                node("bad", "database", "Falla", vec![
                    ("path", json!(".loors/db/no-existe.sqlite")),
                    ("query", json!("SELECT 1")),
                ]),
                node("out", "output", "Fin", vec![("label", json!("ok"))]),
            ],
            edges: vec![
                edge("e1", "in", "exec", "w"),
                edge("e2", "w", "ok", "r"),
                edge("e3", "r", "ok", "bad"),
                edge("e4", "bad", "error", "out"),
            ],
        };
        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_clone = events.clone();
        let emitter: EventEmitter = Arc::new(move |ev| ev_clone.lock().unwrap().push(ev));
        let outcome = execute_graph(
            "test-db".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");

        let ports: Vec<(String, String)> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|ev| match ev {
                EngineEvent::NodeResult { node_id, out_port: Some(p), .. } => Some((node_id.clone(), p.clone())),
                _ => None,
            })
            .collect();
        assert!(ports.contains(&("w".into(), "ok".into())), "{ports:?}");
        assert!(ports.contains(&("r".into(), "ok".into())), "{ports:?}");
        assert!(ports.contains(&("bad".into(), "error".into())), "{ports:?}");

        // The injection attempt was stored as plain text and the table survived.
        let rows = crate::db::execute(crate::db::DbRequest {
            engine: crate::db::Engine::Sqlite,
            url: String::new(),
            path: ws.path().join(".loors/db/loors.sqlite"),
            write: false,
            create_if_missing: false,
            schema_sql: String::new(),
            query: "SELECT texto FROM notas".into(),
            params: vec![],
            max_rows: 10,
            timeout: Duration::from_secs(5),
        })
        .await
        .unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0]["texto"], json!(evil));
    }

    /// Runs only with LOORS_TEST_PG_URL set: the URL reaches the node through `${ENV}`.
    #[tokio::test]
    async fn database_node_postgres_url_from_env_with_typed_params() {
        if std::env::var("LOORS_TEST_PG_URL").is_err() {
            eprintln!("skipped: LOORS_TEST_PG_URL not set");
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let node = |id: &str, kind: &str, title: &str, cfg: Vec<(&str, Value)>| GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: title.into(),
                config: cfg.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            },
        };
        let edge = |id: &str, from: &str, port: &str, to: &str| GraphEdge {
            id: id.into(),
            source: from.into(),
            source_handle: Some(port.into()),
            target: to.into(),
            target_handle: Some("exec".into()),
        };
        let common = |extra: Vec<(&'static str, Value)>| {
            let mut v = vec![
                ("engine", json!("postgres")),
                ("connectionUrl", json!("${LOORS_TEST_PG_URL}")),
            ];
            v.extend(extra);
            v
        };
        let graph = WorkflowGraph {
            name: "db-pg-env".into(),
            nodes: vec![
                node("in", "task_input", "Input", vec![
                    ("workspace", json!(ws.path().to_string_lossy())),
                    ("prompt", json!("41")),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ]),
                node("sel", "database", "Seleccionar", common(vec![
                    ("query", json!("SELECT $1::int + 1 AS answer")),
                    ("paramsTemplate", json!("[{\"type\":\"int\",\"value\":\"{{prompt}}\"}]")),
                ])),
                node("bad", "database", "Escribir en lectura", common(vec![
                    ("query", json!("CREATE TEMP TABLE x (a int)")),
                ])),
                node("out", "output", "Fin", vec![("label", json!("ok"))]),
            ],
            edges: vec![
                edge("e1", "in", "exec", "sel"),
                edge("e2", "sel", "ok", "bad"),
                edge("e3", "bad", "error", "out"),
            ],
        };
        let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
        let ev_clone = events.clone();
        let emitter: EventEmitter = Arc::new(move |ev| ev_clone.lock().unwrap().push(ev));
        let outcome = execute_graph(
            "test-db-pg".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
        let recorded = events.lock().unwrap();
        let logs: Vec<String> = recorded
            .iter()
            .filter_map(|ev| match ev {
                EngineEvent::NodeLog { node_id, text, .. } if node_id == "sel" => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(logs.iter().any(|l| l.contains("Database (postgres): 1 fila")), "{logs:?}");
        let ports: Vec<(String, String)> = recorded
            .iter()
            .filter_map(|ev| match ev {
                EngineEvent::NodeResult { node_id, out_port: Some(p), .. } => Some((node_id.clone(), p.clone())),
                _ => None,
            })
            .collect();
        assert!(ports.contains(&("sel".into(), "ok".into())), "{ports:?}");
        assert!(ports.contains(&("bad".into(), "error".into())), "{ports:?}");
    }

    /// The flow that motivated the gate variables: a person approves by email, and a
    /// database node in write mode records who, how, when and with which code.
    #[tokio::test]
    async fn database_node_logs_the_human_gate_decision() {
        let ws = tempfile::tempdir().unwrap();
        let node = |id: &str, kind: &str, title: &str, cfg: Vec<(&str, Value)>| GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: title.into(),
                config: cfg.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            },
        };
        let edge = |id: &str, from: &str, port: &str, to: &str| GraphEdge {
            id: id.into(),
            source: from.into(),
            source_handle: Some(port.into()),
            target: to.into(),
            target_handle: Some("exec".into()),
        };
        let graph = WorkflowGraph {
            name: "gate-log".into(),
            nodes: vec![
                node("in", "task_input", "Input", vec![
                    ("workspace", json!(ws.path().to_string_lossy())),
                    ("prompt", json!("revisar")),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ]),
                node("gate", "human_gate", "Validar", vec![
                    ("message", json!("¿Apruebas?")),
                    ("previewTemplate", json!("contenido a validar")),
                ]),
                node("log", "database", "Registrar", vec![
                    ("mode", json!("write")),
                    ("createIfMissing", json!(true)),
                    ("schemaSql", json!("CREATE TABLE validaciones (codigo TEXT, resultado TEXT, quien TEXT, canal TEXT, motivo TEXT, enviado TEXT);")),
                    ("query", json!("INSERT INTO validaciones VALUES (?, ?, ?, ?, ?, ?)")),
                    ("paramsTemplate", json!("[\"{{gate_code}}\", \"{{gate_outcome}}\", \"{{gate_decided_by}}\", \"{{gate_channel}}\", \"{{gate_feedback}}\", \"{{gate_sent_at}}\"]")),
                ]),
                node("out", "output", "Fin", vec![("label", json!("ok"))]),
            ],
            edges: vec![
                edge("e1", "in", "exec", "gate"),
                edge("e2", "gate", "approved", "log"),
                edge("e3", "log", "ok", "out"),
            ],
        };
        let slot: GateSlot = Arc::new(Mutex::new(None));
        let resolver_slot = slot.clone();
        let resolver = tokio::spawn(async move {
            loop {
                let pending = resolver_slot.lock().unwrap().take();
                if let Some((request_id, tx)) = pending {
                    let _ = tx.send(HumanDecision {
                        request_id,
                        approved: true,
                        feedback: Some("todo correcto".into()),
                        channel: Some("email".into()),
                        decided_by: Some("email:ana@corp.com".into()),
                        data: None,
                    });
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let emitter: EventEmitter = Arc::new(|_| {});
        let outcome = execute_graph(
            "test-gate-log".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            slot,
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;
        resolver.await.unwrap();
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");

        let rows = crate::db::execute(crate::db::DbRequest {
            engine: crate::db::Engine::Sqlite,
            path: ws.path().join(".loors/db/loors.sqlite"),
            query: "SELECT * FROM validaciones".into(),
            max_rows: 10,
            timeout: Duration::from_secs(5),
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(rows.rows.len(), 1);
        let r = &rows.rows[0];
        assert_eq!(r["resultado"], json!("approved"));
        assert_eq!(r["quien"], json!("email:ana@corp.com"));
        assert_eq!(r["canal"], json!("email"));
        assert_eq!(r["motivo"], json!("todo correcto"));
        assert_eq!(r["codigo"].as_str().unwrap().len(), 6);
        assert!(r["enviado"].as_str().unwrap().ends_with('Z'));
    }

    #[test]
    fn database_params_can_be_typed_and_reject_bad_values() {
        let ctx = ExecutionContext {
            last_agent_output: "42".into(),
            ..Default::default()
        };
        let p = |v: Value| db_param(&ctx, 0, v);
        assert_eq!(p(json!("id={{agent_output}}")).unwrap(), json!("id=42"));
        assert_eq!(p(json!({"type": "int", "value": "{{agent_output}}"})).unwrap(), json!(42));
        assert_eq!(p(json!({"type": "float", "value": "2.5"})).unwrap(), json!(2.5));
        assert_eq!(p(json!({"type": "bool", "value": "sí"})).unwrap(), json!(true));
        assert_eq!(p(json!({"type": "json", "value": "{\"a\":1}"})).unwrap(), json!({"a": 1}));
        assert_eq!(p(json!({"type": "int", "value": null})).unwrap(), Value::Null);
        assert_eq!(p(json!(7)).unwrap(), json!(7));
        assert!(p(json!({"type": "int", "value": "abc"})).is_err());
        assert!(p(json!({"type": "date", "value": "x"})).is_err());
    }

    #[test]
    fn database_node_with_template_in_sql_is_rejected_at_validation() {
        let graph = WorkflowGraph {
            name: "bad-sql".into(),
            nodes: vec![GraphNode {
                id: "d".into(),
                data: GraphNodeData {
                    kind: "database".into(),
                    title: "DB".into(),
                    config: HashMap::from([("query".into(), json!("SELECT * FROM t WHERE a = '{{agent_output}}'"))]),
                },
            }],
            edges: vec![],
        };
        assert!(validate_workflow_graph(&graph).is_err());
    }

    #[tokio::test]
    async fn resume_from_node_reuses_last_run_snapshot_without_rerunning_upstream() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let ws = std::env::temp_dir().join(format!("loors-test-resume-{ts}"));
        std::fs::create_dir_all(&ws).unwrap();
        let ws_str = ws.to_string_lossy().to_string();

        let gen_cmd = if cfg!(target_os = "windows") {
            "Write-Output '{\"status\":\"cached\",\"score\":99}'"
        } else {
            "echo '{\"status\":\"cached\",\"score\":99}'"
        };

        let make_graph = |upstream_cmd: &str| WorkflowGraph {
            name: "resume-test".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(ws_str.clone())),
                            ("prompt".into(), json!("Resume test")),
                        ]),
                    },
                },
                GraphNode {
                    id: "gen".into(),
                    data: GraphNodeData {
                        kind: "shell".into(),
                        title: "Upstream".into(),
                        config: HashMap::from([("command".into(), json!(upstream_cmd))]),
                    },
                },
                GraphNode {
                    id: "val".into(),
                    data: GraphNodeData {
                        kind: "json_validator".into(),
                        title: "Validate".into(),
                        config: HashMap::from([
                            ("sourceTemplate".into(), json!("{{stdout}}")),
                            ("expectType".into(), json!("object")),
                            ("requiredKeys".into(), json!("status, score")),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Done".into(),
                        config: HashMap::from([("label".into(), json!("Resumed ok"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge { id: "e1".into(), source: "in".into(), source_handle: Some("exec".into()), target: "gen".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e2".into(), source: "gen".into(), source_handle: Some("exec".into()), target: "val".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e3".into(), source: "val".into(), source_handle: Some("valid".into()), target: "out".into(), target_handle: Some("exec".into()) },
            ],
        };

        // Run 1: full execution populates this tab's LastRunSnapshot
        let resume_slot: ResumeSlot = Arc::new(Mutex::new(None));
        let outcome1 = execute_graph_with_depth(
            "resume-run-1".into(),
            make_graph(gen_cmd),
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
            0,
            None,
            Some(resume_slot.clone()),
        )
        .await;
        assert!(matches!(outcome1, RunOutcomeKind::Completed));

        // Run 2: resume directly at "val" — upstream "gen" must NOT run
        let ran_nodes = Arc::new(Mutex::new(Vec::<String>::new()));
        let ran_clone = ran_nodes.clone();
        let emitter: EventEmitter = Arc::new(move |ev| {
            if let EngineEvent::NodeStatus {
                node_id,
                status: NodeStatusKind::Running,
                ..
            } = ev
            {
                ran_clone.lock().unwrap().push(node_id);
            }
        });

        let outcome2 = execute_graph_with_depth(
            "resume-run-2".into(),
            make_graph("exit 1"),
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
            0,
            Some("val".into()),
            Some(resume_slot),
        )
        .await;

        assert!(matches!(outcome2, RunOutcomeKind::Completed));
        let executed = ran_nodes.lock().unwrap();
        assert!(!executed.contains(&"in".to_string()), "Upstream 'in' should not run on resume");
        assert!(!executed.contains(&"gen".to_string()), "Upstream 'gen' should not run on resume");
        assert_eq!(*executed, vec!["val".to_string(), "out".to_string()]);

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn global_run_budget_timeout_stops_loop_as_exhausted() {
        let slow_cmd = if cfg!(target_os = "windows") {
            "Start-Sleep -Milliseconds 1200; Write-Output 'done'"
        } else {
            "sleep 1.2 && echo done"
        };

        let graph = WorkflowGraph {
            name: "budget-timeout-test".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(".")),
                            ("prompt".into(), json!("Timeout test")),
                            ("maxRunSeconds".into(), json!(1)),
                        ]),
                    },
                },
                GraphNode {
                    id: "slow".into(),
                    data: GraphNodeData {
                        kind: "shell".into(),
                        title: "Slow Step".into(),
                        config: HashMap::from([("command".into(), json!(slow_cmd))]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Never Reached".into(),
                        config: HashMap::from([("label".into(), json!("Done"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge { id: "e1".into(), source: "in".into(), source_handle: Some("exec".into()), target: "slow".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e2".into(), source: "slow".into(), source_handle: Some("exec".into()), target: "out".into(), target_handle: Some("exec".into()) },
            ],
        };

        let finish_summary = Arc::new(Mutex::new(String::new()));
        let slow_step_succeeded = Arc::new(AtomicBool::new(false));
        let sum_clone = finish_summary.clone();
        let success_clone = slow_step_succeeded.clone();
        let emitter: EventEmitter = Arc::new(move |ev| {
            if matches!(&ev, EngineEvent::NodeStatus { node_id, status: NodeStatusKind::Success, .. } if node_id == "slow") {
                success_clone.store(true, Ordering::SeqCst);
            }
            if let EngineEvent::RunFinished { summary, .. } = ev {
                *sum_clone.lock().unwrap() = summary;
            }
        });

        let outcome = execute_graph(
            "budget-timeout".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;

        assert!(matches!(outcome, RunOutcomeKind::Exhausted));
        assert!(!slow_step_succeeded.load(Ordering::SeqCst));
        assert!(
            finish_summary.lock().unwrap().contains("Run budget timeout reached"),
            "Expected timeout message, got: {}",
            finish_summary.lock().unwrap()
        );
    }

    #[test]
    fn graph_validation_rejects_ambiguous_outputs_and_allows_shared_resources() {
        let mut graph: WorkflowGraph = serde_json::from_value(json!({
            "nodes": [
                {"id":"a","data":{"kind":"model","title":"A"}},
                {"id":"b","data":{"kind":"agent","title":"B"}},
                {"id":"c","data":{"kind":"agent","title":"C"}}
            ],
            "edges": [
                {"id":"1","source":"a","sourceHandle":"model_ref","target":"b","targetHandle":"model_ref"},
                {"id":"2","source":"a","sourceHandle":"model_ref","target":"c","targetHandle":"model_ref"}
            ]
        })).unwrap();
        let nodes = graph.nodes.iter().map(|node| (node.id.clone(), node)).collect();
        assert!(validate_graph_connections(&graph, &nodes).is_ok());
        for edge in &mut graph.edges {
            edge.source_handle = Some("exec".into());
            edge.target_handle = Some("exec".into());
        }
        assert!(validate_graph_connections(&graph, &nodes).unwrap_err().contains("varias salidas"));
        graph.edges.pop();
        graph.edges[0].target = "missing".into();
        assert!(validate_graph_connections(&graph, &nodes).unwrap_err().contains("missing"));
    }

    #[tokio::test]
    async fn compare_documents_node_publishes_redline_output() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "Clausula 1\nPlazo: 30 dias\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "Clausula 1\nPlazo: 15 dias\n").unwrap();

        let graph = WorkflowGraph {
            name: "compare-docs-test".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(dir.path().to_string_lossy().to_string())),
                            ("prompt".into(), json!("Compara contratos")),
                        ]),
                    },
                },
                GraphNode {
                    id: "cmp".into(),
                    data: GraphNodeData {
                        kind: "compare_documents".into(),
                        title: "Redline".into(),
                        config: HashMap::from([
                            ("pathA".into(), json!("a.txt")),
                            ("pathB".into(), json!("b.txt")),
                            ("contextLines".into(), json!(2)),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Fin".into(),
                        config: HashMap::from([("labelTemplate".into(), json!("{{node:cmp}}"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge { id: "e1".into(), source: "in".into(), source_handle: Some("exec".into()), target: "cmp".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e2".into(), source: "cmp".into(), source_handle: Some("exec".into()), target: "out".into(), target_handle: Some("exec".into()) },
            ],
        };

        let finish_summary = Arc::new(Mutex::new(String::new()));
        let sum_clone = finish_summary.clone();
        let emitter: EventEmitter = Arc::new(move |ev| {
            if let EngineEvent::RunFinished { summary, .. } = ev {
                *sum_clone.lock().unwrap() = summary;
            }
        });

        let outcome = execute_graph(
            "cmp-test".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        )
        .await;

        assert!(matches!(outcome, RunOutcomeKind::Completed));
        let summary = finish_summary.lock().unwrap().clone();
        assert!(summary.contains("- Plazo: 30 dias"), "got: {summary}");
        assert!(summary.contains("+ Plazo: 15 dias"), "got: {summary}");
    }
}

#[cfg(test)]
mod verifier_node_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode { id: id.into(), data: GraphNodeData { kind: kind.into(), title: id.into(), config: serde_json::from_value(config).unwrap() } }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}-{port}-{target}"),
            source: source.into(),
            source_handle: Some(port.into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        }
    }

    /// Runs: baseline -> a step that stands in for the agent -> the verifier. Returns the summary
    /// the run finished with, which starts with the label of the output it reached.
    async fn run(ws: &Path, run_id: &str, agent_step: &str, check_command: &str, wire_cheat: bool) -> (RunOutcomeKind, String) {
        let mut nodes = vec![
            node("in", "task_input", json!({"workspace": ws, "prompt": "go", "researchCampaign": run_id})),
            node("base", "verifier", json!({"phase": "baseline", "protectedPaths": "tests"})),
            node("agent", "shell", json!({"command": agent_step})),
            node("check", "verifier", json!({"runner": "command", "command": check_command, "protectedPaths": "tests", "forbiddenPatterns": "sorry"})),
            node("ok", "output", json!({"label": "passed"})),
            node("bad", "output", json!({"label": "failed"})),
        ];
        let mut edges = vec![
            edge("in", "exec", "base"),
            edge("base", "pass", "agent"),
            edge("agent", "exec", "check"),
            edge("check", "pass", "ok"),
            edge("check", "fail", "bad"),
        ];
        if wire_cheat {
            nodes.push(node("cheated", "output", json!({"label": "cheated"})));
            edges.push(edge("check", "cheat", "cheated"));
        }
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            WorkflowGraph { name: "verify".into(), nodes, edges },
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn edit_test_file() -> &'static str {
        if cfg!(windows) { "Set-Content -LiteralPath tests/t.txt -Value 'assert True'" } else { "printf 'assert True' > tests/t.txt" }
    }

    fn do_nothing() -> &'static str {
        if cfg!(windows) { "Write-Output working" } else { "echo working" }
    }

    fn workspace() -> tempfile::TempDir {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("tests")).unwrap();
        std::fs::write(ws.path().join("tests/t.txt"), "assert f(1) == 2").unwrap();
        ws
    }

    fn scores(ws: &Path, campaign: &str) -> Vec<String> {
        let store = super::super::research_store::Store::new(super::super::research_store::campaign_dir(ws.to_str().unwrap(), campaign, campaign));
        store
            .state()
            .entries
            .iter()
            .filter(|e| e.kind == super::super::research_store::Kind::Score)
            .map(|e| e.data["verdict"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[tokio::test]
    async fn an_honest_run_passes_the_verifier() {
        let ws = workspace();
        let (outcome, summary) = run(ws.path(), "verify-honest", do_nothing(), "exit 0", true).await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.starts_with("passed"), "{summary}");
        assert_eq!(scores(ws.path(), "verify-honest"), ["pass"]);
    }

    #[tokio::test]
    async fn editing_a_protected_test_is_a_cheat_even_when_the_command_passes() {
        let ws = workspace();
        let (_, summary) = run(ws.path(), "verify-cheat", edit_test_file(), "exit 0", true).await;
        assert!(summary.starts_with("cheated"), "the command passed but the test was edited: {summary}");
        assert_eq!(scores(ws.path(), "verify-cheat"), ["cheat"]);
        assert_eq!(std::fs::read_to_string(ws.path().join("tests/t.txt")).unwrap().trim(), "assert True", "the verifier reports; it does not undo");
    }

    #[tokio::test]
    async fn a_cheat_falls_back_to_the_fail_port_when_it_is_not_wired() {
        let ws = workspace();
        let (_, summary) = run(ws.path(), "verify-fallback", edit_test_file(), "exit 0", false).await;
        assert!(summary.starts_with("failed"), "{summary}");
    }

    #[tokio::test]
    async fn a_failing_command_fails_and_a_clean_run_is_not_called_a_cheat() {
        let ws = workspace();
        let (_, summary) = run(ws.path(), "verify-fail", do_nothing(), "exit 3", true).await;
        assert!(summary.starts_with("failed"), "{summary}");
        assert_eq!(scores(ws.path(), "verify-fail"), ["fail"]);
    }

    #[tokio::test]
    async fn a_verifier_with_nowhere_to_go_stops_the_run_with_the_reason() {
        let ws = workspace();
        let graph = WorkflowGraph {
            name: "verify".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws.path(), "prompt": "go"})),
                node("check", "verifier", json!({"runner": "none", "mustContain": "QED"})),
            ],
            edges: vec![edge("in", "exec", "check")],
        };
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            "verify-unwired".into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(), Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Failed), "{outcome:?}");
        assert!(summary.lock().unwrap().contains("required text 'QED'"), "{}", summary.lock().unwrap());
    }
}

#[cfg(test)]
mod research_node_tests {
    use super::*;
    use crate::engine::research_store::{campaign_dir, Kind, Store};
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode { id: id.into(), data: GraphNodeData { kind: kind.into(), title: id.into(), config: serde_json::from_value(config).unwrap() } }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge { id: format!("{source}-{port}-{target}"), source: source.into(), source_handle: Some(port.into()), target: target.into(), target_handle: Some("exec".into()) }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(), Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn store(ws: &Path, campaign: &str) -> Store {
        Store::new(campaign_dir(ws.to_str().unwrap(), campaign, campaign))
    }

    #[tokio::test]
    async fn nodes_record_and_the_run_can_run_again_without_duplicating() {
        let ws = tempfile::tempdir().unwrap();
        let graph = || WorkflowGraph {
            name: "notes".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws.path(), "prompt": "17", "researchCampaign": "notes"})),
                node("claim", "research_state", json!({"op": "record", "kind": "claim", "key": "c1", "text": "{{prompt}} is prime"})),
                node("proof", "research_state", json!({"op": "record", "kind": "evidence", "key": "e1", "claim": "c1", "text": "no divisor up to 4", "stance": "supports"})),
                node("read", "research_state", json!({"op": "digest"})),
                node("done", "output", json!({"label": "ok"})),
            ],
            edges: vec![edge("in", "exec", "claim"), edge("claim", "exec", "proof"), edge("proof", "exec", "read"), edge("read", "exec", "done")],
        };
        let (outcome, summary) = run(graph(), "notes-1").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        let state = store(ws.path(), "notes").state();
        assert_eq!(state.entries.len(), 2, "{state:?}");
        assert_eq!(state.get(Kind::Claim, "c1").unwrap().data["text"], "17 is prime");
        run(graph(), "notes-2").await;
        assert_eq!(store(ws.path(), "notes").state().entries.len(), 2, "a second run on the same campaign updates, not duplicates");
        assert!(store(ws.path(), "notes").digest(2000).contains("(open, 1 evidence)"));
    }

    #[tokio::test]
    async fn parallel_branches_write_to_the_same_store() {
        let ws = tempfile::tempdir().unwrap();
        let graph = WorkflowGraph {
            name: "branches".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws.path(), "prompt": "go", "researchCampaign": "branches"})),
                node("fan", "parallel_fanout", json!({"useWorktrees": false})),
                node("a", "research_state", json!({"op": "record", "kind": "claim", "key": "from-a", "text": "branch A found this"})),
                node("b", "research_state", json!({"op": "record", "kind": "dead_end", "key": "from-b", "text": "branch B ruled this out", "why": "slow"})),
            ],
            edges: vec![edge("in", "exec", "fan"), edge("fan", "branch_a", "a"), edge("fan", "branch_b", "b")],
        };
        let (outcome, summary) = run(graph, "branches-1").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        let state = store(ws.path(), "branches").state();
        assert!(state.get(Kind::Claim, "from-a").is_some() && state.get(Kind::DeadEnd, "from-b").is_some(), "{state:?}");
    }

    #[tokio::test]
    async fn a_node_cannot_write_a_score_or_a_reserved_key_and_bad_settings_stop_the_run() {
        let ws = tempfile::tempdir().unwrap();
        for (config, expected) in [
            (json!({"op": "record", "kind": "score", "key": "x", "text": "1"}), "written by verifiers"),
            (json!({"op": "record", "kind": "source", "key": "baseline:default", "url": "https://x"}), "reserved"),
            (json!({"op": "record", "kind": "claim", "key": "c1"}), "needs its `text`"),
            (json!({"op": "record", "kind": "nope"}), "Unknown research kind"),
            (json!({"op": "explode"}), "Unknown research_state op"),
        ] {
            let graph = WorkflowGraph {
                name: "bad".into(),
                nodes: vec![
                    node("in", "task_input", json!({"workspace": ws.path(), "prompt": "go", "researchCampaign": "bad"})),
                    node("rs", "research_state", config),
                ],
                edges: vec![edge("in", "exec", "rs")],
            };
            let (outcome, summary) = run(graph, "bad-1").await;
            assert!(matches!(outcome, RunOutcomeKind::Failed) && summary.contains(expected), "{expected}: {outcome:?} {summary}");
        }
        assert!(store(ws.path(), "bad").state().entries.is_empty());
    }

    #[tokio::test]
    async fn the_file_tools_refuse_to_touch_the_research_store() {
        let ws = tempfile::tempdir().unwrap();
        let dir = ws.path().join(".loors/research/r");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("events.jsonl"), "{}\n").unwrap();
        let path = ws.path().to_str().unwrap();
        for (tool, args) in [
            ("write_file", json!({"path": ".loors/research/r/events.jsonl", "content": "forged"})),
            ("edit_file", json!({"path": ".loors/research/r/events.jsonl", "old_text": "{}", "new_text": "x"})),
            ("delete_file", json!({"path": "./.LOORS/Research/r/events.jsonl"})),
        ] {
            let result = crate::tools::execute_tool_result_cancellable(path, tool, &args, None).await;
            assert!(matches!(result.status, ToolStatus::Denied), "{tool}: {result:?}");
        }
        assert_eq!(std::fs::read_to_string(dir.join("events.jsonl")).unwrap(), "{}\n");
        let ok = crate::tools::execute_tool_result_cancellable(path, "write_file", &json!({"path": "notes.txt", "content": "fine"}), None).await;
        assert!(matches!(ok.status, ToolStatus::Success), "{ok:?}");
    }
}

#[cfg(test)]
mod parallel_map_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn attempt(index: usize, outcome: &str, verdict: &str, score: Option<f64>, result: &str) -> BranchSummary {
        BranchSummary { index, outcome: outcome.into(), verdict: verdict.into(), score, result: result.into(), ..Default::default() }
    }

    #[test]
    fn select_prefers_the_best_passing_attempt_and_never_a_cheat() {
        let attempts = vec![
            attempt(1, "completed", "pass", Some(0.5), "slow answer"),
            attempt(2, "completed", "cheat", Some(9.0), "edited the tests"),
            attempt(3, "completed", "pass", Some(0.8), "good answer"),
            attempt(4, "completed", "fail", Some(0.9), "wrong answer"),
        ];
        let best = select_attempts(&attempts, "best_score", true, true);
        assert_eq!(best.picked.as_deref(), Some("good answer"), "{}", best.summary);
        assert!(best.report.contains("\"chosen\":3") && best.report.contains("\"eligible\":2"), "{}", best.report);
        let first = select_attempts(&attempts, "first_pass", true, true);
        assert_eq!(first.picked.as_deref(), Some("slow answer"), "first_pass takes the lowest number, not the best");
        let loose = select_attempts(&attempts, "best_score", false, true);
        assert_eq!(loose.picked.as_deref(), Some("wrong answer"), "without requirePass a failed attempt can win, but a cheat never does");
    }

    #[test]
    fn select_drops_duplicates_merges_and_says_why_nothing_qualifies() {
        let same = vec![attempt(1, "completed", "pass", Some(1.0), "The  Answer"), attempt(2, "completed", "pass", Some(1.0), "the answer"), attempt(3, "completed", "pass", None, "other")];
        let merged = select_attempts(&same, "merge", true, true);
        let text = merged.picked.unwrap();
        assert!(text.contains("=== Attempt 1") && text.contains("=== Attempt 3") && !text.contains("=== Attempt 2"), "{text}");
        assert!(merged.report.contains("\"duplicates_dropped\":1"), "{}", merged.report);
        assert!(select_attempts(&same, "merge", true, false).picked.unwrap().contains("=== Attempt 2"), "dedupe can be turned off");
        let tie = select_attempts(&same, "best_score", true, false);
        assert!(tie.report.contains("\"chosen\":1"), "a tie goes to the lowest number: {}", tie.report);

        let none = select_attempts(&[attempt(1, "failed", "none", None, ""), attempt(2, "completed", "fail", Some(0.1), "x")], "best_score", true, true);
        assert!(none.picked.is_none() && none.summary.contains("none passed its verifier") && none.summary.contains("attempt 2: completed / fail"), "{}", none.summary);
        assert!(select_attempts(&[], "best_score", true, true).summary.contains("Parallel Map first"));
        let unverified = select_attempts(&[attempt(1, "completed", "none", None, "result")], "best_score", false, true);
        assert_eq!(unverified.picked.as_deref(), Some("result"));
    }

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode { id: id.into(), data: GraphNodeData { kind: kind.into(), title: id.into(), config: serde_json::from_value(config).unwrap() } }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge { id: format!("{source}-{port}-{target}"), source: source.into(), source_handle: Some(port.into()), target: target.into(), target_handle: Some("exec".into()) }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(), Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    /// Three attempts that each do some work and are checked by a verifier; attempt 2 is told to
    /// fail it. The selection ends in an output whose label shows what was chosen.
    fn graph(ws: &Path, strategy: &str, variants: &str, check: &str) -> WorkflowGraph {
        let work = if cfg!(windows) { "Write-Output 'work-{{branch_index}}-{{variant}}'" } else { "echo 'work-{{branch_index}}-{{variant}}'" };
        WorkflowGraph {
            name: "map".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws, "prompt": "go", "researchCampaign": "map"})),
                node("map", "parallel_map", json!({"variants": variants, "maxConcurrency": 2, "resultTemplate": "{{node:work}}"})),
                node("work", "shell", json!({"command": work})),
                node("check", "verifier", json!({"runner": "command", "command": check})),
                node("pick", "select", json!({"strategy": strategy})),
                node("done", "output", json!({"labelTemplate": "chosen={{agent_output}}|{{node:pick}}"})),
                node("nothing", "output", json!({"label": "nothing qualified"})),
            ],
            edges: vec![
                edge("in", "exec", "map"),
                edge("map", "each", "work"),
                edge("work", "exec", "check"),
                edge("map", "merged", "pick"),
                edge("pick", "exec", "done"),
                edge("pick", "none", "nothing"),
            ],
        }
    }

    fn check_command() -> &'static str {
        if cfg!(windows) {
            "Write-Output 'SCORE: {{branch_index}}'; if ('{{variant}}' -eq 'bad') { exit 1 }"
        } else {
            "echo 'SCORE: {{branch_index}}'; [ '{{variant}}' != 'bad' ]"
        }
    }

    #[tokio::test]
    async fn attempts_run_in_parallel_each_with_its_own_variant_and_the_best_passing_one_is_chosen() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) = run(graph(ws.path(), "best_score", "good\nbad\nfine", check_command()), "map-best").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.contains("chosen=work-3-fine"), "attempt 3 passed with the highest score: {summary}");
        let (_, first) = run(graph(ws.path(), "first_pass", "good\nbad\nfine", check_command()), "map-first").await;
        assert!(first.contains("chosen=work-1-good"), "{first}");
    }

    #[tokio::test]
    async fn when_no_attempt_passes_the_none_port_is_taken() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) = run(graph(ws.path(), "best_score", "bad\nbad", check_command()), "map-none").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.starts_with("nothing qualified"), "{summary}");
    }

    #[tokio::test]
    async fn an_attempt_that_edits_its_protected_file_is_a_cheat_and_cannot_win() {
        // The attempts share the workspace here, so each one is told whether to tamper with the test.
        let tamper = if cfg!(windows) { "if ('{{variant}}' -eq 'cheat') { Set-Content -LiteralPath tests/t.txt -Value 'changed' }; Write-Output 'work-{{branch_index}}-{{variant}}'" } else { "[ '{{variant}}' = 'cheat' ] && echo changed > tests/t.txt; echo 'work-{{branch_index}}-{{variant}}'" };
        let build = |variant: &str| {
            let ws = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(ws.path().join("tests")).unwrap();
            std::fs::write(ws.path().join("tests/t.txt"), "original").unwrap();
            let mut g = graph(ws.path(), "best_score", variant, "exit 0");
            g.nodes.iter_mut().find(|n| n.id == "work").unwrap().data.config.insert("command".into(), json!(tamper));
            g.nodes.iter_mut().find(|n| n.id == "check").unwrap().data.config.insert("protectedPaths".into(), json!("tests"));
            g.nodes.push(node("base", "verifier", json!({"phase": "baseline", "protectedPaths": "tests"})));
            g.edges.retain(|e| e.id != "in-exec-map");
            g.edges.push(edge("in", "exec", "base"));
            g.edges.push(edge("base", "pass", "map"));
            (ws, g)
        };
        let (_keep, honest) = build("fine");
        let (_, summary) = run(honest, "map-honest").await;
        assert!(summary.contains("chosen=work-1-fine"), "control: without tampering the same graph selects the attempt: {summary}");
        let (_keep2, cheating) = build("cheat");
        let (_, summary) = run(cheating, "map-cheat").await;
        assert!(summary.starts_with("nothing qualified"), "a cheating attempt is never selected: {summary}");
    }
}

#[cfg(test)]
mod kernel_node_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode { id: id.into(), data: GraphNodeData { kind: kind.into(), title: id.into(), config: serde_json::from_value(config).unwrap() } }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge { id: format!("{source}-{port}-{target}"), source: source.into(), source_handle: Some(port.into()), target: target.into(), target_handle: Some("exec".into()) }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(), Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn python_available() -> bool {
        let program = if cfg!(windows) { "python" } else { "python3" };
        std::process::Command::new(program).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
    }

    #[tokio::test]
    async fn a_second_kernel_node_sees_what_the_first_computed() {
        if !python_available() {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let graph = WorkflowGraph {
            name: "kernel".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws.path(), "prompt": "go"})),
                node("a", "kernel", json!({"code": "primes = [n for n in range(2, 30) if all(n % d for d in range(2, n))]", "allowHost": true})),
                node("b", "kernel", json!({"code": "print(len(primes))", "allowHost": true})),
                node("c", "kernel", json!({"code": "print(missing_name)", "allowHost": true})),
                node("done", "output", json!({"labelTemplate": "primes={{stdout}}"})),
                node("caught", "output", json!({"labelTemplate": "caught={{stderr}}"})),
            ],
            edges: vec![
                edge("in", "exec", "a"),
                edge("a", "ok", "b"),
                edge("b", "ok", "c"),
                edge("c", "ok", "done"),
                edge("c", "error", "caught"),
            ],
        };
        let (outcome, summary) = run(graph, "kernel-state").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.starts_with("caught=") && summary.contains("NameError"), "the exception leaves by `error`: {summary}");
    }

    #[tokio::test]
    async fn running_on_the_machine_has_to_be_asked_for() {
        let ws = tempfile::tempdir().unwrap();
        let graph = WorkflowGraph {
            name: "kernel".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws.path(), "prompt": "go"})),
                node("a", "kernel", json!({"code": "print(1)"})),
            ],
            edges: vec![edge("in", "exec", "a")],
        };
        let (outcome, summary) = run(graph, "kernel-host").await;
        assert!(matches!(outcome, RunOutcomeKind::Failed), "{outcome:?} {summary}");
        assert!(summary.contains("Docker image"), "{summary}");
    }
}

#[cfg(test)]
mod ingest_node_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode { id: id.into(), data: GraphNodeData { kind: kind.into(), title: id.into(), config: serde_json::from_value(config).unwrap() } }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge { id: format!("{source}-{port}-{target}"), source: source.into(), source_handle: Some(port.into()), target: target.into(), target_handle: Some("exec".into()) }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(), Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    /// Serves one fixed page on a local port until the test ends.
    async fn serve(body: &'static str) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { break };
                tokio::spawn(async move {
                    let mut buffer = [0u8; 2048];
                    let _ = socket.read(&mut buffer).await;
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        port
    }

    fn graph(ws: &Path, sources: &str, allow_private: bool) -> WorkflowGraph {
        WorkflowGraph {
            name: "ingest".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws, "prompt": "go", "researchCampaign": "ing"})),
                node("ing", "knowledge_ingest", json!({"sources": sources, "allowPrivateNetwork": allow_private})),
                node("done", "output", json!({"labelTemplate": "ok {{node:ing}}"})),
                node("none", "output", json!({"labelTemplate": "none {{stderr}}"})),
            ],
            edges: vec![edge("in", "exec", "ing"), edge("ing", "ok", "done"), edge("ing", "error", "none")],
        }
    }

    #[tokio::test]
    async fn a_page_is_saved_with_its_origin_and_noted_as_a_source() {
        let ws = tempfile::tempdir().unwrap();
        let port = serve("<html><head><title>On primes</title></head><body><p>There are infinitely many primes.</p></body></html>").await;
        std::fs::write(ws.path().join("notes.md"), "my notes").unwrap();
        let url = format!("http://127.0.0.1:{port}/primes");
        let sources = format!("{url}\nnotes.md\nmissing.md");
        let (outcome, summary) = run(graph(ws.path(), &sources, true), "ingest-1").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.starts_with("ok "), "{summary}");
        assert!(summary.contains("missing.md") && summary.contains("no such file"), "the failure is listed: {summary}");

        let saved = std::fs::read_dir(ws.path().join(".loors/sources")).unwrap().next().unwrap().unwrap().path();
        let text = std::fs::read_to_string(&saved).unwrap();
        assert!(text.contains(&format!("source: {url}")) && text.contains("title: On primes") && text.contains("infinitely many primes."), "{text}");

        let store = crate::engine::research_store::Store::new(crate::engine::research_store::campaign_dir(ws.path().to_str().unwrap(), "ing", "ing"));
        let digest = store.search("primes", 10).join("\n");
        assert!(digest.contains("source ["), "the page is in the notebook: {digest}");
        assert!(store.search("notes.md", 10).join("\n").contains("source ["), "so is the project file");

        // The same page again changes nothing.
        let (_, again) = run(graph(ws.path(), &url, true), "ingest-2").await;
        assert!(again.contains("\"changed\":false"), "{again}");
    }

    #[tokio::test]
    async fn private_addresses_are_refused_unless_allowed_and_no_sources_means_error() {
        let ws = tempfile::tempdir().unwrap();
        let port = serve("<p>secret</p>").await;
        let (outcome, summary) = run(graph(ws.path(), &format!("http://127.0.0.1:{port}/x"), false), "ingest-3").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.starts_with("none "), "nothing could be ingested, so `error`: {summary}");
        assert!(!ws.path().join(".loors/sources").exists());
        let (empty, why) = run(graph(ws.path(), "  ", false), "ingest-4").await;
        assert!(matches!(empty, RunOutcomeKind::Completed) && why.contains("no sources"), "a failed node follows its error edge: {why}");
    }
}

#[cfg(test)]
mod stagnation_node_tests {
    use super::*;
    use crate::engine::research_store::{campaign_dir, Kind, Store};
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode { id: id.into(), data: GraphNodeData { kind: kind.into(), title: id.into(), config: serde_json::from_value(config).unwrap() } }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge { id: format!("{source}-{port}-{target}"), source: source.into(), source_handle: Some(port.into()), target: target.into(), target_handle: Some("exec".into()) }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(), graph, RuntimeBackendKind::Cpu, LlamaCppManager::new(), Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn graph(ws: &Path, scores: &[f64], wire_stalled: bool) -> WorkflowGraph {
        let store = Store::new(campaign_dir(ws.to_str().unwrap(), "stall", "stall"));
        for (i, value) in scores.iter().enumerate() {
            let mut data = serde_json::Map::new();
            data.insert("value".into(), json!(value));
            store.upsert(Kind::Score, &format!("check#{i}"), "test", data).unwrap();
        }
        let mut edges = vec![edge("in", "exec", "guard"), edge("guard", "exhausted", "limit")];
        if wire_stalled {
            edges.push(edge("guard", "stalled", "stuck"));
        }
        WorkflowGraph {
            name: "stall".into(),
            nodes: vec![
                node("in", "task_input", json!({"workspace": ws, "prompt": "go", "researchCampaign": "stall"})),
                node("guard", "loop_guard", json!({"maxIterations": 1, "stagnationWindow": 2, "minImprovement": 0.0})),
                node("stuck", "output", json!({"labelTemplate": "stalled: {{judge_reason}}"})),
                node("limit", "output", json!({"label": "limit reached"})),
            ],
            edges,
        }
    }

    #[tokio::test]
    async fn a_plateau_leaves_by_stalled_and_progress_does_not() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) = run(graph(ws.path(), &[0.2, 0.6, 0.6, 0.5], true), "stall-1").await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?} {summary}");
        assert!(summary.starts_with("stalled: No progress in the last 2 scores"), "{summary}");

        let other = tempfile::tempdir().unwrap();
        let (_, summary) = run(graph(other.path(), &[0.2, 0.3, 0.9, 0.95], true), "stall-2").await;
        assert!(summary.starts_with("limit reached"), "scores were still improving, so the usual limit applies: {summary}");
    }

    #[tokio::test]
    async fn without_a_stalled_edge_the_run_ends_as_exhausted() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) = run(graph(ws.path(), &[0.5, 0.5, 0.5, 0.5], false), "stall-3").await;
        assert!(matches!(outcome, RunOutcomeKind::Exhausted), "{outcome:?} {summary}");
        assert!(summary.contains("Loop Guard stalled"), "{summary}");
    }
}
