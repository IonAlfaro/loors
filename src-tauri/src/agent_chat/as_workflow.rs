//! A conversation as a workflow: the same task, model, tools and check, to be run again without
//! anyone at the keyboard. Nothing is asked of a model, so it is only a first version, to be
//! looked at in the Studio.

use super::*;

/// The tools an agent step can have; the rest belong to conversations.
const STEP_TOOLS: &[&str] = &[
    "list_files",
    "find_files",
    "grep_search",
    "read_file",
    "compare_documents",
    "edit_file",
    "write_file",
    "delete_file",
    "create_excel",
    "create_csv",
    "create_word",
    "create_pdf",
    "run_cmd",
    "git_diff",
    "git_log",
    "code_symbols",
    "web_search",
    "fetch_url",
    "browser_action",
    "python_exec",
    "binary_inspect",
    "debug_crash",
    "differential_test",
    "sql_query",
    "docker_exec",
];
/// How many of them only look at the project; every agent step has these.
const LOOKING_TOOLS: usize = 4;
const MAX_LISTED: usize = 15;
const MAX_REQUEST_CHARS: usize = 2_000;
/// Rounds of repair when the check does not pass.
const MAX_ROUNDS: u32 = 3;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWorkflow {
    /// In the format of a `.loors.json` file.
    pub workflow: Value,
    /// What the conversation had and the workflow does not.
    pub left_out: Vec<LeftOut>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftOut {
    /// No check passed in the conversation, so the workflow has none.
    Check,
    /// The MCP servers it used, whose settings can hold credentials.
    McpServers,
    AttachedFiles,
}

pub fn workflow_of_session(session: &AgentSession) -> Result<SessionWorkflow, String> {
    let requests: Vec<&str> = session
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.text_for_model().trim())
        .filter(|text| !text.is_empty())
        .collect();
    let Some((task, later)) = requests.split_first() else {
        return Err("The conversation has no request to make a workflow of.".into());
    };
    let calls: Vec<&AgentToolCallRecord> = session
        .messages
        .iter()
        .flat_map(|message| &message.tool_calls)
        .filter(|call| call.status == "success" && !call.undone)
        .collect();
    let checks = checks_that_passed(session);

    let mut graph = Graph::default();
    graph.node(
        "input",
        "task_input",
        "Task",
        (0, 0),
        json!({"workspace": session.workspace, "prompt": literal(task)}),
    );
    let model = Path::new(&session.model_path).file_stem();
    let model = model.map_or("Model".into(), |name| name.to_string_lossy());
    let config = json!({"modelPath": session.model_path, "contextSize": 0, "gpuLayers": -1,
        "temperature": 0.2, "topP": 0.95, "maxTokens": 0});
    graph.node("model", "local_model", &model, (0, 1), config);
    let mut config = json!({
        "systemPrompt": instructions(session, later, &calls),
        "tools": step_tools(&calls),
        "maxSteps": 0,
    });
    if let Some(effort) = &session.reasoning_effort {
        config["reasoningEffort"] = json!(effort);
    }
    graph.node("work", "agent", "Do the task", (1, 0), config);
    graph.edge(("input", "exec"), ("work", "exec"));
    graph.edge(("model", "model_ref"), ("work", "model_ref"));
    add_skills(&mut graph, session);
    add_checks(&mut graph, &checks);

    let used_connectors = calls.iter().any(|call| call.name.starts_with("mcp__"));
    let attached = session.messages.iter().any(|m| !m.attachments.is_empty());
    let left_out = [
        (checks.is_empty(), LeftOut::Check),
        (used_connectors, LeftOut::McpServers),
        (attached, LeftOut::AttachedFiles),
    ];
    Ok(SessionWorkflow {
        workflow: json!({
            "schemaVersion": 1,
            "name": if session.title.trim().is_empty() { "From a conversation" } else { session.title.trim() },
            "nodes": graph.nodes,
            "edges": graph.edges,
        }),
        left_out: left_out
            .into_iter()
            .filter_map(|(is, what)| is.then_some(what))
            .collect(),
    })
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Value>,
    edges: Vec<Value>,
}

impl Graph {
    fn node(&mut self, id: &str, kind: &str, title: &str, at: (usize, usize), config: Value) {
        self.nodes.push(json!({
            "id": id,
            "type": "loorsNode",
            "position": {"x": 40 + at.0 * 310, "y": 160 + at.1 * 235},
            "data": {"kind": kind, "title": title, "status": "idle", "config": config},
        }));
    }

    fn edge(&mut self, from: (&str, &str), to: (&str, &str)) {
        self.edges.push(json!({
            "id": format!("{}-{}-{}", from.0, from.1, to.0),
            "source": from.0,
            "sourceHandle": from.1,
            "target": to.0,
            "targetHandle": to.1,
        }));
    }
}

/// Text of the conversation, in which `{{…}}` is not a variable of the workflow.
fn literal(text: &str) -> String {
    text.replace("{{", "{ {")
}

/// The checks of the last turn in which they passed, or the one the user wrote.
fn checks_that_passed(session: &AgentSession) -> Vec<String> {
    let passed = session
        .messages
        .iter()
        .rev()
        .filter_map(|message| message.check.as_ref())
        .find(|check| check.status == work_check::CheckStatus::Passed);
    let commands = passed.map(|check| check.commands.clone());
    let written = || {
        let command = session.final_check.as_deref()?.trim();
        (!command.is_empty() && command != "off").then(|| vec![command.to_owned()])
    };
    let mut commands = commands.or_else(written).unwrap_or_default();
    commands.retain(|command| !command.contains("{{") && !may_hold_a_secret(command));
    commands
}

/// Whether a command should not be copied to a file that is not encrypted.
fn may_hold_a_secret(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    [
        "password", "passwd", "secret", "token", "api_key", "apikey", "api-key", "bearer", "sk-",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

fn step_tools(calls: &[&AgentToolCallRecord]) -> Vec<&'static str> {
    STEP_TOOLS
        .iter()
        .enumerate()
        .filter(|(at, tool)| *at < LOOKING_TOOLS || calls.iter().any(|call| call.name == **tool))
        .map(|(_, tool)| *tool)
        .collect()
}

/// What the conversation taught about the task.
fn instructions(session: &AgentSession, later: &[&str], calls: &[&AgentToolCallRecord]) -> String {
    let mut text = String::from(
        "Do the task you are given in this project, from beginning to end and without asking anything. It was done once before in a conversation, and the notes below come from it. Use them as a guide and look at the project as it is now.",
    );
    let mut list = |title: &str, items: Vec<String>| {
        if items.is_empty() {
            return;
        }
        text.push_str(&format!("\n\n{title}"));
        for item in items.iter().take(MAX_LISTED) {
            text.push_str(&format!("\n- {item}"));
        }
    };
    let later = later
        .iter()
        .map(|request| truncate_chars(request, MAX_REQUEST_CHARS))
        .collect();
    list(
        "What the user asked for afterwards, in order. It corrects or completes the task, so do it from the start:",
        later,
    );
    let root = Path::new(&session.workspace);
    let files = calls.iter().filter_map(|call| {
        let path = Path::new(call.file_path.as_deref()?);
        let path = path.strip_prefix(root).unwrap_or(path);
        Some(path.to_string_lossy().replace('\\', "/"))
    });
    list("Files that were changed:", unique(files));
    let commands = calls.iter().filter(|call| {
        call.name == "run_cmd" && call.exit_code == Some(0) && call.task_id.is_none()
    });
    let commands = commands.filter_map(|call| {
        let args: Value = serde_json::from_str(&call.args_json).ok()?;
        let command = args["command"].as_str()?.trim().to_owned();
        let short = !command.is_empty() && command.len() <= 300 && !command.contains('\n');
        (short && !may_hold_a_secret(&command)).then_some(command)
    });
    list("Commands that worked:", unique(commands));
    literal(&text)
}

fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(item.clone())).collect()
}

fn add_skills(graph: &mut Graph, session: &AgentSession) {
    if session.enabled_skills.is_empty() {
        return;
    }
    let skills = discover_skills(&session.workspace).into_iter();
    let enabled = skills.filter(|skill| {
        session.enabled_skills.contains(&skill.name) || session.enabled_skills.contains(&skill.path)
    });
    for (at, skill) in enabled.enumerate() {
        let id = format!("skill{}", at + 1);
        let config = json!({"mode": "inject", "skillPath": skill.path});
        graph.node(&id, "skill", &skill.name, (1, at + 1), config);
        graph.edge((&id, "skill_ref"), ("work", "skill_ref"));
    }
}

/// Each check in turn; the first that fails goes back to the agent, a few times at most.
fn add_checks(graph: &mut Graph, checks: &[String]) {
    let mut from = ("work".to_owned(), "exec");
    for (at, command) in checks.iter().enumerate() {
        let (check, passed) = (format!("check{}", at + 1), format!("passed{}", at + 1));
        let column = 2 + at * 2;
        let config = json!({"command": command, "timeoutSec": 900});
        graph.node(&check, "shell", "Check the work", (column, 0), config);
        let config = json!({"expression": "exit_code == 0"});
        graph.node(
            &passed,
            "condition",
            "Did it pass?",
            (column + 1, 0),
            config,
        );
        graph.edge((&from.0, from.1), (&check, "exec"));
        graph.edge((&check, "exec"), (&passed, "exec"));
        graph.edge((&passed, "false"), ("again", "exec"));
        from = (passed, "true");
    }
    let end = 2 + checks.len() * 2;
    let config = json!({"label": "The task is done"});
    graph.node("done", "output", "Done", (end, 0), config);
    graph.edge((&from.0, from.1), ("done", "exec"));
    if checks.is_empty() {
        return;
    }
    let config = json!({
        "maxIterations": MAX_ROUNDS,
        "stagnationWindow": 0,
        "minImprovement": 0,
        "feedbackTemplate": "Task: {{prompt}}\nThe check failed (exit code {{exit_code}}).\nOutput:\n{{stdout}}\nErrors:\n{{stderr}}\nFind the cause and fix it, without weakening the check.",
    });
    graph.node("again", "loop_guard", "Try again", (3, 1), config);
    graph.edge(("again", "retry"), ("work", "feedback"));
    let config = json!({"label": "The check did not pass"});
    graph.node("failed", "output", "Not done", (4, 1), config);
    graph.edge(("again", "exhausted"), ("failed", "exec"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::types::WorkflowGraph;

    fn session() -> AgentSession {
        serde_json::from_value(json!({"id": "s", "title": "", "workspace": ".",
            "modelPath": "cloud::openai::gpt-5"}))
        .unwrap()
    }

    fn message(role: &str, content: &str, calls: Value) -> AgentChatMessage {
        serde_json::from_value(json!({"id": "m", "role": role, "content": content,
            "toolCalls": calls, "timestamp": 1}))
        .unwrap()
    }

    fn call(name: &str, args: Value, more: Value) -> Value {
        let mut call = json!({"id": "c", "name": name, "argsJson": args.to_string(),
            "status": "success", "outputPreview": "", "durationMs": 1});
        let more = more.as_object().unwrap().clone();
        call.as_object_mut().unwrap().extend(more);
        call
    }

    #[test]
    fn a_checked_conversation_becomes_a_workflow_that_repairs_itself() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("src").join("a.rs");
        let mut session = session();
        session.workspace = dir.path().to_string_lossy().into_owned();
        session.model_path = "cloud::anthropic::claude-opus-5-6".into();
        session.title = "Weekly report".into();
        let run = |command: &str, exit: i32| {
            call(
                "run_cmd",
                json!({"command": command}),
                json!({"exitCode": exit}),
            )
        };
        let mut answer = message(
            "assistant",
            "Done.",
            json!([
                call("write_file", json!({}), json!({"filePath": file})),
                run("cargo build", 0),
                run("cargo build", 0),
                run("cargo broken", 1),
                run("deploy --token=abc", 0),
                call("mcp__jira__search", json!({}), json!({})),
                call("web_search", json!({}), json!({"status": "error"})),
            ]),
        );
        answer.check = serde_json::from_value(json!({"status": "passed", "commands":
            ["cargo test", "npm test"], "detail": ""}))
        .unwrap();
        session.messages = vec![
            message("user", "Write the {{report}}", json!([])),
            answer,
            message("user", "Leave the totals out", json!([])),
        ];

        let made = workflow_of_session(&session).unwrap();
        assert_eq!(made.left_out, [LeftOut::McpServers]);
        let graph: WorkflowGraph = serde_json::from_value(made.workflow.clone()).unwrap();
        crate::engine::executor::validate_workflow_graph(&graph).unwrap();
        assert_eq!(graph.name, "Weekly report");
        let config = |id: &str| {
            let node = graph.nodes.iter().find(|node| node.id == id).unwrap();
            json!(node.data.config)
        };
        assert_eq!(config("input")["prompt"], "Write the { {report}}");
        assert_eq!(config("model")["modelPath"], session.model_path);
        assert_eq!(config("check2")["command"], "npm test");
        let work = config("work");
        assert_eq!(
            work["tools"],
            json!([
                "list_files",
                "find_files",
                "grep_search",
                "read_file",
                "write_file",
                "run_cmd"
            ])
        );
        let notes = work["systemPrompt"].as_str().unwrap();
        for part in ["Leave the totals out", "- src/a.rs", "- cargo build"] {
            assert_eq!(notes.matches(part).count(), 1, "{part}: {notes}");
        }
        for part in ["cargo broken", "deploy"] {
            assert!(!notes.contains(part), "{notes}");
        }
    }

    #[test]
    fn a_conversation_without_a_check_still_becomes_a_workflow() {
        let mut session = session();
        assert!(workflow_of_session(&session).is_err());
        session.messages = vec![message("user", "Sum these up", json!([]))];
        let made = workflow_of_session(&session).unwrap();
        assert_eq!(made.left_out, [LeftOut::Check]);
        let graph: WorkflowGraph = serde_json::from_value(made.workflow).unwrap();
        crate::engine::executor::validate_workflow_graph(&graph).unwrap();
        assert_eq!(graph.nodes.len(), 4);
    }
}
