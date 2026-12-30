//! The `memory_file` node: notes that outlive the run.

use crate::engine::executor::node_config::effective_workspace;
use crate::engine::executor::workspace::resolve_workspace_file;
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

/// The text of a memory file; one that does not exist yet is empty.
fn read_memory(path: &Path) -> Result<String, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| "it is not UTF-8 text; save it as UTF-8 and run again".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}

pub(in crate::engine::executor) async fn run_memory_file_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let mode = node.text("mode", "read");
    let rel_path = ctx.render_template(&node.text("filePath", ".loors/BACKLOG.md"));
    let template = node.text(
        "template",
        "## Iteration {{iteration}}\n- Result: {{agent_output}}\n- Evaluation: {{judge_reason}}\n",
    );
    let iter = ctx.iteration;
    let node_ws = effective_workspace(graph, node_map, node, ctx);

    let target = match resolve_workspace_file(&node_ws, &rel_path) {
        Ok(p) => p,
        Err(err) => {
            log(iter, LogStreamKind::Stderr, err.clone());
            return NodeStepOutcome::Finish(RunOutcomeKind::Failed, err);
        }
    };

    match mode.as_str() {
        "write" => {
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let rendered = ctx.render_template(&template);
            if let Err(e) = crate::safe_write::replace_file(&target, rendered.as_bytes()) {
                let msg = format!("Could not write memory '{}': {e}", rel_path);
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }
            ctx.last.memory = rendered;
            log(
                iter,
                LogStreamKind::System,
                format!("Memory File written: '{rel_path}'."),
            );
        }
        "append" => {
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let existing = match read_memory(&target) {
                Ok(existing) => existing,
                Err(e) => {
                    let msg = format!("Could not add to memory '{rel_path}', left as it was: {e}");
                    log(iter, LogStreamKind::Stderr, msg.clone());
                    return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
                }
            };
            let rendered = ctx.render_template(&template);
            let added = if existing.is_empty() {
                rendered
            } else {
                format!("\n{rendered}")
            };
            // Only the new part is written, so what was there is never at risk.
            let appended = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&target)
                .and_then(|mut file| file.write_all(added.as_bytes()));
            if let Err(e) = appended {
                let msg = format!("Error appending to memory '{}': {e}", rel_path);
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }
            ctx.last.memory = existing + &added;
            log(
                iter,
                LogStreamKind::System,
                format!("Memory File added to: '{rel_path}'."),
            );
        }
        _ => {
            let content = read_memory(&target).unwrap_or_else(|e| {
                log(
                    iter,
                    LogStreamKind::Stderr,
                    format!("Could not read memory '{rel_path}': {e}"),
                );
                String::new()
            });
            ctx.last.memory = content.clone();
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Memory File read ('{rel_path}', {} bytes) available in {{{{memory}}}}.",
                    content.len()
                ),
            );
        }
    }
    NodeStepOutcome::Continue("exec".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn append(folder: &Path) -> (NodeStepOutcome, ExecutionContext) {
        let nodes: Vec<GraphNode> = serde_json::from_value(serde_json::json!([
            {"id": "in", "data": {"kind": "task_input", "title": "In", "config": {"workspace": folder}}},
            {"id": "m", "data": {"kind": "memory_file", "title": "Memory", "config": {
                "mode": "append", "filePath": "notes.md", "template": "new"
            }}}
        ]))
        .unwrap();
        let graph = WorkflowGraph {
            name: "t".into(),
            nodes,
            edges: vec![],
        };
        let node_map = graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
        let mut ctx = ExecutionContext {
            workspace: folder.to_string_lossy().into(),
            ..Default::default()
        };
        let outcome =
            run_memory_file_node(&graph.nodes[1], &graph, &node_map, &mut ctx, &|_, _, _| {}).await;
        (outcome, ctx)
    }

    #[tokio::test]
    async fn adding_keeps_what_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = append(dir.path()).await;
        assert_eq!(ctx.last.memory, "new");
        let (_, ctx) = append(dir.path()).await;
        assert_eq!(ctx.last.memory, "new\nnew");
        let saved = std::fs::read_to_string(dir.path().join("notes.md")).unwrap();
        assert_eq!(saved, "new\nnew");
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_read_is_left_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        // "Reunión" as an old Windows editor saves it.
        let original = b"Reuni\xf3n".to_vec();
        std::fs::write(&path, &original).unwrap();
        let (outcome, _) = append(dir.path()).await;
        assert!(matches!(
            outcome,
            NodeStepOutcome::Finish(RunOutcomeKind::Failed, _)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}
