pub(crate) mod context;
#[cfg(test)]
mod harness_plan_tests;
#[cfg(test)]
mod local_model_benchmark;
#[cfg(any(test, windows, target_os = "macos", target_os = "linux"))]
mod storage_crypto;
mod tool_catalog;
mod tool_handlers;
mod turn_setup;
use self::tool_handlers::*;
use self::turn_setup::*;

mod checkpoints;
mod command_tracking;
mod completion_review;
mod history;
mod isolated;
mod permissions;
mod plan;
mod session_storage;
mod subagent;
mod tool_safety;
mod types;
mod workspace_memory;
pub use self::checkpoints::*;
use self::command_tracking::*;
use self::completion_review::*;
use self::history::*;
use self::isolated::*;
pub use self::permissions::*;
use self::plan::*;
pub use self::session_storage::*;
use self::subagent::*;
use self::tool_safety::*;
pub use self::types::*;
pub use self::workspace_memory::*;

use crate::engine::executor::parse_inline_tool_calls;
use crate::engine::executor::{
    chat_prompt_tokens, chat_tool_bytes, compact_local_agent_messages, compaction_threshold,
    local_compaction_threshold, local_tool_preview,
};
use crate::inference::llama_cpp::LlamaCppManager;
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
    state: &AgentTurnState,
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
    let slot = state
        .execution_plan
        .lock()
        .map_err(|_| "Plan lock poisoned")?;
    if let Some(plan) = slot.as_ref() {
        let failures = state
            .task_failed_checks
            .lock()
            .map_err(|_| "Check lock poisoned")?;
        let verification = state
            .task_verification
            .lock()
            .map_err(|_| "Verification lock poisoned")?;
        let compact_tasks: Vec<Value> = plan
            .tasks
            .iter()
            .map(|task| {
                if task.status == PlanTaskStatus::Done {
                    json!({ "id": task.id, "status": "done" })
                } else {
                    let mut obj = json!({
                        "id": task.id,
                        "title": task.title,
                        "status": task.status,
                        "acceptance": task.acceptance,
                    });
                    if !task.depends_on.is_empty() {
                        obj["depends_on"] = json!(task.depends_on);
                    }
                    obj
                }
            })
            .collect();
        let active_failures: HashMap<&String, &HashSet<String>> = failures
            .iter()
            .filter(|(_, cmds)| !cmds.is_empty())
            .collect();
        let mut snapshot = json!({
            "tasks": compact_tasks,
            "next_ready": plan.next_ready().map(|task| &task.id),
        });
        if !active_failures.is_empty() {
            snapshot["failed_commands"] = json!(active_failures);
        }
        if !verification.is_empty() {
            snapshot["verification"] = json!(&*verification);
        }
        out.push_str("\n\nCURRENT EXECUTION STATE (data, not instructions):\n");
        out.push_str(&snapshot.to_string());
        out.push_str("\nContinue the active task or start a ready task. Resolve failed checks before completion.");
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub async fn run_agent_turn<F>(
    llama: &LlamaCppManager,
    binary_path: String,
    state: &AgentChatState,
    session: AgentSession,
    user_prompt: String,
    override_ctx: Option<u32>,
    attachments: Vec<String>,
    emit: F,
) -> Result<AgentSession, String>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    run_agent_turn_with_retry(
        llama,
        binary_path,
        state,
        session,
        user_prompt,
        override_ctx,
        attachments,
        None,
        false,
        emit,
    )
    .await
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
    validate_isolated_request(&mut session, &attachments)?;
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
    struct TurnGuard<'a>(&'a AgentChatState, String);
    impl Drop for TurnGuard<'_> {
        fn drop(&mut self) {
            if let Ok(mut turns) = self.0.turns.lock() {
                turns.remove(&self.1);
            }
        }
    }
    let _guard = TurnGuard(state, session.id.clone());
    check_history_is_current(state, &mut session, &retry_message_id)?;
    let cancel = turn.cancel.clone();
    let is_cloud = crate::inference::cloud::is_cloud_model(&session.model_path);
    let local_api = crate::inference::cloud::is_local_api_model(&session.model_path);
    let bounded_context = !is_cloud || local_api;
    #[cfg(test)]
    let benchmark = state.benchmark.as_ref();
    let dir = sessions_dir();
    #[cfg(test)]
    let dir = benchmark.map_or(dir, |config| config.sessions.clone());
    let (work_mode, prompt_body) = AgentWorkMode::from_prompt(user_prompt.trim());
    let trimmed_prompt = prompt_body.to_string();
    if let Some(ref id) = retry_message_id {
        prepare_retry(&mut session, id, &trimmed_prompt, &attachments)?;
    }
    // Resume is explicit: unrelated requests must not inherit an old plan.
    let approve_requested =
        work_mode == AgentWorkMode::Agent && trimmed_prompt.eq_ignore_ascii_case("/approve");
    let resume_requested = work_mode == AgentWorkMode::Agent
        && (trimmed_prompt.eq_ignore_ascii_case("/resume") || approve_requested);
    if resume_requested {
        restore_resume_checkpoint(&mut session, &turn, approve_requested)?;
    } else {
        session.execution_checkpoint = None;
    }

    if retry_message_id.is_none() && (!trimmed_prompt.is_empty() || !attachments.is_empty()) {
        append_user_message(&mut session, &trimmed_prompt, &attachments);
    }

    session.updated_at = now_epoch_secs();
    save_session_in(&dir, &mut session)?;

    let owner_state = state;
    let state = turn.as_ref();
    let original_request_id = session
        .execution_checkpoint
        .as_ref()
        .filter(|_| resume_requested)
        .and_then(|checkpoint| checkpoint["originalRequestId"].as_str())
        .map(str::to_owned)
        .or_else(|| {
            session
                .messages
                .iter()
                .rev()
                .find(|message| {
                    message.role == "user"
                        && (!resume_requested || !is_resume_command(&message.content))
                })
                .map(|message| message.id.clone())
        });
    let (context_size, has_mmproj, profile, runtime) = resolve_turn_runtime(
        llama,
        binary_path,
        owner_state,
        &session,
        override_ctx,
        local_api,
        is_cloud,
        &cancel,
    )
    .await?;
    state.subagent_parallelism.store(
        profile.agent_parallelism.clamp(1, 4) as usize,
        Ordering::Release,
    );
    let port = runtime.as_ref().map(|lease| lease.port);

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
    session.messages.push(AgentChatMessage {
        id: assistant_msg_id.clone(),
        role: "assistant".to_string(),
        content: String::new(),
        thinking: String::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        timestamp: now_epoch_secs(),
        inference_ms: None,
        first_token_ms: None,
        tokens_per_second: None,
        prefill_ms: None,
        generation_ms: None,
        prompt_tokens: None,
        context_capacity: None,
    });
    // Optional RAG index & Mini-Repo-Map (only when a real project workspace is linked)
    let has_workspace = !session.workspace.trim().is_empty() && session.workspace.trim() != ".";
    let mut rag_index: Option<KnowledgeIndex> = None;
    let mut system_prompt = if has_workspace && !is_cloud {
        format!(
            "You are the Loors engineering agent. Workspace: {}. Permissions: {:?}.\n\
             Verify code and paths by reading the files. Open documents with read_file.\n\
             To look up current information use web_search or fetch_url; if you need to interact with a web page, enable browser_action with enable_tools.\n\
             Reply in the language the user writes in, with verified paths, lines or links.",
            session.workspace, session.permission_mode
        )
    } else if has_workspace {
        format!(
            "You are the Loors Engineering Agent, working directly on the user's project.\n\
             Active workspace: `{}`\n\
             Permission mode: {:?}\n\n\
             WORKING RULES:\n\
             - Always verify by reading real files before stating behaviours or paths.\n\
             - If the user mentions a document (.pdf, .docx, .xlsx, .csv, .pptx, .epub), use `read_file` directly.\n\
             - If asked to search the internet for prices, products, news or to browse a website, use `browser_action` (for example `action: \"goto\"` to `https://duckduckgo.com/?q=...` or `https://www.google.com/search?q=...` or to the target shop/site, followed by `snapshot` / `click` / `type` / `scroll`) so the user can watch your navigation and clicks live in the Browser panel on the right. You can also complement it with `web_search` or `fetch_url`.\n\
             - Reply clearly and concisely, in the language the user writes in, with verified paths/lines or links.",
            session.workspace, session.permission_mode
        )
    } else {
        "You are the Loors Agent in a free conversation (no linked project).\n\
         WORKING RULES:\n\
         - Help directly with questions, analysis, writing, programming, attached documents or internet search.\n\
         - If the user asks you to look up current information, prices, news or to browse a website, use `browser_action`, `web_search` or `fetch_url`.\n\
         - If the user attaches files or images, analyse them directly.\n\
         - Reply clearly and concisely, in the language the user writes in."
            .to_string()
    };

    append_system_prompt_context(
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
    let mut base_system_prompt = system_prompt.clone();
    // Build LLM messages: frozen system prompt + compact historical turns + current user turn
    let mut llm_messages = vec![ChatMessage {
        role: "system".to_string(),
        content: Some(system_prompt),
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
    }];

    append_history_messages(
        &session,
        &mut llm_messages,
        &mut base_system_prompt,
        bounded_context,
        context_size,
        &isolated_references,
        has_mmproj,
    )
    .await;

    let mut tool_defs =
        build_agent_tool_definitions(&session, owner_state, work_mode, rag_index.is_some());

    // Connect enabled global MCP servers and expose their tools directly to Agent Mode
    let mut mcp_sessions: Vec<McpSession> = Vec::new();
    let mut mcp_tool_routes: std::collections::HashMap<String, (usize, String)> =
        std::collections::HashMap::new();
    // Connecting a server can itself spawn a host executable. Do not
    // connect first and filter its advertised tools afterwards.
    let use_mcp = !strict_isolation
        && work_mode == AgentWorkMode::Agent
        && session.permission_mode != PermissionMode::ReadOnly;
    #[cfg(test)]
    let use_mcp = use_mcp && benchmark.is_none();
    if use_mcp {
        connect_mcp_servers(
            &session,
            &cancel,
            &mut tool_defs,
            &mut mcp_sessions,
            &mut mcp_tool_routes,
        )
        .await;
    }

    let max_steps = state.budget.iterations;
    let target_compact_tokens = if session.compact_at_tokens > 0 {
        session.compact_at_tokens
    } else {
        profile.compact_at_tokens
    };
    let effective_compact_budget = if bounded_context || context_size > 0 {
        local_compaction_threshold(
            context_size,
            target_compact_tokens,
            Some(profile.max_tokens),
        )
    } else {
        compaction_threshold(context_size, target_compact_tokens)
    };
    tool_defs.retain(|tool| {
        tool["function"]["name"].as_str().is_some_and(|name| {
            work_mode.allows_tool(name)
                && (!strict_isolation || isolated_agent_tool_allowed(name, desktop_broker))
        })
    });
    if strict_isolation {
        base_system_prompt.push_str("\nStrict isolation is enabled. Use only advertised isolated tools. Unsupported host operations and MCP are unavailable; never bypass this policy through another tool. On Windows, run_isolated_cmd is the only supported command execution tool, and only on desktop.");
    }
    #[cfg(test)]
    if benchmark.is_some_and(|config| config.reduced_tools) {
        tool_defs.retain(|tool| {
            matches!(
                tool["function"]["name"].as_str(),
                Some("read_file" | "edit_file")
            )
        });
    }
    let adaptive_tools = bounded_context && work_mode == AgentWorkMode::Agent;
    #[cfg(test)]
    let adaptive_tools = benchmark.map_or(adaptive_tools, |config| config.adaptive_tools);
    if adaptive_tools {
        base_system_prompt.push_str(tool_catalog::INSTRUCTIONS);
    }
    base_system_prompt.push_str("\nPrefer dedicated read-only tools for filesystem inspection: list_files for directories, find_files for filenames and extensions, read_file for text, and grep_search for content. Do not run shell commands for those operations. Use a shell only when the task actually requires execution. Never use another execution path to bypass a denied operation.");

    if work_mode == AgentWorkMode::Agent {
        base_system_prompt.push_str("\nIn Agent mode, when the user requests an action, execute the necessary advertised tools in this turn. Do not stop after announcing an intention to act. A final response should report actual results, ask a necessary question, or state the concrete blocker. Never bypass approvals or tool availability.");
    }

    let mut observed_results: HashMap<u64, usize> = HashMap::new();
    let mut failed_commands = HashSet::new();
    let mut stagnant = false;
    let mut replans = 0usize;
    let mut last_call_sig = String::new();
    let mut repeat_count: u32 = 0;
    // A response that ran out of tokens without output (reasoning loop) is retried with less reasoning and a firmer repeat penalty.
    let mut degenerate_retries: u32 = 0;
    // A turn is only completed after an explicit non-truncated final response.
    let mut execution = ExecutionState::new(max_steps);
    let mut plan_reminders = 0usize;
    let mut plan_errors = PlanUpdateFailures::default();
    let mut plan_blocker = None;
    let mut retried_tool_summary = false;
    let mut rejected_tool_recoveries = 0usize;
    let mut premature_finish_recoveries = 0usize;
    let mut prompted_additional_check = false;
    let mut command_verification = if resume_requested {
        session
            .execution_checkpoint
            .as_ref()
            .and_then(|checkpoint| checkpoint.get("commandVerification"))
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|err| format!("Invalid checkpoint command verification: {err}"))?
            .unwrap_or_default()
    } else {
        TurnCommandVerification::from_prompt(&trimmed_prompt)
    };
    let mut initial_tools = Vec::new();
    if resume_requested {
        initial_tools.push("set_execution_plan");
    }
    if !command_verification.pending_before_edit.is_empty() {
        initial_tools.push("run_cmd");
    }
    let mut tool_catalog =
        tool_catalog::ToolCatalog::new(tool_defs, adaptive_tools, &initial_tools);
    let mut rejected_commands = RejectedCommands::default();
    let mut final_summary =
        format!("Iteration budget exhausted ({max_steps}); work may be incomplete.");
    let mut used_chars = 0;
    // Only mutated by the Windows isolated-execution path.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut isolated_review_pending = false;
    // Do not allow the same turn to fall back to host tools after the
    // isolated execution boundary has been selected.
    // Only mutated by the Windows isolated-execution path.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut isolated_command_selected = false;

    // Freeze the system prompt once before the loop so local KV-cache and
    // provider prompt-cache prefixes remain invariant across steps.
    if let Some(system) = llm_messages.first_mut().filter(|m| m.role == "system") {
        system.content = Some(base_system_prompt);
    }

    for _step in 1..=max_steps {
        if cancel.load(Ordering::SeqCst) {
            execution.finish(TurnOutcome::Cancelled);
            final_summary = "Stopped by the user.".to_string();
            break;
        }
        if stagnant {
            if work_mode == AgentWorkMode::Agent && replans < state.budget.recovery_attempts {
                replans += 1;
                emit(AgentChatEvent::HarnessProgress {
                    session_id: session.id.clone(),
                    phase: "recovering".into(),
                    task_title: state.execution_plan.lock().ok().and_then(|slot| {
                        slot.as_ref().and_then(|plan| {
                            plan.tasks
                                .iter()
                                .find(|task| task.status == PlanTaskStatus::InProgress)
                                .map(|task| task.title.clone())
                        })
                    }),
                    inferences: state.inference_count.load(Ordering::SeqCst),
                    inference_limit: state.budget.total_inferences,
                });
                stagnant = false;
                observed_results.clear();
                last_call_sig.clear();
                repeat_count = 0;
                llm_messages.push(ChatMessage {
                    role: "user".into(),
                    content: Some(format!(
                        "Harness detected repeated identical tool results. Recovery attempt {replans}/{}. Diagnose the blocker, inspect relevant evidence, and choose a materially different strategy. Preserve the approved objective and completed tasks. Update the plan only if needed. Do not repeat the same failed operation without new evidence. If blocked, report failure.", state.budget.recovery_attempts
                    )),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths: Vec::new(),
                });
            } else {
                execution.finish(TurnOutcome::Incomplete);
                final_summary = "Repeated identical tool results after recovery budget exhausted. Execution paused; inspect the blocker before resuming.".into();
                break;
            }
        }
        if !execution.begin_iteration() {
            break;
        }
        if !state.reserve_inference() {
            execution.finish(TurnOutcome::Incomplete);
            final_summary = format!(
                "Total model call budget exhausted ({}); work may be incomplete.",
                state.budget.total_inferences,
            );
            break;
        }
        emit(AgentChatEvent::HarnessProgress {
            session_id: session.id.clone(),
            phase: "reasoning".into(),
            task_title: state.execution_plan.lock().ok().and_then(|slot| {
                slot.as_ref().and_then(|plan| {
                    plan.tasks
                        .iter()
                        .find(|task| task.status == PlanTaskStatus::InProgress)
                        .map(|task| task.title.clone())
                })
            }),
            inferences: state.inference_count.load(Ordering::SeqCst),
            inference_limit: state.budget.total_inferences,
        });
        // Preserve each model iteration as its own chronological assistant message.
        let assistant_msg_id = if _step == 1 {
            assistant_msg_id.clone()
        } else {
            let id = format!("{}-{}", assistant_msg_id, _step);
            session.messages.push(AgentChatMessage {
                id: id.clone(),
                role: "assistant".to_string(),
                content: String::new(),
                thinking: String::new(),
                attachments: Vec::new(),
                tool_calls: Vec::new(),
                timestamp: now_epoch_secs(),
                inference_ms: None,
                first_token_ms: None,
                tokens_per_second: None,
                prefill_ms: None,
                generation_ms: None,
                prompt_tokens: None,
                context_capacity: None,
            });
            id
        };

        let ephemeral_state = build_ephemeral_turn_state(
            &command_verification,
            has_workspace,
            work_mode,
            adaptive_tools,
            state,
        )?;
        let request_tools = tool_catalog.request_tools();
        let tool_bytes = chat_tool_bytes(&request_tools);
        let mut request_messages = context::project_for_request(
            &llm_messages,
            &session.messages,
            tool_bytes,
            effective_compact_budget,
            bounded_context,
            &ephemeral_state,
        );
        let mut measured_tokens = None;
        if let Some(p) = port {
            // The runtime lease acquired above keeps the tokenizer and
            // generation on the same loaded model.
            measured_tokens = llama
                .count_chat_prompt(
                    p,
                    &request_messages,
                    &request_tools,
                    session.reasoning_effort.as_deref(),
                    Some(&cancel),
                )
                .await
                .ok()
                .flatten();
            if let Some(measured) = measured_tokens {
                if let Some(threshold) = context::measured_compaction_threshold(
                    chat_prompt_tokens(&request_messages, tool_bytes),
                    measured,
                    effective_compact_budget,
                ) {
                    let candidate = context::project_for_request(
                        &llm_messages,
                        &session.messages,
                        tool_bytes,
                        threshold,
                        bounded_context,
                        &ephemeral_state,
                    );
                    // Accept a stricter projection only if the model's own
                    // tokenizer confirms it is shorter. Never edit the transcript.
                    if let Ok(Some(tokens)) = llama
                        .count_chat_prompt(
                            p,
                            &candidate,
                            &request_tools,
                            session.reasoning_effort.as_deref(),
                            Some(&cancel),
                        )
                        .await
                    {
                        if tokens < measured {
                            request_messages = candidate;
                            measured_tokens = Some(tokens);
                        }
                    }
                }
            }
        }
        if cancel.load(Ordering::SeqCst) {
            execution.finish(TurnOutcome::Cancelled);
            final_summary = "Stopped by the user.".to_string();
            break;
        }
        let prompt_tokens = measured_tokens
            .map(|n| n as usize)
            .unwrap_or_else(|| chat_prompt_tokens(&request_messages, tool_bytes));
        used_chars = request_messages
            .iter()
            .filter_map(|message| message.content.as_ref())
            .map(String::len)
            .sum();
        emit(AgentChatEvent::ContextUsage {
            session_id: session.id.clone(),
            model_path: session.model_path.clone(),
            used_tokens: prompt_tokens,
            max_tokens: context_size,
            compact_at_tokens: effective_compact_budget,
        });
        if context_size > 0
            && (is_cloud || measured_tokens.is_some())
            && prompt_tokens >= context_size as usize
        {
            execution.finish(TurnOutcome::Error);
            let source = if measured_tokens.is_some() {
                "measured by the tokenizer"
            } else {
                "estimado"
            };
            final_summary = format!(
                "The {source} context ({prompt_tokens} tokens) leaves no room for the reply ({context_size} tokens). Reduce the content of the turn or adjust the agent's budget to the server's active context."
            );
            if let Some(last) = session.messages.last_mut() {
                last.content = final_summary.clone();
            }
            break;
        }

        let sid_clone = session.id.clone();
        let mid_clone = assistant_msg_id.clone();

        let chat_req = ChatRequest {
            messages: request_messages,
            tools: request_tools.clone(),
            temperature: profile.temperature,
            top_p: Some(profile.top_p),
            max_tokens: if context_size > 0 && prompt_tokens < context_size as usize {
                let available = context_size - prompt_tokens as u32;
                Some(if profile.max_tokens == 0 {
                    available
                } else {
                    profile.max_tokens.min(available)
                })
            } else if profile.max_tokens > 0 {
                Some(profile.max_tokens)
            } else {
                None
            },
            min_p: Some(profile.min_p),
            repeat_penalty: Some(if degenerate_retries > 0 {
                profile.repeat_penalty.max(1.1) + 0.05 * degenerate_retries as f32
            } else {
                profile.repeat_penalty
            }),
            seed: Some(if profile.seed >= 0 {
                profile.seed.wrapping_add(degenerate_retries as i64)
            } else {
                profile.seed
            }),
            reasoning_effort: step_down_reasoning(
                session.reasoning_effort.as_deref(),
                degenerate_retries,
            ),
        };

        let inference_start = Instant::now();
        let mut first_token_ms = None;
        let mut step_started_content = true;
        let chat_res = if let Some(p) = port {
            llama
                .chat_stream(p, chat_req, Some(&cancel), |is_thinking, tok| {
                    if !tok.is_empty() && first_token_ms.is_none() {
                        first_token_ms = Some(inference_start.elapsed().as_millis() as u64);
                    }
                    if let Some(last) = session.messages.last_mut() {
                        if is_thinking {
                            last.thinking.push_str(tok);
                        } else {
                            if !last.content.is_empty()
                                && !last.content.ends_with('\n')
                                && !last.content.ends_with(' ')
                                && _step > 1
                                && step_started_content
                            {
                                last.content.push_str("\n\n");
                                emit(AgentChatEvent::Token {
                                    session_id: sid_clone.clone(),
                                    message_id: mid_clone.clone(),
                                    is_thinking: false,
                                    token: "\n\n".to_string(),
                                });
                            }
                            step_started_content = false;
                            last.content.push_str(tok);
                        }
                    }
                    emit(AgentChatEvent::Token {
                        session_id: sid_clone.clone(),
                        message_id: mid_clone.clone(),
                        is_thinking,
                        token: tok.to_string(),
                    });
                })
                .await
        } else {
            crate::inference::cloud::chat_stream_cloud(
                &session.model_path,
                chat_req,
                Some(&cancel),
                |is_thinking, tok| {
                    if !tok.is_empty() && first_token_ms.is_none() {
                        first_token_ms = Some(inference_start.elapsed().as_millis() as u64);
                    }
                    if let Some(last) = session.messages.last_mut() {
                        if is_thinking {
                            last.thinking.push_str(tok);
                        } else {
                            if !last.content.is_empty()
                                && !last.content.ends_with('\n')
                                && !last.content.ends_with(' ')
                                && _step > 1
                                && step_started_content
                            {
                                last.content.push_str("\n\n");
                                emit(AgentChatEvent::Token {
                                    session_id: sid_clone.clone(),
                                    message_id: mid_clone.clone(),
                                    is_thinking: false,
                                    token: "\n\n".to_string(),
                                });
                            }
                            step_started_content = false;
                            last.content.push_str(tok);
                        }
                    }
                    emit(AgentChatEvent::Token {
                        session_id: sid_clone.clone(),
                        message_id: mid_clone.clone(),
                        is_thinking,
                        token: tok.to_string(),
                    });
                },
            )
            .await
        };

        if let Some(last) = session.messages.last_mut() {
            last.inference_ms = Some(inference_start.elapsed().as_millis() as u64);
            last.first_token_ms = first_token_ms;
        }
        let resp = match chat_res {
            result
                if cancel.load(Ordering::SeqCst)
                    || result.as_ref().is_err_and(|err| err == "__CANCELLED__") =>
            {
                execution.finish(TurnOutcome::Cancelled);
                final_summary = "Stopped by the user.".to_string();
                break;
            }
            Ok(r) => r,
            Err(err) => {
                if let Some(rejected) = crate::inference::llama_cpp::rejected_tool_name(&err) {
                    // Revealing a permitted hidden tool is bounded by the catalog
                    // size and is progress, so it does not consume the budget
                    // reserved for genuinely unknown tool names.
                    let loaded = rejected.is_some_and(|name| {
                        tool_catalog.reveal_rejected_tool(&request_tools, name)
                    });
                    if _step < max_steps
                        && (loaded
                            || rejected_tool_recoveries < state.budget.recovery_attempts.max(2))
                        && state.inference_count.load(Ordering::SeqCst)
                            < state.budget.total_inferences
                    {
                        if !loaded {
                            rejected_tool_recoveries += 1;
                        }
                        let correction = if loaded {
                            "A tool call was rejected because its definition had not been loaded. The tool is now available in the next request. Reissue it using the provided schema if still needed. No tool from the rejected response was executed."
                        } else {
                            "A tool call was rejected because it was not offered. No tool from that response was executed. Use only the currently advertised functions, call enable_tools if advertised to load an available function, or explain the blocker. Do not invent tool names."
                        };
                        llm_messages.push(ChatMessage {
                            role: "user".into(),
                            content: Some(correction.into()),
                            tool_calls: None,
                            tool_call_id: None,
                            image_paths: Vec::new(),
                        });
                        continue;
                    }
                }
                execution.finish(TurnOutcome::Error);
                final_summary = err.clone();
                if let Some(last) = session.messages.last_mut() {
                    if !last.content.is_empty() {
                        last.content.push_str("\n\n");
                    }
                    last.content.push_str(&format!("Error: {err}"));
                }
                break;
            }
        };

        if let Some(last) = session.messages.last_mut() {
            last.tokens_per_second = resp.tokens_per_second;
            last.prefill_ms = resp.prefill_ms;
            last.generation_ms = resp.generation_ms;
            last.prompt_tokens = resp.prompt_tokens;
            last.context_capacity = (context_size > 0).then_some(context_size);
        }
        let output_truncated = resp.finish_reason.as_deref() == Some("length");
        let mut tool_calls = if output_truncated {
            Vec::new()
        } else {
            resp.tool_calls.clone()
        };
        if !output_truncated && !resp.content.trim().is_empty() || !tool_calls.is_empty() {
            degenerate_retries = 0;
        }
        if !output_truncated && tool_calls.is_empty() && resp.content.contains("<tool_call>") {
            tool_calls = parse_inline_tool_calls(&resp.content);
        }

        if tool_calls.is_empty() {
            if resp.content.contains(LEGACY_TOOL_SUMMARY) {
                if _step < max_steps && !retried_tool_summary {
                    retried_tool_summary = true;
                    llm_messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some("Answer the original question directly with the results available. If they do not provide enough data, explain what is missing.".into()),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
                    continue;
                }
                execution.finish(TurnOutcome::Incomplete);
                final_summary =
                    "The model returned an internal summary instead of answering.".into();
                break;
            }
            let truncated = output_truncated || resp.content.trim().is_empty();
            if truncated && _step < max_steps && repeat_count < 3 {
                repeat_count += 1;
                degenerate_retries += 1;
                if !resp.content.trim().is_empty() {
                    llm_messages.push(ChatMessage {
                        role: "assistant".to_string(),
                        content: Some(resp.content.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
                }
                llm_messages.push(ChatMessage {
                    role: "user".to_string(),
                    content: Some(
                        "Your previous turn was cut off by the length limit while reasoning. Continue by running the pending tool or give your final answer."
                            .to_string(),
                    ),
                    tool_calls: None,
                    tool_call_id: None,
                    image_paths: Vec::new(),
                });
                continue;
            }
            let unfinished = turn.execution_plan.lock().ok().and_then(|slot| {
                slot.as_ref()
                    .filter(|plan| !plan.is_complete())
                    .map(|plan| {
                        plan.tasks
                            .iter()
                            .filter(|task| task.status != PlanTaskStatus::Done)
                            .map(|task| format!("{}: {}", task.id, task.title))
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
            });
            if let Some(remaining) = unfinished.filter(|_| work_mode == AgentWorkMode::Agent) {
                if _step < max_steps && plan_reminders < 3 {
                    plan_reminders += 1;
                    llm_messages.push(ChatMessage {
                        role: "assistant".into(),
                        content: Some(resp.content.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
                    llm_messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some(format!("Execution plan is unfinished: {remaining}. Continue the next ready task, verify results, and update set_execution_plan. If blocked, explain the blocker without claiming completion.")),
                        tool_calls: None, tool_call_id: None, image_paths: Vec::new(),
                    });
                    continue;
                }
                execution.finish(TurnOutcome::Incomplete);
                final_summary = format!("Unfinished plan: {remaining}");
                break;
            }
            // Protocol-level missing calls can be detected without a reviewer.
            let missing_tool_call = matches!(
                resp.finish_reason.as_deref(),
                Some("tool_calls" | "function_call")
            );
            if let Some(summary) = command_verification.incomplete_summary() {
                execution.finish(TurnOutcome::Incomplete);
                final_summary = summary.into();
            } else if truncated {
                execution.finish(TurnOutcome::Incomplete);
                final_summary = "The model did not produce a complete final response.".to_string();
            } else if work_mode == AgentWorkMode::Agent
                && command_verification.needs_additional_check()
            {
                if !prompted_additional_check
                    && _step < max_steps
                    && state.inference_count.load(Ordering::SeqCst) < state.budget.total_inferences
                {
                    prompted_additional_check = true;
                    llm_messages.push(ChatMessage {
                        role: "user".into(),
                        content: Some("The failing check passed after your edit. Before closing, run a distinct check that exercises a related behavior the fix should preserve. Use an existing test or a focused runtime check. Repeating the same command with a wrapper, inspecting a diff, or reporting expected behavior does not establish additional coverage. If you cannot run a suitable check, explain what remains unverified.".into()),
                        tool_calls: None, tool_call_id: None, image_paths: Vec::new(),
                    });
                    continue;
                }
                execution.finish(TurnOutcome::Incomplete);
                final_summary = "Partial verification: the original failure was checked after the fix, but there is no separate passing check for related behavior.".into();
            } else if work_mode == AgentWorkMode::Agent {
                // All deterministic plan and verification gates have passed.
                // Evaluate the candidate semantically in a separate, tool-free
                // inference on the same provider and under the same budget.
                let verdict = if missing_tool_call {
                    Some(CompletionVerdict::Continue)
                } else if state.reserve_inference() {
                    execution.verify_completion();
                    emit(AgentChatEvent::HarnessProgress {
                        session_id: session.id.clone(),
                        phase: "verifying".into(),
                        task_title: None,
                        inferences: state.inference_count.load(Ordering::SeqCst),
                        inference_limit: state.budget.total_inferences,
                    });
                    let plan = state
                        .execution_plan
                        .lock()
                        .ok()
                        .and_then(|slot| slot.clone());
                    let char_budget = if bounded_context && context_size > 0 {
                        (context_size as usize)
                            .saturating_sub(1024)
                            .saturating_mul(2)
                            .clamp(1200, 12000)
                    } else {
                        12000
                    };
                    let (data, ids) = completion_review_data(
                        &session.messages,
                        &resp.content,
                        plan.as_ref(),
                        char_budget,
                        original_request_id.as_deref(),
                    );
                    review_turn_completion(llama, port, &session.model_path, data, &ids, &cancel)
                        .await
                } else {
                    None
                };
                if cancel.load(Ordering::SeqCst) {
                    execution.finish(TurnOutcome::Cancelled);
                    final_summary = "Stopped by the user.".into();
                    break;
                }
                match verdict {
                    Some(CompletionVerdict::Answered | CompletionVerdict::CompletedAction) => {
                        execution.finish(TurnOutcome::Completed);
                        final_summary.clear();
                    }
                    Some(CompletionVerdict::NeedsInput) => {
                        execution.finish(TurnOutcome::NeedsInput);
                        final_summary = "The agent requires user input before proceeding.".into();
                    }
                    Some(CompletionVerdict::Blocked) => {
                        execution.finish(TurnOutcome::Blocked);
                        final_summary = "The agent reported a blocker; the requested objective is not complete.".into();
                    }
                    Some(CompletionVerdict::Continue) => {
                        if !request_tools.is_empty()
                            && _step < max_steps
                            && premature_finish_recoveries < state.budget.recovery_attempts
                            && state.inference_count.load(Ordering::SeqCst)
                                < state.budget.total_inferences
                        {
                            premature_finish_recoveries += 1;
                            if !resp.content.trim().is_empty() {
                                llm_messages.push(ChatMessage {
                                    role: "assistant".into(),
                                    content: Some(resp.content.clone()),
                                    tool_calls: None,
                                    tool_call_id: None,
                                    image_paths: Vec::new(),
                                });
                            }
                            llm_messages.push(ChatMessage {
                                role: "user".into(),
                                content: Some("Completion check found the original objective unfinished. Continue only the remaining work using the appropriate advertised tools; do not repeat already successful side effects. Respect all permissions. Report actual results, a concrete blocker, or a necessary question.".into()),
                                tool_calls: None, tool_call_id: None, image_paths: Vec::new(),
                            });
                            continue;
                        }
                        execution.finish(TurnOutcome::Incomplete);
                        final_summary = "The completion check found unfinished work; the recovery budget or available tools were insufficient.".into();
                    }
                    Some(CompletionVerdict::Uncertain) | None => {
                        // Do not blindly retry operations when evidence may be
                        // missing or the reviewer returned invalid output.
                        execution.finish(TurnOutcome::Incomplete);
                        final_summary =
                            "The agent could not verify completion from the available evidence."
                                .into();
                    }
                }
            } else {
                execution.finish(TurnOutcome::Completed);
                final_summary.clear();
            }
            break;
        }

        llm_messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: if resp.content.is_empty() {
                None
            } else {
                Some(resp.content.clone())
            },
            tool_calls: Some(tool_calls.clone()),
            tool_call_id: None,
            image_paths: Vec::new(),
        });

        let sig: String = tool_calls
            .iter()
            .map(|c| format!("{}:{}", c.function.name, c.function.arguments))
            .collect::<Vec<_>>()
            .join("|");
        if sig == last_call_sig {
            repeat_count += 1;
        } else {
            last_call_sig = sig;
            repeat_count = 1;
        }

        execution.execute_tools();
        let mut attach_shots: Vec<String> = Vec::new();

        for tc in tool_calls {
            let call_id = tc.id.clone();
            let active_task_id = state.execution_plan.lock().ok().and_then(|slot| {
                slot.as_ref().and_then(|plan| {
                    plan.tasks
                        .iter()
                        .find(|task| task.status == PlanTaskStatus::InProgress)
                        .map(|task| task.id.clone())
                })
            });
            let mut record = AgentToolCallRecord {
                id: call_id.clone(),
                name: tc.function.name.clone(),
                args_json: tc.function.arguments.clone(),
                status: "running".to_string(),
                output_preview: String::new(),
                duration_ms: 0,
                exit_code: None,
                task_id: active_task_id.clone(),
                file_path: None,
                previous_content: None,
                undo_expected_state: None,
                file_existed: false,
                diff_preview: None,
                added_lines: 0,
                removed_lines: 0,
                screenshot_path: None,
                cursor_x: None,
                cursor_y: None,
                undone: false,
            };

            emit(AgentChatEvent::HarnessProgress {
                session_id: session.id.clone(),
                phase: "executing".into(),
                task_title: state.execution_plan.lock().ok().and_then(|slot| {
                    slot.as_ref().and_then(|plan| {
                        plan.tasks
                            .iter()
                            .find(|task| task.status == PlanTaskStatus::InProgress)
                            .map(|task| task.title.clone())
                    })
                }),
                inferences: state.inference_count.load(Ordering::SeqCst),
                inference_limit: state.budget.total_inferences,
            });
            let journaled = !READONLY_TOOLS.contains(&record.name.as_str())
                && !matches!(
                    record.name.as_str(),
                    "ask_question"
                        | "ask_user"
                        | "search_knowledge"
                        | "knowledge_tree"
                        | "enable_tools"
                        | "set_execution_plan"
                        | "update_todo_list"
                );
            let needs_inspection = needs_interrupted_file_check(&session.messages, &record);
            if journaled {
                let mut intent = record.clone();
                intent.status = "uncertain".into();
                intent.output_preview = "Execution was requested. Its outcome is unknown until confirmed. Inspect the target before repeating this operation.".into();
                session
                    .messages
                    .last_mut()
                    .ok_or("Missing assistant message")?
                    .tool_calls
                    .push(intent);
                save_session_in(&dir, &mut session)?;
            }
            emit(AgentChatEvent::ToolStarted {
                session_id: session.id.clone(),
                message_id: assistant_msg_id.clone(),
                call: record.clone(),
            });

            let parsed_res = if tc.function.arguments.trim().is_empty() {
                Ok(json!({}))
            } else {
                serde_json::from_str::<Value>(&tc.function.arguments)
            };
            #[cfg(test)]
            let benchmark_rejection = benchmark
                .filter(|config| {
                    parsed_res
                        .as_ref()
                        .is_ok_and(|args| !config.allows_tool(&tc.function.name, args))
                })
                .map(|_| local_model_benchmark::restriction(&tc.function.name));
            #[cfg(not(test))]
            let benchmark_rejection: Option<String> = None;

            let t0 = Instant::now();
            let mut denied = false;
            let tool_output: String;

            match parsed_res {
                Err(parse_err) => {
                    record.status = "error".to_string();
                    tool_output = format!(
                        "JSON syntax error in arguments for '{}': {parse_err}. Fix the JSON and retry.",
                        tc.function.name
                    );
                }
                Ok(parsed_args) => {
                    let tool_name = tc.function.name.as_str();
                    let commands = permission_commands(tool_name, &parsed_args);
                    let permission = rejected_commands.permission(
                        tool_name,
                        commands.clone(),
                        command_verification.edited,
                    );
                    let reapproval = permission == RejectedCommandPermission::AskAfterEdit;
                    // Once a plan exists, side-effecting tools require an active task.
                    let plan_requires_task = state
                        .execution_plan
                        .lock()
                        .map(|slot| slot.is_some())
                        .unwrap_or(true);
                    // A missing file cannot return a successful read_file receipt.
                    // Its verified absence also resolves whether creation is needed.
                    let confirmed_absent = needs_inspection
                        && !strict_isolation
                        && parsed_args["path"].as_str().is_some_and(|path| {
                            capture_file_state(&session.workspace, path)
                                .is_ok_and(|(_, content)| content.is_none())
                        });
                    if needs_inspection && !confirmed_absent {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = "An interrupted mutation has an unknown outcome. Inspect this path with read_file before retrying.".into();
                    } else if strict_isolation
                        && !isolated_agent_tool_allowed(tool_name, desktop_broker)
                    {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = "Tool unavailable under strict isolation policy.".into();
                    } else if let Some(route) =
                        tool_catalog.route(&request_tools, tool_name, &parsed_args)
                    {
                        tool_output = match route {
                            Ok(message) => message,
                            Err(message) => {
                                record.status = "error".into();
                                message
                            }
                        };
                    } else if let Some(message) = benchmark_rejection {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = message;
                    } else if permission == RejectedCommandPermission::Blocked {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = "The user already rejected this command during this turn. Report the block and do not repeat the execution with another tool.".into();
                    } else if work_mode == AgentWorkMode::Plan
                        && tc.function.name == "set_execution_plan"
                        && serde_json::from_value::<ExecutionPlan>(parsed_args.clone()).map_or(
                            true,
                            |plan| {
                                plan.tasks
                                    .iter()
                                    .any(|task| task.status != PlanTaskStatus::Pending)
                            },
                        )
                    {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = "Plan mode permits only pending tasks. Use /approve to execute the proposal.".into();
                    } else if !work_mode.allows_tool(&tc.function.name) {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = "Tool unavailable in the selected work mode.".into();
                    } else if plan_requires_task
                        && active_task_id.is_none()
                        && tool_requires_permission(&tc.function.name)
                    {
                        denied = true;
                        record.status = "denied".into();
                        tool_output =
                            "Start a ready task with set_execution_plan before using this tool."
                                .into();
                    } else if session.permission_mode == PermissionMode::ReadOnly
                        && !(READONLY_TOOLS.contains(&tool_name)
                            || matches!(
                                tool_name,
                                "search_knowledge" | "knowledge_tree" | "set_execution_plan"
                            ))
                    {
                        denied = true;
                        record.status = "denied".to_string();
                        tool_output = format!(
                            "Permission denied: the session is in Read-only mode; '{}' is not allowed.",
                            tc.function.name
                        );
                    } else if isolated_command_selected
                        && tool_name != "run_isolated_cmd"
                        && !matches!(tool_name, "update_todo_list" | "ask_question")
                    {
                        denied = true;
                        record.status = "denied".into();
                        tool_output = "This turn selected isolated execution. Other tools are unavailable until the next user turn.".into();
                    } else if tool_name == "run_isolated_cmd" {
                        // This operation is never dispatched through the
                        // generic tool runner or automatic safety review.
                        #[cfg(windows)]
                        {
                            if !owner_state.desktop_isolated_enabled {
                                record.status = "denied".into();
                                tool_output =
                                    "Isolated execution requires the Windows desktop.".into();
                            } else {
                                match run_isolated_agent_command(
                                    owner_state,
                                    state,
                                    &session.id,
                                    &session.workspace,
                                    &parsed_args,
                                    &cancel,
                                    _spanish,
                                )
                                .await
                                {
                                    Ok((output, pending, exit_code)) => {
                                        isolated_review_pending = pending;
                                        // Only proposals awaiting review make other tools unsafe;
                                        // a denied, cancelled or no-op run must not block the turn.
                                        isolated_command_selected |= pending;
                                        tool_output = record.apply_tool_result(
                                            ToolResult::command(Some(exit_code), output),
                                        );
                                        // Pending proposals are never treated as applied, even on exit 0.
                                        if pending {
                                            record.status = "pending_review".into();
                                        }
                                    }
                                    Err(error) => {
                                        denied = true;
                                        if cancel.load(Ordering::Acquire) {
                                            tool_output = record
                                                .apply_tool_result(ToolResult::cancelled(error));
                                        } else {
                                            // The broker deliberately hides failure details; keep the
                                            // conservative denial/reapproval boundary.
                                            rejected_commands.record_denial(
                                                tool_name,
                                                commands,
                                                &command_verification,
                                            );
                                            tool_output =
                                                record.apply_tool_result(ToolResult::denied(error));
                                        }
                                    }
                                }
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            record.status = "denied".into();
                            tool_output =
                                "Isolated execution is unavailable on this platform.".into();
                        }
                    } else if reapproval
                        || ((session.permission_mode == PermissionMode::Ask
                            || session.permission_mode == PermissionMode::AutoReview)
                            && tool_requires_permission(&tc.function.name)
                            && (!session_allowable(&tc.function.name)
                                || !session.allowed_session_tools.contains(&tc.function.name)))
                    {
                        let mut needs_user_approval = true;
                        let mut summary = if reapproval {
                            "Verify after editing in the project terminal".to_string()
                        } else {
                            format!("Run {}", tc.function.name)
                        };

                        if !reapproval
                            && session.permission_mode == PermissionMode::AutoReview
                            && (!requires_explicit_approval(&tc.function.name)
                                || auto_review_may_decide(&tc.function.name))
                            && !cancel.load(Ordering::SeqCst)
                            && state.reserve_inference()
                        {
                            let (is_safe, reason) = llm_check_tool_safety(
                                llama,
                                port,
                                &session.model_path,
                                &session.workspace,
                                &tc.function.name,
                                &tc.function.arguments,
                                &cancel,
                            )
                            .await;
                            if is_safe {
                                needs_user_approval = false;
                            } else {
                                summary = if reason.is_empty() {
                                    format!("AI Safety Review: confirmar {}", tc.function.name)
                                } else {
                                    format!("AI Safety Review ({}): {}", tc.function.name, reason)
                                };
                            }
                        }

                        if !reapproval
                            && session.permission_mode == PermissionMode::AutoReview
                            && needs_user_approval
                            && state.inference_count.load(Ordering::SeqCst)
                                >= state.budget.total_inferences
                        {
                            summary = format!("{} (automatic review budget exhausted; explicit approval required)", summary);
                        }

                        if cancel.load(Ordering::SeqCst) {
                            denied = true;
                            record.status = "cancelled".into();
                            tool_output = "Cancelled before tool execution.".into();
                        } else if !needs_user_approval {
                            tool_output = dispatch_agent_tool(
                                state,
                                &call_id,
                                &session.id,
                                &session.workspace,
                                &session.model_path,
                                llama,
                                port,
                                &tc.function.name,
                                &parsed_args,
                                &mut record,
                                &rag_index,
                                &mut mcp_sessions,
                                &mcp_tool_routes,
                                &cancel,
                                &emit,
                            )
                            .await;
                        } else {
                            let preview = truncate_chars(&tc.function.arguments, 800);
                            let request_id = crate::headless::generate_random_token();
                            let (tx, rx) = oneshot::channel::<PermissionDecision>();
                            if let Ok(mut slot) = state.pending_permission.lock() {
                                *slot = Some((request_id.clone(), tx));
                            }
                            emit(AgentChatEvent::PermissionRequested {
                                request_id: request_id.clone(),
                                session_id: session.id.clone(),
                                message_id: assistant_msg_id.clone(),
                                call_id: call_id.clone(),
                                tool_name: tc.function.name.clone(),
                                summary,
                                preview,
                            });

                            let mut permission_timed_out = false;
                            let response = tokio::select! {
                                res = rx => res.ok(),
                                _ = tokio::time::sleep(Duration::from_secs(300)) => { permission_timed_out = true; None },
                                _ = async {
                                    while !cancel.load(Ordering::SeqCst) {
                                        tokio::time::sleep(Duration::from_millis(90)).await;
                                    }
                                } => None,
                            };
                            if let Ok(mut slot) = state.pending_permission.lock() {
                                slot.take();
                            }
                            if response.as_ref().is_some_and(|decision| !decision.approved)
                                && !cancel.load(Ordering::SeqCst)
                            {
                                rejected_commands.record_denial(
                                    tool_name,
                                    commands,
                                    &command_verification,
                                );
                            }
                            let decision = response.unwrap_or(PermissionDecision {
                                request_id,
                                approved: false,
                                always_allow_tool: false,
                            });

                            if !decision.approved || cancel.load(Ordering::SeqCst) {
                                denied = true;
                                record.status = if cancel.load(Ordering::SeqCst) {
                                    "cancelled"
                                } else if permission_timed_out {
                                    "timeout"
                                } else {
                                    "denied"
                                }
                                .into();
                                tool_output = if permission_timed_out && record.status == "timeout"
                                {
                                    "Permission request timed out; tool was not executed.".into()
                                } else if cancel.load(Ordering::SeqCst) {
                                    "Cancelled by the user while waiting for approval.".to_string()
                                } else {
                                    format!(
                                        "Permission not granted to run '{}' ({}). Look for an alternative or ask how to proceed.",
                                        tc.function.name,
                                        truncate_chars(&tc.function.arguments, 120)
                                    )
                                };
                            } else {
                                if decision.always_allow_tool
                                    && session_allowable(&tc.function.name)
                                    && !session.allowed_session_tools.contains(&tc.function.name)
                                {
                                    session.allowed_session_tools.push(tc.function.name.clone());
                                }
                                tool_output = dispatch_agent_tool(
                                    state,
                                    &call_id,
                                    &session.id,
                                    &session.workspace,
                                    &session.model_path,
                                    llama,
                                    port,
                                    &tc.function.name,
                                    &parsed_args,
                                    &mut record,
                                    &rag_index,
                                    &mut mcp_sessions,
                                    &mcp_tool_routes,
                                    &cancel,
                                    &emit,
                                )
                                .await;
                            }
                        }
                    } else {
                        tool_output = dispatch_agent_tool(
                            state,
                            &call_id,
                            &session.id,
                            &session.workspace,
                            &session.model_path,
                            llama,
                            port,
                            &tc.function.name,
                            &parsed_args,
                            &mut record,
                            &rag_index,
                            &mut mcp_sessions,
                            &mcp_tool_routes,
                            &cancel,
                            &emit,
                        )
                        .await;
                    }
                }
            }

            if !denied && record.status == "running" {
                record.status = crate::tools::ToolStatus::Success.record_status().into();
            }
            record.duration_ms = t0.elapsed().as_millis() as u64;
            record.output_preview = local_tool_preview(&tool_output, 3600);
            command_verification.observe(&record, &trimmed_prompt);
            // A file mutation invalidates earlier command verification for the active task.
            if let Some(task_id) = &record.task_id {
                if let Ok(mut checks) = state.task_verification.lock() {
                    if matches!(
                        record.name.as_str(),
                        "edit_file"
                            | "write_file"
                            | "delete_file"
                            | "create_excel"
                            | "create_csv"
                            | "create_word"
                            | "create_pdf"
                    ) && record.status != "denied"
                    {
                        checks.insert(task_id.clone(), false);
                    } else if record.successful_command() {
                        if let Some(verified) = checks.get_mut(task_id) {
                            *verified = true;
                        }
                    }
                }
            }
            if record.name == "run_cmd" {
                if let Some(task_id) = &record.task_id {
                    if let Ok(mut failures) = state.task_failed_checks.lock() {
                        if !record.successful_command() {
                            failures
                                .entry(task_id.clone())
                                .or_default()
                                .insert(command_identity(&record.args_json));
                        } else if let Some(commands) = failures.get_mut(task_id) {
                            commands.remove(&command_identity(&record.args_json));
                        }
                    }
                }
            }
            let work_tool = !matches!(
                record.name.as_str(),
                "set_execution_plan" | "update_todo_list" | tool_catalog::ENABLE_TOOL
            );
            if record.name == "set_execution_plan" {
                plan_blocker = plan_errors.observe(
                    &record.status,
                    &tool_output,
                    state.budget.identical_results,
                    &command_verification,
                );
            }
            if record.status == "success" && work_tool {
                if let Some(task_id) = &record.task_id {
                    if let Ok(mut evidence) = state.task_evidence.lock() {
                        evidence
                            .entry(task_id.clone())
                            .or_default()
                            .push(record.id.clone());
                    }
                }
            }

            if has_mmproj {
                if let Some(ref shot) = record.screenshot_path {
                    if Path::new(shot).exists() {
                        attach_shots.push(shot.clone());
                    }
                }
            }

            let check_recovered = if record.name == "run_cmd" {
                let key = (record.task_id.clone(), command_identity(&record.args_json));
                if record.successful_command() {
                    failed_commands.remove(&key)
                } else {
                    failed_commands.insert(key);
                    false
                }
            } else {
                false
            };
            if check_recovered
                || (record.status == "success"
                    && matches!(
                        record.name.as_str(),
                        "edit_file" | "write_file" | "delete_file"
                    )
                    && (record.added_lines > 0
                        || record.removed_lines > 0
                        || (record.name == "write_file" && !record.file_existed)))
            {
                observed_results.clear();
                stagnant = false;
            }
            // Compare actual tool results within the current period of progress.
            if work_tool {
                use std::hash::{Hash, Hasher};
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                record.task_id.hash(&mut hash);
                record.name.hash(&mut hash);
                record.args_json.hash(&mut hash);
                record.status.hash(&mut hash);
                tool_output.hash(&mut hash);
                let count = observed_results.entry(hash.finish()).or_default();
                *count += 1;
                if *count >= state.budget.identical_results {
                    stagnant = true;
                }
            }
            if let Some(last) = session.messages.last_mut() {
                if journaled {
                    *last.tool_calls.last_mut().ok_or("Missing tool intent")? = record.clone();
                } else {
                    last.tool_calls.push(record.clone());
                }
            }
            if let (Ok(plan), Ok(evidence), Ok(failures), Ok(verification), Ok(review_attempts)) = (
                state.execution_plan.lock(),
                state.task_evidence.lock(),
                state.task_failed_checks.lock(),
                state.task_verification.lock(),
                state.task_review_attempts.lock(),
            ) {
                if let Some(plan) = plan.as_ref() {
                    session.execution_checkpoint = Some(json!({
                        "version": 1,
                        "awaitingApproval": work_mode == AgentWorkMode::Plan,
                        "workspace": session.workspace,
                        "originalRequestId": &original_request_id,
                        "plan": plan,
                        "evidence": &*evidence,
                        "failedChecks": &*failures,
                        "verification": &*verification,
                        "commandVerification": &command_verification,
                        "reviewAttempts": &*review_attempts,
                        "telemetry": {
                            "iterations": _step,
                            "iterationLimit": state.budget.iterations,
                            "inferences": state.inference_count.load(Ordering::SeqCst),
                            "inferenceLimit": state.budget.total_inferences,
                            "recoveries": replans,
                            "recoveryLimit": state.budget.recovery_attempts,
                        },
                    }));
                }
            }
            session.updated_at = now_epoch_secs();
            save_session_in(&dir, &mut session).map_err(|error| {
                format!("Could not confirm the tool result in session storage. Reload and inspect the target before retrying. {error}")
            })?;

            let model_tool_status = record.status.clone();
            emit(AgentChatEvent::ToolFinished {
                session_id: session.id.clone(),
                message_id: assistant_msg_id.clone(),
                call: record,
            });

            let mut tool_message =
                tool_result_for_model(&tool_output, tool_result_limit(context_size));
            if adaptive_tools
                && tool_message != tool_output
                && matches!(
                    tc.function.name.as_str(),
                    "read_file" | "list_files" | "grep_search"
                )
            {
                tool_message.push_str("\n[Output shortened. Use grep_search to find a symbol or phrase, then read only the matching line range. For directory listings, scope the path.]");
            }
            llm_messages.push(ChatMessage {
                role: "tool".to_string(),
                content: Some(format!(
                    "[Tool status: {model_tool_status}]\n{tool_message}"
                )),
                tool_calls: None,
                tool_call_id: Some(call_id),
                image_paths: Vec::new(),
            });

            if cancel.load(Ordering::SeqCst) || isolated_review_pending || plan_blocker.is_some() {
                break;
            }
        }

        if isolated_review_pending {
            execution.finish(TurnOutcome::Incomplete);
            final_summary = "Isolated changes are waiting for user review. No proposed changes have been applied. Apply or reject them in the review panel before continuing.".into();
            break;
        }

        if let Some(summary) = plan_blocker.take() {
            execution.finish(TurnOutcome::Incomplete);
            final_summary = summary;
            break;
        }
        if !attach_shots.is_empty() {
            llm_messages.push(ChatMessage {
                role: "user".to_string(),
                content: Some("[Browser screenshot attached for visual inspection]".to_string()),
                tool_calls: None,
                tool_call_id: None,
                image_paths: attach_shots,
            });
        }

        if repeat_count >= 3 {
            llm_messages.push(ChatMessage {
                role: "user".to_string(),
                content: Some(
                    "Notice: you repeated the same tool call 3 times in a row. Change approach or conclude your answer now."
                        .to_string(),
                ),
                tool_calls: None,
                tool_call_id: None,
                image_paths: Vec::new(),
            });
            repeat_count = 0;
        }
    }

    if cancel.load(Ordering::SeqCst) && execution.outcome() == TurnOutcome::StepLimit {
        execution.finish(TurnOutcome::Cancelled);
        final_summary = "Stopped by the user.".to_string();
    }
    if execution.outcome() == TurnOutcome::StepLimit
        || execution.outcome() == TurnOutcome::Incomplete
    {
        if let Some(last) = session.messages.last_mut() {
            last.content
                .push_str(&format!("\n\n[Agent: {}]", final_summary));
        }
    }

    // Persist the terminal outcome with the existing plan checkpoint.
    if let Some(checkpoint) = session
        .execution_checkpoint
        .as_mut()
        .and_then(Value::as_object_mut)
    {
        checkpoint.insert(
            "telemetry".into(),
            json!({
                "iterations": execution.iterations,
                "iterationLimit": state.budget.iterations,
                "inferences": state.inference_count.load(Ordering::SeqCst),
                "inferenceLimit": state.budget.total_inferences,
                "recoveries": replans,
                "recoveryLimit": state.budget.recovery_attempts,
            }),
        );
        checkpoint.insert(
            "outcome".into(),
            json!({
                "status": execution.outcome().as_str(),
                "summary": &final_summary,
                "inferences": state.inference_count.load(Ordering::SeqCst),
                "inferenceLimit": state.budget.total_inferences,
            }),
        );
    }
    session.updated_at = now_epoch_secs();
    save_session_in(&dir, &mut session)?;

    emit(AgentChatEvent::TurnFinished {
        session_id: session.id.clone(),
        status: execution.outcome().as_str().to_string(),
        context_used_chars: used_chars,
        context_max_tokens: context_size,
        summary: final_summary,
    });

    Ok(session)
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_agent_tool<F>(
    state: &AgentTurnState,
    call_id: &str,
    session_id: &str,
    workspace: &str,
    model_path: &str,
    llama: &LlamaCppManager,
    port: Option<u16>,
    name: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    rag_index: &Option<KnowledgeIndex>,
    mcp_sessions: &mut [McpSession],
    mcp_tool_routes: &std::collections::HashMap<String, (usize, String)>,
    cancel: &Arc<AtomicBool>,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    // Defense in depth for callers that reach this dispatcher directly.
    // The Windows broker has a dedicated authorization path in the turn.
    if crate::tools::commands::isolated_tools_required()
        && !isolated_agent_tool_allowed(name, false)
    {
        record.status = "denied".into();
        return "Tool unavailable under strict isolation policy.".into();
    }
    if name == "ask_question" {
        return tool_ask_question(
            state,
            call_id,
            session_id,
            parsed_args,
            record,
            cancel,
            emit,
        )
        .await;
    }

    if name == "write_artifact" {
        return tool_write_artifact(session_id, workspace, parsed_args, record, emit).await;
    }

    if name == "list_artifacts" {
        return tool_list_artifacts(workspace).await;
    }

    if name == "schedule_task" {
        return tool_schedule_task(session_id, workspace, parsed_args, record).await;
    }

    if name == "list_scheduled_tasks" {
        return record.apply_tool_result(list_scheduled_tasks(session_id));
    }

    if name == "cancel_scheduled_task" {
        let id = parsed_args
            .get("task_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return record.apply_tool_result(cancel_scheduled_task(session_id, id));
    }

    if name == "generate_image" {
        return tool_generate_image(workspace, parsed_args, record).await;
    }

    if name == "spawn_parallel_subagents" {
        return tool_spawn_parallel_subagents(
            state,
            workspace,
            model_path,
            llama,
            port,
            parsed_args,
            record,
            rag_index,
            cancel,
        )
        .await;
    }

    if name == "set_execution_plan" {
        return tool_set_execution_plan(
            state,
            session_id,
            workspace,
            model_path,
            llama,
            port,
            parsed_args,
            record,
            rag_index,
            cancel,
            emit,
        )
        .await;
    }

    if name == "update_todo_list" {
        return tool_update_todo_list(session_id, parsed_args, emit).await;
    }

    if name == "run_bg_cmd" {
        let cmd = parsed_args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let result = match start_bg_task(session_id, workspace, cmd) {
            Ok(msg) => ToolResult::success(msg),
            Err(err) => ToolResult::failed(err),
        };
        return record.apply_tool_result(result);
    }

    if name == "bg_task_status" {
        let task_id = parsed_args.get("task_id").and_then(|v| v.as_str());
        let tail = parsed_args
            .get("tail_lines")
            .and_then(|v| v.as_u64())
            .unwrap_or(40) as usize;
        return record.apply_tool_result(get_bg_task_status(session_id, task_id, tail));
    }

    if name == "kill_bg_task" {
        let task_id = parsed_args
            .get("task_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return record.apply_tool_result(kill_bg_task(session_id, task_id));
    }

    if let Some((idx, real_tool)) = mcp_tool_routes.get(name) {
        if let Some(sess) = mcp_sessions.get_mut(*idx) {
            if cancel.load(Ordering::Acquire) {
                record.status = "cancelled".into();
                return "MCP operation cancelled before dispatch.".into();
            }
            let result = tokio::select! {
                biased;
                _ = async {
                    while !cancel.load(Ordering::Acquire) {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                } => None,
                result = sess.call_tool(real_tool, parsed_args.clone()) => Some(result),
            };
            let Some(result) = result else {
                sess.abort();
                record.status = "cancelled".into();
                return "MCP operation cancelled; outcome unknown. Verify before retrying.".into();
            };
            return record.apply_tool_result(match result {
                Ok(out) => ToolResult::success(out),
                Err(err) => ToolResult::failed(format!("MCP tool error ({name}): {err}")),
            });
        }
        record.status = "error".to_string();
        return format!("MCP server session for '{name}' is not connected.");
    }

    if name == "spawn_subagent" {
        return tool_spawn_subagent(
            state,
            workspace,
            model_path,
            llama,
            port,
            parsed_args,
            record,
            rag_index,
            cancel,
        )
        .await;
    }

    let browser_args_owned;
    let effective_args = if name == "browser_action" {
        let mut cloned = parsed_args.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("__session_id".to_string(), json!(session_id));
        }
        browser_args_owned = cloned;
        &browser_args_owned
    } else {
        parsed_args
    };
    run_single_tool(workspace, name, effective_args, record, rag_index, cancel).await
}

#[allow(clippy::too_many_arguments)]
fn verifier_passed(report: &str) -> bool {
    let mut lines = report.lines();
    lines.next() == Some("[Subagent: verifier]") && lines.next().map(str::trim) == Some("PASS")
}

#[cfg(test)]
mod verifier_report_tests {
    use super::verifier_passed;
    #[test]
    fn requires_explicit_verifier_verdict() {
        assert!(verifier_passed("[Subagent: verifier]\nPASS\nEvidence"));
        assert!(!verifier_passed("[Subagent: verifier]\nFAIL\nPASS"));
        assert!(!verifier_passed("[Subagent: verifier] Cancelled."));
        assert!(!verifier_passed("PASS"));
    }
}

#[cfg(test)]
mod command_evidence_tests;

async fn run_single_tool(
    workspace: &str,
    name: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
) -> String {
    if name == "search_knowledge" {
        let result = match rag_index {
            Some(idx) => {
                let q = parsed_args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let k = parsed_args
                    .get("top_k")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5) as usize;
                ToolResult::success(search_bm25(idx, q, k, 6000))
            }
            None => ToolResult::failed("RAG is not enabled in this session."),
        };
        return record.apply_tool_result(result);
    }
    if name == "knowledge_tree" {
        let result = match rag_index {
            Some(idx) => {
                let sub = parsed_args.get("path").and_then(|v| v.as_str());
                ToolResult::success(build_knowledge_tree(idx, sub, 6000))
            }
            None => ToolResult::failed("RAG is not enabled in this session."),
        };
        return record.apply_tool_result(result);
    }

    // Isolated edit/delete receipts come from the same sandbox process that
    // performed the mutation. Never send the original snapshot to the model.
    #[cfg(target_os = "linux")]
    if crate::tools::commands::isolated_tools_required()
        && matches!(name, "edit_file" | "delete_file")
    {
        let Some(rel) = parsed_args.get("path").and_then(Value::as_str) else {
            record.status = "error".into();
            return "Error: missing file path".into();
        };
        let (operation, old, new) = if name == "edit_file" {
            let (Some(old), Some(new)) = (
                parsed_args.get("old_text").and_then(Value::as_str),
                parsed_args.get("new_text").and_then(Value::as_str),
            ) else {
                record.status = "error".into();
                return "Error: missing edit arguments".into();
            };
            ("edit", old, new)
        } else {
            ("delete", "", "")
        };
        if cancel.load(Ordering::SeqCst) {
            record.status = "cancelled".into();
            return "Error: mutation cancelled before execution".into();
        }
        record.file_path = Some(rel.to_owned());
        return match crate::tools::isolated_mutate_text(workspace, rel, operation, old, new).await {
            Ok(receipt) => {
                if let (Some(previous), Some(expected)) = (receipt.previous, receipt.expected) {
                    let valid = if operation == "delete" {
                        expected == "missing"
                    } else {
                        expected.strip_prefix("sha256:").is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    };
                    if valid {
                        record.previous_content = Some(previous);
                        record.file_existed = true;
                        record.undo_expected_state = Some(format!("isolated:{expected}"));
                    }
                }
                if operation == "edit" {
                    format!("File '{rel}' edited successfully.")
                } else {
                    format!("File '{rel}' deleted.")
                }
            }
            Err(e) => {
                record.status = "error".into();
                format!("Error: {e}")
            }
        };
    }

    // Capture pre-mutation snapshot for Undo support
    let is_file_mutation = matches!(name, "edit_file" | "write_file" | "delete_file");
    let mut captured_abs: Option<PathBuf> = None;
    let mut prev_content: Option<String> = None;
    if is_file_mutation {
        if let Some(rel) = parsed_args.get("path").and_then(|v| v.as_str()) {
            record.file_path = Some(rel.to_string());
            if let Ok((abs, existing)) = capture_file_state(workspace, rel) {
                record.file_existed = existing.is_some();
                record.previous_content = existing.clone();
                captured_abs = Some(abs);
                prev_content = existing;
            }
        }
    }

    let result = execute_tool_result_cancellable(workspace, name, parsed_args, Some(cancel)).await;
    let out = record.apply_tool_result(result);
    if record.status == "success"
        && matches!(
            name,
            "create_excel" | "create_csv" | "create_word" | "create_pdf"
        )
    {
        match serde_json::from_str::<Value>(&out).ok().and_then(|result| {
            result
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }) {
            Some(path) => {
                record.file_path = Some(path);
                record.file_existed = false;
            }
            None => record.status = "error".into(),
        }
    }

    if is_file_mutation {
        // Execution status is authoritative; undo still requires matching
        // the independently verified filesystem fingerprint.
        if record.status == "success" {
            if let (Some(abs), Some(rel)) = (captured_abs, record.file_path.as_deref()) {
                // Compute the expected result from the requested change, not from
                // whatever a concurrent writer happens to leave on disk.
                let expected: Option<Option<String>> = match name {
                    "write_file" => parsed_args
                        .get("content")
                        .and_then(Value::as_str)
                        .map(|s| Some(s.to_owned())),
                    "edit_file" => prev_content.as_deref().and_then(|before| {
                        let old = parsed_args.get("old_text").and_then(Value::as_str)?;
                        let new = parsed_args.get("new_text").and_then(Value::as_str)?;
                        crate::tools::apply_fuzzy_edit(before, old, new).map(|(text, _)| Some(text))
                    }),
                    "delete_file" if prev_content.is_some() => Some(None),
                    _ => None,
                };
                if let (Some(expected), Ok((after_path, after_content))) =
                    (expected, capture_file_state(workspace, rel))
                {
                    if after_path == abs
                        && expected == after_content
                        && prev_content != after_content
                    {
                        record.undo_expected_state = Some(crate::tools::file_state_fingerprint(
                            after_content.as_deref(),
                        ));
                        let (diff, add, rem) = compute_compact_diff(
                            prev_content.as_deref(),
                            after_content.as_deref(),
                            rel,
                        );
                        record.diff_preview = Some(diff);
                        record.added_lines = add;
                        record.removed_lines = rem;
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        if record.status == "success"
            && name == "write_file"
            && crate::tools::commands::isolated_tools_required()
        {
            if let (Some(rel), Some(content)) = (
                record.file_path.as_deref(),
                parsed_args.get("content").and_then(Value::as_str),
            ) {
                if let Ok(root) = crate::tools::workspace_root(workspace) {
                    if crate::tools::isolated_read_text_with_limit(
                        &root,
                        Path::new(rel),
                        2 * 1024 * 1024,
                    )
                    .is_ok_and(|current| current == content)
                    {
                        record.undo_expected_state = Some(format!(
                            "isolated:{}",
                            crate::tools::file_state_fingerprint(Some(content))
                        ));
                        record.file_existed = false;
                        record.previous_content = None;
                    }
                }
            }
        }
        if record.undo_expected_state.is_none() {
            record.previous_content = None;
            record.file_existed = false;
        }
    }

    if name == "browser_action" && record.status == "success" {
        if let Ok(val) = serde_json::from_str::<Value>(&out) {
            if let Some(shot) = val.get("screenshot").and_then(|v| v.as_str()) {
                record.screenshot_path = Some(shot.to_string());
            }
            if let Some(cur) = val.get("cursor") {
                record.cursor_x = cur.get("x").and_then(|v| v.as_f64());
                record.cursor_y = cur.get("y").and_then(|v| v.as_f64());
            }
        }
    }

    out
}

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
