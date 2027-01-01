//! "Test this step": runs one step with what earlier steps produced before, and nothing after it.

use super::manager::{EngineManager, RunStart};
use super::run_state::LastRunSnapshot;
use crate::engine::types::{EngineEvent, MainOutput, NodeKind, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use std::collections::HashMap;

/// The graph that ends at `node_id`. Failure alerts are left out: a test is not a failure to
/// tell anyone about.
fn ending_at(mut graph: WorkflowGraph, node_id: &str) -> WorkflowGraph {
    for node in &mut graph.nodes {
        node.data.config.remove("miniAppOutput");
    }
    let alerts: Vec<String> = graph
        .nodes
        .iter()
        .filter(|n| {
            n.id != node_id && n.data.kind == NodeKind::Notify && n.flag("onFailure", false)
        })
        .map(|n| n.id.clone())
        .collect();
    graph.nodes.retain(|n| !alerts.contains(&n.id));
    graph.edges.retain(|e| {
        e.source != node_id && !alerts.contains(&e.source) && !alerts.contains(&e.target)
    });
    graph
}

/// The context a run would have had, rebuilt from the outputs kept in the history.
fn seeded(graph: &WorkflowGraph, outputs: &HashMap<String, String>) -> LastRunSnapshot {
    let mut seed = LastRunSnapshot {
        workspace: graph
            .nodes
            .iter()
            .find(|n| n.data.kind.is_entry())
            .map_or_else(|| ".".into(), |n| n.text("workspace", ".")),
        ..Default::default()
    };
    for node in &graph.nodes {
        let Some(value) = outputs.get(&node.id) else {
            continue;
        };
        seed.node_outputs.insert(node.id.clone(), value.clone());
        seed.node_outputs
            .insert(node.data.title.clone(), value.clone());
        let slot = match node.data.kind.main_output() {
            MainOutput::Agent => &mut seed.last.agent_output,
            MainOutput::Stdout => &mut seed.last.stdout,
            MainOutput::JudgeReason => &mut seed.last.judge_reason,
            MainOutput::Email => &mut seed.last.email.output,
            MainOutput::Memory => &mut seed.last.memory,
            MainOutput::Knowledge => &mut seed.last.rag_context,
            MainOutput::HttpResponse => &mut seed.last.http.response,
            MainOutput::DatabaseResult => &mut seed.last.db.result,
            MainOutput::Custom
            | MainOutput::CurrentItem
            | MainOutput::GitDiff
            | MainOutput::Own => &mut seed.last.custom_output,
        };
        slot.clone_from(value);
    }
    seed
}

impl EngineManager {
    pub fn test_step_in_tab<F>(
        &self,
        tab_id: Option<String>,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        node_id: String,
        outputs: HashMap<String, String>,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        let graph = ending_at(graph, &node_id);
        let seed = seeded(&graph, &outputs);
        self.start_run_inner(
            RunStart {
                tab_id,
                graph,
                backend,
                start_node_id: Some(node_id),
                inherit_context: false,
                resume: None,
                seed: Some(seed),
            },
            emit,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::types::RunOutcomeKind;

    #[tokio::test]
    async fn only_the_step_runs_and_it_sees_the_earlier_data() {
        let graph: WorkflowGraph = serde_json::from_value(serde_json::json!({
            "name": "test step",
            "nodes": [
                {"id": "in", "data": {"kind": "task_input", "title": "In", "config": {"prompt": "x"}}},
                {"id": "read", "data": {"kind": "json_validator", "title": "Read", "config": {}}},
                {"id": "big", "data": {"kind": "condition", "title": "Big?",
                    "config": {"expression": "{{node:read.total}} > 1000"}}},
                {"id": "after", "data": {"kind": "output", "title": "After", "config": {}}}
            ],
            "edges": [
                {"id": "a", "source": "in", "sourceHandle": "exec", "target": "big"},
                {"id": "c", "source": "big", "sourceHandle": "true", "target": "after"}
            ]
        }))
        .unwrap();
        let (send, mut events) = tokio::sync::mpsc::unbounded_channel();
        let manager = EngineManager::default();
        manager
            .test_step_in_tab(
                None,
                graph,
                RuntimeBackendKind::Auto,
                "big".into(),
                HashMap::from([("read".into(), r#"{"total": 1200}"#.into())]),
                move |event| drop(send.send(event)),
            )
            .unwrap();
        let mut ran = Vec::new();
        let mut taken = None;
        let outcome = loop {
            match events.recv().await.expect("the run ends") {
                EngineEvent::NodeResult {
                    node_id, out_port, ..
                } => {
                    ran.push(node_id);
                    taken = out_port;
                }
                EngineEvent::RunFinished { outcome, .. } => break outcome,
                _ => {}
            }
        };
        assert_eq!(ran, ["big"]);
        assert_eq!(taken.as_deref(), Some("true"));
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
    }
}
