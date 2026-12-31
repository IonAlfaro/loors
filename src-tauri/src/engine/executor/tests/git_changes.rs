//! The changes a run makes in a repository, and steps left without a model.

use super::super::workspace::{capture_git_diff, run_git, worktree_changes};
use super::*;
use crate::engine::types::GraphEdge;
use crate::engine::types::GraphNodeData;
use serde_json::json;
use std::sync::Mutex;

/// A repository with one committed file, `kept.txt`.
async fn repository() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_string_lossy().into_owned();
    run_git(&ws, &["init"]).await;
    run_git(&ws, &["config", "core.autocrlf", "false"]).await;
    run_git(&ws, &["config", "user.name", "t"]).await;
    run_git(&ws, &["config", "user.email", "t@example.com"]).await;
    std::fs::write(dir.path().join("kept.txt"), "before\n").unwrap();
    commit(&ws).await;
    (dir, ws)
}

async fn commit(ws: &str) {
    run_git(ws, &["add", "-A"]).await;
    run_git(ws, &["commit", "-m", "x"]).await;
}

#[tokio::test]
async fn a_branch_reports_its_edits_new_files_and_commits() {
    let (dir, ws) = repository().await;
    let base = run_git(&ws, &["rev-parse", "HEAD"]).await;
    std::fs::write(dir.path().join("committed.txt"), "in a commit\n").unwrap();
    commit(&ws).await;
    std::fs::write(dir.path().join("kept.txt"), "after\n").unwrap();
    std::fs::write(dir.path().join("new.txt"), "brand new\n").unwrap();
    let changes = worktree_changes(&ws, base.trim()).await;
    for expected in ["+in a commit", "+after", "+brand new"] {
        assert!(changes.contains(expected), "missing {expected}: {changes}");
    }
}

#[tokio::test]
async fn the_diff_a_person_reviews_names_the_new_files() {
    let (dir, ws) = repository().await;
    std::fs::write(dir.path().join("new.txt"), "x\n").unwrap();
    assert!(capture_git_diff(&ws).await.contains("?? new.txt"));
    std::fs::write(dir.path().join("kept.txt"), "after\n").unwrap();
    let diff = capture_git_diff(&ws).await;
    assert!(
        diff.contains("+after") && diff.contains("new.txt"),
        "{diff}"
    );
}

#[tokio::test]
async fn a_warning_about_line_endings_is_not_a_diff() {
    let (dir, ws) = repository().await;
    run_git(&ws, &["config", "core.autocrlf", "true"]).await;
    std::fs::write(dir.path().join("kept.txt"), "before\n").unwrap();
    std::fs::write(dir.path().join("new.txt"), "x\n").unwrap();
    let diff = capture_git_diff(&ws).await;
    assert!(diff.contains("?? new.txt"), "{diff}");
    assert!(!diff.contains("warning"), "{diff}");
}

pub(super) fn graph(nodes: Vec<GraphNode>, edges: &[(&str, &str, &str)]) -> WorkflowGraph {
    WorkflowGraph {
        name: "t".into(),
        nodes,
        edges: edges
            .iter()
            .map(|(source, port, target)| GraphEdge {
                id: format!("{source}-{port}-{target}"),
                source: (*source).into(),
                source_handle: Some((*port).into()),
                target: (*target).into(),
                target_handle: Some("exec".into()),
            })
            .collect(),
    }
}

pub(super) fn node(id: &str, kind: &str, config: serde_json::Value) -> GraphNode {
    GraphNode {
        id: id.into(),
        data: GraphNodeData {
            kind: kind.into(),
            title: id.into(),
            config: serde_json::from_value(config).unwrap(),
        },
    }
}

pub(super) async fn run(graph: WorkflowGraph) -> (RunOutcomeKind, String) {
    let summary = Arc::new(Mutex::new(String::new()));
    let sink = summary.clone();
    let outcome = execute_graph(
        format!("run-{}", crate::random_token::generate_random_token()),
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

#[tokio::test]
async fn a_rollback_that_fails_does_not_let_the_run_go_on() {
    let rollback = |ws: String| {
        graph(
            vec![
                node("in", "task_input", json!({"workspace": ws, "prompt": "go"})),
                node("undo", "git_checkpoint", json!({"mode": "rollback"})),
                node("done", "output", json!({"label": "went on"})),
            ],
            &[("in", "exec", "undo"), ("undo", "exec", "done")],
        )
    };
    let (dir, ws) = repository().await;
    std::fs::write(dir.path().join("kept.txt"), "bad\n").unwrap();
    let (outcome, summary) = run(rollback(ws)).await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{summary}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("kept.txt")).unwrap(),
        "before\n"
    );

    let plain = tempfile::tempdir().unwrap();
    let (outcome, summary) = run(rollback(plain.path().to_string_lossy().into_owned())).await;
    assert!(matches!(outcome, RunOutcomeKind::Failed), "{summary}");
    assert!(summary.contains("could not be undone"), "{summary}");
}

#[tokio::test]
async fn a_prompt_node_whose_model_is_missing_takes_the_error_port() {
    let ws = tempfile::tempdir().unwrap();
    let mut g = graph(
        vec![
            node(
                "in",
                "task_input",
                json!({"workspace": ws.path(), "prompt": "go"}),
            ),
            node(
                "model",
                "local_model",
                json!({"modelPath": "/nowhere/gone.gguf"}),
            ),
            node(
                "ask",
                "custom",
                json!({"runner": "prompt", "promptTemplate": "hi"}),
            ),
            node("good", "output", json!({"label": "answered"})),
            node("bad", "output", json!({"label": "not answered"})),
        ],
        &[
            ("in", "exec", "ask"),
            ("model", "model_ref", "ask"),
            ("ask", "ok", "good"),
            ("ask", "error", "bad"),
        ],
    );
    g.edges[1].target_handle = Some("model_ref".into());
    let (_, summary) = run(g).await;
    assert!(summary.starts_with("not answered"), "{summary}");
}

#[tokio::test]
async fn steps_with_no_model_connected_do_not_make_up_an_answer() {
    let ws = tempfile::tempdir().unwrap();
    let run_step = |kind: &str| {
        graph(
            vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "go"}),
                ),
                node(
                    "step",
                    kind,
                    json!({"runner": "prompt", "promptTemplate": "hi"}),
                ),
                node("good", "output", json!({"label": "answered"})),
                node("bad", "output", json!({"label": "not answered"})),
            ],
            &[
                ("in", "exec", "step"),
                ("step", if kind == "agent" { "exec" } else { "ok" }, "good"),
                ("step", "error", "bad"),
            ],
        )
    };
    for kind in ["agent", "custom"] {
        let (_, summary) = run(run_step(kind)).await;
        assert!(summary.starts_with("not answered"), "{kind}: {summary}");
    }
    let mut unhandled = run_step("agent");
    unhandled
        .edges
        .retain(|edge| edge.source_handle.as_deref() != Some("error"));
    let (outcome, summary) = run(unhandled).await;
    assert!(matches!(outcome, RunOutcomeKind::Failed), "{summary}");
    assert!(summary.contains("No model is connected"), "{summary}");
}

/// Answers each request with the next reply, and returns the `Authorization` each one carried.
async fn answer_in_turn(
    listener: tokio::net::TcpListener,
    replies: Vec<String>,
) -> Vec<Option<String>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut seen = Vec::new();
    for reply in replies {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let mut chunk = [0u8; 1024];
            let read = socket.read(&mut chunk).await.unwrap();
            request.extend_from_slice(&chunk[..read]);
            assert!(read > 0, "the request was cut");
        }
        let text = String::from_utf8_lossy(&request).to_lowercase();
        seen.push(
            text.lines()
                .find_map(|line| line.strip_prefix("authorization: "))
                .map(str::to_string),
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    }
    seen
}

#[tokio::test]
async fn written_credentials_follow_a_redirect_only_inside_their_origin() {
    let home = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home_url = format!("http://{}", home.local_addr().unwrap());
    let other_url = format!("http://{}", other.local_addr().unwrap());
    let redirect = |to: &str| {
        format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    };
    let done = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string();
    // Home, home again, the other server, and back home: by then the credential is gone.
    let at_home = tokio::spawn(answer_in_turn(
        home,
        vec![redirect("/next/"), redirect(&other_url), done],
    ));
    let elsewhere = tokio::spawn(answer_in_turn(
        other,
        vec![redirect(&format!("{home_url}/back"))],
    ));
    let (status, ok, body) = super::super::integrations::send_guarded(
        &node("call", "custom", json!({"allowPrivateNetwork": true})),
        &format!("{home_url}/next"),
        reqwest::Method::GET,
        r#"{"Authorization": "Bearer t"}"#,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!((status, ok, body.as_str()), (200, true, "ok"));
    let token = || Some("bearer t".to_string());
    assert_eq!(at_home.await.unwrap(), [token(), token(), None]);
    assert_eq!(elsewhere.await.unwrap(), [None]);
}
