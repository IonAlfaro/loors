//! Runs a workflow: walks its graph node by node until it ends.
//!
//! `execute_graph` is the way in, `run_node_live` sends each node to the code of its kind, and
//! `NodeCall` is what that code receives. See "The workflow run" in `docs/architecture.md`.

mod helpers;
mod manager;
mod run_state;
mod run_steps;
mod shell;
mod test_step;
mod workspace;
use self::helpers::*;
pub use self::manager::*;
pub use self::run_state::*;
use self::run_steps::*;
use self::shell::*;
pub use self::workspace::*;

mod nodes;
use self::nodes::*;

use crate::engine::types::{
    BranchSummary, CurrentItem, EngineEvent, ExecutionContext, GraphEdge, GraphNode, HumanDecision,
    LastOutputs, LogStreamKind, MainOutput, NodeKind, NodeStatusKind, RunCheckpoint,
    RunOutcomeKind, WorkflowGraph,
};
use crate::engine::workflow_contract;
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{
    parse_inline_tool_calls, resolve_image_path, resolve_load_config_with_profile, ChatMessage,
    ChatRequest, ToolCall, ToolCallFunction,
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

#[cfg(test)]
use crate::inference::context_window::{chat_prompt_tokens, local_tool_preview};
use crate::inference::context_window::{
    chat_tool_bytes, compact_agent_messages, compact_local_agent_messages, compaction_threshold,
    deduplicate_file_reads, local_compaction_threshold,
};
use crate::outbound::{private_network_allowed, Outbound};
use crate::secrets::expand_env_vars;
use crate::text::truncate;
mod parsing;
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
    mcp_config_from_node, node_reasoning_effort, opt_config_str,
};
mod graph_helpers;
use self::graph_helpers::{
    find_connected_model_node, find_connected_nodes_by_handle, find_next_node,
    validate_graph_connections,
};
pub(crate) use self::graph_helpers::{missing_required_settings, validate_workflow_graph};
mod isolated_policy;
use self::isolated_policy::{
    isolated_agent_tool_allowed, isolated_workflow_node_policy, isolated_workflow_workspace,
};
mod graph_run;
use graph_run::{
    artifact_collection_plan, failure_preview, initial_context, new_run_budget,
    node_output_preview, remember_prompt, reroute_failure, run_research_store,
    save_resume_snapshot, scope_run, StepReport,
};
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

mod alerts;
mod database_nodes;
mod email_nodes;
mod integrations;
mod notify_nodes;
pub(crate) use self::notify_nodes::slack_api_base;

pub async fn execute_graph(
    run_id: String,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    open_gates: OpenGates,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
) -> RunOutcomeKind {
    execute_graph_run(GraphRun {
        run_id,
        graph,
        backend,
        llama,
        open_gates,
        cancel,
        emit,
        depth: 0,
        start_node_id: None,
        resume_slot: None,
        checkpoint: None,
    })
    .await
}

/// Everything a run of a graph needs: a whole workflow, a sub-workflow or a parallel branch.
struct GraphRun {
    run_id: String,
    graph: WorkflowGraph,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    open_gates: OpenGates,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
    /// 0 for the run itself, one more for each sub-workflow or branch it is inside of.
    depth: u8,
    /// Where to start, when it is not at the entry node.
    start_node_id: Option<String>,
    /// Receives the state after each node, for "run from here" and for the results of a branch.
    resume_slot: Option<ResumeSlot>,
    /// The saved state of an interrupted run to go on from.
    checkpoint: Option<RunCheckpoint>,
}

/// Runs a graph node by node until it ends. Boxed because nodes run graphs of their own.
fn execute_graph_run(
    run: GraphRun,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> {
    let GraphRun {
        run_id,
        graph,
        backend,
        llama,
        open_gates,
        cancel,
        emit,
        depth,
        start_node_id,
        resume_slot,
        checkpoint,
    } = run;
    let root_budget = (depth == 0).then(|| new_run_budget(&graph, checkpoint.as_ref()));
    let usage_run_id = run_id.clone();
    // Files the run should keep (entry node `artifacts`), collected once it ends.
    let keep_files = artifact_collection_plan(&graph, &run_id, depth);
    // Shared research state (see `research_store`): one store per run or campaign, found by
    // every node and branch of the run, wherever its worktree is.
    let research = run_research_store(&graph, &run_id, depth);
    let (emit, alerts) = alerts::Watch::start(&graph, depth, emit);
    let run_inner = async move {
        let _live_guard = open_live_queue(&run_id, depth);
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
            return finish_run(&emit, run_id, RunOutcomeKind::Failed, 0, summary);
        }

        let (requested_start, start) = match pick_start_node(
            &graph,
            &node_map,
            start_node_id.as_deref(),
            checkpoint.as_ref(),
        ) {
            Ok(found) => found,
            Err(summary) => {
                return finish_run(&emit, run_id, RunOutcomeKind::Failed, 0, summary);
            }
        };

        let mut ctx = match initial_context(
            &graph,
            checkpoint.as_ref(),
            requested_start,
            resume_slot.as_ref(),
        ) {
            Ok(ctx) => ctx,
            Err((total_iterations, summary)) => {
                return finish_run(
                    &emit,
                    run_id,
                    RunOutcomeKind::Failed,
                    total_iterations,
                    summary,
                );
            }
        };

        // A resumed run keeps counting the time it had already used, so a restart does not reset `maxRunSeconds`.
        let run_started = resumed_run_start(checkpoint.as_ref());
        let run_deadline = (ctx.max_run_secs > 0)
            .then(|| run_started.checked_add(std::time::Duration::from_secs(ctx.max_run_secs)))
            .flatten();
        let mut current_id: Option<String> = Some(start.id.clone());
        let mut safety_steps: u32 = checkpoint.as_ref().map_or(0, |cp| cp.steps);

        // Only top-level runs are checkpointed: a sub-workflow or a worker re-runs with its parent.
        let checkpoint_hash = (depth == 0)
            .then(|| {
                open_run_checkpoint(&graph, &run_id, &ctx, &start.id, safety_steps, run_started)
            })
            .flatten();

        while let Some(node_id) = current_id {
            if cancel.load(Ordering::SeqCst) {
                return finish_run(
                    &emit,
                    run_id,
                    RunOutcomeKind::Cancelled,
                    ctx.iteration,
                    "Run stopped by the user.".to_string(),
                );
            }

            safety_steps += 1;
            if let Some((outcome, summary)) =
                run_limit_reached(ctx.max_run_secs, run_started, safety_steps)
            {
                return finish_run(&emit, run_id, outcome, ctx.iteration, summary);
            }

            let Some(node) = node_map.get(&node_id).copied() else {
                return finish_run(
                    &emit,
                    run_id,
                    RunOutcomeKind::Failed,
                    ctx.iteration,
                    format!("Node not found: {node_id}"),
                );
            };

            emit(EngineEvent::NodeStatus {
                run_id: run_id.clone(),
                node_id: node.id.clone(),
                status: NodeStatusKind::Running,
                iteration: ctx.iteration,
                message: None,
            });

            crate::runstore::set_current_node(&node.id);
            if let Some(slot) = &resume_slot {
                remember_prompt(slot, &node.id, &ctx.current_prompt);
            }
            let step_iteration = ctx.iteration;
            let node_started = std::time::Instant::now();
            let call = NodeCall {
                run_id: &run_id,
                node,
                graph: &graph,
                node_map: &node_map,
                backend: &backend,
                llama: &llama,
                open_gates: &open_gates,
                depth,
                cancel: &cancel,
                emit: &emit,
            };
            let step = run_node(call, &mut ctx);
            let step_result =
                within_run_deadline(step, run_deadline, &open_gates, &run_id, &emit).await;
            let elapsed_label = format_duration_ms(node_started.elapsed().as_millis());

            // A node that fails but has an `error` edge hands the failure to that branch, so one
            // bad item in a loop does not end the whole run. Budget exhaustion and cancellation still end it.
            let finished = matches!(step_result, NodeStepOutcome::Finish(..));
            let step_result = reroute_failure(step_result, &graph, node, &mut ctx);
            let failed = finished && matches!(step_result, NodeStepOutcome::Continue(_));

            let report = StepReport {
                emit: &emit,
                run_id: &run_id,
                node,
                step_iteration,
                step: safety_steps,
            };
            match step_result {
                NodeStepOutcome::Continue(out_port) => {
                    if failed {
                        forget_node_output(&mut ctx, node);
                    } else {
                        record_node_output(&mut ctx, node);
                    }
                    let preview = if failed {
                        failure_preview(&ctx)
                    } else {
                        node_output_preview(&ctx, node, &out_port)
                    };
                    report.continued(
                        if failed {
                            NodeStatusKind::Error
                        } else {
                            NodeStatusKind::Success
                        },
                        &ctx,
                        &out_port,
                        preview,
                        elapsed_label,
                    );
                    if !cancel.load(Ordering::SeqCst) {
                        if depth > 0 {
                            keep_branch_snapshot(resume_slot.as_ref(), &ctx);
                        } else if let Some(slot) = &resume_slot {
                            save_resume_snapshot(slot, &ctx);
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
                        keep_branch_snapshot(resume_slot.as_ref(), &ctx);
                    }
                    report.finished(&ctx, &outcome, &summary);
                    return finish_run(&emit, run_id, outcome, ctx.iteration, summary);
                }
            }
        }

        finish_run(
            &emit,
            run_id,
            RunOutcomeKind::Completed,
            ctx.iteration,
            format!("Flow finished in {} iteration(s).", ctx.iteration),
        )
    };
    // Boxed: nesting one run's state inside another overflows the stack of parallel branches.
    let run_inner = Box::pin(run_inner);
    let run_inner = async move {
        let outcome = run_inner.await;
        if let Some(alerts) = alerts {
            Box::pin(alerts.finish()).await;
        }
        outcome
    };
    scope_run(
        run_inner,
        keep_files,
        research,
        root_budget,
        usage_run_id,
        depth,
    )
}

/// The node being run and what it may use of the run it belongs to.
#[derive(Clone, Copy)]
struct NodeCall<'a> {
    run_id: &'a str,
    node: &'a GraphNode,
    graph: &'a WorkflowGraph,
    node_map: &'a HashMap<String, &'a GraphNode>,
    backend: &'a RuntimeBackendKind,
    llama: &'a LlamaCppManager,
    open_gates: &'a OpenGates,
    depth: u8,
    cancel: &'a Arc<AtomicBool>,
    emit: &'a EventEmitter,
}

/// What the run does after a node: follow the edge of a port, or end.
enum NodeStepOutcome {
    Continue(String),
    Finish(RunOutcomeKind, String),
}

/// Runs one node, unless a test or rehearsal policy (see `engine::effects`) answers for it.
async fn run_node(call: NodeCall<'_>, ctx: &mut ExecutionContext) -> NodeStepOutcome {
    let NodeCall {
        run_id, node, emit, ..
    } = call;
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
    let outcome = run_node_live(call, ctx).await;
    if let NodeStepOutcome::Continue(port) = &outcome {
        super::effects::after(node, ctx, Some(port));
    }
    outcome
}

/// Runs one node for real, whatever its kind.
async fn run_node_live(call: NodeCall<'_>, ctx: &mut ExecutionContext) -> NodeStepOutcome {
    let NodeCall {
        run_id,
        node,
        graph,
        node_map,
        backend,
        open_gates,
        cancel,
        emit,
        ..
    } = call;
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

    let missing = node
        .data
        .config
        .values()
        .filter_map(|value| value.as_str())
        .find_map(|text| ctx.missing_field(text));
    if let Some(field) = missing {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            format!("{{{{node:{field}}}}} is not in that step's output."),
        );
    }
    match &node.data.kind {
        NodeKind::Trigger => run_trigger_node(node, ctx, &log),

        NodeKind::TaskInput => run_task_input_node(node, ctx, &log),

        NodeKind::Workspace => run_workspace_node(node, ctx, &log),

        NodeKind::Agent => run_agent_node(call, ctx, &log).await,

        NodeKind::Shell => run_shell_node(node, graph, node_map, ctx, cancel, &log).await,

        NodeKind::Condition => run_condition_node(node, ctx, &log),

        NodeKind::LoopGuard => run_loop_guard_node(run_id, node, graph, ctx, emit, &log),

        NodeKind::GitCheckpoint => run_git_checkpoint_node(node, graph, node_map, ctx, &log).await,

        NodeKind::ContextCompactor => run_context_compactor_node(node, ctx, &log),

        NodeKind::HumanGate => {
            run_human_gate_node(run_id, node, open_gates, ctx, cancel, emit, &log).await
        }

        NodeKind::KnowledgeRag if config_str(node, "mode", "") == "external" => {
            run_external_rag_node(run_id, node, ctx, &log).await
        }

        NodeKind::KnowledgeRag => run_rag_node(node, graph, node_map, backend, ctx, &log).await,

        NodeKind::MemoryFile => run_memory_file_node(node, graph, node_map, ctx, &log).await,

        NodeKind::LlmJudge => run_llm_judge_node(call, ctx, &log).await,

        NodeKind::LlmDispatcher => run_llm_dispatcher_node(call, ctx, &log).await,

        NodeKind::Email => {
            email_nodes::run_email_node(run_id, node, graph, node_map, ctx, &log).await
        }

        NodeKind::Notify => notify_nodes::run_notify_node(node, graph, ctx, &log).await,

        NodeKind::Database => {
            database_nodes::run_database_node(node, graph, node_map, ctx, &log).await
        }

        NodeKind::HttpRequest => integrations::http_request(node, ctx, &log).await,

        NodeKind::Custom => run_custom_node(call, ctx, &log).await,

        NodeKind::Subgraph => run_subgraph_node(call, ctx, &log).await,

        NodeKind::ParallelFanout => run_fanout_node(call, ctx, &log).await,

        NodeKind::ParallelMap => run_parallel_map_node(call, ctx, &log).await,

        NodeKind::Select => run_select_node(node, graph, ctx, &log),

        NodeKind::Swarm => run_swarm_node(call, ctx, &log).await,

        NodeKind::ForEach => run_for_each_node(node, graph, ctx, &log),

        NodeKind::CreateExcel
        | NodeKind::CreateCsv
        | NodeKind::CreateWord
        | NodeKind::CreatePdf
        | NodeKind::ReadDocument
        | NodeKind::ExcelRows
        | NodeKind::CloudFile => run_document_node(run_id, node, graph, node_map, ctx, &log).await,

        NodeKind::CompareDocuments => {
            run_compare_documents_node(run_id, node, graph, node_map, ctx, &log).await
        }

        NodeKind::DataTransform => run_data_transform_node(node, ctx, &log),

        NodeKind::Verifier => run_verifier_node(node, graph, node_map, ctx, cancel, &log).await,

        NodeKind::ResearchState => run_research_state_node(node, ctx, &log),

        NodeKind::Kernel => run_kernel_node(node, graph, node_map, ctx, cancel, &log).await,

        NodeKind::KnowledgeIngest => {
            run_ingest_node(node, graph, node_map, ctx, cancel, &log).await
        }

        NodeKind::JsonValidator => run_json_validator_node(node, graph, ctx, &log).await,

        NodeKind::Output => run_output_node(node, ctx, &log),

        // They give something to the steps they are connected to, and do nothing on their own.
        kind @ (NodeKind::LocalModel
        | NodeKind::Skill
        | NodeKind::McpServer
        | NodeKind::Unknown(_)) => {
            log(
                ctx.iteration,
                LogStreamKind::System,
                format!("Node '{kind}' skipped in the execution flow."),
            );
            NodeStepOutcome::Continue("exec".to_string())
        }
    }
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
            !NodeKind::from(kind).allowed_in_isolation(),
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
        assert!(
            NodeKind::from(kind).allowed_in_isolation(),
            "should allow {kind}"
        );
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
mod tests;

#[cfg(test)]
mod stagnation_node_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use crate::research_store::{campaign_dir, Kind, Store};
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
            Arc::default(),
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
