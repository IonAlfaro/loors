//! The steps that ask a model, against a made-up server that answers what each test says.

use super::git_changes::{graph, node, run};
use super::*;
use crate::engine::types::GraphEdge;
use serde_json::{json, Value};
use std::sync::LazyLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MODEL: &str = "cloud::made-up::m";

/// The providers file is one for the whole process: one made-up model at a time.
static ONE_MODEL: LazyLock<Arc<tokio::sync::Mutex<()>>> = LazyLock::new(Default::default);

fn says(text: &str, finish: &str) -> Value {
    json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": finish}]})
}

fn reads(path: &str) -> Value {
    json!({"choices": [{"index": 0, "finish_reason": "tool_calls", "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "read_file", "arguments": json!({"path": path}).to_string()}
    }]}}]})
}

/// Sets up a provider that gives these answers in order. Returns the requests it received.
async fn made_up_model(answers: Vec<Value>) -> tokio::task::JoinHandle<Vec<Value>> {
    let turn = ONE_MODEL.clone().lock_owned().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = json!([{
        "id": "made-up", "name": "Made up", "kind": "openai_compat", "apiKey": "",
        "baseUrl": format!("http://{}/v1", listener.local_addr().unwrap()),
        "models": ["m"], "enabled": true
    }]);
    let dir = crate::paths::loors_data_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("providers.json"), provider.to_string()).unwrap();
    tokio::spawn(async move {
        let _turn = turn;
        let mut requests = Vec::new();
        for answer in answers {
            let (mut socket, _) = listener.accept().await.unwrap();
            requests.push(read_request(&mut socket).await);
            let body = format!("data: {answer}\n\ndata: [DONE]\n\n");
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
        requests
    })
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut raw = Vec::new();
    loop {
        let mut chunk = [0u8; 8192];
        let read = socket.read(&mut chunk).await.unwrap();
        raw.extend_from_slice(&chunk[..read]);
        assert!(read > 0, "the request was cut");
        let Some(end) = raw.windows(4).position(|part| part == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&raw[..end]).to_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .and_then(|length| length.trim().parse().ok())
            .unwrap();
        if raw.len() >= end + 4 + length {
            return serde_json::from_slice(&raw[end + 4..]).unwrap();
        }
    }
}

/// Runs one step wired to the model, and returns what it left for the next ones.
async fn run_step(kind: &str, port: &str, config: Value) -> String {
    let model = json!({"modelPath": MODEL});
    run_step_with(model, "the secret is 42\n", kind, port, config).await
}

async fn run_step_with(model: Value, notes: &str, kind: &str, port: &str, config: Value) -> String {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("notes.txt"), notes).unwrap();
    let mut graph = graph(
        vec![
            node(
                "in",
                "task_input",
                json!({"workspace": ws.path(), "prompt": "go"}),
            ),
            node("model", "local_model", model),
            node("step", kind, config),
            node(
                "keep",
                "memory_file",
                json!({"mode": "write", "filePath": "out.txt", "template": "{{agent_output}}"}),
            ),
            node("done", "output", json!({"label": "done"})),
        ],
        &[
            ("in", "exec", "step"),
            ("step", port, "keep"),
            ("keep", "exec", "done"),
        ],
    );
    graph.edges.push(GraphEdge {
        id: "wire".into(),
        source: "model".into(),
        source_handle: Some("model_ref".into()),
        target: "step".into(),
        target_handle: Some("model_ref".into()),
    });
    let (outcome, summary) = run(graph).await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{summary}");
    std::fs::read_to_string(ws.path().join("out.txt")).unwrap()
}

fn last_message(request: &Value) -> (String, String) {
    let message = request["messages"].as_array().unwrap().last().unwrap();
    let text = |key: &str| message[key].as_str().unwrap_or_default().to_string();
    (text("role"), text("content"))
}

#[tokio::test]
async fn an_agent_uses_its_tools_and_goes_on_after_a_cut_answer() {
    let model = made_up_model(vec![
        reads("notes.txt"),
        says("The sec", "length"),
        says("The secret is 42.", "stop"),
    ])
    .await;
    let output = run_step("agent", "exec", json!({"tools": ["read_file"]})).await;
    assert_eq!(output.trim(), "The secret is 42.");

    let requests = model.await.unwrap();
    assert_eq!(requests[0]["messages"][0]["role"], "system");
    assert_eq!(last_message(&requests[0]), ("user".into(), "go".into()));
    let (role, result) = last_message(&requests[1]);
    assert_eq!(role, "tool");
    assert!(result.contains("the secret is 42"), "{result}");
    assert!(last_message(&requests[2]).1.contains("cut off"));
}

#[tokio::test]
async fn an_agent_out_of_steps_sums_up_without_tools() {
    let model = made_up_model(vec![reads("notes.txt"), says("Summary.", "stop")]).await;
    let config = json!({"tools": ["read_file"], "maxSteps": 1});
    assert_eq!(run_step("agent", "exec", config).await.trim(), "Summary.");
    let requests = model.await.unwrap();
    assert!(requests[0]["tools"].is_array());
    assert!(requests[1]["tools"].as_array().is_none_or(Vec::is_empty));
    assert!(last_message(&requests[1]).1.contains("tool-step limit"));
}

#[tokio::test]
async fn an_agent_that_repeats_the_same_call_is_told_to_change() {
    let call = || reads("notes.txt");
    let model = made_up_model(vec![call(), call(), call(), says("Done.", "stop")]).await;
    let output = run_step("agent", "exec", json!({"tools": ["read_file"]})).await;
    assert_eq!(output.trim(), "Done.");
    let requests = model.await.unwrap();
    assert_eq!(last_message(&requests[2]).0, "tool");
    assert!(last_message(&requests[3]).1.contains("3 times in a row"));
}

#[tokio::test]
async fn a_custom_prompt_gets_its_answer_repaired_until_it_fits_the_schema() {
    let model = made_up_model(vec![
        says("no idea", "stop"),
        says("Here: {\"n\": 1}", "stop"),
    ])
    .await;
    let config = json!({
        "runner": "prompt", "promptTemplate": "Count",
        "outputSchema": r#"{"type": "object", "required": ["n"]}"#
    });
    let output = run_step("custom", "ok", config).await;
    assert_eq!(output.trim(), r#"{"n":1}"#);
    let requests = model.await.unwrap();
    assert!(last_message(&requests[0]).1.starts_with("Count"));
    assert!(last_message(&requests[1])
        .1
        .contains("does not satisfy the JSON Schema"));
}

#[tokio::test]
async fn a_judge_sends_the_run_through_its_verdict() {
    let model = made_up_model(vec![says(
        r#"{"decision": "fail", "reason": "no tests"}"#,
        "stop",
    )])
    .await;
    run_step("llm_judge", "fail", json!({"rubric": "Has tests"})).await;
    let requests = model.await.unwrap();
    let system = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.starts_with("Has tests"), "{system}");
}

#[tokio::test]
async fn an_agent_out_of_steps_shortens_what_does_not_fit_before_summing_up() {
    let model = made_up_model(vec![reads("notes.txt"), says("Summary.", "stop")]).await;
    let wired = json!({"modelPath": MODEL, "contextSize": 2000});
    let config = json!({"tools": ["read_file"], "maxSteps": 1});
    let notes = "a long line of notes\n".repeat(600);
    let output = run_step_with(wired, &notes, "agent", "exec", config).await;
    assert_eq!(output.trim(), "Summary.");
    let requests = model.await.unwrap();
    let messages = requests[1]["messages"].as_array().unwrap();
    let result = messages.iter().find(|m| m["role"] == "tool").unwrap();
    let text = result["content"].as_str().unwrap();
    assert!(text.contains("[tool output compacted]"), "{}", text.len());
    assert!(last_message(&requests[1]).1.contains("tool-step limit"));
}
