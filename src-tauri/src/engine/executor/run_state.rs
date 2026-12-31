//! What the app knows about the runs in progress: gates, live instructions, last results.

use super::NodeStepOutcome;
use crate::engine::types::{
    BranchSummary, CurrentItem, EngineEvent, ExecutionContext, HumanDecision, LastOutputs,
    RunOutcomeKind, WorkflowGraph,
};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;

/// The human gates of a run that wait for an answer, by request id. Parallel branches share their
/// run's, so several can wait at once.
pub type OpenGates = Arc<Mutex<HashMap<String, oneshot::Sender<HumanDecision>>>>;
pub type EventEmitter = Arc<dyn Fn(EngineEvent) + Send + Sync>;

pub(in crate::engine) type LiveQueue = Arc<Mutex<Vec<String>>>;
pub(in crate::engine) static LIVE_INSTRUCTIONS: OnceLock<Mutex<HashMap<String, LiveQueue>>> =
    OnceLock::new();

/// Outcome message of an agent whose final answer was cut off; routed to its `error` edge when it has one.
pub(in crate::engine) const AGENT_SYNTHESIS_TRUNCATED: &str = "Final synthesis truncated.";
/// Outcome message of an agent that kept answering nothing; routed like the one above.
pub(in crate::engine) const AGENT_NO_ANSWER: &str =
    "The agent exhausted its retries without a complete response.";

pub(in crate::engine) fn live_instructions_queue() -> &'static Mutex<HashMap<String, LiveQueue>> {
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

pub(in crate::engine) fn drain_live_instructions(run_id: &str) -> Vec<String> {
    live_instructions_queue()
        .lock()
        .ok()
        .and_then(|queues| queues.get(run_id).cloned())
        .and_then(|queue| queue.lock().ok().map(|mut q| std::mem::take(&mut *q)))
        .unwrap_or_default()
}

pub(in crate::engine) struct LiveQueueGuard(pub(in crate::engine) String);
impl Drop for LiveQueueGuard {
    fn drop(&mut self) {
        if let Ok(mut queues) = live_instructions_queue().lock() {
            queues.remove(&self.0);
        }
    }
}

pub(in crate::engine) struct ActiveRun {
    pub(in crate::engine) cancel: Arc<AtomicBool>,
    pub(in crate::engine) open_gates: OpenGates,
}

pub(in crate::engine) type ResumeSlot = Arc<Mutex<Option<LastRunSnapshot>>>;
pub(in crate::engine) struct ResumeEntry {
    pub(in crate::engine) fingerprint: [u8; 32],
    pub(in crate::engine) created: std::time::Instant,
    pub(in crate::engine) slot: ResumeSlot,
}

/// What one run hands to another: a later run in the same tab, a branch or its parent.
#[derive(Clone, Default)]
pub(in crate::engine) struct LastRunSnapshot {
    pub(in crate::engine) workspace: String,
    pub(in crate::engine) node_outputs: HashMap<String, String>,
    pub(in crate::engine) last: LastOutputs,
    pub(in crate::engine) item: CurrentItem,
    pub(in crate::engine) branch_results: Vec<BranchSummary>,
    /// The prompt each step had when it started.
    pub(in crate::engine) prompts: HashMap<String, String>,
}

impl LastRunSnapshot {
    pub(in crate::engine) fn from_ctx(ctx: &ExecutionContext) -> Self {
        Self {
            workspace: ctx.workspace.clone(),
            node_outputs: ctx.node_outputs.clone(),
            last: ctx.last.clone(),
            item: ctx.item.clone(),
            branch_results: ctx.branch_results.clone(),
            prompts: HashMap::new(),
        }
    }

    /// What a parallel branch knows when it starts: everything so far, except the answers and
    /// verdicts that would pass for its own.
    pub(in crate::engine) fn for_branch(ctx: &ExecutionContext, workspace: &str) -> Self {
        Self {
            workspace: workspace.to_string(),
            last: LastOutputs {
                agent_output: String::new(),
                stdout: String::new(),
                stderr: String::new(),
                custom_output: String::new(),
                judge_reason: String::new(),
                exit_code: None,
                verdict: String::new(),
                ..ctx.last.clone()
            },
            branch_results: Vec::new(),
            ..Self::from_ctx(ctx)
        }
    }

    pub(in crate::engine) fn hydrate_into(&self, ctx: &mut ExecutionContext) {
        ctx.workspace.clone_from(&self.workspace);
        ctx.node_outputs.clone_from(&self.node_outputs);
        ctx.last.clone_from(&self.last);
        ctx.item.clone_from(&self.item);
        ctx.branch_results.clone_from(&self.branch_results);
    }
}

/// The run has made all the model calls it was allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine) struct LlmBudgetExhausted;

impl std::fmt::Display for LlmBudgetExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Global model call limit reached.")
    }
}

pub(in crate::engine) struct RunLlmBudget {
    pub(in crate::engine) limit: usize,
    pub(in crate::engine) remaining: Mutex<usize>,
}

tokio::task_local! {
    pub(in crate::engine) static RUN_LLM_BUDGET: Arc<RunLlmBudget>;
}

pub(in crate::engine) fn reserve_run_llm_call() -> Result<(), LlmBudgetExhausted> {
    RUN_LLM_BUDGET
        .try_with(|budget| {
            if budget.limit == 0 {
                return Ok(());
            }
            let mut remaining = budget.remaining.lock().map_err(|_| LlmBudgetExhausted)?;
            *remaining = remaining.checked_sub(1).ok_or(LlmBudgetExhausted)?;
            Ok(())
        })
        .unwrap_or(Ok(()))
}

/// Calls left in the run-wide model call budget; `None` when the run has no such limit
/// (or when called outside a run). Stored in checkpoints so a resumed run keeps its budget.
pub(in crate::engine) fn run_llm_budget_remaining() -> Option<u64> {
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
pub(in crate::engine) fn graph_fingerprint(graph: &WorkflowGraph) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    let value =
        serde_json::to_value(graph).map_err(|_| "Cannot fingerprint workflow".to_string())?;
    Ok(Sha256::digest(
        serde_json::to_vec(&value).map_err(|_| "Cannot fingerprint workflow".to_string())?,
    )
    .into())
}

pub(super) fn reserve_llm_call(ctx: &mut ExecutionContext) -> Result<(), NodeStepOutcome> {
    if ctx.max_llm_calls > 0 && ctx.llm_call_count >= ctx.max_llm_calls {
        return Err(NodeStepOutcome::Finish(
            RunOutcomeKind::Exhausted,
            format!(
                "Run budget reached: {}/{} LLM calls.",
                ctx.llm_call_count, ctx.max_llm_calls
            ),
        ));
    }
    reserve_run_llm_call().map_err(|exhausted| {
        NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, exhausted.to_string())
    })?;
    crate::runstore::check_budgets()
        .map_err(|message| NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message))?;
    ctx.llm_call_count += 1;
    Ok(())
}

pub(in crate::engine) fn format_duration_ms(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}
