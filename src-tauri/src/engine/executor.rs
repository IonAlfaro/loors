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
pub use self::manager::*;
pub use self::run_state::*;
pub use self::workspace::*;

mod nodes;
use nodes::{
    run_agent_node, run_compare_documents_node, run_condition_node, run_context_compactor_node,
    run_custom_node, run_data_transform_node, run_document_node, run_external_rag_node,
    run_for_each_node, run_git_checkpoint_node, run_human_gate_node, run_json_validator_node,
    run_llm_dispatcher_node, run_llm_judge_node, run_loop_guard_node, run_memory_file_node,
    run_output_node, run_rag_node, run_shell_node, run_subgraph_node, run_swarm_node,
    run_task_input_node, run_trigger_node, run_workspace_node,
};

use crate::engine::types::{
    EngineEvent, ExecutionContext, GraphNode, LogStreamKind, NodeKind, RunCheckpoint,
    RunOutcomeKind, WorkflowGraph,
};
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const MAX_SAFETY_STEPS: u32 = 50_000;

#[cfg(test)]
use crate::inference::context_window::{chat_prompt_tokens, local_tool_preview};
mod parsing;
pub(crate) use self::parsing::parse_json_output;
#[cfg(test)]
use self::parsing::{parse_judge_json, parse_judge_verdict, sanitize_route_id};
mod graph_helpers;
mod node_config;
mod run_log;
mod run_loop;
pub(crate) use self::graph_helpers::{missing_required_settings, validate_workflow_graph};
mod isolated_policy;
use self::isolated_policy::isolated_workflow_node_policy;
mod graph_run;
use graph_run::{artifact_collection_plan, new_run_budget, run_research_store, scope_run};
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
    mut run: GraphRun,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcomeKind> + Send>> {
    let depth = run.depth;
    let root_budget = (depth == 0).then(|| new_run_budget(&run.graph, run.checkpoint.as_ref()));
    let usage_run_id = run.run_id.clone();
    // Files the run should keep (entry node `artifacts`), collected once it ends.
    let keep_files = artifact_collection_plan(&run.graph, &run.run_id, depth);
    // Shared research state (see `research_store`): one store per run or campaign, found by
    // every node and branch of the run, wherever its worktree is.
    let research = run_research_store(&run.graph, &run.run_id, depth);
    let (emit, alerts) = alerts::Watch::start(&run.graph, depth, run.emit);
    run.emit = emit;
    // Boxed: nesting one run's state inside another overflows the stack of parallel branches.
    let run_inner = Box::pin(run.run_to_the_end());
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

        NodeKind::KnowledgeRag if node.text("mode", "") == "external" => {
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
mod tests;

#[cfg(test)]
mod stagnation_node_tests {
    use super::*;
    use crate::engine::types::GraphEdge;
    use crate::engine::types::GraphNodeData;
    use crate::research_store::{campaign_dir, Kind, Store};
    use serde_json::json;
    use serde_json::Value;
    use std::path::Path;
    use std::sync::Mutex;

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
