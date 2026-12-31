//! What is wrong with a workflow or a change the architect proposes, before it is accepted.

use super::types::{has_model_edge, node_id, node_kind};
use serde_json::Value;

pub(super) fn array_of<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Vec<&'a Value> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().collect())
        .unwrap_or_default()
}

/// What a patch gets wrong against the current graph.
pub(super) fn patch_problems(
    obj: &serde_json::Map<String, Value>,
    current_graph_json: &str,
) -> Vec<String> {
    let current_val = serde_json::from_str::<Value>(current_graph_json).ok();
    let existing_node_ids: std::collections::HashSet<String> = current_val
        .as_ref()
        .and_then(|v| v.get("nodes"))
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(node_id).collect())
        .unwrap_or_default();
    let existing_edges: Vec<Value> = current_val
        .as_ref()
        .and_then(|v| v.get("edges"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let removed_node_ids: std::collections::HashSet<String> = obj
        .get("removeNodes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let added_nodes = array_of(obj, "addNodes");
    let added_node_ids: std::collections::HashSet<String> =
        added_nodes.iter().copied().filter_map(node_id).collect();
    let added_edges = array_of(obj, "addEdges");

    let mut problems = Vec::new();
    for u in array_of(obj, "updateNodes") {
        let id = u.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            problems.push("An 'updateNodes' entry has no 'id'.".to_string());
        } else if !existing_node_ids.is_empty()
            && !existing_node_ids.contains(id)
            && !added_node_ids.contains(id)
        {
            problems.push(format!(
                "updateNodes refers to node '{id}', which does not exist in the current graph."
            ));
        }
    }

    for n in &added_nodes {
        let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let kind = node_kind(n);
        if id.is_empty() || kind.is_empty() {
            problems.push("A node in 'addNodes' lacks 'id' or 'data.kind'.".to_string());
            continue;
        }
        if (kind == "agent" || kind == "llm_judge")
            && !has_model_edge(added_edges.iter().copied(), id)
            && !has_model_edge(&existing_edges, id)
        {
            problems.push(format!(
                "The new node '{id}' ({kind}) in 'addNodes' needs an edge in 'addEdges' from the 'local_model' to targetHandle='model_ref'."
            ));
        }
    }

    // Verify addEdges reference nodes that will exist after the patch
    if !existing_node_ids.is_empty() {
        let mut valid_after: std::collections::HashSet<String> = existing_node_ids
            .difference(&removed_node_ids)
            .cloned()
            .collect();
        valid_after.extend(added_node_ids.iter().cloned());
        for e in &added_edges {
            let src = e.get("source").and_then(|v| v.as_str()).unwrap_or("");
            let tgt = e.get("target").and_then(|v| v.as_str()).unwrap_or("");
            if !src.is_empty() && !valid_after.contains(src) {
                problems.push(format!(
                    "addEdges refers to source='{src}', which does not exist in the graph."
                ));
            }
            if !tgt.is_empty() && !valid_after.contains(tgt) {
                problems.push(format!(
                    "addEdges refers to target='{tgt}', which does not exist in the graph."
                ));
            }
        }
    }
    problems
}

/// What a full workflow gets wrong; `Err` when its `nodes` or `edges` array is missing.
pub(super) fn workflow_problems(parsed: &Value) -> Result<Vec<String>, String> {
    let Some(nodes) = parsed.get("nodes").and_then(|v| v.as_array()) else {
        return Err("The JSON is missing the 'nodes' array.".to_string());
    };
    let Some(edges) = parsed.get("edges").and_then(|v| v.as_array()) else {
        return Err("The JSON is missing the 'edges' array.".to_string());
    };
    let mut problems = Vec::new();
    for n in nodes {
        let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let kind = node_kind(n);
        if (kind == "agent" || kind == "llm_judge" || kind == "swarm") && !has_model_edge(edges, id)
        {
            problems.push(format!(
                "Node '{id}' ({kind}) has no 'local_model' connected to the port targetHandle='model_ref'."
            ));
        }
    }
    Ok(problems)
}
