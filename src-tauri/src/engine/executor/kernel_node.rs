//! The `kernel` node: Python that keeps its variables between steps.

use super::node_config::effective_workspace;
use super::NodeStepOutcome;
use crate::engine::types::{
    ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind, WorkflowGraph,
};
use crate::text::truncate;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// Where a Kernel node's Python runs, once its settings are read.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ChosenEnvironment {
    /// Docker image; empty when it runs on this machine.
    pub docker_image: String,
    /// The interpreter to use; empty picks the machine's default.
    pub interpreter: String,
    /// A Loors-managed virtual environment, when that is the choice.
    pub env_root: Option<std::path::PathBuf>,
}

/// Turns the `environment` setting into a launch choice. `environment` is `docker`, `venv` (a
/// Loors-managed environment named `venv_name`), `existing` (an interpreter the person points to)
/// or `system` (the machine's Python). Empty means a workflow from before the setting existed:
/// a Docker image runs isolated, otherwise `allow_host` has to be on. Choosing anything but
/// Docker is itself the permission to run without isolation.
pub(super) fn resolve_environment(
    environment: &str,
    docker_image: &str,
    allow_host: bool,
    interpreter: &str,
    venv_name: &str,
) -> Result<ChosenEnvironment, String> {
    use crate::pyenv;
    let host = |interpreter: &str, env_root| ChosenEnvironment {
        docker_image: String::new(),
        interpreter: interpreter.trim().to_string(),
        env_root,
    };
    match environment.trim() {
        "" => {
            if docker_image.trim().is_empty() && !allow_host {
                Err("Kernel node: choose where Python runs: a Docker container, a Loors environment, an environment of yours or this machine's Python.".into())
            } else {
                Ok(ChosenEnvironment {
                    docker_image: docker_image.trim().to_string(),
                    interpreter: interpreter.trim().to_string(),
                    env_root: None,
                })
            }
        }
        "docker" => Ok(ChosenEnvironment {
            docker_image: if docker_image.trim().is_empty() {
                "python:3.12-slim".to_string()
            } else {
                docker_image.trim().to_string()
            },
            interpreter: interpreter.trim().to_string(),
            env_root: None,
        }),
        "venv" => {
            let name = venv_name.trim();
            if !pyenv::valid_env_name(name) {
                return Err("Kernel node: pick or create a Loors environment (a name with letters, digits, '-' or '_').".into());
            }
            let python = pyenv::managed_python(name);
            if !python.is_file() {
                return Err(format!(
                    "Kernel node: the Loors environment '{name}' does not exist yet. Create it in the node's settings."
                ));
            }
            Ok(host(
                &python.to_string_lossy(),
                Some(pyenv::managed_dir().join(name)),
            ))
        }
        "existing" => {
            let path = interpreter.trim();
            if path.is_empty() {
                return Err(
                    "Kernel node: pick an environment or give the path of its Python.".into(),
                );
            }
            let as_path = std::path::Path::new(path);
            if as_path.is_absolute() && !as_path.is_file() {
                return Err(format!("Kernel node: there is no Python at '{path}'."));
            }
            Ok(host(path, None))
        }
        "system" => Ok(host("", None)),
        other => Err(format!("Kernel node: unknown environment '{other}'.")),
    }
}

/// The `kernel` node: runs Python in a session that keeps its variables between steps
/// (see `kernel`). Python that raises leaves by `error` with the traceback in
/// `{{stderr}}`; the session stays alive. A session that cannot start, dies or overruns
/// the time limit is also an `error` (its variables are lost); a missing setup fails the run.
pub(super) async fn run_kernel_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use crate::kernel::{self, KernelError, Launch};
    let iter = ctx.iteration;
    let code = ctx.render_template(&node.text("code", ""));
    if code.trim().is_empty() {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Kernel node has no code.".into());
    }
    let chosen = match resolve_environment(
        &node.text("environment", ""),
        &node.text("dockerImage", ""),
        node.flag("allowHost", false),
        &node.text("interpreter", ""),
        &node.text("venvName", ""),
    ) {
        Ok(chosen) => chosen,
        Err(why) => return NodeStepOutcome::Finish(RunOutcomeKind::Failed, why),
    };
    let Some(sessions) = kernel::current() else {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Kernel sessions are only available inside a run.".into(),
        );
    };
    let session = node.text("session", "default");
    let launch = Launch {
        workspace: effective_workspace(graph, node_map, node, ctx),
        docker_image: chosen.docker_image,
        network: node.flag("network", false),
        memory: node.text("memory", "1g"),
        cpus: node.text("cpus", "2"),
        interpreter: chosen.interpreter,
        env_root: chosen.env_root,
        // One requirement per line (or separated by spaces; a requirement has none inside).
        packages: ctx
            .render_template(&node.text("packages", ""))
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        snapshot: node.flag("snapshot", false),
    };
    let timeout = Duration::from_secs(node.number("timeoutSec", 120).clamp(1, 3600));
    log(
        iter,
        LogStreamKind::System,
        format!(
            "Kernel '{session}': running {} line(s) of Python.",
            code.lines().count()
        ),
    );
    let result = sessions
        .exec(
            &session,
            &launch,
            &code,
            timeout,
            node.flag("reset", false),
            cancel,
        )
        .await;
    let failed = |ctx: &mut ExecutionContext, why: String| {
        ctx.last.exit_code = Some(-1);
        ctx.last.stdout.clear();
        ctx.last.stderr = why.clone();
        ctx.last.custom_output = why.clone();
        log(iter, LogStreamKind::Stderr, why);
        NodeStepOutcome::Continue("error".into())
    };
    match result {
        Ok(reply) => {
            for line in reply.stdout.lines().take(256) {
                log(iter, LogStreamKind::Stdout, truncate(line, 2048));
            }
            let failed_code = reply.error.is_some();
            ctx.last.stdout = reply.stdout.clone();
            ctx.last.stderr = reply.error.clone().unwrap_or(reply.stderr);
            ctx.last.exit_code = Some(i32::from(failed_code));
            ctx.last.custom_output = reply.stdout;
            if let Some(error) = &reply.error {
                log(iter, LogStreamKind::Stderr, truncate(error, 2048));
            }
            NodeStepOutcome::Continue(if failed_code { "error" } else { "ok" }.into())
        }
        Err(KernelError::TimedOut) => failed(
            ctx,
            format!(
                "The code ran longer than {}s. The session was stopped and its variables are gone.",
                timeout.as_secs()
            ),
        ),
        Err(KernelError::Failed(why)) => failed(ctx, why),
        Err(KernelError::Cancelled) => NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Kernel stopped by the user.".into(),
        ),
    }
}

#[cfg(test)]
mod kernel_node_tests {
    use super::*;
    use crate::engine::executor::execute_graph;
    use crate::engine::types::GraphNodeData;
    use crate::engine::types::{EngineEvent, GraphEdge};
    use crate::hardware::RuntimeBackendKind;
    use crate::inference::llama_cpp::LlamaCppManager;
    use serde_json::json;
    use serde_json::Value;
    use std::sync::Mutex;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}-{port}-{target}"),
            source: source.into(),
            source_handle: Some(port.into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        }
    }

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::default(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn python_available() -> bool {
        let program = if cfg!(windows) { "python" } else { "python3" };
        crate::host_env::host(std::process::Command::new(program))
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn a_second_kernel_node_sees_what_the_first_computed() {
        if !python_available() {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let graph = WorkflowGraph {
            name: "kernel".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "go"}),
                ),
                node(
                    "a",
                    "kernel",
                    json!({"code": "primes = [n for n in range(2, 30) if all(n % d for d in range(2, n))]", "allowHost": true}),
                ),
                node(
                    "b",
                    "kernel",
                    json!({"code": "print(len(primes))", "allowHost": true}),
                ),
                node(
                    "c",
                    "kernel",
                    json!({"code": "print(missing_name)", "allowHost": true}),
                ),
                node(
                    "done",
                    "output",
                    json!({"labelTemplate": "primes={{stdout}}"}),
                ),
                node(
                    "caught",
                    "output",
                    json!({"labelTemplate": "caught={{stderr}}"}),
                ),
            ],
            edges: vec![
                edge("in", "exec", "a"),
                edge("a", "ok", "b"),
                edge("b", "ok", "c"),
                edge("c", "ok", "done"),
                edge("c", "error", "caught"),
            ],
        };
        let (outcome, summary) = run(graph, "kernel-state").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(
            summary.starts_with("caught=") && summary.contains("NameError"),
            "the exception leaves by `error`: {summary}"
        );
    }

    #[test]
    fn the_environment_setting_picks_where_python_runs() {
        // Workflows from before the setting keep working, and still must opt out of Docker.
        assert!(resolve_environment("", "", false, "", "").is_err());
        assert_eq!(
            resolve_environment("", "python:3.12-slim", false, "", "")
                .unwrap()
                .docker_image,
            "python:3.12-slim"
        );
        assert!(resolve_environment("", "", true, "", "")
            .unwrap()
            .docker_image
            .is_empty());
        // Docker falls back to the default image.
        assert_eq!(
            resolve_environment("docker", "", false, "", "")
                .unwrap()
                .docker_image,
            "python:3.12-slim"
        );
        // This machine's Python needs no extra flag when it is chosen on purpose.
        let system = resolve_environment("system", "python:3.12-slim", false, "", "").unwrap();
        assert!(system.docker_image.is_empty() && system.interpreter.is_empty());
        // An existing environment needs a Python that is there.
        assert!(resolve_environment("existing", "", false, "", "").is_err());
        assert!(
            resolve_environment("existing", "", false, "C:\\nowhere\\python.exe", "").is_err()
                || !cfg!(windows)
        );
        let bare = resolve_environment("existing", "", false, "python3.11", "").unwrap();
        assert_eq!(bare.interpreter, "python3.11");
        // A Loors environment must be named properly and exist.
        assert!(resolve_environment("venv", "", false, "", "").is_err());
        assert!(resolve_environment("venv", "", false, "", "../x").is_err());
        let missing = resolve_environment("venv", "", false, "", "no-such-env-xyz").unwrap_err();
        assert!(missing.contains("does not exist yet"), "{missing}");
        assert!(resolve_environment("bogus", "", false, "", "").is_err());
    }

    #[tokio::test]
    async fn running_on_the_machine_has_to_be_asked_for() {
        let ws = tempfile::tempdir().unwrap();
        let graph = WorkflowGraph {
            name: "kernel".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "go"}),
                ),
                node("a", "kernel", json!({"code": "print(1)"})),
            ],
            edges: vec![edge("in", "exec", "a")],
        };
        let (outcome, summary) = run(graph, "kernel-host").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Failed),
            "{outcome:?} {summary}"
        );
        assert!(summary.contains("choose where Python runs"), "{summary}");
    }
}
