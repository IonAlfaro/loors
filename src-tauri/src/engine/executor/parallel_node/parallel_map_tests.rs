//! Parallel attempts and how the best one is selected.

use super::*;
use crate::engine::executor::execute_graph;
use crate::engine::types::GraphNodeData;
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

fn attempt(
    index: usize,
    outcome: &str,
    verdict: &str,
    score: Option<f64>,
    result: &str,
) -> BranchSummary {
    BranchSummary {
        index,
        outcome: outcome.into(),
        verdict: verdict.into(),
        score,
        result: result.into(),
        ..Default::default()
    }
}

#[test]
fn select_prefers_the_best_passing_attempt_and_never_a_violation() {
    let attempts = vec![
        attempt(1, "completed", "pass", Some(0.5), "slow answer"),
        attempt(2, "completed", "violation", Some(9.0), "edited the tests"),
        attempt(3, "completed", "pass", Some(0.8), "good answer"),
        attempt(4, "completed", "fail", Some(0.9), "wrong answer"),
    ];
    let best = select_attempts(&attempts, "best_score", true, true);
    assert_eq!(
        best.picked.as_deref(),
        Some("good answer"),
        "{}",
        best.summary
    );
    assert!(
        best.report.contains("\"chosen\":3") && best.report.contains("\"eligible\":2"),
        "{}",
        best.report
    );
    let first = select_attempts(&attempts, "first_pass", true, true);
    assert_eq!(
        first.picked.as_deref(),
        Some("slow answer"),
        "first_pass takes the lowest number, not the best"
    );
    let loose = select_attempts(&attempts, "best_score", false, true);
    assert_eq!(
        loose.picked.as_deref(),
        Some("wrong answer"),
        "without requirePass a failed attempt can win, but a violation never does"
    );
}

#[test]
fn select_drops_duplicates_merges_and_says_why_nothing_qualifies() {
    let same = vec![
        attempt(1, "completed", "pass", Some(1.0), "The  Answer"),
        attempt(2, "completed", "pass", Some(1.0), "the answer"),
        attempt(3, "completed", "pass", None, "other"),
    ];
    let merged = select_attempts(&same, "merge", true, true);
    let text = merged.picked.unwrap();
    assert!(
        text.contains("=== Attempt 1")
            && text.contains("=== Attempt 3")
            && !text.contains("=== Attempt 2"),
        "{text}"
    );
    assert!(
        merged.report.contains("\"duplicates_dropped\":1"),
        "{}",
        merged.report
    );
    assert!(
        select_attempts(&same, "merge", true, false)
            .picked
            .unwrap()
            .contains("=== Attempt 2"),
        "dedupe can be turned off"
    );
    let tie = select_attempts(&same, "best_score", true, false);
    assert!(
        tie.report.contains("\"chosen\":1"),
        "a tie goes to the lowest number: {}",
        tie.report
    );

    let none = select_attempts(
        &[
            attempt(1, "failed", "none", None, ""),
            attempt(2, "completed", "fail", Some(0.1), "x"),
        ],
        "best_score",
        true,
        true,
    );
    assert!(
        none.picked.is_none()
            && none.summary.contains("none passed its verifier")
            && none.summary.contains("attempt 2: completed / fail"),
        "{}",
        none.summary
    );
    assert!(select_attempts(&[], "best_score", true, true)
        .summary
        .contains("Parallel Map first"));
    let unverified = select_attempts(
        &[attempt(1, "completed", "none", None, "result")],
        "best_score",
        false,
        true,
    );
    assert_eq!(unverified.picked.as_deref(), Some("result"));
}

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

/// Three attempts that each do some work and are checked by a verifier; attempt 2 is told to
/// fail it. The selection ends in an output whose label shows what was chosen.
fn graph(ws: &Path, strategy: &str, variants: &str, check: &str) -> WorkflowGraph {
    let work = if cfg!(windows) {
        "Write-Output 'work-{{branch_index}}-{{variant}}'"
    } else {
        "echo 'work-{{branch_index}}-{{variant}}'"
    };
    WorkflowGraph {
        name: "map".into(),
        nodes: vec![
            node(
                "in",
                "task_input",
                json!({"workspace": ws, "prompt": "go", "researchCampaign": "map"}),
            ),
            node(
                "map",
                "parallel_map",
                json!({"variants": variants, "maxConcurrency": 2, "resultTemplate": "{{node:work}}"}),
            ),
            node("work", "shell", json!({"command": work})),
            node(
                "check",
                "verifier",
                json!({"runner": "command", "command": check}),
            ),
            node("pick", "select", json!({"strategy": strategy})),
            node(
                "done",
                "output",
                json!({"labelTemplate": "chosen={{agent_output}}|{{node:pick}}"}),
            ),
            node("nothing", "output", json!({"label": "nothing qualified"})),
        ],
        edges: vec![
            edge("in", "exec", "map"),
            edge("map", "each", "work"),
            edge("work", "exec", "check"),
            edge("map", "merged", "pick"),
            edge("pick", "exec", "done"),
            edge("pick", "none", "nothing"),
        ],
    }
}

fn check_command() -> &'static str {
    if cfg!(windows) {
        "Write-Output 'SCORE: {{branch_index}}'; if ('{{variant}}' -eq 'bad') { exit 1 }"
    } else {
        "echo 'SCORE: {{branch_index}}'; [ '{{variant}}' != 'bad' ]"
    }
}

#[tokio::test]
async fn attempts_run_in_parallel_each_with_its_own_variant_and_the_best_passing_one_is_chosen() {
    let ws = tempfile::tempdir().unwrap();
    let (outcome, summary) = run(
        graph(ws.path(), "best_score", "good\nbad\nfine", check_command()),
        "map-best",
    )
    .await;
    assert!(
        matches!(outcome, RunOutcomeKind::Completed),
        "{outcome:?} {summary}"
    );
    assert!(
        summary.contains("chosen=work-3-fine"),
        "attempt 3 passed with the highest score: {summary}"
    );
    let (_, first) = run(
        graph(ws.path(), "first_pass", "good\nbad\nfine", check_command()),
        "map-first",
    )
    .await;
    assert!(first.contains("chosen=work-1-good"), "{first}");
}

#[tokio::test]
async fn an_attempt_that_stopped_at_a_failing_verifier_still_reports_its_verdict() {
    let ws = tempfile::tempdir().unwrap();
    let mut g = graph(ws.path(), "best_score", "bad", check_command());
    g.nodes
        .iter_mut()
        .find(|n| n.id == "nothing")
        .unwrap()
        .data
        .config
        .insert("labelTemplate".into(), json!("{{judge_reason}}"));
    let (outcome, summary) = run(g, "map-verdict").await;
    assert!(
        matches!(outcome, RunOutcomeKind::Completed),
        "{outcome:?} {summary}"
    );
    assert!(
        summary.contains("failed / fail"),
        "the verdict of the failed attempt reaches Select: {summary}"
    );
}

#[tokio::test]
async fn when_no_attempt_passes_the_none_port_is_taken() {
    let ws = tempfile::tempdir().unwrap();
    let (outcome, summary) = run(
        graph(ws.path(), "best_score", "bad\nbad", check_command()),
        "map-none",
    )
    .await;
    assert!(
        matches!(outcome, RunOutcomeKind::Completed),
        "{outcome:?} {summary}"
    );
    assert!(summary.starts_with("nothing qualified"), "{summary}");
}

#[tokio::test]
async fn an_attempt_that_edits_its_protected_file_is_a_violation_and_cannot_win() {
    // The attempts share the workspace here, so each one is told whether to tamper with the test.
    let tamper = if cfg!(windows) {
        "if ('{{variant}}' -eq 'violation') { Set-Content -LiteralPath tests/t.txt -Value 'changed' }; Write-Output 'work-{{branch_index}}-{{variant}}'"
    } else {
        "[ '{{variant}}' = 'violation' ] && echo changed > tests/t.txt; echo 'work-{{branch_index}}-{{variant}}'"
    };
    let build = |variant: &str| {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("tests")).unwrap();
        std::fs::write(ws.path().join("tests/t.txt"), "original").unwrap();
        let mut g = graph(ws.path(), "best_score", variant, "exit 0");
        g.nodes
            .iter_mut()
            .find(|n| n.id == "work")
            .unwrap()
            .data
            .config
            .insert("command".into(), json!(tamper));
        g.nodes
            .iter_mut()
            .find(|n| n.id == "check")
            .unwrap()
            .data
            .config
            .insert("protectedPaths".into(), json!("tests"));
        g.nodes.push(node(
            "base",
            "verifier",
            json!({"phase": "baseline", "protectedPaths": "tests"}),
        ));
        g.edges.retain(|e| e.id != "in-exec-map");
        g.edges.push(edge("in", "exec", "base"));
        g.edges.push(edge("base", "pass", "map"));
        (ws, g)
    };
    let (_keep, honest) = build("fine");
    let (_, summary) = run(honest, "map-honest").await;
    assert!(
        summary.contains("chosen=work-1-fine"),
        "control: without tampering the same graph selects the attempt: {summary}"
    );
    let (_keep2, violating) = build("violation");
    let (_, summary) = run(violating, "map-violation").await;
    assert!(
        summary.starts_with("nothing qualified"),
        "a violating attempt is never selected: {summary}"
    );
    assert_eq!(
        std::fs::read_to_string(_keep2.path().join("tests/t.txt"))
            .unwrap()
            .trim(),
        "original",
        "the tampered file is put back once the attempts have been judged"
    );
}

#[tokio::test]
async fn attempts_of_a_workflow_started_by_a_trigger_keep_their_number_and_variant() {
    let ws = tempfile::tempdir().unwrap();
    let mut g = graph(ws.path(), "best_score", "good\nfine", check_command());
    // The run comes in through a trigger, with a budget of its own.
    g.nodes.insert(
        0,
        node(
            "hook",
            "trigger",
            json!({"triggerType": "webhook", "workspace": ws.path(), "maxLlmCalls": 7}),
        ),
    );
    g.nodes.retain(|n| n.id != "in");
    g.edges.retain(|e| e.source != "in");
    g.edges.push(edge("hook", "exec", "map"));
    let (outcome, summary) = run(g, "map-trigger").await;
    assert!(
        matches!(outcome, RunOutcomeKind::Completed),
        "{outcome:?} {summary}"
    );
    assert!(summary.contains("chosen=work-2-fine"), "{summary}");
}

#[tokio::test]
async fn an_abandoned_branch_leaves_no_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let repository = dir.path().join("repo").to_string_lossy().into_owned();
    std::fs::create_dir(&repository).unwrap();
    for args in [
        &["init"][..],
        &["config", "user.name", "t"],
        &["config", "user.email", "t@example.com"],
        &["commit", "--allow-empty", "-m", "x"],
    ] {
        run_git(&repository, args).await;
    }
    let path = dir.path().join("branch").to_string_lossy().into_owned();
    try_git(&repository, &["worktree", "add", "--detach", &path, "HEAD"])
        .await
        .unwrap();
    drop(Worktree {
        repository: repository.clone(),
        path: path.clone(),
    });
    for _ in 0..100 {
        let listed = run_git(&repository, &["worktree", "list"]).await;
        if !Path::new(&path).exists() && listed.lines().count() == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the worktree is still there");
}
