//! What the app knows about the runs in progress: gates, live instructions, last results.

use super::*;

/// The human gates of a run that wait for an answer, by request id. Parallel branches share their
/// run's, so several can wait at once.
pub type OpenGates = Arc<Mutex<HashMap<String, oneshot::Sender<HumanDecision>>>>;
pub type EventEmitter = Arc<dyn Fn(EngineEvent) + Send + Sync>;

pub(in crate::engine) type LiveQueue = Arc<Mutex<Vec<String>>>;
pub(in crate::engine) static LIVE_INSTRUCTIONS: OnceLock<Mutex<HashMap<String, LiveQueue>>> =
    OnceLock::new();

/// Outcome message of an agent whose final answer was cut off; routed to its `error` edge when it has one.
pub(in crate::engine) const AGENT_SYNTHESIS_TRUNCATED: &str = "Final synthesis truncated.";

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

#[derive(Clone, Default)]
pub(in crate::engine) struct LastRunSnapshot {
    pub(in crate::engine) workspace: String,
    pub(in crate::engine) node_outputs: HashMap<String, String>,
    pub(in crate::engine) last_agent_output: String,
    pub(in crate::engine) last_stdout: String,
    pub(in crate::engine) last_stderr: String,
    pub(in crate::engine) last_custom_output: String,
    pub(in crate::engine) last_http_response: String,
    pub(in crate::engine) last_http_status: Option<u16>,
    pub(in crate::engine) last_swarm_output: String,
    pub(in crate::engine) last_swarm_board: String,
    pub(in crate::engine) branch_results: Vec<BranchSummary>,
    /// The prompt each step had when it started.
    pub(in crate::engine) prompts: HashMap<String, String>,
    pub(in crate::engine) last_db_result: String,
    pub(in crate::engine) last_db_row_count: usize,
    pub(in crate::engine) last_gate_code: String,
    pub(in crate::engine) last_gate_request_id: String,
    pub(in crate::engine) last_gate_recipients: String,
    pub(in crate::engine) last_gate_sent_at: String,
    pub(in crate::engine) last_gate_outcome: String,
    pub(in crate::engine) last_gate_channel: String,
    pub(in crate::engine) last_gate_decided_by: String,
    pub(in crate::engine) last_gate_feedback: String,
    pub(in crate::engine) last_gate_data: String,
    pub(in crate::engine) last_gate_diff: String,
    pub(in crate::engine) last_memory: String,
    pub(in crate::engine) last_rag_context: String,
    pub(in crate::engine) last_git_diff: String,
    pub(in crate::engine) last_judge_reason: String,
    pub(in crate::engine) last_dispatch_route: String,
    pub(in crate::engine) last_dispatch_reason: String,
    pub(in crate::engine) last_email_output: String,
    pub(in crate::engine) last_email_from: String,
    pub(in crate::engine) last_email_subject: String,
    pub(in crate::engine) last_email_message_id: String,
    pub(in crate::engine) last_email_attachments: String,
    pub(in crate::engine) last_exit_code: Option<i32>,
    pub(in crate::engine) last_verdict: String,
    pub(in crate::engine) current_item: String,
    pub(in crate::engine) current_item_index: usize,
    pub(in crate::engine) current_item_total: usize,
}

impl LastRunSnapshot {
    pub(in crate::engine) fn from_ctx(ctx: &ExecutionContext) -> Self {
        Self {
            workspace: ctx.workspace.clone(),
            node_outputs: ctx.node_outputs.clone(),
            last_agent_output: ctx.last_agent_output.clone(),
            last_stdout: ctx.last_stdout.clone(),
            last_stderr: ctx.last_stderr.clone(),
            last_custom_output: ctx.last_custom_output.clone(),
            last_http_response: ctx.last_http_response.clone(),
            last_http_status: ctx.last_http_status,
            last_swarm_output: ctx.last_swarm_output.clone(),
            last_swarm_board: ctx.last_swarm_board.clone(),
            branch_results: ctx.branch_results.clone(),
            prompts: HashMap::new(),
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

    /// What a parallel branch knows when it starts: everything so far, except the answers and
    /// verdicts that would pass for its own.
    pub(in crate::engine) fn for_branch(ctx: &ExecutionContext, workspace: &str) -> Self {
        Self {
            workspace: workspace.to_string(),
            last_agent_output: String::new(),
            last_stdout: String::new(),
            last_stderr: String::new(),
            last_custom_output: String::new(),
            last_judge_reason: String::new(),
            last_exit_code: None,
            last_verdict: String::new(),
            branch_results: Vec::new(),
            ..Self::from_ctx(ctx)
        }
    }

    pub(in crate::engine) fn hydrate_into(&self, ctx: &mut ExecutionContext) {
        ctx.workspace = self.workspace.clone();
        ctx.node_outputs = self.node_outputs.clone();
        ctx.last_agent_output = self.last_agent_output.clone();
        ctx.last_stdout = self.last_stdout.clone();
        ctx.last_stderr = self.last_stderr.clone();
        ctx.last_custom_output = self.last_custom_output.clone();
        ctx.last_http_response = self.last_http_response.clone();
        ctx.last_http_status = self.last_http_status;
        ctx.last_swarm_output = self.last_swarm_output.clone();
        ctx.last_swarm_board = self.last_swarm_board.clone();
        ctx.branch_results = self.branch_results.clone();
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
