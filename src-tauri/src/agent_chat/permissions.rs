use super::*;

pub const READONLY_TOOLS: &[&str] = &[
    "list_files",
    "find_files",
    "grep_search",
    "code_symbols",
    "read_file",
    "compare_documents",
    "binary_inspect",
    "git_diff",
    "git_log",
    "web_search",
    "fetch_url",
];

pub const ALL_MODE_TOOLS: &[&str] = &[
    "list_files",
    "find_files",
    "grep_search",
    "code_symbols",
    "read_file",
    "compare_documents",
    "binary_inspect",
    "edit_file",
    "write_file",
    "create_excel",
    "create_csv",
    "create_word",
    "create_pdf",
    "delete_file",
    "run_cmd",
    "git_diff",
    "git_log",
    "debug_crash",
    "differential_test",
    "web_search",
    "fetch_url",
    "browser_action",
    "sql_query",
    "docker_exec",
];

pub fn enabled_tools_for_mode(mode: &PermissionMode) -> Vec<String> {
    match mode {
        PermissionMode::ReadOnly => READONLY_TOOLS.iter().map(|s| s.to_string()).collect(),
        PermissionMode::Ask | PermissionMode::AutoReview | PermissionMode::FullAuto => {
            ALL_MODE_TOOLS.iter().map(|s| s.to_string()).collect()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AgentWorkMode {
    Chat,
    Plan,
    Agent,
}

impl AgentWorkMode {
    pub(super) fn from_prompt(prompt: &str) -> (Self, &str) {
        for (prefix, mode) in [
            ("/chat", Self::Chat),
            ("/plan", Self::Plan),
            ("/agent", Self::Agent),
        ] {
            if let Some(rest) = prompt.strip_prefix(prefix) {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    return (mode, rest.trim());
                }
            }
        }
        (Self::Agent, prompt)
    }

    pub(super) fn allows_tool(self, name: &str) -> bool {
        match self {
            // Agent mode carries a plan out; only Plan mode presents one.
            Self::Agent => name != "present_plan",
            Self::Chat => false,
            Self::Plan => {
                READONLY_TOOLS.contains(&name)
                    || matches!(
                        name,
                        "search_knowledge" | "knowledge_tree" | "ask_question" | "present_plan"
                    )
            }
        }
    }
}

/// `/approve` and `/resume` take up a saved plan; `/approve auto` also lets it edit files
/// without asking.
pub(super) fn is_resume_command(content: &str) -> bool {
    let content = content.trim();
    content.eq_ignore_ascii_case("/resume") || is_approve_command(content)
}

pub(super) fn is_approve_command(content: &str) -> bool {
    let content = content.trim();
    content.eq_ignore_ascii_case("/approve") || content.eq_ignore_ascii_case("/approve auto")
}

#[test]
fn modes_enforce_tool_boundaries() {
    assert!(!AgentWorkMode::Chat.allows_tool("read_file"));
    assert!(AgentWorkMode::Plan.allows_tool("read_file"));
    assert!(AgentWorkMode::Plan.allows_tool("present_plan"));
    assert!(AgentWorkMode::Plan.allows_tool("ask_question"));
    assert!(!AgentWorkMode::Agent.allows_tool("present_plan"));
    for name in ["write_file", "run_cmd", "browser_action", "mcp__example"] {
        assert!(!AgentWorkMode::Plan.allows_tool(name));
        assert!(AgentWorkMode::Agent.allows_tool(name));
    }
    assert!(AgentWorkMode::from_prompt("/plan feature").0 == AgentWorkMode::Plan);
    assert_eq!(AgentWorkMode::from_prompt("/plan feature").1, "feature");
    assert!(AgentWorkMode::from_prompt("/planet").0 == AgentWorkMode::Agent);
    assert!(is_approve_command("/approve auto") && is_resume_command(" /resume "));
    assert!(!is_approve_command("/approve everything"));
}

pub fn tool_requires_permission(name: &str) -> bool {
    if name.starts_with("mcp__") {
        return true;
    }
    matches!(
        name,
        "edit_file"
            | "write_file"
            | "create_excel"
            | "create_csv"
            | "create_word"
            | "create_pdf"
            | "delete_file"
            | "run_cmd"
            | "run_isolated_cmd"
            | "run_bg_cmd"
            | "kill_bg_task"
            | "schedule_task"
            | "cancel_scheduled_task"
            | "generate_image"
            | "docker_exec"
            | "debug_crash"
            | "differential_test"
            | "browser_action"
            | "sql_query"
    )
}

// Automatic review is not an authorization boundary for arbitrary execution.
// Agent-specific tools do not all traverse execute_tool_result_cancellable.
// Maintain one explicit allowlist at the catalog, dispatch and subagent
// boundaries; unknown tools and MCP are denied in strict isolation.
pub(super) fn isolated_agent_tool_allowed(name: &str, desktop_broker: bool) -> bool {
    if name == "run_isolated_cmd" {
        return cfg!(windows) && desktop_broker;
    }
    matches!(
        name,
        "ask_question" | "update_todo_list" | "present_plan" | "enable_tools"
    ) || crate::tools::isolated_dispatch_allowed(name)
        || (cfg!(target_os = "linux")
            && matches!(
                name,
                "search_knowledge"
                    | "knowledge_tree"
                    | "spawn_subagent"
                    | "spawn_parallel_subagents"
            ))
}

pub(super) fn isolated_subagent_tool_allowed(name: &str) -> bool {
    (READONLY_TOOLS.contains(&name) && crate::tools::isolated_dispatch_allowed(name))
        || (cfg!(target_os = "linux") && matches!(name, "search_knowledge" | "knowledge_tree"))
}

#[cfg(test)]
#[test]
pub(super) fn strict_agent_policy_rejects_host_and_unknown_tools_at_all_platforms() {
    for name in [
        "write_artifact",
        "list_artifacts",
        "generate_image",
        "schedule_task",
        "list_scheduled_tasks",
        "cancel_scheduled_task",
        "run_bg_cmd",
        "bg_task_status",
        "kill_bg_task",
        "mcp__test__execute",
        "browser_action",
        "sql_query",
        "docker_exec",
        "web_search",
        "fetch_url",
        "git_diff",
        "git_log",
        "unknown",
    ] {
        assert!(!isolated_agent_tool_allowed(name, true), "{name}");
        assert!(!isolated_subagent_tool_allowed(name), "{name}");
    }
    assert!(isolated_agent_tool_allowed("ask_question", false));
    assert!(isolated_agent_tool_allowed("present_plan", false));
    assert_eq!(
        isolated_agent_tool_allowed("run_isolated_cmd", true),
        cfg!(windows)
    );
    assert!(!isolated_agent_tool_allowed("run_isolated_cmd", false));
    assert!(!isolated_subagent_tool_allowed("run_isolated_cmd"));
    assert_eq!(
        isolated_subagent_tool_allowed("read_file"),
        cfg!(any(target_os = "linux", windows))
    );
    assert!(!isolated_subagent_tool_allowed("run_cmd"));
}

#[cfg(test)]
#[test]
pub(super) fn mcp_tools_require_explicit_permission_and_agent_mode() {
    for name in [
        "mcp__filesystem__read",
        "mcp__database__query",
        "mcp__custom__execute",
    ] {
        assert!(tool_requires_permission(name));
        assert!(requires_explicit_approval(name));
        assert!(AgentWorkMode::Agent.allows_tool(name));
        assert!(!AgentWorkMode::Chat.allows_tool(name));
        assert!(!AgentWorkMode::Plan.allows_tool(name));
        assert!(!enabled_tools_for_mode(&PermissionMode::ReadOnly)
            .iter()
            .any(|tool| tool == name));
        assert!(!isolated_agent_tool_allowed(name, false));
        assert!(!isolated_agent_tool_allowed(name, true));
        assert!(!isolated_subagent_tool_allowed(name));
    }
}

pub(super) fn requires_explicit_approval(name: &str) -> bool {
    name.starts_with("mcp__")
        || matches!(
            name,
            "run_cmd"
                | "run_isolated_cmd"
                | "run_bg_cmd"
                | "docker_exec"
                | "sql_query"
                | "debug_crash"
                | "differential_test"
                | "schedule_task"
                | "cancel_scheduled_task"
                | "kill_bg_task"
                | "delete_file"
                | "browser_action"
        )
}

/// Terminal commands still need approval in Ask mode, but Auto lets the safety reviewer decide
/// them: a command it judges safe runs, a doubtful one is asked. Everything else on the explicit
/// list (deletes, MCP, SQL, containers, browser, scheduling) is always asked.
pub(super) fn auto_review_may_decide(name: &str) -> bool {
    matches!(name, "run_cmd" | "run_bg_cmd")
}

/// "Always allow in this session" holds for ordinary tools and for terminal commands.
/// Deletes, MCP, SQL, containers, browser and scheduling are asked every time.
pub(super) fn session_allowable(name: &str) -> bool {
    !requires_explicit_approval(name) || auto_review_may_decide(name)
}
