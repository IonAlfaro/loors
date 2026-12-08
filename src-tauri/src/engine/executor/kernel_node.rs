use super::*;

/// The `kernel` node: runs Python in a session that keeps its variables between steps
/// (see `engine::kernel`). Python that raises leaves by `error` with the traceback in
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
    use crate::engine::kernel::{self, KernelError, Launch};
    let iter = ctx.iteration;
    let code = ctx.render_template(&config_str(node, "code", ""));
    if code.trim().is_empty() {
        return NodeStepOutcome::Finish(RunOutcomeKind::Failed, "Kernel node has no code.".into());
    }
    let docker_image = config_str(node, "dockerImage", "");
    if docker_image.trim().is_empty() && !config_bool(node, "allowHost", false) {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Kernel node: set a Docker image to run isolated, or turn on 'Run on this machine' to accept running without isolation.".into(),
        );
    }
    let Some(sessions) = kernel::current() else {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Failed,
            "Kernel sessions are only available inside a run.".into(),
        );
    };
    let session = config_str(node, "session", "default");
    let launch = Launch {
        workspace: effective_workspace(graph, node_map, node, ctx),
        docker_image,
        network: config_bool(node, "network", false),
        memory: config_str(node, "memory", "1g"),
        cpus: config_str(node, "cpus", "2"),
        interpreter: config_str(node, "interpreter", ""),
        // One requirement per line (or separated by spaces; a requirement has none inside).
        packages: ctx
            .render_template(&config_str(node, "packages", ""))
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        snapshot: config_bool(node, "snapshot", false),
    };
    let timeout = Duration::from_secs(config_u64(node, "timeoutSec", 120).clamp(1, 3600));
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
            config_bool(node, "reset", false),
            cancel,
        )
        .await;
    let failed = |ctx: &mut ExecutionContext, why: String| {
        ctx.last_exit_code = Some(-1);
        ctx.last_stdout.clear();
        ctx.last_stderr = why.clone();
        ctx.last_custom_output = why.clone();
        log(iter, LogStreamKind::Stderr, why);
        NodeStepOutcome::Continue("error".into())
    };
    match result {
        Ok(reply) => {
            for line in reply.stdout.lines().take(256) {
                log(iter, LogStreamKind::Stdout, truncate(line, 2048));
            }
            let failed_code = reply.error.is_some();
            ctx.last_stdout = reply.stdout.clone();
            ctx.last_stderr = reply.error.clone().unwrap_or(reply.stderr);
            ctx.last_exit_code = Some(i32::from(failed_code));
            ctx.last_custom_output = reply.stdout;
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
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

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
            Arc::new(Mutex::new(None)),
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
        std::process::Command::new(program)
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
        assert!(summary.contains("Docker image"), "{summary}");
    }
}
