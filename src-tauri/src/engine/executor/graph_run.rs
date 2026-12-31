//! Pieces of `execute_graph_inner`: run-level setup, the entry-node context, per-step
//! reporting and the scopes a run executes inside.

use super::*;

/// LLM-call budget shared by a whole run. A resumed run keeps the calls it had left, so a
/// restart cannot be used to reset it.
pub(super) fn new_run_budget(
    graph: &WorkflowGraph,
    checkpoint: Option<&RunCheckpoint>,
) -> Arc<RunLlmBudget> {
    let limit = graph
        .nodes
        .iter()
        .find(|node| matches!(node.data.kind.as_str(), "task_input" | "trigger"))
        .map_or(0, |node| config_u64(node, "maxLlmCalls", 0) as usize);
    let remaining = checkpoint
        .and_then(|cp| cp.llm_budget_remaining)
        .map_or(limit, |left| (left as usize).min(limit));
    Arc::new(RunLlmBudget {
        limit,
        remaining: Mutex::new(remaining),
    })
}

/// Files the run should keep (entry node `artifacts`): patterns, workspace, run id and start time.
pub(super) fn artifact_collection_plan(
    graph: &WorkflowGraph,
    run_id: &str,
    depth: u8,
) -> Option<(Vec<String>, String, String, std::time::SystemTime)> {
    if depth != 0 {
        return None;
    }
    let entry = graph
        .nodes
        .iter()
        .find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))?;
    let patterns = super::super::artifacts::parse_patterns(&config_str(entry, "artifacts", ""));
    (!patterns.is_empty()).then(|| {
        (
            patterns,
            config_str(entry, "workspace", "."),
            run_id.to_string(),
            std::time::SystemTime::now(),
        )
    })
}

/// Shared research state (see `research_store`): one store per run or campaign, found by
/// every node and branch of the run, wherever its worktree is.
pub(super) fn run_research_store(
    graph: &WorkflowGraph,
    run_id: &str,
    depth: u8,
) -> Option<Arc<super::super::research_store::Store>> {
    if depth != 0 {
        return None;
    }
    let entry = graph
        .nodes
        .iter()
        .find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))?;
    let dir = super::super::research_store::campaign_dir(
        &config_str(entry, "workspace", "."),
        // The notebook belongs to the workflow, not to one run: pressing Run again continues
        // from what the previous runs recorded (claims, dead ends, scores, sources).
        &config_str(entry, "researchCampaign", &graph.name),
        run_id,
    );
    Some(Arc::new(super::super::research_store::Store::with_run(
        dir, run_id,
    )))
}

/// The context a run starts with: the checkpoint's when resuming, otherwise a fresh one fed by
/// the entry node and, for a branch, by the parent's snapshot. `Err` is (iterations, summary).
pub(super) fn initial_context(
    graph: &WorkflowGraph,
    checkpoint: Option<&RunCheckpoint>,
    requested_start: Option<&GraphNode>,
    resume_slot: Option<&ResumeSlot>,
) -> Result<ExecutionContext, (u32, String)> {
    let mut ctx = match checkpoint {
        Some(cp) => cp.ctx.clone(),
        None => ExecutionContext {
            iteration: 1,
            ..Default::default()
        },
    };
    if checkpoint.is_some() && !ctx.workspace.is_empty() && !Path::new(&ctx.workspace).is_dir() {
        return Err((
            ctx.iteration,
            "The working folder of the interrupted run is no longer available.".into(),
        ));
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
        if let Some(slot) = resume_slot {
            if let Ok(snapshot) = slot.lock() {
                if let Some(snapshot) = snapshot.as_ref() {
                    if !snapshot.workspace.is_empty() && !Path::new(&snapshot.workspace).is_dir() {
                        return Err((0, "The saved working folder is no longer available.".into()));
                    }
                    snapshot.hydrate_into(&mut ctx);
                    // The prompt the step had then, which an earlier step may have rewritten.
                    if let Some(prompt) =
                        requested_start.and_then(|start| snapshot.prompts.get(&start.id))
                    {
                        ctx.current_prompt = prompt.clone();
                    }
                }
            }
        }
    }
    Ok(ctx)
}

/// Whether an exhausted outcome is one agent's cut-off or empty answer, not a run-wide limit.
pub(in crate::engine) fn agent_gave_no_answer(message: &str) -> bool {
    message == AGENT_SYNTHESIS_TRUNCATED || message == AGENT_NO_ANSWER
}

/// A node that fails but has an `error` edge hands the failure to that branch, so one bad item
/// in a loop does not end the whole run. Budget exhaustion and cancellation still end it.
pub(super) fn reroute_failure(
    step_result: NodeStepOutcome,
    graph: &WorkflowGraph,
    node: &GraphNode,
    ctx: &mut ExecutionContext,
) -> NodeStepOutcome {
    match step_result {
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
            if agent_gave_no_answer(&message)
                && find_next_node(&graph.edges, &node.id, "error").is_some() =>
        {
            ctx.last_stderr = message;
            NodeStepOutcome::Continue("error".to_string())
        }
        other => other,
    }
}

/// The port of an output, its beginning, and whether there is more of it.
pub(super) type OutputPreview = (Option<String>, Option<String>, bool);

/// What a step that failed and went on by its `error` edge is reported with: the reason.
pub(super) fn failure_preview(ctx: &ExecutionContext) -> OutputPreview {
    let reason = ctx.last_stderr.chars().take(2000).collect();
    (Some("error".into()), Some(reason), false)
}

/// The output a finished node is reported with: (port it came from, truncated preview, was cut).
pub(super) fn node_output_preview(
    ctx: &ExecutionContext,
    node: &GraphNode,
    out_port: &str,
) -> OutputPreview {
    let value = match node.data.kind.as_str() {
        "agent" => Some(("response", ctx.last_agent_output.as_str())),
        "shell" if ctx.last_stdout.is_empty() => Some(("stderr", ctx.last_stderr.as_str())),
        "shell" => Some(("stdout", ctx.last_stdout.as_str())),
        "email" => Some((out_port, ctx.last_email_output.as_str())),
        "data_transform" | "llm_dispatcher" | "compare_documents" => ctx
            .node_outputs
            .get(&node.id)
            .map(|value| (out_port, value.as_str())),
        "create_excel" | "create_csv" | "create_word" | "create_pdf" | "read_document"
        | "excel_rows" | "cloud_file" => ctx
            .node_outputs
            .get(&node.id)
            .map(|value| ("exec", value.as_str())),
        // Any other step that leaves an output, so history can show what it produced.
        _ => ctx
            .node_outputs
            .get(&node.id)
            .map(|value| (out_port, value.as_str())),
    };
    const PREVIEW_CHARS: usize = 2000;
    let (preview, truncated) = value.map_or((None, false), |(_, text)| {
        let text = mask_secrets(text);
        let mut chars = text.chars();
        let preview = chars.by_ref().take(PREVIEW_CHARS).collect();
        (Some(preview), chars.next().is_some())
    });
    (value.map(|(port, _)| port.into()), preview, truncated)
}

/// Hides the values of fields that hold credentials in a JSON output before it is stored.
fn mask_secrets(text: &str) -> std::borrow::Cow<'_, str> {
    fn mask(value: &mut serde_json::Value) -> bool {
        let mut found = false;
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    let key = key.to_ascii_lowercase().replace('-', "_");
                    if [
                        "password",
                        "secret",
                        "client_secret",
                        "access_token",
                        "refresh_token",
                        "id_token",
                        "api_key",
                        "apikey",
                        "authorization",
                    ]
                    .contains(&key.as_str())
                    {
                        *value = "***".into();
                        found = true;
                    } else {
                        found |= mask(value);
                    }
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    found |= mask(item);
                }
            }
            _ => {}
        }
        found
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(text) else {
        return text.into();
    };
    if mask(&mut value) {
        value.to_string().into()
    } else {
        text.into()
    }
}

#[cfg(test)]
#[test]
fn stored_previews_hide_credentials() {
    let masked = mask_secrets(r#"{"data":[{"Access-Token":"abc","total":5}]}"#);
    assert!(!masked.contains("abc") && masked.contains("\"total\":5"));
    assert_eq!(mask_secrets("plain text"), "plain text");
}

/// Notes the prompt a step is about to work with, so "run from here" gives it the same one.
pub(super) fn remember_prompt(slot: &ResumeSlot, node_id: &str, prompt: &str) {
    if let Ok(mut saved) = slot.lock() {
        if let Some(saved) = saved.as_mut() {
            saved.prompts.insert(node_id.into(), prompt.into());
        }
    }
}

/// Remembers the state after a step so "run from here" can start from it. Too big a state
/// (over 4 MB of text) is not kept.
pub(super) fn save_resume_snapshot(slot: &ResumeSlot, ctx: &ExecutionContext) {
    let Ok(mut saved) = slot.lock() else {
        return;
    };
    let prompts = saved.take().map(|s| s.prompts).unwrap_or_default();
    let size = ctx
        .node_outputs
        .iter()
        .chain(&prompts)
        .fold(0usize, |n, (k, v)| {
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
        &ctx.last_swarm_output,
        &ctx.last_swarm_board,
        &ctx.current_item,
    ]
    .iter()
    .fold(0usize, |n, v| n.saturating_add(v.len()));
    *saved = if size.saturating_add(extra) <= 4 * 1024 * 1024 {
        Some(LastRunSnapshot {
            prompts,
            ..LastRunSnapshot::from_ctx(ctx)
        })
    } else {
        None
    };
}

type RunFuture = std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>>;

/// Wraps the run in the scopes it needs: artifact collection afterwards, kernel sessions and
/// research notebook, and (for the root run) the LLM budget and usage accounting.
pub(super) fn scope_run<F>(
    run_inner: F,
    keep_files: Option<(Vec<String>, String, String, std::time::SystemTime)>,
    research: Option<Arc<super::super::research_store::Store>>,
    root_budget: Option<Arc<RunLlmBudget>>,
    usage_run_id: String,
    depth: u8,
) -> RunFuture
where
    F: std::future::Future<Output = RunOutcomeKind> + Send + 'static,
{
    let run = async move {
        let outcome = run_inner.await;
        if let Some((patterns, workspace, id, since)) = keep_files {
            let base = super::super::artifacts::base();
            let kept = tokio::task::spawn_blocking(move || {
                super::super::artifacts::collect(&base, &id, &workspace, &patterns, since)
            })
            .await;
            if let Ok(Err(err)) = kept {
                eprintln!("[artifacts] {err}");
            }
        }
        outcome
    };
    // Kernel sessions (see `kernel`): one set per run, shared by its branches, killed with the run.
    let run: RunFuture = if depth == 0 {
        Box::pin(super::super::kernel::scope(
            super::super::kernel::Sessions::new(),
            run,
        ))
    } else {
        Box::pin(run)
    };
    let run: RunFuture = match research {
        Some(store) => Box::pin(super::super::research_store::scope(store, run)),
        None => Box::pin(run),
    };
    match root_budget {
        Some(budget) => Box::pin(
            RUN_LLM_BUDGET.scope(budget, crate::runstore::with_run_scope(usage_run_id, run)),
        ),
        None => run,
    }
}

/// Reports how one step of a run ended.
pub(super) struct StepReport<'a> {
    pub(super) emit: &'a EventEmitter,
    pub(super) run_id: &'a str,
    pub(super) node: &'a GraphNode,
    pub(super) step_iteration: u32,
    pub(super) step: u32,
}

impl StepReport<'_> {
    /// The run goes on from this step: it worked, or it failed and has an `error` edge.
    pub(super) fn continued(
        &self,
        status: NodeStatusKind,
        ctx: &ExecutionContext,
        out_port: &str,
        (value_port, value_preview, value_truncated): OutputPreview,
        elapsed_label: String,
    ) {
        (self.emit)(EngineEvent::NodeResult {
            run_id: self.run_id.to_string(),
            node_id: self.node.id.clone(),
            status: status.clone(),
            iteration: self.step_iteration,
            step: self.step,
            out_port: Some(out_port.to_string()),
            value_port,
            value_preview,
            value_truncated,
        });
        (self.emit)(EngineEvent::NodeStatus {
            run_id: self.run_id.to_string(),
            node_id: self.node.id.clone(),
            status,
            iteration: ctx.iteration,
            message: Some(elapsed_label),
        });
    }

    pub(super) fn finished(&self, ctx: &ExecutionContext, outcome: &RunOutcomeKind, summary: &str) {
        let node_status = match outcome {
            RunOutcomeKind::Completed => NodeStatusKind::Success,
            RunOutcomeKind::Exhausted => NodeStatusKind::Paused,
            RunOutcomeKind::Failed | RunOutcomeKind::Cancelled => NodeStatusKind::Error,
        };
        (self.emit)(EngineEvent::NodeResult {
            run_id: self.run_id.to_string(),
            node_id: self.node.id.clone(),
            status: node_status.clone(),
            iteration: self.step_iteration,
            step: self.step,
            out_port: None,
            value_port: None,
            value_preview: None,
            value_truncated: false,
        });
        (self.emit)(EngineEvent::NodeStatus {
            run_id: self.run_id.to_string(),
            node_id: self.node.id.clone(),
            status: node_status,
            iteration: ctx.iteration,
            message: Some(summary.to_string()),
        });
    }
}
