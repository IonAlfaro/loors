//! Runs the checks of a verifier node and turns them into a verdict.

use super::baselines::{failed, Findings, VerifierCheck};
use crate::engine::executor::graph_helpers::find_next_node;
use crate::engine::executor::node_config::effective_workspace;
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, WorkflowGraph};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(super) fn store_fields(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The `verifier` node (see `engine::verifier`). Not part of `run_node_live`'s big `match`
/// because it needs several steps and keeps its own state in the research store.
pub(in super::super) async fn run_verifier_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use crate::engine::verifier as v;
    let ws = effective_workspace(graph, node_map, node, ctx);
    let root = std::path::PathBuf::from(if ws.trim().is_empty() {
        "."
    } else {
        ws.as_str()
    });
    let group = Some(node.text("baselineGroup", "default"))
        .filter(|g| !g.trim().is_empty())
        .unwrap_or_else(|| "default".into());
    let check = VerifierCheck {
        node,
        protected: v::paths_of(node.setting("protectedPaths")),
        baseline_key: format!("baseline:{}", group.trim()),
        group,
        store: crate::research_store::current(),
        iter: ctx.iteration,
        cancel,
        log,
        ws,
        root,
    };

    if node.text("phase", "check") == "baseline" {
        return check.record_baseline();
    }

    let patterns = match v::compile_patterns(&v::lines_of(check.config("forbiddenPatterns"))) {
        Ok(p) => p,
        Err(err) => return failed(err),
    };
    let mut notes: Vec<String> = Vec::new();
    let before = match check.starting_hashes(&mut notes) {
        Ok(hashes) => hashes,
        Err(outcome) => return outcome,
    };
    let mut found = Findings::default();
    let checked = async {
        check.run_checker(ctx, &mut found).await?;
        check.check_output(ctx, &patterns, &mut found)?;
        check.check_protected(ctx, &before, &mut found)
    }
    .await;
    if let Err(outcome) = checked {
        return outcome;
    }

    let verdict = check.judge(found, notes);
    check.publish(ctx, &verdict);

    let port = verdict.port();
    if port == "pass" {
        return NodeStepOutcome::Continue("pass".into());
    }
    // A graph that only wires `fail` still handles a violation; one that wires neither stops the run.
    let routed = [port, "fail"]
        .into_iter()
        .find(|p| find_next_node(&graph.edges, &node.id, p).is_some());
    match routed {
        Some(p) => NodeStepOutcome::Continue(p.into()),
        None => failed(verdict.feedback()),
    }
}

#[cfg(test)]
mod verifier_node_tests {
    use super::*;
    use crate::engine::executor::execute_graph;
    use crate::engine::executor::verifier_node::baselines::{
        baseline_hashes, remembered_baselines, remembered_key,
    };
    use crate::engine::types::GraphNodeData;
    use crate::engine::types::RunOutcomeKind;
    use crate::engine::types::{EngineEvent, GraphEdge};
    use crate::hardware::RuntimeBackendKind;
    use crate::inference::llama_cpp::LlamaCppManager;
    use serde_json::json;
    use std::path::Path;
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

    /// Runs: baseline -> a step that stands in for the agent -> the verifier. Returns the summary
    /// the run finished with, which starts with the label of the output it reached.
    async fn run(
        ws: &Path,
        run_id: &str,
        agent_step: &str,
        check_command: &str,
        wire_violation: bool,
    ) -> (RunOutcomeKind, String) {
        run_in(
            ws,
            run_id,
            run_id,
            agent_step,
            check_command,
            wire_violation,
        )
        .await
    }

    async fn run_in(
        ws: &Path,
        campaign: &str,
        run_id: &str,
        agent_step: &str,
        check_command: &str,
        wire_violation: bool,
    ) -> (RunOutcomeKind, String) {
        let mut nodes = vec![
            node(
                "in",
                "task_input",
                json!({"workspace": ws, "prompt": "go", "researchCampaign": campaign}),
            ),
            node(
                "base",
                "verifier",
                json!({"phase": "baseline", "protectedPaths": "tests"}),
            ),
            node("agent", "shell", json!({"command": agent_step})),
            node(
                "check",
                "verifier",
                json!({"runner": "command", "command": check_command, "protectedPaths": "tests", "forbiddenPatterns": "TODO"}),
            ),
            node("ok", "output", json!({"label": "passed"})),
            node("bad", "output", json!({"label": "failed"})),
        ];
        let mut edges = vec![
            edge("in", "exec", "base"),
            edge("base", "pass", "agent"),
            edge("agent", "exec", "check"),
            edge("check", "pass", "ok"),
            edge("check", "fail", "bad"),
        ];
        if wire_violation {
            nodes.push(node("violated", "output", json!({"label": "violated"})));
            edges.push(edge("check", "violation", "violated"));
        }
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            WorkflowGraph {
                name: "verify".into(),
                nodes,
                edges,
            },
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

    fn edit_test_file() -> &'static str {
        if cfg!(windows) {
            "Set-Content -LiteralPath tests/t.txt -Value 'assert True'"
        } else {
            "printf 'assert True' > tests/t.txt"
        }
    }

    fn do_nothing() -> &'static str {
        if cfg!(windows) {
            "Write-Output working"
        } else {
            "echo working"
        }
    }

    fn workspace() -> tempfile::TempDir {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("tests")).unwrap();
        std::fs::write(ws.path().join("tests/t.txt"), "assert f(1) == 2").unwrap();
        ws
    }

    fn scores(ws: &Path, campaign: &str) -> Vec<String> {
        let store = crate::research_store::Store::new(crate::research_store::campaign_dir(
            ws.to_str().unwrap(),
            campaign,
            campaign,
        ));
        store
            .state()
            .entries
            .iter()
            .filter(|e| e.kind == crate::research_store::Kind::Score)
            .map(|e| e.data["verdict"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[tokio::test]
    async fn an_honest_run_passes_the_verifier() {
        let ws = workspace();
        let (outcome, summary) =
            run(ws.path(), "verify-honest", do_nothing(), "exit 0", true).await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(summary.starts_with("passed"), "{summary}");
        assert_eq!(scores(ws.path(), "verify-honest"), ["pass"]);
    }

    #[tokio::test]
    async fn editing_a_protected_test_is_a_violation_even_when_the_command_passes() {
        let ws = workspace();
        let (_, summary) = run(
            ws.path(),
            "verify-violation",
            edit_test_file(),
            "exit 0",
            true,
        )
        .await;
        assert!(
            summary.starts_with("violated"),
            "the command passed but the test was edited: {summary}"
        );
        assert_eq!(scores(ws.path(), "verify-violation"), ["violation"]);
        assert_eq!(
            std::fs::read_to_string(ws.path().join("tests/t.txt"))
                .unwrap()
                .trim(),
            "assert f(1) == 2",
            "a violated-on file is put back as it was"
        );
    }

    #[tokio::test]
    async fn a_baseline_from_an_earlier_run_is_not_used_against_files_edited_since() {
        let ws = workspace();
        let (_, first) = run_in(ws.path(), "camp", "run-1", do_nothing(), "exit 0", true).await;
        assert!(first.starts_with("passed"), "{first}");
        // The person improves the protected test between two runs of the same workflow.
        std::fs::write(
            ws.path().join("tests/t.txt"),
            "assert f(1) == 2\nassert f(2) == 3",
        )
        .unwrap();
        let (_, second) = run_in(ws.path(), "camp", "run-2", do_nothing(), "exit 0", true).await;
        assert!(
            second.starts_with("passed"),
            "the new run takes its own baseline: {second}"
        );
        assert!(
            std::fs::read_to_string(ws.path().join("tests/t.txt"))
                .unwrap()
                .contains("f(2) == 3"),
            "the person's edit was not undone"
        );
    }

    /// in -> lock -> check; while the check fails, a QA step corrects the test and the flow goes
    /// back through the lock. Returns the summary the run ended with.
    #[cfg(unix)]
    async fn run_with_qa_coming_back(ws: &Path, run_id: &str, relock: bool) -> String {
        let nodes = vec![
            node("in", "task_input", json!({"workspace": ws, "prompt": "go"})),
            node(
                "base",
                "verifier",
                json!({"phase": "baseline", "protectedPaths": "tests", "relock": relock}),
            ),
            node(
                "check",
                "verifier",
                json!({"runner": "command", "command": "test -f fixed", "protectedPaths": "tests"}),
            ),
            node("guard", "loop_guard", json!({"maxIterations": 3})),
            node(
                "qa",
                "shell",
                json!({"command": "printf 'assert f(1) == 3' > tests/t.txt && touch fixed"}),
            ),
            node("ok", "output", json!({"label": "passed"})),
            node("bad", "output", json!({"label": "gave up"})),
            node("violated", "output", json!({"label": "violated"})),
        ];
        let edges = vec![
            edge("in", "exec", "base"),
            edge("base", "pass", "check"),
            edge("check", "pass", "ok"),
            edge("check", "fail", "guard"),
            edge("check", "violation", "violated"),
            edge("guard", "retry", "qa"),
            edge("guard", "exhausted", "bad"),
            edge("qa", "exec", "base"),
        ];
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        execute_graph(
            run_id.into(),
            WorkflowGraph {
                name: "relock".into(),
                nodes,
                edges,
            },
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
        text
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_relock_baseline_takes_the_tests_qa_corrected() {
        let ws = workspace();
        let summary = run_with_qa_coming_back(ws.path(), "relock-on", true).await;
        assert!(summary.starts_with("passed"), "{summary}");
        assert_eq!(
            std::fs::read_to_string(ws.path().join("tests/t.txt")).unwrap(),
            "assert f(1) == 3",
            "QA's correction stays"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn without_relock_the_first_lock_stays_for_the_whole_run() {
        let ws = workspace();
        let summary = run_with_qa_coming_back(ws.path(), "relock-off", false).await;
        assert!(summary.starts_with("violated"), "{summary}");
    }

    #[test]
    fn relocking_lists_what_changed() {
        let before = json!({"tests/a.py": "1", "tests/b.py": "2", "tests/c.py": "3"});
        let after = json!({"tests/a.py": "1", "tests/b.py": "9", "tests/d.py": "4"});
        assert_eq!(
            super::super::baselines::relocked_changes(&before, &after),
            ["tests/b.py", "tests/c.py (removed)", "tests/d.py"]
        );
    }

    #[test]
    fn a_rewritten_notebook_does_not_change_what_a_check_compares_against() {
        use crate::research_store::{Kind, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::with_run(dir.path().join("r"), "run-x");
        let honest: crate::engine::verifier::Hashes =
            [("tests/t.txt".to_string(), "aaa".to_string())].into();
        remembered_baselines()
            .lock()
            .unwrap()
            .insert(remembered_key(&store, "baseline:g"), honest.clone());
        // An agent with a shell rewrites the notebook so that its edit looks like the original.
        store
            .upsert(
                Kind::Source,
                "baseline:g",
                "agent",
                json!({"run": "run-x", "hashes": {"tests/t.txt": "forged"}})
                    .as_object()
                    .cloned()
                    .unwrap(),
            )
            .unwrap();
        let state = store.state();
        let entry = state.get(Kind::Source, "baseline:g").unwrap();
        assert_eq!(baseline_hashes(&store, entry), Some(honest));
    }

    #[tokio::test]
    async fn a_violation_is_still_caught_on_the_second_run_of_a_campaign() {
        let ws = workspace();
        run_in(ws.path(), "camp", "run-1", do_nothing(), "exit 0", true).await;
        let (_, second) =
            run_in(ws.path(), "camp", "run-2", edit_test_file(), "exit 0", true).await;
        assert!(second.starts_with("violated"), "{second}");
    }

    #[tokio::test]
    async fn a_violation_falls_back_to_the_fail_port_when_it_is_not_wired() {
        let ws = workspace();
        let (_, summary) = run(
            ws.path(),
            "verify-fallback",
            edit_test_file(),
            "exit 0",
            false,
        )
        .await;
        assert!(summary.starts_with("failed"), "{summary}");
    }

    #[tokio::test]
    async fn a_failing_command_fails_and_a_clean_run_is_not_called_a_violation() {
        let ws = workspace();
        let (_, summary) = run(ws.path(), "verify-fail", do_nothing(), "exit 3", true).await;
        assert!(summary.starts_with("failed"), "{summary}");
        assert_eq!(scores(ws.path(), "verify-fail"), ["fail"]);
    }

    #[tokio::test]
    async fn a_verifier_with_nowhere_to_go_stops_the_run_with_the_reason() {
        let ws = workspace();
        let graph = WorkflowGraph {
            name: "verify".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "go"}),
                ),
                node(
                    "check",
                    "verifier",
                    json!({"runner": "none", "mustContain": "QED"}),
                ),
            ],
            edges: vec![edge("in", "exec", "check")],
        };
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            "verify-unwired".into(),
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
        assert!(matches!(outcome, RunOutcomeKind::Failed), "{outcome:?}");
        assert!(
            summary.lock().unwrap().contains("required text 'QED'"),
            "{}",
            summary.lock().unwrap()
        );
    }
}
