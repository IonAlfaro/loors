//! What a step sees of the ones before it: across branches, sub-workflows, failures and
//! "run from here".
use super::git_changes::{graph, node, run};
use super::*;
use crate::engine::types::NodeStatusKind;
use serde_json::json;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn a_branch_sees_what_the_steps_before_it_produced() {
    let (outcome, summary) = run(graph(
        vec![
            node("in", "task_input", json!({"prompt": "go"})),
            node(
                "total",
                "data_transform",
                json!({"sourceTemplate": "{\"n\": 7}"}),
            ),
            node("fan", "parallel_fanout", json!({"useWorktrees": false})),
            node(
                "check",
                "condition",
                json!({"expression": "{{node:total.n}} == 7"}),
            ),
            node(
                "end",
                "output",
                json!({"labelTemplate": "{{custom_output}}"}),
            ),
        ],
        &[
            ("in", "exec", "total"),
            ("total", "exec", "fan"),
            ("fan", "branch_a", "check"),
            ("fan", "merged", "end"),
        ],
    ))
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{summary}");
    assert!(summary.contains("Completed)"), "{summary}");
    assert!(summary.contains("=> true"), "{summary}");
}

#[tokio::test]
async fn a_sub_workflow_gets_its_input_and_gives_back_its_result() {
    for entry in ["task_input", "trigger"] {
        let inner = json!({
            "name": "inner",
            "nodes": [
                {"id": "start", "data": {"kind": entry, "title": "Start", "config": {}}},
                {"id": "read", "data": {"kind": "json_validator", "title": "Read",
                    "config": {"sourceTemplate": "{{current_prompt}}"}}}
            ],
            "edges": [{"id": "e", "source": "start", "sourceHandle": "exec", "target": "read"}]
        });
        let (_, summary) = run(graph(
            vec![
                node("in", "task_input", json!({"prompt": "x"})),
                node(
                    "sub",
                    "subgraph",
                    json!({
                        "workflowGraph": inner, "inputTemplate": "{\"total\": 5}"
                    }),
                ),
                node(
                    "end",
                    "output",
                    json!({"labelTemplate": "got {{node:sub.total}}"}),
                ),
            ],
            &[("in", "exec", "sub"), ("sub", "ok", "end")],
        ))
        .await;
        assert!(summary.starts_with("got 5"), "{entry}: {summary}");
    }
}

#[tokio::test]
async fn a_step_that_failed_leaves_no_output_and_is_shown_as_failed() {
    let results = Arc::new(Mutex::new(Vec::new()));
    let (seen, end) = (results.clone(), Arc::new(Mutex::new(String::new())));
    let last = end.clone();
    let flow = graph(
        vec![
            node("in", "task_input", json!({"prompt": "x"})),
            node("agent", "agent", json!({})),
            node(
                "end",
                "output",
                json!({"labelTemplate": "[{{node:agent}}]"}),
            ),
        ],
        &[("in", "exec", "agent"), ("agent", "error", "end")],
    );
    execute_graph(
        "failed-step".into(),
        flow,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(move |event| match event {
            EngineEvent::NodeResult {
                node_id,
                status,
                value_preview,
                ..
            } if node_id == "agent" => seen.lock().unwrap().push((status, value_preview)),
            EngineEvent::RunFinished { summary, .. } => *last.lock().unwrap() = summary,
            _ => {}
        }),
    )
    .await;
    assert!(end.lock().unwrap().starts_with("[]"), "{end:?}");
    let results = results.lock().unwrap();
    let (status, preview) = &results[0];
    assert!(matches!(status, NodeStatusKind::Error), "{status:?}");
    assert!(
        preview.as_deref().unwrap().contains("No model"),
        "{preview:?}"
    );
}

#[tokio::test]
async fn refused_json_is_not_mistaken_for_the_one_before() {
    let (_, summary) = run(graph(
        vec![
            node("in", "task_input", json!({"prompt": "x"})),
            node(
                "good",
                "json_validator",
                json!({"sourceTemplate": "{\"a\": 1}"}),
            ),
            node(
                "bad",
                "json_validator",
                json!({"sourceTemplate": "nothing"}),
            ),
            node(
                "end",
                "output",
                json!({"labelTemplate": "{{custom_output}}/{{node:bad}}"}),
            ),
        ],
        &[
            ("in", "exec", "good"),
            ("good", "valid", "bad"),
            ("bad", "invalid", "end"),
        ],
    ))
    .await;
    assert!(summary.starts_with("nothing/nothing"), "{summary}");
}

#[tokio::test]
async fn run_from_here_gives_a_step_the_prompt_it_had() {
    let flow = graph(
        vec![
            node("in", "task_input", json!({"prompt": "raw"})),
            node(
                "short",
                "context_compactor",
                json!({"template": "short {{prompt}}"}),
            ),
            node(
                "end",
                "output",
                json!({"labelTemplate": "{{current_prompt}}"}),
            ),
        ],
        &[("in", "exec", "short"), ("short", "exec", "end")],
    );
    let slot = ResumeSlot::default();
    for start in [None, Some("end".to_string())] {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        execute_graph_run(GraphRun {
            run_id: "again".into(),
            graph: flow.clone(),
            backend: RuntimeBackendKind::Cpu,
            llama: LlamaCppManager::new(),
            open_gates: Arc::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            emit: Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
            depth: 0,
            start_node_id: start,
            resume_slot: Some(slot.clone()),
            checkpoint: None,
        })
        .await;
        let summary = summary.lock().unwrap();
        assert!(summary.starts_with("short raw"), "{summary}");
    }
}

/// The port an HTTP step leaves by, and what it left in `{{http_response}}`.
async fn request(answer: &'static [u8], headers: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.read(&mut [0u8; 2048]).await;
        socket.write_all(answer).await.unwrap();
    });
    let config = json!({"url": url, "allowPrivateNetwork": true, "headersJson": headers});
    let (_, summary) = run(graph(
        vec![
            node("in", "task_input", json!({"prompt": "x"})),
            node("call", "http_request", config),
            node(
                "ok",
                "output",
                json!({"labelTemplate": "ok {{http_response}}"}),
            ),
            node(
                "bad",
                "output",
                json!({"labelTemplate": "error {{http_response}}"}),
            ),
        ],
        &[
            ("in", "exec", "call"),
            ("call", "ok", "ok"),
            ("call", "error", "bad"),
        ],
    ))
    .await;
    server.abort();
    summary
}

#[tokio::test]
async fn half_an_answer_or_unreadable_headers_are_errors() {
    let whole = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nfull";
    let cut = b"HTTP/1.1 200 OK\r\nContent-Length: 400\r\n\r\nhalf";
    assert!(request(whole, "").await.starts_with("ok full"));
    assert!(request(whole, r#"{"X-Page": 2}"#).await.starts_with("ok"));
    let summary = request(cut, "{}").await;
    assert!(summary.starts_with("error"), "{summary}");
    let summary = request(whole, r#"{"Authorization": "Bearer s3cret""#).await;
    assert!(summary.starts_with("error"), "{summary}");
    assert!(!summary.contains("s3cret"), "{summary}");
}
