//! Defines the state and control flow of an agent turn.

use super::*;

pub(super) struct TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    pub(super) _spanish: bool,
    pub(super) adaptive_tools: bool,
    pub(super) attempts: Attempts,
    pub(super) binary_path: String,
    pub(super) bounded_context: bool,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) check: WorkCheckState,
    pub(super) command_verification: TurnCommandVerification,
    pub(super) context_size: u32,
    pub(super) crew: Crew<'a>,
    pub(super) degenerate_retries: u32,
    pub(super) desktop_broker: bool,
    pub(super) dir: PathBuf,
    pub(super) effective_compact_budget: u32,
    pub(super) emit: Arc<F>,
    pub(super) execution: ExecutionState,
    pub(super) failed_commands: HashSet<(Option<String>, String)>,
    pub(super) streamed_downloads: HashMap<String, u32>,
    pub(super) final_summary: String,
    /// The files that the project's formatter has left as they are now.
    pub(super) formatted: HashMap<PathBuf, String>,
    pub(super) has_mmproj: bool,
    pub(super) has_workspace: bool,
    /// Read when the first tool is about to run.
    pub(super) hooks: Option<Hooks>,
    pub(super) is_cloud: bool,
    pub(super) isolated_command_selected: bool,
    pub(super) isolated_review_pending: bool,
    pub(super) last_call_sig: String,
    pub(super) llama: &'a LlamaCppManager,
    pub(super) llm_messages: Vec<ChatMessage>,
    pub(super) max_steps: usize,
    pub(super) mcp_sessions: Vec<McpSession>,
    pub(super) mcp_tool_routes: HashMap<String, (usize, String)>,
    pub(super) observed_results: HashMap<u64, usize>,
    pub(super) original_request_id: Option<String>,
    // Only the Windows isolated-command path reads it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) owner_state: &'a AgentChatState,
    /// Plan mode presented its plan: the turn ends after this round.
    pub(super) plan_presented: bool,
    pub(super) port: Option<u16>,
    /// Results of this round's reads, run together before the calls are taken one by one.
    pub(super) prefetched: HashMap<String, (String, AgentToolCallRecord)>,
    pub(super) profile: crate::inference::ModelTuningProfile,
    pub(super) rag_index: Option<KnowledgeIndex>,
    pub(super) rejected_commands: RejectedCommands,
    pub(super) rejected_tool_recoveries: usize,
    pub(super) repeat_count: u32,
    pub(super) replans: usize,
    /// Steps repeated this turn after the connection to the model failed.
    pub(super) transient_retries: u32,
    pub(super) retried_tool_summary: bool,
    pub(super) stagnant: bool,
    /// The files taken from a worker by the call under way, each as an edit of its own.
    pub(super) taken_edits: Vec<AgentToolCallRecord>,
    pub(super) state: &'a AgentTurnState,
    pub(super) strict_isolation: bool,
    pub(super) tool_catalog: tool_catalog::ToolCatalog,
    pub(super) trimmed_prompt: String,
    /// A file was changed and nothing has run successfully since.
    pub(super) unchecked_edits: bool,
    pub(super) used_chars: usize,
    /// The model was reminded once to run what it changed.
    pub(super) verify_reminded: bool,
    pub(super) work_mode: AgentWorkMode,
    /// The model was told that this is its last round.
    pub(super) wrapping_up: bool,
    /// The request being worked on, as it is without a digest before it, and its place.
    pub(super) request: ChatMessage,
    pub(super) request_at: usize,
    /// What took the place of the beginning of the conversation.
    pub(super) digest: Option<String>,
    /// The state of the turn that the model was last told.
    pub(super) turn_state_said: String,
    /// Tokens of the last request: estimated here, and as they are taken to be.
    pub(super) last_request: (usize, usize),
    /// Tokens of the last answered request: estimated here, and counted by its provider.
    pub(super) counted_request: Option<(usize, usize)>,
    /// The model already said once that the conversation did not fit.
    pub(super) overflowed: bool,
    pub(super) beginning: conversation::Beginning,
}

/// Outcome of a loop phase that may end or skip the current iteration.
pub(super) enum StepFlow<T> {
    Next(T),
    Continue,
    Break,
}
