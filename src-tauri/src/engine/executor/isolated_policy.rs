//! Which nodes and tools may run when strict isolation is required.

use crate::engine::types::{GraphNode, NodeKind};
use std::path::Path;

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
    if node.data.kind == NodeKind::Shell && !node.text("dockerImage", "").trim().is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_workflow_policy_rejects_unreviewed_nodes_and_workspace_escape() {
        for kind in [
            "custom",
            "http_request",
            "database",
            "email",
            "git_checkpoint",
            "human_gate",
            "notify",
            "parallel_fanout",
            "subgraph",
            "swarm",
            "memory_file",
            "mcp_server",
            "skill",
            "knowledge_rag",
            "unknown",
        ] {
            assert!(
                !NodeKind::from(kind).allowed_in_isolation(),
                "should reject {kind}"
            );
        }
        for kind in [
            "shell",
            "data_transform",
            "local_model",
            "agent",
            "llm_judge",
            "llm_dispatcher",
        ] {
            assert!(
                NodeKind::from(kind).allowed_in_isolation(),
                "should allow {kind}"
            );
        }
        assert!(isolated_agent_tool_allowed("read_file"));
        assert!(isolated_agent_tool_allowed("run_cmd"));
        assert!(!isolated_agent_tool_allowed("docker_exec"));
        assert!(!isolated_agent_tool_allowed("browser_action"));
        assert!(!isolated_agent_tool_allowed("sql_query"));
        assert!(!isolated_agent_tool_allowed("web_fetch"));
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let subdir = root.join("nested");
        std::fs::create_dir(&subdir).unwrap();
        assert!(isolated_workflow_workspace(&subdir, &root).is_ok());
        assert!(isolated_workflow_workspace(&other.path().canonicalize().unwrap(), &root).is_err());
    }
}
