pub(crate) mod context;
#[cfg(test)]
mod harness_plan_tests;
#[cfg(test)]
mod local_model_benchmark;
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
use self::tool_handlers::*;
use self::turn_loop::*;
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
    let original_request_id = original_request_id(&session, resume_requested);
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
    session
        .messages
        .push(new_assistant_message(assistant_msg_id.clone()));
    // Optional RAG index & Mini-Repo-Map (only when a real project workspace is linked)
    let has_workspace = !session.workspace.trim().is_empty() && session.workspace.trim() != ".";
    let mut rag_index: Option<KnowledgeIndex> = None;
    let mut system_prompt = base_system_prompt(&session, has_workspace, is_cloud);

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
    append_policy_prompt(
        &mut base_system_prompt,
        strict_isolation,
        adaptive_tools,
        work_mode,
    );

    let observed_results: HashMap<u64, usize> = HashMap::new();
    let failed_commands = HashSet::new();
    let stagnant = false;
    let replans = 0usize;
    let last_call_sig = String::new();
    let repeat_count: u32 = 0;
    // A response that ran out of tokens without output (reasoning loop) is retried with less reasoning and a firmer repeat penalty.
    let degenerate_retries: u32 = 0;
    // A turn is only completed after an explicit non-truncated final response.
    let execution = ExecutionState::new(max_steps);
    let plan_reminders = 0usize;
    let plan_errors = PlanUpdateFailures::default();
    let plan_blocker = None;
    let retried_tool_summary = false;
    let rejected_tool_recoveries = 0usize;
    let premature_finish_recoveries = 0usize;
    let prompted_additional_check = false;
    let command_verification =
        command_verification_for(&session, resume_requested, &trimmed_prompt)?;
    let mut initial_tools = Vec::new();
    if resume_requested {
        initial_tools.push("set_execution_plan");
    }
    if !command_verification.pending_before_edit.is_empty() {
        initial_tools.push("run_cmd");
    }
    let tool_catalog = tool_catalog::ToolCatalog::new(tool_defs, adaptive_tools, &initial_tools);
    let rejected_commands = RejectedCommands::default();
    let final_summary =
        format!("Iteration budget exhausted ({max_steps}); work may be incomplete.");
    let used_chars = 0;
    // Only mutated by the Windows isolated-execution path.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let isolated_review_pending = false;
    // Do not allow the same turn to fall back to host tools after the
    // isolated execution boundary has been selected.
    // Only mutated by the Windows isolated-execution path.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let isolated_command_selected = false;

    // Freeze the system prompt once before the loop so local KV-cache and
    // provider prompt-cache prefixes remain invariant across steps.
    if let Some(system) = llm_messages.first_mut().filter(|m| m.role == "system") {
        system.content = Some(base_system_prompt);
    }

    let mut lp = TurnLoop {
        #[cfg(test)]
        benchmark,
        _spanish,
        adaptive_tools,
        bounded_context,
        cancel,
        command_verification,
        context_size,
        degenerate_retries,
        desktop_broker,
        dir,
        effective_compact_budget,
        emit,
        execution,
        failed_commands,
        final_summary,
        has_mmproj,
        has_workspace,
        is_cloud,
        isolated_command_selected,
        isolated_review_pending,
        last_call_sig,
        llama,
        llm_messages,
        max_steps,
        mcp_sessions,
        mcp_tool_routes,
        observed_results,
        original_request_id,
        owner_state,
        plan_blocker,
        plan_errors,
        plan_reminders,
        port,
        premature_finish_recoveries,
        profile,
        prompted_additional_check,
        rag_index,
        rejected_commands,
        rejected_tool_recoveries,
        repeat_count,
        replans,
        retried_tool_summary,
        stagnant,
        state,
        strict_isolation,
        tool_catalog,
        trimmed_prompt,
        used_chars,
        work_mode,
    };
    for _step in 1..=lp.max_steps {
        if lp.cancel.load(Ordering::SeqCst) {
            lp.execution.finish(TurnOutcome::Cancelled);
            lp.final_summary = "Stopped by the user.".to_string();
            break;
        }
        if lp.recover_from_stagnation(&mut session)?.is_none() {
            break;
        }
        if !lp.execution.begin_iteration() {
            break;
        }
        if !lp.state.reserve_inference() {
            lp.execution.finish(TurnOutcome::Incomplete);
            lp.final_summary = format!(
                "Total model call budget exhausted ({}); work may be incomplete.",
                lp.state.budget.total_inferences,
            );
            break;
        }
        lp.emit_progress(&session.id);
        // Preserve each model iteration as its own chronological assistant message.
        let assistant_msg_id = if _step == 1 {
            assistant_msg_id.clone()
        } else {
            let id = format!("{}-{}", assistant_msg_id, _step);
            session.messages.push(new_assistant_message(id.clone()));
            id
        };

        let Some((request_tools, request_messages, prompt_tokens)) =
            lp.prepare_request(&mut session).await?
        else {
            break;
        };

        let resp = match lp
            .run_inference(
                _step,
                &assistant_msg_id,
                request_messages,
                &request_tools,
                prompt_tokens,
                &mut session,
            )
            .await?
        {
            StepFlow::Next(v) => v,
            StepFlow::Break => break,
            StepFlow::Continue => continue,
        };

        if let Some(last) = session.messages.last_mut() {
            last.tokens_per_second = resp.tokens_per_second;
            last.prefill_ms = resp.prefill_ms;
            last.generation_ms = resp.generation_ms;
            last.prompt_tokens = resp.prompt_tokens;
            last.context_capacity = (lp.context_size > 0).then_some(lp.context_size);
        }
        let output_truncated = resp.finish_reason.as_deref() == Some("length");
        let mut tool_calls = if output_truncated {
            Vec::new()
        } else {
            resp.tool_calls.clone()
        };
        if !output_truncated && !resp.content.trim().is_empty() || !tool_calls.is_empty() {
            lp.degenerate_retries = 0;
        }
        if !output_truncated && tool_calls.is_empty() && resp.content.contains("<tool_call>") {
            tool_calls = parse_inline_tool_calls(&resp.content);
        }

        if tool_calls.is_empty() {
            match lp
                .finish_without_tool_calls(
                    _step,
                    &output_truncated,
                    &request_tools,
                    &resp,
                    &mut session,
                    &turn,
                )
                .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
            }
            break;
        }

        lp.llm_messages.push(ChatMessage {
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

        lp.note_call_signature(&tool_calls);

        lp.execution.execute_tools();
        let mut attach_shots: Vec<String> = Vec::new();

        for tc in tool_calls {
            match lp
                .execute_tool_call(
                    _step,
                    &assistant_msg_id,
                    &mut attach_shots,
                    &request_tools,
                    &mut session,
                    &tc,
                )
                .await?
            {
                StepFlow::Next(()) => {}
                StepFlow::Break => break,
                StepFlow::Continue => continue,
            }
        }

        if lp.settle_after_tools(attach_shots) {
            break;
        }
    }

    lp.conclude(&mut session)?;

    Ok(session)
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
