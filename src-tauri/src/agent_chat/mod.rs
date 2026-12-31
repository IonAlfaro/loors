//! Agent Mode conversations, permissions, tools, and turn lifecycle.

mod compaction;
pub(crate) mod context;
mod conversation;
mod loop_inference;
mod loop_steps;
mod no_tools;
#[cfg(any(test, windows, target_os = "macos", target_os = "linux"))]
mod storage_crypto;
mod tool_call;
mod tool_round;
use self::tool_call::*;
mod tool_catalog;
mod tool_handlers;
mod turn_loop;
mod turn_setup;
#[cfg(test)]
mod turn_tests;
mod work_check;
use self::tool_handlers::*;
use self::turn_loop::*;
use self::turn_setup::*;

mod as_workflow;
mod attempts;
mod checkpoints;
pub(crate) mod command_rules;
mod command_tracking;
mod custom;
mod formatting;
mod helper_model;
mod history;
mod hooks;
#[cfg(any(target_os = "linux", windows))]
mod isolated;
mod permissions;
mod plan;
mod rewind;
mod session_storage;
mod side_command;
mod subagent;
mod tool_safety;
mod types;
mod workers;
mod workspace_memory;
pub use self::as_workflow::workflow_of_session;
#[cfg(feature = "desktop")]
pub use self::as_workflow::SessionWorkflow;
use self::attempts::Attempts;
pub use self::checkpoints::*;
use self::command_tracking::*;
use self::compaction::turn_compact_budget;
pub use self::compaction::HistoryDigest;
pub use self::custom::list_commands;
#[cfg(feature = "desktop")]
pub use self::custom::CommandSummary;
use self::formatting::take_in_change;
use self::helper_model::*;
use self::history::*;
use self::hooks::Hooks;
#[cfg(any(target_os = "linux", windows))]
use self::isolated::*;
pub use self::permissions::*;
use self::plan::*;
pub use self::rewind::*;
pub use self::session_storage::*;
use self::side_command::SideCommand;
use self::subagent::*;
use self::tool_safety::*;
pub use self::types::*;
pub use self::work_check::WorkCheck;
use self::work_check::WorkCheckState;
use self::workers::{crew, dir_of, Crew};
pub use self::workers::{WorkerView, WorksFor};
pub use self::workspace_memory::*;

use crate::inference::context_window::{
    chat_prompt_tokens, chat_tool_bytes, compact_local_agent_messages, compaction_threshold,
    local_compaction_threshold, local_tool_preview,
};
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::parse_inline_tool_calls;
use crate::inference::{resolve_load_config_with_profile, ChatMessage, ChatRequest};
use crate::knowledge::{build_knowledge_tree, build_or_update_index, search_bm25, KnowledgeIndex};
use crate::mcp::{load_saved_mcp_servers, mcp_prefixed_tool_name, McpSession};
use crate::skills::{discover_skills, load_workspace_skill};
use crate::tools::{
    cancel_scheduled_task, capture_file_state, compute_compact_diff,
    execute_tool_result_cancellable, get_bg_task_status, kill_bg_task, list_scheduled_tasks,
    schedule_task, start_bg_task, tool_definitions, ToolResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

#[cfg(test)]
mod session_storage_security_tests;

/// A temp directory that also removes the native revision anchors its sessions created.
#[cfg(test)]
struct TestRoot(tempfile::TempDir);
#[cfg(test)]
impl TestRoot {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
}
#[cfg(test)]
impl Drop for TestRoot {
    fn drop(&mut self) {
        #[cfg(windows)]
        storage_crypto::forget_test_anchors_under(self.0.path());
    }
}
fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// After a response ran out of tokens, retry with less reasoning. Only ever lowers the
/// configured level: unset or unrecognised settings (models without reasoning, cloud
/// defaults) are left exactly as the user configured them.
fn step_down_reasoning(configured: Option<&str>, steps: u32) -> Option<String> {
    const LEVELS: [&str; 4] = ["high", "medium", "low", "off"];
    let Some(level) = crate::inference::normalize_reasoning_effort(configured) else {
        return configured.map(str::to_owned);
    };
    let index = LEVELS
        .iter()
        .position(|l| *l == level)
        .unwrap_or(LEVELS.len() - 1);
    Some(LEVELS[(index + steps as usize).min(LEVELS.len() - 1)].to_owned())
}

fn build_ephemeral_turn_state(
    command_verification: &TurnCommandVerification,
    has_workspace: bool,
    work_mode: AgentWorkMode,
    adaptive_tools: bool,
) -> Result<String, String> {
    let mut out = String::new();
    if !command_verification.unplanned_failed_checks.is_empty() {
        let mut failed: Vec<_> = command_verification
            .unplanned_failed_checks
            .iter()
            .collect();
        failed.sort();
        out.push_str("\n\nUnresolved post-edit commands (data). Repair and rerun the failing check, or report its specific limitation:");
        for command in failed {
            out.push_str(&format!("\n{}", truncate_chars(command, 400)));
        }
    }
    if has_workspace && work_mode == AgentWorkMode::Agent && command_verification.edited {
        out.push_str(
            "\n\nBefore reporting a code fix complete, identify the behavior the change must preserve. Verify both the reported failure and at least one relevant neighboring or unchanged case when possible. Prefer exercising the shared behavior over testing only the examples named in the request. In the final response, distinguish checks you ran from behavior you only inspected or could not verify.",
        );
    }
    if adaptive_tools && !command_verification.pending_before_edit.is_empty() {
        out.push_str("\n\nThe user requested a check before editing. If run_cmd is available, run their exact command promptly to establish the baseline. The tool starts in the workspace and captures both output streams. Do not add directory changes, redirects or exit-code commands.");
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_agent_turn_with_retry<F>(
    llama: &LlamaCppManager,
    binary_path: String,
    state: &AgentChatState,
    mut session: AgentSession,
    user_prompt: String,
    override_ctx: Option<u32>,
    attachments: Vec<String>,
    retry_message_id: Option<String>,
    _spanish: bool,
    emit: F,
) -> Result<AgentSession, String>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    let TurnStart {
        _guard,
        turn,
        strict_isolation,
        desktop_broker,
        isolated_references,
        is_cloud,
        local_api,
        dir,
        work_mode,
        trimmed_prompt,
        resume_requested,
    } = begin_turn_session(
        state,
        &mut session,
        &user_prompt,
        &attachments,
        &retry_message_id,
    )?;
    let cancel = turn.cancel.clone();
    let _owner = crate::inference::model_uses::name_owner(&cancel, "chat", &session.title);
    let bounded_context = !is_cloud || local_api;

    let owner_state = state;
    let state = turn.as_ref();
    let original_request_id = original_request_id(&session, resume_requested);
    let (context_size, has_mmproj, profile, runtime) = resolve_turn_runtime(
        llama,
        binary_path.clone(),
        &session.model_path,
        override_ctx,
        local_api,
        is_cloud,
        &cancel,
    )
    .await?;
    let port = runtime.as_ref().map(|lease| lease.port);
    state.subagent_parallelism.store(
        subagent_parallelism(
            profile.agent_parallelism,
            is_cloud && !local_api,
            port,
            llama,
        )
        .await,
        Ordering::Release,
    );

    let assistant_msg_id = format!(
        "a-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    );
    turn.context_capacity.store(context_size, Ordering::Relaxed);
    *turn
        .reasoning_effort
        .lock()
        .map_err(|_| "Reasoning lock poisoned")? = session.reasoning_effort.clone();
    session
        .messages
        .push(new_assistant_message(assistant_msg_id.clone()));
    // Optional RAG index & Mini-Repo-Map (only when a real project workspace is linked)
    let has_workspace = !session.workspace.trim().is_empty() && session.workspace.trim() != ".";
    let mut rag_index: Option<KnowledgeIndex> = None;
    let mut system_prompt = base_system_prompt(&session, has_workspace, is_cloud);

    let repository_map = append_system_prompt_context(
        &mut system_prompt,
        &session,
        &turn,
        work_mode,
        has_workspace,
        strict_isolation,
        resume_requested,
        bounded_context,
        context_size,
        &isolated_references,
        &mut rag_index,
    )
    .await?;
    let ToolSetup {
        tool_defs,
        mcp_sessions,
        mcp_tool_routes,
    } = prepare_tools(ToolSetupInput {
        session: &session,
        owner_state,
        work_mode,
        has_index: rag_index.is_some(),
        strict_isolation,
        desktop_broker,
        cancel: &cancel,
    })
    .await;
    let max_steps = state.budget.iterations;
    let effective_compact_budget =
        turn_compact_budget(&session, &profile, bounded_context, context_size);
    let adaptive_tools = bounded_context && work_mode == AgentWorkMode::Agent;
    let mut base_system_prompt = system_prompt;
    append_policy_prompt(
        &mut base_system_prompt,
        strict_isolation,
        adaptive_tools,
        work_mode,
    );
    if work_mode == AgentWorkMode::Agent
        && has_workspace
        && !strict_isolation
        && work_check::check_applies(&session)
    {
        base_system_prompt.push_str(work_check::INSTRUCTIONS);
    }

    let command_verification =
        command_verification_for(&session, resume_requested, &trimmed_prompt)?;
    let mut initial_tools: Vec<&str> = initial_tool_names(&command_verification);
    let History {
        llm_messages,
        request,
        beginning,
        mut conversation,
    } = turn_history(
        &session,
        base_system_prompt,
        &repository_map,
        &tool_defs,
        HistoryLimits {
            bounded_context,
            context_size,
            strict_isolation,
            has_mmproj,
        },
        &isolated_references,
    )
    .await;
    let shown = conversation
        .as_mut()
        .map(|c| std::mem::take(&mut c.visible_tools))
        .unwrap_or_default();
    initial_tools.extend(shown.iter().map(String::as_str));
    let digest = match &conversation {
        Some(conversation) => conversation.digest.clone(),
        None => session
            .digest
            .as_ref()
            .filter(|_| covered_by_digest(&session) > 0)
            .map(|digest| digest.text.clone()),
    };
    let tool_catalog = tool_catalog::ToolCatalog::new(tool_defs, adaptive_tools, &initial_tools);
    let execution = ExecutionState::new(max_steps);
    let final_summary =
        format!("Iteration budget exhausted ({max_steps}); work may be incomplete. Send a follow-up to continue, or raise the limit in the conversation settings under \"Agent limits\".");

    let request_at = llm_messages.len() - 1;
    let at_once = state.subagent_parallelism.load(Ordering::Acquire);
    let (crew, workers) = crew(override_ctx, at_once);
    let mut lp = TurnLoop {
        prefetched: HashMap::new(),
        transient_retries: 0,
        _spanish,
        adaptive_tools,
        attempts: Attempts::of(&session, work_mode),
        bounded_context,
        cancel,
        check: WorkCheckState::default(),
        command_verification,
        context_size,
        crew,
        // A response that ran out of tokens without output (reasoning loop) is retried with
        // less reasoning and a firmer repeat penalty.
        degenerate_retries: 0,
        desktop_broker,
        dir,
        effective_compact_budget,
        emit: Arc::new(emit),
        execution,
        failed_commands: HashSet::new(),
        streamed_downloads: HashMap::new(),
        final_summary,
        formatted: HashMap::new(),
        has_mmproj,
        has_workspace,
        hooks: None,
        is_cloud,
        // Once the isolated execution boundary is selected, the turn never falls back to host
        // tools. Only the Windows isolated-execution path sets these two.
        isolated_command_selected: false,
        isolated_review_pending: false,
        last_call_sig: String::new(),
        llama,
        llm_messages,
        max_steps,
        mcp_sessions,
        mcp_tool_routes,
        observed_results: HashMap::new(),
        original_request_id,
        owner_state,
        plan_presented: false,
        port,
        profile,
        unchecked_edits: false,
        verify_reminded: false,
        rag_index,
        rejected_commands: RejectedCommands::default(),
        rejected_tool_recoveries: 0,
        repeat_count: 0,
        replans: 0,
        retried_tool_summary: false,
        stagnant: false,
        taken_edits: Vec::new(),
        state,
        strict_isolation,
        tool_catalog,
        trimmed_prompt,
        used_chars: 0,
        work_mode,
        wrapping_up: false,
        request,
        request_at,
        digest,
        turn_state_said: conversation
            .map(|conversation| conversation.turn_state_said)
            .unwrap_or_default(),
        last_request: (0, 0),
        counted_request: None,
        overflowed: false,
        beginning,
        binary_path,
    };
    lp.remember_start(&session);
    let work = lp.run_rounds(&assistant_msg_id, &mut session);
    tokio::select! {
        biased;
        ended = work => ended?,
        // It never ends by itself: it is what the workers run in.
        () = workers => {}
    }
    // Whatever arrives from now on is a turn of its own; the UI keeps undelivered messages
    // in its queue.
    lp.state.close_steering();

    lp.conclude(&mut session)?;

    Ok(session)
}

/// How many subagents run at once. A fixed slot count from the model's profile wins; the
/// automatic setting follows what the loaded runtime decodes concurrently, and a hosted
/// cloud model takes a few at a time (a local OpenAI-compatible server, one).
async fn subagent_parallelism(
    configured: u32,
    is_cloud: bool,
    port: Option<u16>,
    llama: &LlamaCppManager,
) -> usize {
    let n = match (configured, is_cloud, port) {
        (n, _, _) if n > 0 => n,
        (_, true, None) => 3,
        (_, false, Some(port)) => llama.concurrent_requests(port).await,
        _ => 1,
    };
    n.clamp(1, 4) as usize
}

/// Tools offered from the first step even when the catalog is adaptive.
fn initial_tool_names(verification: &TurnCommandVerification) -> Vec<&'static str> {
    let mut tools = Vec::new();
    if !verification.pending_before_edit.is_empty() {
        tools.push("run_cmd");
    }
    tools
}

/// Keeps the turn registered for as long as it is alive and removes it on drop.
struct TurnGuard<'a>(&'a AgentChatState, String);

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut turns) = self.0.turns.lock() {
            if let Some(turn) = turns.remove(&self.1) {
                // A turn dropped halfway stops what it had started.
                turn.cancel.store(true, Ordering::SeqCst);
            }
        }
    }
}

/// What the first phase of a turn decides before any model is loaded.
struct TurnStart<'a> {
    _guard: TurnGuard<'a>,
    turn: Arc<types::AgentTurnState>,
    strict_isolation: bool,
    desktop_broker: bool,
    isolated_references: HashMap<String, String>,
    is_cloud: bool,
    local_api: bool,
    dir: PathBuf,
    work_mode: AgentWorkMode,
    trimmed_prompt: String,
    resume_requested: bool,
}

/// Validates the request, registers the turn, applies retry/resume and saves the user message.
fn begin_turn_session<'a>(
    state: &'a AgentChatState,
    session: &mut AgentSession,
    user_prompt: &str,
    attachments: &[String],
    retry_message_id: &Option<String>,
) -> Result<TurnStart<'a>, String> {
    validate_isolated_request(session, attachments)?;
    let strict_isolation = crate::tools::commands::isolated_tools_required();
    #[cfg(windows)]
    let desktop_broker = state.desktop_isolated_enabled;
    #[cfg(not(windows))]
    let desktop_broker = false;
    #[cfg(target_os = "linux")]
    let isolated_references: HashMap<String, String> = if strict_isolation {
        let mut selected = session.pinned_files.clone();
        selected.extend(attachments.iter().cloned());
        load_isolated_text_references(&session.workspace, &selected)?
    } else {
        HashMap::new()
    };
    #[cfg(not(target_os = "linux"))]
    let isolated_references: HashMap<String, String> = HashMap::new();
    let budget = HarnessBudget::resolve(session.agent_limits.unwrap_or_default());
    let turn = state.begin_turn(&session.id, budget)?;
    let _guard = TurnGuard(state, session.id.clone());
    check_history_is_current(session, retry_message_id)?;
    let is_cloud = crate::inference::cloud::is_cloud_model(&session.model_path);
    let local_api = crate::inference::cloud::is_local_api_model(&session.model_path);
    let dir = dir_of(session);
    let (work_mode, prompt_body) = AgentWorkMode::from_prompt(user_prompt.trim());
    let trimmed_prompt = prompt_body.to_string();
    if let Some(ref id) = retry_message_id {
        prepare_retry(session, id, &trimmed_prompt, attachments)?;
    }
    // Resume is explicit: unrelated requests must not inherit an old plan.
    let approve_requested =
        work_mode == AgentWorkMode::Agent && is_approve_command(&trimmed_prompt);
    let resume_requested = work_mode == AgentWorkMode::Agent && is_resume_command(&trimmed_prompt);
    if resume_requested {
        restore_resume_checkpoint(session, &turn, approve_requested)?;
        if trimmed_prompt.eq_ignore_ascii_case("/approve auto") {
            // "Approve and let it edit": file edits stop asking for the rest of the session,
            // as if the user had chosen "always allow" on the first one.
            for tool in ["write_file", "edit_file"] {
                if !session.allowed_session_tools.iter().any(|t| t == tool) {
                    session.allowed_session_tools.push(tool.to_owned());
                }
            }
        }
    } else {
        session.execution_checkpoint = None;
    }
    session.rewound = None;

    if retry_message_id.is_none() && (!trimmed_prompt.is_empty() || !attachments.is_empty()) {
        let expanded = custom::expand_command(&session.workspace, &trimmed_prompt);
        append_user_message(session, &trimmed_prompt, expanded, attachments);
    }

    session.updated_at = now_epoch_secs();
    save_session_in(&dir, session)?;
    Ok(TurnStart {
        _guard,
        turn,
        strict_isolation,
        desktop_broker,
        isolated_references,
        is_cloud,
        local_api,
        dir,
        work_mode,
        trimmed_prompt,
        resume_requested,
    })
}

/// What `prepare_tools` needs to decide which tools the turn is offered.
struct ToolSetupInput<'a> {
    session: &'a AgentSession,
    owner_state: &'a AgentChatState,
    work_mode: AgentWorkMode,
    has_index: bool,
    strict_isolation: bool,
    desktop_broker: bool,
    cancel: &'a Arc<AtomicBool>,
}

/// The tools offered to the model and the MCP servers that back some of them.
struct ToolSetup {
    tool_defs: Vec<Value>,
    mcp_sessions: Vec<McpSession>,
    mcp_tool_routes: std::collections::HashMap<String, (usize, String)>,
}

/// Builds the tool definitions, connects the enabled MCP servers and drops what the work mode
/// or isolation policy does not allow.
async fn prepare_tools(input: ToolSetupInput<'_>) -> ToolSetup {
    let ToolSetupInput {
        session,
        owner_state,
        work_mode,
        has_index,
        strict_isolation,
        desktop_broker,
        cancel,
    } = input;
    let mut tool_defs = build_agent_tool_definitions(session, owner_state, work_mode, has_index);

    // Connect enabled global MCP servers and expose their tools directly to Agent Mode
    let mut mcp_sessions: Vec<McpSession> = Vec::new();
    let mut mcp_tool_routes: std::collections::HashMap<String, (usize, String)> =
        std::collections::HashMap::new();
    // Connecting a server can itself spawn a host executable. Do not
    // connect first and filter its advertised tools afterwards.
    let use_mcp = !strict_isolation
        && work_mode == AgentWorkMode::Agent
        && session.permission_mode != PermissionMode::ReadOnly
        && session.works_for.is_none();
    if use_mcp {
        connect_mcp_servers(
            session,
            cancel,
            &mut tool_defs,
            &mut mcp_sessions,
            &mut mcp_tool_routes,
        )
        .await;
    }
    tool_defs.retain(|tool| {
        tool["function"]["name"].as_str().is_some_and(|name| {
            work_mode.allows_tool(name)
                && workers::allowed_for(session, name)
                && (!strict_isolation || isolated_agent_tool_allowed(name, desktop_broker))
        })
    });
    ToolSetup {
        tool_defs,
        mcp_sessions,
        mcp_tool_routes,
    }
}

#[cfg(test)]
mod command_evidence_tests;
mod tool_dispatch;
use tool_dispatch::{dispatch_agent_tool, run_single_tool};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod e2e_new_tools_tests;

#[cfg(test)]
mod explicit_approval_security_tests {
    use super::*;
    #[test]
    fn critical_tools_cannot_be_automatically_approved() {
        for name in [
            "run_cmd",
            "docker_exec",
            "sql_query",
            "delete_file",
            "mcp__example",
            "browser_action",
            "schedule_task",
        ] {
            assert!(requires_explicit_approval(name));
        }
        assert!(!requires_explicit_approval("read_file"));
    }
}

#[cfg(test)]
mod tool_result_bounds_tests {
    use super::{tool_result_for_model, tool_result_limit};

    #[test]
    fn keeps_short_results_and_both_ends_of_long_ones() {
        assert_eq!(tool_result_for_model("ok", 100), "ok");
        let output = format!("HEAD{}FAIL parser test", "x".repeat(10_000));
        let bounded = tool_result_for_model(&output, 1_000);
        assert!(bounded.starts_with("HEAD"));
        assert!(
            bounded.ends_with("FAIL parser test"),
            "test failures at the end must survive"
        );
        assert!(bounded.contains("characters omitted"));
        assert!(bounded.chars().count() < 1_100);
        // Multibyte text is cut on character boundaries.
        let accented = "á".repeat(5_000);
        assert!(tool_result_for_model(&accented, 100).starts_with('á'));
    }

    #[test]
    fn limit_scales_with_context() {
        assert_eq!(tool_result_limit(0), 16_000);
        assert_eq!(tool_result_limit(8_192), 6_000);
        assert_eq!(tool_result_limit(72_270), 18_067);
        assert_eq!(tool_result_limit(128_000), 32_000);
    }
}

#[cfg(test)]
#[test]
fn auto_review_decides_terminal_commands_but_never_destructive_or_external_tools() {
    assert!(auto_review_may_decide("run_cmd") && auto_review_may_decide("run_bg_cmd"));
    for name in [
        "delete_file",
        "sql_query",
        "docker_exec",
        "browser_action",
        "mcp__x__y",
        "run_isolated_cmd",
        "schedule_task",
        "kill_bg_task",
    ] {
        assert!(!auto_review_may_decide(name), "{name}");
        assert!(requires_explicit_approval(name));
    }
}

#[cfg(test)]
#[test]
fn always_allow_covers_terminal_commands_but_not_destructive_or_external_tools() {
    for name in ["run_cmd", "run_bg_cmd", "read_file", "write_file"] {
        assert!(session_allowable(name), "{name}");
    }
    for name in [
        "delete_file",
        "sql_query",
        "docker_exec",
        "browser_action",
        "mcp__x__y",
        "run_isolated_cmd",
        "schedule_task",
        "kill_bg_task",
    ] {
        assert!(!session_allowable(name), "{name}");
    }
}
