//! Rehearsal of a whole workflow for Studio: nothing that reaches outside the run is executed
//! and the answer lists what would have been sent, written or run.
//!
//! Steps that would not honour that are named and the rehearsal does not start: a `swarm`'s
//! workers and an external knowledge search run on their own and would do real work.

use super::effects::{Call, EffectPolicy, Mode};
use super::types::{GraphNode, RunOutcomeKind};
use super::{suite, WorkflowGraph};
use crate::engine::types::NodeKind;
use serde::Serialize;
use serde_json::{Map, Value};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(120);
/// Sub-workflows inside sub-workflows are followed this far.
const DEPTH: usize = 8;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Unsimulated {
    pub node_id: String,
    pub title: String,
    pub kind: NodeKind,
    pub reason: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Simulation {
    pub calls: Vec<Call>,
    /// `completed`, `exhausted`, `failed`, `cancelled` or `timeout`.
    pub outcome: String,
    pub summary: String,
    pub visited: Vec<String>,
}

fn why_not(node: &GraphNode) -> Option<&'static str> {
    match &node.data.kind {
        NodeKind::Swarm => Some("its workers run on their own and cannot be rehearsed"),
        NodeKind::KnowledgeRag
            if node.data.config.get("mode").and_then(|v| v.as_str()) == Some("external") =>
        {
            Some("it searches an external service")
        }
        _ => None,
    }
}

fn collect(graph: &WorkflowGraph, workspace: &str, depth: usize, found: &mut Vec<Unsimulated>) {
    for node in &graph.nodes {
        let reason = if let Some(reason) = why_not(node) {
            Some(reason.to_string())
        } else if node.data.kind == NodeKind::Subgraph {
            let sub = match super::subflows::embedded(node) {
                Some(Ok(sub)) => Ok(sub),
                Some(Err(e)) => Err(e),
                None => {
                    let path = node
                        .data
                        .config
                        .get("workflowPath")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    super::subflows::read(workspace, path)
                        .map_err(|e| format!("sub-workflow '{path}' cannot be read: {e}"))
                        .and_then(|raw| {
                            serde_json::from_str::<WorkflowGraph>(&raw)
                                .map_err(|e| format!("sub-workflow '{path}' is invalid: {e}"))
                        })
                }
            };
            match sub {
                Ok(_) if depth >= DEPTH => Some("sub-workflows are nested too deep".to_string()),
                Ok(sub) => {
                    collect(&sub, workspace, depth + 1, found);
                    None
                }
                Err(e) => Some(e),
            }
        } else {
            None
        };
        if let Some(reason) = reason {
            found.push(Unsimulated {
                node_id: node.id.clone(),
                title: node.data.title.clone(),
                kind: node.data.kind.clone(),
                reason,
            });
        }
    }
}

/// The steps of `graph`, sub-workflows included, that a rehearsal could not keep from acting.
pub fn unsimulated(graph: &WorkflowGraph) -> Vec<Unsimulated> {
    let workspace = graph
        .nodes
        .iter()
        .find(|n| n.data.kind == NodeKind::TaskInput)
        .and_then(|n| n.data.config.get("workspace"))
        .and_then(|v| v.as_str())
        .unwrap_or(".");
    let mut found = Vec::new();
    collect(graph, workspace, 0, &mut found);
    found
}

pub async fn simulate(graph: WorkflowGraph) -> Result<Simulation, String> {
    simulate_with(graph, &Map::new()).await
}

/// Like [`simulate`], with the answers some steps would have given, by node id or title.
pub async fn simulate_with(
    graph: WorkflowGraph,
    answers: &Map<String, Value>,
) -> Result<Simulation, String> {
    super::executor::validate_workflow_graph(&graph)?;
    let blocked = unsimulated(&graph);
    if !blocked.is_empty() {
        let names: Vec<String> = blocked
            .iter()
            .map(|b| format!("'{}' ({}): {}", b.title, b.kind, b.reason))
            .collect();
        return Err(format!(
            "It cannot be simulated without doing real work: {}",
            names.join("; ")
        ));
    }
    let policy = EffectPolicy::new(Mode::DryRun, answers);
    let seen = suite::observe(graph, &policy, TIMEOUT).await;
    let outcome = match seen.outcome {
        Some(RunOutcomeKind::Completed) => "completed",
        Some(RunOutcomeKind::Exhausted) => "exhausted",
        Some(RunOutcomeKind::Cancelled) => "cancelled",
        Some(RunOutcomeKind::Failed) => "failed",
        None => "timeout",
    };
    Ok(Simulation {
        calls: seen.calls,
        outcome: outcome.into(),
        summary: seen.summary,
        visited: seen.visited.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests;
