//! Checks on a workflow before it runs, and following its connections.

use super::isolated_policy::isolated_workflow_node_policy;
use super::parsing::parse_dispatcher_routes;
use crate::engine::types::{GraphEdge, GraphNode, NodeKind, WorkflowGraph};
use crate::engine::workflow_contract;
use std::collections::{HashMap, HashSet};

pub(crate) fn validate_workflow_graph(graph: &WorkflowGraph) -> Result<(), String> {
    let nodes: HashMap<String, &GraphNode> =
        graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
    validate_graph_connections(graph, &nodes)
}

/// Nodes that would fail as soon as they ran. Not part of `validate_workflow_graph`: at run time
/// such a failure can be caught by an `error` edge, so only `loors validate` and Studio block it.
pub(crate) fn missing_required_settings(graph: &WorkflowGraph) -> Result<(), String> {
    for node in &graph.nodes {
        if let Some(key) =
            workflow_contract::missing_config(node.data.kind.as_str(), |key| node.setting(key))
        {
            return Err(format!(
                "Node '{}' is missing the required setting '{key}'.",
                node.data.title
            ));
        }
    }
    Ok(())
}

pub(super) fn contract_port_exists(
    kind: &str,
    direction: &str,
    port: &str,
    node: &GraphNode,
) -> bool {
    if workflow_contract::static_port_exists(kind, direction, port) {
        return true;
    }
    if direction == "outputs" && workflow_contract::has_dynamic_dispatcher_outputs(kind) {
        return port == "fallback"
            || parse_dispatcher_routes(node.setting("routes"))
                .iter()
                .any(|route| route.id == port);
    }
    false
}

pub(super) fn validate_graph_connections(
    graph: &WorkflowGraph,
    nodes: &HashMap<String, &GraphNode>,
) -> Result<(), String> {
    if graph.nodes.len() > 512 || graph.edges.len() > 4096 {
        return Err("Workflow exceeds node or edge limit".into());
    }
    let mut config_bytes = 0usize;
    for node in &graph.nodes {
        if !workflow_contract::known_node(node.data.kind.as_str()) {
            return Err(format!(
                "Workflow node '{}' has unknown type '{}'.",
                node.data.title, node.data.kind
            ));
        }
        isolated_workflow_node_policy(node)?;
        if node.data.kind == NodeKind::Condition {
            let expr = crate::engine::control_flow_nodes::condition_expression(node);
            if !crate::engine::control_flow_nodes::is_valid_condition(&expr) {
                return Err(format!(
                    "Node '{}' has a condition that is not understood: '{expr}'.",
                    node.data.title
                ));
            }
        }
        if node.data.kind == NodeKind::Database
            && crate::db::query_has_template(&node.text("query", ""))
        {
            return Err(format!(
                "Node '{}' uses {{{{variables}}}} inside the SQL query: use parameters (?) and paramsTemplate.",
                node.data.title
            ));
        }
        if node.id.is_empty() || node.id.len() > 256 || node.id.chars().any(char::is_control) {
            return Err("Invalid workflow node identifier".into());
        }
        let bytes =
            serde_json::to_vec(&node.data.config).map_err(|_| "Invalid workflow configuration")?;
        config_bytes = config_bytes.saturating_add(bytes.len());
        if config_bytes > 4 * 1024 * 1024 {
            return Err("Workflow configuration exceeds size limit".into());
        }
    }
    if nodes.len() != graph.nodes.len() {
        return Err("The graph contains duplicate node IDs.".into());
    }
    let mut flow_outputs = HashSet::new();
    let mut edge_ids = HashSet::new();
    for edge in &graph.edges {
        if !nodes.contains_key(&edge.source) || !nodes.contains_key(&edge.target) {
            return Err(format!(
                "Invalid connection: {} → {}",
                edge.source, edge.target
            ));
        }
        if edge.id.is_empty() || !edge_ids.insert(edge.id.as_str()) {
            return Err(format!(
                "Invalid or duplicate connection identifier '{}'.",
                edge.id
            ));
        }
        let source_node = nodes[&edge.source];
        let target_node = nodes[&edge.target];
        let source = edge.source_handle.as_deref().unwrap_or("exec");
        let target = edge.target_handle.as_deref().unwrap_or("exec");
        if !contract_port_exists(
            source_node.data.kind.as_str(),
            "outputs",
            source,
            source_node,
        ) {
            return Err(format!(
                "Connection uses unknown output port '{source}' on node '{}'.",
                source_node.data.title
            ));
        }
        if !contract_port_exists(
            target_node.data.kind.as_str(),
            "inputs",
            target,
            target_node,
        ) {
            return Err(format!(
                "Connection uses unknown input port '{target}' on node '{}'.",
                target_node.data.title
            ));
        }
        if (source.ends_with("_ref") || target.ends_with("_ref")) && source != target {
            return Err(format!("Incompatible ports: {source} → {target}"));
        }
        if !source.ends_with("_ref") && !flow_outputs.insert((edge.source.as_str(), source)) {
            return Err(format!(
                "Port '{source}' of '{}' has several outputs.",
                edge.source
            ));
        }
    }
    Ok(())
}

pub(super) fn find_next_node(
    edges: &[GraphEdge],
    source_id: &str,
    source_handle: &str,
) -> Option<String> {
    edges
        .iter()
        .find(|e| {
            e.source == source_id
                && e.source_handle
                    .as_deref()
                    .map(|h| h == source_handle)
                    .unwrap_or(source_handle == "exec")
        })
        .map(|e| e.target.clone())
}

pub(super) fn find_connected_model_node<'a>(
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &'a GraphNode>,
    agent_id: &str,
) -> Option<&'a GraphNode> {
    let edge = graph
        .edges
        .iter()
        .find(|e| e.target == agent_id && e.target_handle.as_deref() == Some("model_ref"))?;
    node_map.get(&edge.source).copied()
}

pub(super) fn find_connected_nodes_by_handle<'a>(
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &'a GraphNode>,
    target_id: &str,
    target_handle: &str,
) -> Vec<&'a GraphNode> {
    graph
        .edges
        .iter()
        .filter(|e| e.target == target_id && e.target_handle.as_deref() == Some(target_handle))
        .filter_map(|e| node_map.get(&e.source).copied())
        .collect()
}
