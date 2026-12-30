//! The state of one agent turn, shared by the steps of its loop.

use super::command_tracking::{RejectedCommands, TurnCommandVerification};
use super::permissions::AgentWorkMode;
use super::plan::ExecutionState;
use super::tool_catalog;
use super::types::{AgentChatEvent, AgentChatState, AgentToolCallRecord, AgentTurnState};
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::ChatMessage;
use crate::knowledge::KnowledgeIndex;
use crate::mcp::McpSession;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(super) struct TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    /// The language of the native confirmation of an isolated run, which only Windows shows.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) spanish: bool,
    pub(super) adaptive_tools: bool,
    pub(super) bounded_context: bool,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) command_verification: TurnCommandVerification,
    pub(super) context_size: u32,
    pub(super) desktop_broker: bool,
    pub(super) dir: PathBuf,
    pub(super) effective_compact_budget: u32,
    pub(super) emit: F,
    pub(super) execution: ExecutionState,
    pub(super) final_summary: String,
    pub(super) has_mmproj: bool,
    pub(super) has_workspace: bool,
    pub(super) is_cloud: bool,
    pub(super) llama: &'a LlamaCppManager,
    pub(super) llm_messages: Vec<ChatMessage>,
    pub(super) max_steps: usize,
    pub(super) mcp_sessions: Vec<McpSession>,
    pub(super) mcp_tool_routes: HashMap<String, (usize, String)>,
    pub(super) original_request_id: Option<String>,
    // Only the Windows isolated-command path reads it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) owner_state: &'a AgentChatState,
    pub(super) port: Option<u16>,
    pub(super) profile: crate::inference::ModelTuningProfile,
    pub(super) rag_index: Option<KnowledgeIndex>,
    pub(super) state: &'a AgentTurnState,
    pub(super) strict_isolation: bool,
    pub(super) tool_catalog: tool_catalog::ToolCatalog,
    pub(super) trimmed_prompt: String,
    pub(super) work_mode: AgentWorkMode,
    pub(super) so_far: TurnProgress,
}

/// What has happened in a turn up to now. It starts empty.
#[derive(Default)]
pub(super) struct TurnProgress {
    /// Answers that ran out of tokens with no output (a reasoning loop), tried again with less
    /// reasoning and a firmer repeat penalty.
    pub(super) degenerate_retries: u32,
    pub(super) failed_commands: HashSet<(Option<String>, String)>,
    pub(super) streamed_downloads: HashMap<String, u32>,
    /// The turn has run something isolated, so it never falls back to host tools. Only Windows
    /// sets this one and the next.
    pub(super) isolated_command_selected: bool,
    pub(super) isolated_review_pending: bool,
    pub(super) last_call_sig: String,
    pub(super) observed_results: HashMap<u64, usize>,
    /// Plan mode presented its plan: the turn ends after this round.
    pub(super) plan_presented: bool,
    /// Results of this round's reads, run together before the calls are taken one by one.
    pub(super) prefetched: HashMap<String, (String, AgentToolCallRecord)>,
    pub(super) rejected_commands: RejectedCommands,
    pub(super) rejected_tool_recoveries: usize,
    pub(super) repeat_count: u32,
    pub(super) replans: usize,
    /// Steps repeated this turn after the connection to the model failed.
    pub(super) transient_retries: u32,
    pub(super) retried_tool_summary: bool,
    pub(super) stagnant: bool,
    /// A file was changed and nothing has run successfully since.
    pub(super) unchecked_edits: bool,
    pub(super) used_chars: usize,
    /// The model was reminded once to run what it changed.
    pub(super) verify_reminded: bool,
    /// The model was told that this is its last round.
    pub(super) wrapping_up: bool,
    /// A stricter threshold than the budget, once the tokenizer counted more than was estimated.
    /// It stays for the turn: a new one at each step would move the beginning of the prompt.
    pub(super) tightened_budget: Option<u32>,
}

/// Outcome of a loop phase that may end or skip the current iteration.
pub(super) enum StepFlow<T> {
    Next(T),
    Continue,
    Break,
}
