//! The workflows a `subgraph` step runs. On this machine they are files; a published workflow
//! carries them inside the step (`workflowGraph`), because a server does not have those files.

use super::types::{GraphNode, WorkflowGraph};
use serde_json::Value;
use std::io::Read;
use std::path::Path;

const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_DEPTH: u8 = 5;

/// The file of a sub-workflow: inside the run's workspace or the user's workflow library.
pub(crate) fn read(workspace: &str, path: &str) -> std::io::Result<String> {
    let denied = |why| std::io::Error::new(std::io::ErrorKind::PermissionDenied, why);
    let root = std::fs::canonicalize(if workspace.trim().is_empty() {
        "."
    } else {
        workspace
    });
    let candidate = match &root {
        Ok(root) => root.join(path).canonicalize()?,
        Err(_) => Path::new(path).canonicalize()?,
    };
    let inside = root.is_ok_and(|root| candidate.starts_with(root))
        || crate::paths::workflows_dir()
            .canonicalize()
            .is_ok_and(|library| candidate.starts_with(library));
    if !inside || !candidate.is_file() {
        return Err(denied(
            "Subworkflow outside the workspace and the workflow library",
        ));
    }
    let mut raw = String::new();
    std::fs::File::open(candidate)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut raw)?;
    if raw.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Subworkflow exceeds size limit",
        ));
    }
    Ok(raw)
}

/// The copy a step carries, if it carries one.
pub(crate) fn embedded(node: &GraphNode) -> Option<Result<WorkflowGraph, String>> {
    let value = node
        .data
        .config
        .get("workflowGraph")
        .filter(|v| v.is_object())?;
    Some(serde_json::from_value(value.clone()).map_err(|e| format!("Invalid sub-workflow: {e}")))
}

/// Puts every sub-workflow of `graph` inside its step, so the graph is complete on its own.
pub(crate) fn embed(graph: &mut Value) -> Result<(), String> {
    let workspace = graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| {
            matches!(
                n["data"]["kind"].as_str(),
                Some("task_input") | Some("trigger")
            )
        })
        .find_map(|n| {
            n["data"]["config"]["workspace"]
                .as_str()
                .filter(|w| !w.trim().is_empty())
        })
        .unwrap_or(".")
        .to_string();
    embed_from(graph, &workspace, 0)
}

fn embed_from(graph: &mut Value, workspace: &str, depth: u8) -> Result<(), String> {
    let Some(nodes) = graph.get_mut("nodes").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for node in nodes {
        if node["data"]["kind"] != "subgraph" {
            continue;
        }
        let title = node["data"]["title"].as_str().unwrap_or("?").to_string();
        let path = node["data"]["config"]["workflowPath"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        if path.is_empty() {
            return Err(format!("Step '{title}' has no sub-workflow chosen"));
        }
        if depth >= MAX_DEPTH {
            return Err(format!(
                "Sub-workflows nest more than {MAX_DEPTH} levels at '{title}'"
            ));
        }
        let raw = read(workspace, &path)
            .map_err(|e| format!("Sub-workflow of step '{title}' ({path}): {e}"))?;
        let mut sub: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("Sub-workflow of step '{title}' is not valid: {e}"))?;
        embed_from(&mut sub, workspace, depth + 1)?;
        node["data"]["config"]["workflowGraph"] = sub;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(path: &str) -> Value {
        json!({"id": "s", "data": {"kind": "subgraph", "title": "Sub", "config": {"workflowPath": path}}})
    }

    #[test]
    fn nested_files_travel_inside_the_graph() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(dir.path().join(name), value.to_string()).unwrap();
        };
        write(
            "inner.loors.json",
            json!({"name": "inner", "nodes": [], "edges": []}),
        );
        write(
            "outer.loors.json",
            json!({"name": "outer", "nodes": [step("inner.loors.json")], "edges": []}),
        );
        let root = json!({"id": "t", "data": {"kind": "task_input", "title": "T",
            "config": {"workspace": dir.path()}}});
        let mut graph = json!({"nodes": [root, step("outer.loors.json")]});
        embed(&mut graph).unwrap();
        let outer = &graph["nodes"][1]["data"]["config"]["workflowGraph"];
        assert_eq!(
            outer["nodes"][0]["data"]["config"]["workflowGraph"]["name"],
            "inner"
        );

        let mut outside = json!({"nodes": [step("/etc/hostname")]});
        assert!(embed(&mut outside).is_err());
        write(
            "loop.loors.json",
            json!({"nodes": [step("loop.loors.json")]}),
        );
        let mut endless = json!({"nodes": [
            {"id": "t", "data": {"kind": "task_input", "config": {"workspace": dir.path()}}},
            step("loop.loors.json")
        ]});
        assert!(embed(&mut endless).unwrap_err().contains("levels"));
    }
}
