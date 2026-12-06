use super::*;

pub(in crate::engine::executor) async fn run_memory_file_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let mode = config_str(node, "mode", "read");
    let rel_path = ctx.render_template(&config_str(node, "filePath", ".loors/BACKLOG.md"));
    let template = config_str(
        node,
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
            if let Err(e) = std::fs::write(&target, &rendered) {
                let msg = format!("Could not write memory '{}': {e}", rel_path);
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }
            ctx.last_memory = rendered;
            log(
                iter,
                LogStreamKind::System,
                format!("Memory File escrito: '{rel_path}'."),
            );
        }
        "append" => {
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let existing = std::fs::read_to_string(&target).unwrap_or_default();
            let rendered = ctx.render_template(&template);
            let combined = if existing.is_empty() {
                rendered
            } else {
                format!("{existing}\n{rendered}")
            };
            if let Err(e) = std::fs::write(&target, &combined) {
                let msg = format!("Error appending to memory '{}': {e}", rel_path);
                log(iter, LogStreamKind::Stderr, msg.clone());
                return NodeStepOutcome::Finish(RunOutcomeKind::Failed, msg);
            }
            ctx.last_memory = combined;
            log(
                iter,
                LogStreamKind::System,
                format!("Memory File actualizado (append): '{rel_path}'."),
            );
        }
        _ => {
            let content = std::fs::read_to_string(&target).unwrap_or_default();
            ctx.last_memory = content.clone();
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
