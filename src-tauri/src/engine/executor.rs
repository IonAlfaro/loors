mod nodes;
use self::nodes::*;

use crate::engine::types::{
    BranchSummary, EngineEvent, ExecutionContext, GraphEdge, GraphNode, HumanDecision,
    LogStreamKind, NodeStatusKind, RunCheckpoint, RunOutcomeKind, WorkflowGraph,
};
use crate::engine::workflow_contract;
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{
    resolve_image_path, resolve_load_config_with_profile, ChatMessage, ChatRequest, ToolCall,
    ToolCallFunction,
};
use crate::knowledge::{build_knowledge_tree, build_or_update_index, KnowledgeIndex};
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

mod compaction;
pub use self::compaction::{
    chat_prompt_tokens, chat_tool_bytes, compact_agent_messages, compaction_threshold,
};
pub(crate) use self::compaction::{
    compact_local_agent_messages, local_compaction_threshold, local_tool_preview,
};
mod parsing;
#[cfg(test)]
use self::isolated_policy::isolated_workflow_node_allowed;
pub use self::parsing::parse_inline_tool_calls;
pub(crate) use self::parsing::parse_json_output;
use self::parsing::{
    parse_attachment_paths, parse_dispatcher_routes, parse_dispatcher_verdict, parse_email_list,
    structured_verdict, transform_json, validate_json_output,
};
#[cfg(test)]
use self::parsing::{parse_judge_json, parse_judge_verdict, sanitize_route_id};
mod run_log;
use self::run_log::{open_run_log_file, write_checkpoint, write_event_to_log};
mod node_config;
use self::node_config::{
    config_bool, config_f32, config_str, config_str_list, config_u64, effective_workspace,
    mcp_config_from_node, opt_config_str,
};
mod graph_helpers;
pub(crate) use self::graph_helpers::validate_workflow_graph;
use self::graph_helpers::{
    find_connected_model_node, find_connected_nodes_by_handle, find_next_node,
    validate_graph_connections,
};
mod isolated_policy;
use self::isolated_policy::{
    isolated_agent_tool_allowed, isolated_workflow_node_policy, isolated_workflow_workspace,
};
mod http_guard;
use self::http_guard::env_http_allow_private;
pub(crate) use self::http_guard::{env_http_allow_private_pub, validate_outbound_http_url};
mod ingest_node;
mod kernel_node;
mod parallel_node;
mod research_node;
mod verifier_node;
use ingest_node::run_ingest_node;
use kernel_node::run_kernel_node;
use parallel_node::{run_fanout_node, run_parallel_map_node, run_select_node};
use research_node::run_research_state_node;
use verifier_node::run_verifier_node;

mod database_nodes;
mod email_nodes;
mod integrations;
mod notify_nodes;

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
    if text.trim().is_empty() || text.len() > 16384 {
        return Err("Invalid live instruction size".into());
    }
    let queues = live_instructions_queue()
        .lock()
        .map_err(|_| "Instruction lock poisoned")?;
    if queues.len() != 1 {
        return Err("Live instruction requires exactly one active workflow".into());
    }
    let mut queue = queues
        .values()
        .next()
        .ok_or("No active workflow")?
        .lock()
        .map_err(|_| "Instruction queue poisoned")?;
    if queue.len() >= 64 {
        return Err("Live instruction queue full".into());
    }
    queue.push(text);
    Ok(())
}

fn drain_live_instructions(run_id: &str) -> Vec<String> {
    live_instructions_queue()
        .lock()
        .ok()
        .and_then(|queues| queues.get(run_id).cloned())
        .and_then(|queue| queue.lock().ok().map(|mut q| std::mem::take(&mut *q)))
        .unwrap_or_default()
}

struct LiveQueueGuard(String);
impl Drop for LiveQueueGuard {
    fn drop(&mut self) {
        if let Ok(mut queues) = live_instructions_queue().lock() {
            queues.remove(&self.0);
        }
    }
}

struct ActiveRun {
    cancel: Arc<AtomicBool>,
    pending_gate: GateSlot,
}

type ResumeSlot = Arc<Mutex<Option<LastRunSnapshot>>>;
struct ResumeEntry {
    fingerprint: [u8; 32],
    created: std::time::Instant,
    slot: ResumeSlot,
}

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
    RUN_LLM_BUDGET
        .try_with(|budget| {
            if budget.limit == 0 {
                return Ok(());
            }
            let mut remaining = budget.remaining.lock().map_err(|_| LLM_BUDGET_EXHAUSTED)?;
            *remaining = remaining.checked_sub(1).ok_or(LLM_BUDGET_EXHAUSTED)?;
            Ok(())
        })
        .unwrap_or(Ok(()))
        .map_err(str::to_string)
}

/// Calls left in the run-wide model call budget; `None` when the run has no such limit
/// (or when called outside a run). Stored in checkpoints so a resumed run keeps its budget.
pub(super) fn run_llm_budget_remaining() -> Option<u64> {
    RUN_LLM_BUDGET
        .try_with(|budget| {
            (budget.limit > 0)
                .then(|| budget.remaining.lock().map(|r| *r as u64).ok())
                .flatten()
        })
        .ok()
        .flatten()
}

/// SHA-256 of the graph's canonical JSON. Identifies the exact workflow a run started with.
pub(super) fn graph_fingerprint(graph: &WorkflowGraph) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    let value =
        serde_json::to_value(graph).map_err(|_| "Cannot fingerprint workflow".to_string())?;
    Ok(Sha256::digest(
        serde_json::to_vec(&value).map_err(|_| "Cannot fingerprint workflow".to_string())?,
    )
    .into())
}

fn reserve_llm_call(ctx: &mut ExecutionContext) -> Result<(), NodeStepOutcome> {
    if ctx.max_llm_calls > 0 && ctx.llm_call_count >= ctx.max_llm_calls {
        return Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Exhausted,
            format!(
                "Run budget reached: {}/{} LLM calls.",
                ctx.llm_call_count, ctx.max_llm_calls
            ),
        ));
    }
    reserve_run_llm_call()
        .map_err(|message| NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message))?;
    crate::runstore::check_budgets()
        .map_err(|message| NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message))?;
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
        self.runs.lock().map(|m| !m.is_empty()).unwrap_or(false)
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
        self.start_run_inner(
            tab_id,
            graph,
            backend,
            None,
            Some((run_id, checkpoint)),
            emit,
        )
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

        let nodes: HashMap<String, &GraphNode> =
            graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
        validate_graph_connections(&graph, &nodes)?;
        if start_node_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty() && !nodes.contains_key(id.trim()))
        {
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
                    if let Some(entry) = cache
                        .get(&tab_key)
                        .filter(|entry| entry.fingerprint == fingerprint)
                    {
                        if let Ok(mut old) = entry.slot.lock() {
                            if let Ok(mut new) = resume_slot.lock() {
                                *new = old.take();
                            }
                        }
                    }
                }
                if cache.len() >= 16 && !cache.contains_key(&tab_key) {
                    if let Some(key) = cache
                        .iter()
                        .min_by_key(|(_, e)| e.created)
                        .map(|(k, _)| k.clone())
                    {
                        cache.remove(&key);
                    }
                }
                cache.insert(
                    tab_key.clone(),
                    ResumeEntry {
                        fingerprint,
                        created: std::time::Instant::now(),
                        slot: resume_slot.clone(),
                    },
                );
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
            None => (
                format!("run-{now_ms}-{}", crate::headless::generate_random_token()),
                None,
            ),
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
            if gate.as_ref().map(|(id, _)| id.as_str()) != Some(decision.request_id.as_str()) {
                return Err("Human Gate request mismatch".into());
            }
            let Some((_, tx)) = gate.take() else {
                return Err("No Human Gate is waiting for a response.".to_string());
            };
            return tx
                .send(decision)
                .map_err(|_| "El Human Gate ya no estaba activo.".to_string());
        }
        if guard.len() != 1 {
            return Err(
                "Human Gate requires an explicit tab when multiple workflows are active".into(),
            );
        }
        for run in guard.values() {
            if let Ok(mut gate) = run.pending_gate.lock() {
                if gate.as_ref().map(|(id, _)| id.as_str()) != Some(decision.request_id.as_str()) {
                    continue;
                }
                if let Some((_, tx)) = gate.take() {
                    return tx
                        .send(decision)
                        .map_err(|_| "Human Gate is no longer active".into());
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
    execute_graph_with_depth(
        run_id, graph, backend, llama, gate_slot, cancel, emit, 0, None, None,
    )
    .await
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
    execute_graph_inner(
        run_id,
        graph,
        backend,
        llama,
        gate_slot,
        cancel,
        emit,
        depth,
        start_node_id,
        resume_slot,
        None,
    )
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
        let limit = graph
            .nodes
            .iter()
            .find(|node| matches!(node.data.kind.as_str(), "task_input" | "trigger"))
            .map_or(0, |node| config_u64(node, "maxLlmCalls", 0) as usize);
        // A resumed run keeps the calls it had left, so a restart cannot be used to reset the budget.
        let remaining = checkpoint
            .as_ref()
            .and_then(|cp| cp.llm_budget_remaining)
            .map_or(limit, |left| (left as usize).min(limit));
        Arc::new(RunLlmBudget {
            limit,
            remaining: Mutex::new(remaining),
        })
    });
    let usage_run_id = run_id.clone();
    // Files the run should keep (entry node `artifacts`), collected once it ends.
    let keep_files = (depth == 0)
        .then(|| {
            let entry = graph
                .nodes
                .iter()
                .find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))?;
            let patterns = super::artifacts::parse_patterns(&config_str(entry, "artifacts", ""));
            (!patterns.is_empty()).then(|| {
                (
                    patterns,
                    config_str(entry, "workspace", "."),
                    run_id.clone(),
                    std::time::SystemTime::now(),
                )
            })
        })
        .flatten();
    // Shared research state (see `research_store`): one store per run or campaign, found by
    // every node and branch of the run, wherever its worktree is.
    let research = (depth == 0)
        .then(|| {
            let entry = graph
                .nodes
                .iter()
                .find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))?;
            let dir = super::research_store::campaign_dir(
                &config_str(entry, "workspace", "."),
                // The notebook belongs to the harness, not to one run: pressing Run again continues
                // from what the previous runs recorded (claims, dead ends, scores, sources).
                &config_str(entry, "researchCampaign", &graph.name),
                &run_id,
            );
            Some(Arc::new(super::research_store::Store::with_run(
                dir, &run_id,
            )))
        })
        .flatten();
    let run_inner = async move {
        let _live_guard = if depth == 0 {
            if let Ok(mut queues) = live_instructions_queue().lock() {
                queues.insert(run_id.clone(), Arc::new(Mutex::new(Vec::new())));
            }
            Some(LiveQueueGuard(run_id.clone()))
        } else {
            None
        };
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

        if start_node_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            && requested_start.is_none()
        {
            emit(EngineEvent::RunFinished {
                run_id,
                outcome: RunOutcomeKind::Failed,
                total_iterations: 0,
                summary: "Requested start node does not exist".into(),
            });
            return RunOutcomeKind::Failed;
        }
        let start_node = if let Some(cp) = &checkpoint {
            cp.next_node
                .as_deref()
                .and_then(|id| node_map.get(id).copied())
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
            None => ExecutionContext {
                iteration: 1,
                ..Default::default()
            },
        };
        if checkpoint.is_some() && !ctx.workspace.is_empty() && !Path::new(&ctx.workspace).is_dir()
        {
            emit(EngineEvent::RunFinished {
                run_id,
                outcome: RunOutcomeKind::Failed,
                total_iterations: ctx.iteration,
                summary: "The working folder of the interrupted run is no longer available.".into(),
            });
            return RunOutcomeKind::Failed;
        }

        // Read global run budget from task_input or trigger node (a resumed run already carries it)
        if let Some(entry_node) = graph.nodes.iter().find(|n| {
            (n.data.kind == "task_input" || n.data.kind == "trigger") && checkpoint.is_none()
        }) {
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
                ctx.round = config_u64(entry_node, "round", 0) as u32;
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
                        if !snapshot.workspace.is_empty()
                            && !Path::new(&snapshot.workspace).is_dir()
                        {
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
                    write_checkpoint(
                        &run_id,
                        &hash,
                        &ctx,
                        Some(&start.id),
                        safety_steps,
                        run_started,
                    );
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
                    summary: format!("Node not found: {node_id}"),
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
                &run_id, node, &graph, &node_map, &backend, &llama, &gate_slot, depth, &mut ctx,
                &cancel, &emit,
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
                        "data_transform" | "llm_dispatcher" | "compare_documents" => ctx
                            .node_outputs
                            .get(&node.id)
                            .map(|value| (out_port.as_str(), value.as_str())),
                        "create_excel" | "create_csv" | "create_word" | "create_pdf"
                        | "read_document" => ctx
                            .node_outputs
                            .get(&node.id)
                            .map(|value| ("exec", value.as_str())),
                        _ => None,
                    };
                    const PREVIEW_CHARS: usize = 2000;
                    let (value_preview, value_truncated) =
                        value.map_or((None, false), |(_, text)| {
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
                                let size = ctx.node_outputs.iter().fold(0usize, |n, (k, v)| {
                                    n.saturating_add(k.len()).saturating_add(v.len())
                                });
                                let extra = [
                                    &ctx.workspace,
                                    &ctx.last_agent_output,
                                    &ctx.last_stdout,
                                    &ctx.last_stderr,
                                    &ctx.last_custom_output,
                                    &ctx.last_http_response,
                                    &ctx.last_memory,
                                    &ctx.last_rag_context,
                                    &ctx.last_git_diff,
                                    &ctx.last_judge_reason,
                                    &ctx.current_item,
                                ]
                                .iter()
                                .fold(0usize, |n, v| n.saturating_add(v.len()));
                                *saved = if size.saturating_add(extra) <= 4 * 1024 * 1024 {
                                    Some(LastRunSnapshot::from_ctx(&ctx))
                                } else {
                                    None
                                };
                            }
                        }
                    }
                    current_id = find_next_node(&graph.edges, &node.id, &out_port);
                    if let Some(hash) = &checkpoint_hash {
                        write_checkpoint(
                            &run_id,
                            hash,
                            &ctx,
                            current_id.as_deref(),
                            safety_steps,
                            run_started,
                        );
                    }
                }
                NodeStepOutcome::Finish(outcome, summary) => {
                    // An attempt of a parallel branch that stops here (a verifier that said `fail` with no
                    // port wired, say) still tells its parent what it had, notably the verdict and score.
                    if depth > 0 && !matches!(outcome, RunOutcomeKind::Cancelled) {
                        if let Some(slot) = &resume_slot {
                            if let Ok(mut saved) = slot.lock() {
                                *saved = Some(LastRunSnapshot::from_ctx(&ctx));
                            }
                        }
                    }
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
            let kept = tokio::task::spawn_blocking(move || {
                super::artifacts::collect(&base, &id, &workspace, &patterns, since)
            })
            .await;
            if let Ok(Err(err)) = kept {
                eprintln!("[artifacts] {err}");
            }
        }
        outcome
    };
    // Kernel sessions (see `kernel`): one set per run, shared by its branches, killed with the run.
    let run: std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> =
        if depth == 0 {
            Box::pin(super::kernel::scope(super::kernel::Sessions::new(), run))
        } else {
            Box::pin(run)
        };
    let run: std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> =
        match research {
            Some(store) => Box::pin(super::research_store::scope(store, run)),
            None => Box::pin(run),
        };
    match root_budget {
        Some(budget) => Box::pin(
            RUN_LLM_BUDGET.scope(budget, crate::runstore::with_run_scope(usage_run_id, run)),
        ),
        None => run,
    }
}

enum NodeStepOutcome {
    Continue(String),
    Finish(RunOutcomeKind, String),
}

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
                text: format!(
                    "[test] '{}' answered by a fixture ({port}).",
                    node.data.title
                ),
            });
            return NodeStepOutcome::Continue(port);
        }
        Some(super::effects::Intercept::Fail(reason)) => {
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, reason)
        }
        None => {}
    }
    let outcome = run_node_live(
        run_id, node, graph, node_map, backend, llama, gate_slot, depth, ctx, cancel, emit,
    )
    .await;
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
            if !e_from.is_empty() {
                ctx.last_email_from = e_from;
            }
            let e_subj = config_str(node, "lastEmailSubject", "");
            if !e_subj.is_empty() {
                ctx.last_email_subject = e_subj;
            }
            let e_mid = config_str(node, "lastEmailMessageId", "");
            if !e_mid.is_empty() {
                ctx.last_email_message_id = e_mid;
            }
            let e_att = config_str(node, "lastEmailAttachments", "");
            if !e_att.is_empty() {
                ctx.last_email_attachments = e_att;
            }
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
                    "Enter the task in the input node.".to_string(),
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
                let msg = "Workspace node has no folder configured.".to_string();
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
            run_agent_node(
                run_id, node, graph, node_map, backend, llama, ctx, cancel, emit, &log,
            )
            .await
        }

        "shell" => run_shell_node(node, graph, node_map, ctx, cancel, &log).await,

        "condition" => {
            let expr = super::control_flow_nodes::condition_expression(node);
            let passed = super::control_flow_nodes::evaluate_condition(&expr, ctx);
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

        "loop_guard" => match super::control_flow_nodes::advance_loop_guard(node, ctx) {
            super::control_flow_nodes::LoopGuardProgress::Retry {
                max_iterations,
                infinite_loop,
                iteration,
            } => {
                emit(EngineEvent::IterationChanged {
                    run_id: run_id.to_string(),
                    iteration,
                    max_iterations,
                });
                log(
                    iteration,
                    LogStreamKind::System,
                    if infinite_loop {
                        format!("Continuous cycle #{iteration}: advancing to the next autonomous cycle.")
                    } else {
                        format!("Retrying loop: iteration {iteration}/{max_iterations} — injecting feedback.")
                    },
                );
                NodeStepOutcome::Continue("retry".to_string())
            }
            super::control_flow_nodes::LoopGuardProgress::Stalled { reason } => {
                log(
                    ctx.iteration,
                    LogStreamKind::System,
                    format!("Loop Guard stalled. {reason}"),
                );
                ctx.last_judge_reason = reason.clone();
                if find_next_node(&graph.edges, &node.id, "stalled").is_some() {
                    NodeStepOutcome::Continue("stalled".to_string())
                } else {
                    NodeStepOutcome::Finish(
                        RunOutcomeKind::Exhausted,
                        format!("Loop Guard stalled. {reason}"),
                    )
                }
            }
            super::control_flow_nodes::LoopGuardProgress::Exhausted { max_iterations } => {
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
        },

        "git_checkpoint" => run_git_checkpoint_node(node, graph, node_map, ctx, &log).await,

        "context_compactor" => {
            let template = config_str(
                node,
                "template",
                "Goal: {{prompt}}\nIteration: {{iteration}}\nLast error:\n{{stderr}}\nCurrent diff:\n{{git_diff}}",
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

        "human_gate" => run_human_gate_node(run_id, node, gate_slot, ctx, cancel, emit, &log).await,

        "knowledge_rag" if config_str(node, "mode", "") == "external" => {
            // The company's own search service, declared by the administrator in rag-collections.json.
            let iter = ctx.iteration;
            let name = config_str(node, "collection", "");
            let query =
                ctx.render_template(&config_str(node, "queryTemplate", "{{current_prompt}}"));
            let principal = crate::runstore::with_current(|store| store.run_starter(run_id))
                .and_then(Result::ok)
                .flatten()
                .unwrap_or_else(|| "local".to_string());
            let found = match crate::knowledge::external::load_collection(name.trim()) {
                Ok(collection) => {
                    crate::knowledge::external::search(
                        &collection,
                        &principal,
                        &query,
                        config_u64(node, "topK", 5) as usize,
                        config_u64(node, "maxChars", 6000) as usize,
                    )
                    .await
                }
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
            let llama_bin =
                find_installed_binary(backend.clone()).map(|rt| PathBuf::from(rt.binary_path));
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
                            "Knowledge / RAG ({mode}): {} files ({} reindexed, {} chunks) -> {} chars available in {{{{rag_context}}}}.",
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

        "memory_file" => run_memory_file_node(node, graph, node_map, ctx, &log).await,

        "llm_judge" => {
            run_llm_judge_node(node, graph, node_map, backend, llama, ctx, cancel, &log).await
        }

        "llm_dispatcher" => {
            run_llm_dispatcher_node(node, graph, node_map, backend, llama, ctx, cancel, &log).await
        }

        "email" => email_nodes::run_email_node(run_id, node, graph, node_map, ctx, &log).await,

        "notify" => notify_nodes::run_notify_node(node, graph, ctx, &log).await,

        "database" => database_nodes::run_database_node(node, graph, node_map, ctx, &log).await,

        "http_request" => integrations::http_request(node, ctx, &log).await,

        "custom" => run_custom_node(node, graph, node_map, backend, llama, ctx, cancel, &log).await,

        "subgraph" => {
            run_subgraph_node(
                run_id, node, backend, llama, gate_slot, depth, ctx, cancel, emit, &log,
            )
            .await
        }

        "parallel_fanout" => {
            run_fanout_node(
                run_id, node, graph, backend, llama, gate_slot, depth, ctx, cancel, emit, &log,
            )
            .await
        }

        "parallel_map" => {
            run_parallel_map_node(
                run_id, node, graph, backend, llama, gate_slot, depth, ctx, cancel, emit, &log,
            )
            .await
        }

        "select" => run_select_node(node, graph, ctx, &log),

        "swarm" => {
            run_swarm_node(
                run_id, node, graph, node_map, backend, llama, ctx, cancel, emit, &log,
            )
            .await
        }

        "for_each" => {
            let iter = ctx.iteration;
            match super::control_flow_nodes::advance_for_each(node, ctx) {
                super::control_flow_nodes::ForEachProgress::Item {
                    index,
                    total,
                    value,
                } => {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("For Each [{index}/{total}]: {}", truncate(&value, 160)),
                    );
                    NodeStepOutcome::Continue("each".to_string())
                }
                super::control_flow_nodes::ForEachProgress::Done { total } => {
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("For Each completed ({total} items)."),
                    );
                    NodeStepOutcome::Continue("done".to_string())
                }
            }
        }

        "create_excel" | "create_csv" | "create_word" | "create_pdf" | "read_document" => {
            let workspace = effective_workspace(graph, node_map, node, ctx);
            let result = super::document_nodes::execute(node, &workspace, run_id, ctx).await;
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
            let path_a =
                ctx.render_template(&config_str(node, "pathA", "").replace("{{run_id}}", run_id));
            let path_b =
                ctx.render_template(&config_str(node, "pathB", "").replace("{{run_id}}", run_id));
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

        "knowledge_ingest" => run_ingest_node(node, graph, node_map, ctx, cancel, &log).await,

        "json_validator" => run_json_validator_node(node, graph, ctx, &log).await,

        "output" => {
            let label = opt_config_str(node, "labelTemplate")
                .map(|template| ctx.render_template(&template))
                .unwrap_or_else(|| config_str(node, "label", "Completed"));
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

/// The command to run: as given, or inside a throwaway Docker container with the workspace
/// mounted when `docker_image` is set. `offline` also cuts the container off the network.
fn sandboxed_command(command: &str, docker_image: &str, workspace: &str, offline: bool) -> String {
    if docker_image.trim().is_empty() {
        return command.to_string();
    }
    let ws_abs = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string())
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
    let workspace_path = if workspace.trim().is_empty() {
        "."
    } else {
        workspace
    };
    let root = Path::new(workspace_path)
        .canonicalize()
        .map_err(|_| ShellRunError::Failed("Invalid workflow workspace".into()))?;
    if !root.is_dir() {
        return Err(ShellRunError::Failed(
            "Workflow workspace is not a directory".into(),
        ));
    }
    if crate::tools::commands::isolated_tools_required() {
        let configured = std::env::var_os("LOORS_ISOLATED_WORKSPACE").ok_or_else(|| {
            ShellRunError::Failed(
                "LOORS_ISOLATED_WORKSPACE is required for isolated workflow shell nodes".into(),
            )
        })?;
        let configured = std::path::PathBuf::from(configured);
        if !configured.is_absolute() {
            return Err(ShellRunError::Failed(
                "LOORS_ISOLATED_WORKSPACE must be absolute".into(),
            ));
        }
        let allowed = configured
            .canonicalize()
            .map_err(|_| ShellRunError::Failed("Invalid operator-authorized workspace".into()))?;
        isolated_workflow_workspace(&root, &allowed).map_err(ShellRunError::Failed)?;
    }
    let mut cmd =
        crate::tools::commands::shell_command(&root, command_str).map_err(ShellRunError::Failed)?;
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
    }
    .map_err(|e| ShellRunError::Failed(format!("Workflow command failed: {e}")))?;
    if cancel.load(Ordering::SeqCst) {
        return Err(ShellRunError::Cancelled);
    }
    let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    // Keep event output bounded as well as the captured process output.
    for (stream, text) in [
        (LogStreamKind::Stdout, &stdout),
        (LogStreamKind::Stderr, &stderr),
    ] {
        for line in text.lines().take(256) {
            on_line(stream.clone(), truncate(line, 2048));
        }
        if text.lines().nth(256).is_some() {
            on_line(stream, "[Further lines omitted from workflow log]".into());
        }
    }
    Ok((result.status.code().unwrap_or(-1), stdout, stderr))
}

// In isolated mode, only audited node kinds may run. Agent and LLM Judge nodes
// are admitted with strict workspace containment and audited tool filtering.
#[cfg(test)]
#[test]
fn isolated_workflow_policy_rejects_unreviewed_nodes_and_workspace_escape() {
    for kind in [
        "custom",
        "http_request",
        "database",
        "email",
        "git_checkpoint",
        "human_gate",
        "notify",
        "parallel_fanout",
        "subgraph",
        "swarm",
        "memory_file",
        "mcp_server",
        "skill",
        "knowledge_rag",
        "unknown",
    ] {
        assert!(
            !isolated_workflow_node_allowed(kind),
            "should reject {kind}"
        );
    }
    for kind in [
        "shell",
        "data_transform",
        "local_model",
        "agent",
        "llm_judge",
        "llm_dispatcher",
    ] {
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
    assert!(validate_outbound_http_url("http://127.0.0.1:8080/ok", true)
        .await
        .is_ok());
    assert!(validate_outbound_http_url("https://93.184.216.34/", false)
        .await
        .is_ok());
}

pub async fn capture_git_diff(workspace: &str) -> String {
    // Outside a repository git prints its usage text; that is noise, not a diff.
    if run_git(workspace, &["rev-parse", "--is-inside-work-tree"])
        .await
        .trim()
        != "true"
    {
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
        std::env::current_dir().map_err(|e| format!("Could not read the current directory: {e}"))?
    } else {
        std::path::PathBuf::from(workspace)
    };
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err("Memory File only accepts relative paths inside the workspace.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err(
                "Path rejected: leaving the workspace with '..' is not allowed.".to_string(),
            );
        }
    }
    Ok(base.join(rel_path))
}

fn judge_unavailable(reason: &str) -> NodeStepOutcome {
    NodeStepOutcome::Finish(
        RunOutcomeKind::Failed,
        format!("Evaluation unavailable: {reason}."),
    )
}

struct DispatcherRoute {
    id: String,
    label: String,
    description: String,
}

fn email_port(node: &GraphNode, key: &str, default: u16) -> Result<u16, String> {
    let port = config_u64(node, key, u64::from(default));
    u16::try_from(port)
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| format!("{key}: port out of range"))
}

/// Email channel of a Human Gate: needs recipients plus SMTP (send) and IMAP (read replies).
fn gate_email_config(node: &GraphNode) -> Option<super::gate_channels::EmailGateConfig> {
    let get = |key: &str| {
        expand_env_vars(&config_str(node, key, ""))
            .trim()
            .to_string()
    };
    let to = parse_email_list(&get("emailTo"));
    let smtp_host = get("emailSmtpHost");
    let imap_host = get("emailImapHost");
    if to.is_empty() || smtp_host.is_empty() || imap_host.is_empty() {
        return None;
    }
    let smtp_user = get("emailSmtpUser");
    let smtp_password = expand_env_vars(&config_str(node, "emailSmtpPassword", ""));
    let imap_user = Some(get("emailImapUser"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_user.clone());
    let imap_password = Some(expand_env_vars(&config_str(node, "emailImapPassword", "")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_password.clone());
    let port = |key: &str, default: u16| {
        u16::try_from(config_u64(node, key, u64::from(default)))
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(default)
    };
    let from = Some(get("emailFrom"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| smtp_user.clone());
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
            tls: node
                .data
                .config
                .get("emailImapTls")
                .and_then(Value::as_bool)
                .unwrap_or(true),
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
            let ty = map
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let raw = match map.get("value") {
                Some(Value::String(s)) => ctx.render_template(s),
                Some(Value::Null) | None => return Ok(Value::Null),
                Some(other) => other.to_string(),
            };
            let text = raw.trim();
            let bad =
                |what: &str| format!("Parameter {label}: «{}» is not {what}.", truncate(text, 40));
            match ty.as_str() {
                "int" | "integer" => text
                    .parse::<i64>()
                    .map(Value::from)
                    .map_err(|_| bad("un entero")),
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
        "custom" | "custom_node" | "json_validator" | "verifier" | "research_state"
        | "parallel_map" | "kernel" | "knowledge_ingest" => Some(ctx.last_custom_output.clone()),
        "for_each" => Some(ctx.current_item.clone()),
        "git_checkpoint"
            if !matches!(
                config_str(node, "mode", "diff").as_str(),
                "delivery_branch" | "delivery_publish"
            ) =>
        {
            Some(ctx.last_git_diff.clone())
        }
        _ => None,
    };
    if let Some(v) = val {
        ctx.node_outputs.insert(node.id.clone(), v.clone());
        ctx.node_outputs.insert(node.data.title.clone(), v);
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max).collect();
        format!("{prefix}…")
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stagnation_node_tests {
    use super::*;
    use crate::engine::research_store::{campaign_dir, Kind, Store};
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        }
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

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            graph,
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

    fn graph(ws: &Path, scores: &[f64], wire_stalled: bool) -> WorkflowGraph {
        let store = Store::new(campaign_dir(ws.to_str().unwrap(), "stall", "stall"));
        for (i, value) in scores.iter().enumerate() {
            let mut data = serde_json::Map::new();
            data.insert("value".into(), json!(value));
            store
                .upsert(Kind::Score, &format!("check#{i}"), "test", data)
                .unwrap();
        }
        let mut edges = vec![
            edge("in", "exec", "guard"),
            edge("guard", "exhausted", "limit"),
        ];
        if wire_stalled {
            edges.push(edge("guard", "stalled", "stuck"));
        }
        WorkflowGraph {
            name: "stall".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws, "prompt": "go", "researchCampaign": "stall"}),
                ),
                node(
                    "guard",
                    "loop_guard",
                    json!({"maxIterations": 1, "stagnationWindow": 2, "minImprovement": 0.0}),
                ),
                node(
                    "stuck",
                    "output",
                    json!({"labelTemplate": "stalled: {{judge_reason}}"}),
                ),
                node("limit", "output", json!({"label": "limit reached"})),
            ],
            edges,
        }
    }

    #[tokio::test]
    async fn a_plateau_leaves_by_stalled_and_progress_does_not() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) =
            run(graph(ws.path(), &[0.2, 0.6, 0.6, 0.5], true), "stall-1").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(
            summary.starts_with("stalled: No progress in the last 2 scores"),
            "{summary}"
        );

        let other = tempfile::tempdir().unwrap();
        let (_, summary) = run(graph(other.path(), &[0.2, 0.3, 0.9, 0.95], true), "stall-2").await;
        assert!(
            summary.starts_with("limit reached"),
            "scores were still improving, so the usual limit applies: {summary}"
        );
    }

    #[tokio::test]
    async fn without_a_stalled_edge_the_run_ends_as_exhausted() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) =
            run(graph(ws.path(), &[0.5, 0.5, 0.5, 0.5], false), "stall-3").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Exhausted),
            "{outcome:?} {summary}"
        );
        assert!(summary.contains("Loop Guard stalled"), "{summary}");
    }
}
