//! "Test this step": runs one step with what earlier steps produced before, and nothing after it.

use super::*;

/// The graph that ends at `node_id`. Failure alerts are left out: a test is not a failure to
/// tell anyone about.
fn ending_at(mut graph: WorkflowGraph, node_id: &str) -> WorkflowGraph {
    let alerts: Vec<String> = graph
        .nodes
        .iter()
        .filter(|n| {
            n.id != node_id && n.data.kind == "notify" && config_bool(n, "onFailure", false)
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
            .find(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))
            .map_or_else(|| ".".into(), |n| config_str(n, "workspace", ".")),
        ..Default::default()
    };
    for node in &graph.nodes {
        let Some(value) = outputs.get(&node.id) else {
            continue;
        };
        seed.node_outputs.insert(node.id.clone(), value.clone());
        seed.node_outputs
            .insert(node.data.title.clone(), value.clone());
        let slot = match node.data.kind.as_str() {
            "agent" => &mut seed.last_agent_output,
            "shell" => &mut seed.last_stdout,
            "llm_judge" => &mut seed.last_judge_reason,
            "email" => &mut seed.last_email_output,
            "memory_file" => &mut seed.last_memory,
            "knowledge_rag" => &mut seed.last_rag_context,
            "http_request" => &mut seed.last_http_response,
            "database" => &mut seed.last_db_result,
            _ => &mut seed.last_custom_output,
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
            tab_id,
            graph,
            backend,
            Some(node_id),
            None,
            Some(seed),
            emit,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
