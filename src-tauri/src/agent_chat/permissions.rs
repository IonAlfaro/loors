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
            | "take_worker_changes"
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

/// What "always allow" adds to the session's allowed tools for this call. Nothing when a call
/// like it has to be asked every time.
pub(super) fn allowances_for(session: &AgentSession, tool: &str, args: &Value) -> Vec<String> {
    if auto_review_may_decide(tool) {
        let command = args["command"].as_str().unwrap_or_default();
        return command_rules::rules_for(&session.workspace, command);
    }
    let site = (tool == "fetch_url").then(|| fetch_host(args)).flatten();
    match site {
        Some(host) => vec![site_allowance(&host)],
        None if session_allowable(tool) => vec![tool.to_owned()],
        None => Vec::new(),
    }
}

/// Whether "always allow" was already given for this call.
pub(super) fn allowed_in_session(session: &AgentSession, tool: &str, args: &Value) -> bool {
    let allowed = &session.allowed_session_tools;
    // Older sessions allowed the terminal as a whole.
    session_allowable(tool)
        && (allowed.iter().any(|name| name == tool)
            || (auto_review_may_decide(tool)
                && args["command"].as_str().is_some_and(|command| {
                    command_rules::allows(allowed, &session.workspace, command)
                })))
}

/// The site a `fetch_url` call would open, without `www.`.
pub(super) fn fetch_host(args: &Value) -> Option<String> {
    let url = reqwest::Url::parse(args.get("url")?.as_str()?.trim()).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    Some(host.strip_prefix("www.").unwrap_or(&host).to_string())
}

/// How "always allow" for one site is kept among the session's allowed tools.
pub(super) fn site_allowance(host: &str) -> String {
    format!("fetch_url:{host}")
}

/// Which sites may be opened without asking: those the user allowed this session or named in
/// one of their own messages. A page the agent read cannot widen this, so text planted in it
/// cannot send what the agent saw to a site of its choosing. The default allows none.
#[derive(Clone, Default)]
pub(super) struct SitePolicy {
    /// Every site: the session does not ask before running tools.
    pub(super) any: bool,
    allowed: Vec<String>,
    user_text: String,
}

impl SitePolicy {
    pub(super) fn of(session: &AgentSession) -> Self {
        Self {
            any: !matches!(
                session.permission_mode,
                PermissionMode::Ask | PermissionMode::AutoReview
            ),
            allowed: session.allowed_session_tools.clone(),
            user_text: user_text_of(session),
        }
    }

    pub(super) fn permits(&self, host: &str) -> bool {
        self.any
            || self.allowed.contains(&site_allowance(host))
            || mentions_host(&self.user_text, host)
    }
}

/// What the user has written. The messages of a worker are not theirs but of the agent it works
/// for, so there it is what they wrote to that one.
pub(super) fn user_text_of(session: &AgentSession) -> String {
    if let Some(boss) = &session.works_for {
        return boss.user_text.clone();
    }
    let messages = session.messages.iter();
    let texts = messages
        .filter(|message| message.role == "user")
        .map(|message| message.content.as_str());
    texts.collect::<Vec<_>>().join("\n")
}

fn mentions_host(text: &str, host: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let part_of_name = |c: char| c.is_ascii_alphanumeric() || c == '-';
    // "docs.rs" must not match inside "mydocs.rs", "evil.docs.rs" or "docs.rsx"; a full stop
    // that ends the sentence is fine.
    text.match_indices(host).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let mut after = text[at + host.len()..].chars();
        let next = after.next();
        before.is_none_or(|c| !part_of_name(c) && c != '.')
            && match next {
                None => true,
                Some('.') => after.next().is_none_or(|c| !part_of_name(c)),
                Some(c) => !part_of_name(c),
            }
    })
}

#[cfg(test)]
mod site_tests {
    use super::*;

    #[test]
    fn a_site_is_named_by_its_host_without_www() {
        assert_eq!(
            fetch_host(&json!({"url": "https://www.Example.com/a?b=c"})).as_deref(),
            Some("example.com")
        );
        assert_eq!(fetch_host(&json!({"url": "not a url"})), None);
    }

    #[test]
    fn nothing_is_allowed_until_the_conversation_says_so() {
        assert!(!SitePolicy::default().permits("example.com"));
        let policy = SitePolicy {
            any: false,
            allowed: vec![site_allowance("allowed.org")],
            user_text: "read https://docs.rs/serde".into(),
        };
        assert!(policy.permits("allowed.org") && policy.permits("docs.rs"));
        assert!(!policy.permits("attacker.example"));
    }

    #[test]
    fn only_the_host_itself_counts_as_mentioned() {
        assert!(mentions_host(
            "lee https://docs.rs/tokio por favor",
            "docs.rs"
        ));
        assert!(mentions_host("mira docs.rs.", "docs.rs"));
        assert!(!mentions_host("mydocs.rs", "docs.rs"));
        assert!(!mentions_host("docs.rsx", "docs.rs"));
        assert!(!mentions_host("evil.docs.rs", "docs.rs"));
    }
}
