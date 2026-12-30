//! Which nodes and tools may run when strict isolation is required.

use super::*;

pub(super) fn isolated_agent_tool_allowed(tool: &str) -> bool {
    matches!(
        tool,
        "read_file"
            | "write_file"
            | "edit_file"
            | "delete_file"
            | "list_files"
            | "find_files"
            | "grep_search"
            | "code_symbols"
            | "run_cmd"
    )
}

pub(super) fn isolated_workflow_node_policy(node: &GraphNode) -> Result<(), String> {
    if !crate::tools::commands::isolated_tools_required() {
        return Ok(());
    }
    if !node.data.kind.allowed_in_isolation() {
        return Err(format!(
            "Workflow node '{}' disabled by isolated tools policy",
            node.data.kind
        ));
    }
    if node.data.kind == NodeKind::Shell && !config_str(node, "dockerImage", "").trim().is_empty() {
        return Err("Docker shell nodes are disabled by isolated tools policy".into());
    }
    Ok(())
}

pub(super) fn isolated_workflow_workspace(root: &Path, allowed: &Path) -> Result<(), String> {
    if !allowed.is_absolute()
        || allowed.parent().is_none()
        || !allowed.is_dir()
        || dirs::home_dir()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|home| home.starts_with(allowed))
    {
        return Err("LOORS_ISOLATED_WORKSPACE must identify a specific project directory".into());
    }
    if !root.starts_with(allowed) {
        return Err(
            "Workflow workspace is outside the operator-authorized project directory".into(),
        );
    }
    Ok(())
}
