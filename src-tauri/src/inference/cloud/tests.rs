#[test]
fn saved_lists_gain_missing_builtins_in_default_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let mut saved = default_providers();
    saved.retain(|p| ["openai", "anthropic", "ollama"].contains(&p.id.as_str()));
    saved.push(CloudProviderConfig {
        id: "custom-1".into(),
        name: "Mine".into(),
        ..saved[0].clone()
    });
    std::fs::write(&path, serde_json::to_string(&saved).unwrap()).unwrap();
    let ids: Vec<String> = load_cloud_providers_from(&path)
        .into_iter()
        .map(|p| p.id)
        .collect();
    let defaults: Vec<String> = default_providers().into_iter().map(|p| p.id).collect();
    assert_eq!(&ids[..defaults.len()], &defaults[..]);
    assert_eq!(ids.last().map(String::as_str), Some("custom-1"));
}

#[test]
fn image_generation_skips_chat_only_builtins() {
    let configured = |id: &str| {
        let mut p = default_providers()
            .into_iter()
            .find(|p| p.id == id)
            .unwrap();
        p.enabled = true;
        p.api_key_is_ref = true;
        p
    };
    // A chat-only built-in listed first must not receive the image prompt.
    let picked = pick_image_provider(vec![
        configured("deepseek"),
        configured("groq"),
        configured("xai"),
    ]);
    assert_eq!(picked.map(|p| p.id), Some("xai".to_string()));
    assert!(pick_image_provider(vec![configured("anthropic"), configured("openrouter")]).is_none());

    // The user's own endpoints stay eligible.
    let mut custom = configured("openai");
    custom.id = "custom-1".into();
    custom.base_url = "https://images.example.com/v1".into();
    assert_eq!(
        pick_image_provider(vec![configured("mistral"), custom]).map(|p| p.id),
        Some("custom-1".to_string())
    );

    // Local servers need no key; disabled providers are never used.
    let mut local = configured("lmstudio");
    local.api_key_is_ref = false;
    assert_eq!(
        pick_image_provider(vec![local]).map(|p| p.id),
        Some("lmstudio".to_string())
    );
    let mut off = configured("openai");
    off.enabled = false;
    assert!(pick_image_provider(vec![off]).is_none());
}

use super::anthropic::{anthropic_request_body, stream_anthropic};
use super::openai::{openai_request_body, stream_openai_compat};
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn local_api_context_uses_override_then_profile_then_default() {
    assert!(is_local_api_model("cloud::ollama::qwen2.5-coder:14b"));
    assert!(is_local_api_model("cloud::lmstudio::org/model"));
    assert!(!is_local_api_model("cloud::openrouter::org/model"));
    assert_eq!(local_api_context(Some(4096), 16384), 4096);
    assert_eq!(local_api_context(Some(0), 16384), 16384);
    assert_eq!(local_api_context(None, 0), DEFAULT_LOCAL_API_CONTEXT);
}

#[test]
fn parses_cloud_model_uris() {
    assert!(is_cloud_model("cloud::openai::gpt-4o"));
    assert!(!is_cloud_model("C:\\models\\qwen.gguf"));
    assert_eq!(
        parse_cloud_model("cloud::anthropic::claude-sonnet-4-5"),
        Some(("anthropic".to_string(), "claude-sonnet-4-5".to_string()))
    );
    assert_eq!(
        parse_cloud_model("cloud::ollama::qwen2.5-coder:14b"),
        Some(("ollama".to_string(), "qwen2.5-coder:14b".to_string()))
    );
    assert_eq!(parse_cloud_model("cloud::openai"), None);
}

#[test]
fn saves_and_loads_cloud_providers() {
    let tmp = std::env::temp_dir().join(format!(
        "loors-cloud-test-{}.json",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut list = default_providers();
    list[0].enabled = true;
    list[0].api_key = "${OPENAI_API_KEY}".to_string();
    save_cloud_providers_to(&tmp, &list).unwrap();
    let loaded = load_cloud_providers_from(&tmp);
    assert_eq!(loaded.len(), list.len());
    assert!(loaded[0].enabled);
    // Environment references are persisted as references, never as keys.
    assert_eq!(loaded[0].api_key, "");
    assert!(loaded[0].api_key_is_ref);
    assert_eq!(loaded[0].api_key_store, "${OPENAI_API_KEY}");
    let raw = fs::read_to_string(&tmp).unwrap();
    assert!(
        !raw.contains("keyring:"),
        "env references must not be copied into the native store"
    );
    let _ = fs::remove_file(&tmp);
}

#[test]
fn saving_over_a_damaged_file_keeps_a_copy_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("providers.json");
    let damaged = r#"[{"id":"mine","name":"#;
    std::fs::write(&path, damaged).unwrap();
    save_cloud_providers_to(&path, &[]).unwrap();
    let copy = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|found| *found != path)
        .unwrap();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), damaged);
}

fn chat(role: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
        reasoning: None,
    }
}

fn claude_request(messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        messages,
        tools: vec![json!({ "type": "function", "function": {
            "name": "read_file", "description": "Reads", "parameters": { "type": "object" }
        }})],
        temperature: 0.2,
        top_p: None,
        max_tokens: None,
        min_p: None,
        repeat_penalty: None,
        seed: None,
        reasoning_effort: Some("medium".into()),
    }
}

/// The prompt of a request as the cache sees it, block by block, with the marked positions.
fn cached_blocks(body: &Value) -> (Vec<String>, Vec<usize>) {
    let mut blocks: Vec<Value> = Vec::new();
    for part in ["tools", "system"] {
        blocks.extend(body[part].as_array().unwrap().iter().cloned());
    }
    for message in body["messages"].as_array().unwrap() {
        blocks.extend(message["content"].as_array().unwrap().iter().cloned());
    }
    let marks = (0..blocks.len()).filter(|&i| blocks[i].get("cache_control").is_some());
    let marks = marks.collect();
    for block in &mut blocks {
        block.as_object_mut().unwrap().remove("cache_control");
    }
    (blocks.iter().map(Value::to_string).collect(), marks)
}

#[test]
fn each_step_of_an_agent_reads_the_previous_ones_from_the_cache() {
    // What the agent adds at the end of a request and takes away in the next one.
    let tail = "\n\nBefore reporting a code fix complete, verify it.";
    let mut history = vec![chat("system", "rules"), chat("user", "fix it")];
    let mut written: Vec<Vec<String>> = Vec::new();
    for step in 0..6 {
        let mut messages = history.clone();
        let last = messages.last_mut().unwrap().content.as_mut().unwrap();
        last.push_str(tail);
        let body = anthropic_request_body("claude-opus-5-6", &claude_request(messages)).unwrap();
        let (blocks, marks) = cached_blocks(&body);
        assert!(marks.len() <= 4, "{marks:?}");
        let reused = written
            .iter()
            .filter(|prefix| blocks.starts_with(prefix))
            .map(Vec::len)
            .max()
            .unwrap_or(0);
        // From the third request on, everything but the last two exchanges is read.
        if step >= 2 {
            assert_eq!(reused, blocks.len() - 4, "step {step}");
        }
        written.extend(marks.iter().map(|&mark| blocks[..=mark].to_vec()));

        let mut call = chat("assistant", "");
        call.tool_calls = Some(vec![ToolCall {
            id: format!("c{step}"),
            call_type: "function".into(),
            function: ToolCallFunction {
                name: "read_file".into(),
                arguments: format!("{{\"path\":\"{step}\"}}"),
            },
        }]);
        let mut result = chat("tool", &format!("file {step}"));
        result.tool_call_id = Some(format!("c{step}"));
        history.extend([call, result]);
    }
}

/// Answers one request with `response` and returns what was sent.
async fn answer_once(response: String) -> (String, tokio::task::JoinHandle<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let count = socket.read(&mut buffer).await.unwrap();
            received.extend_from_slice(&buffer[..count]);
            let text = String::from_utf8_lossy(&received).to_ascii_lowercase();
            let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.lines().next())
                .and_then(|n| n.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if count == 0 || sent.len() >= length {
                break;
            }
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        String::from_utf8(received).unwrap()
    });
    (url, server)
}

fn http(status: &str, kind: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn a_rejected_claude_request_says_why() {
    let reason = r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens:\n too large"}}"#;
    let overloaded = r#"{"type":"error","error":{"message":"Overloaded"}}"#;
    for (status, body, expected) in [
        (
            "400 Bad Request",
            reason,
            "Anthropic API error 400 Bad Request (claude-opus-5-6): max_tokens: too large",
        ),
        (
            "400 Bad Request",
            "<html>",
            "Anthropic API error 400 Bad Request (claude-opus-5-6)",
        ),
        (
            "503 Service Unavailable",
            overloaded,
            "Anthropic API error 503 Service Unavailable (claude-opus-5-6)",
        ),
    ] {
        let (url, server) = answer_once(http(status, "application/json", body)).await;
        let request = claude_request(vec![chat("user", "hi")]);
        let failed = stream_anthropic(&url, "k", "claude-opus-5-6", request, None, |_, _| {}).await;
        assert_eq!(failed.unwrap_err().to_string(), expected);
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_claude_answer_shows_its_reasoning_and_counts_cached_tokens() {
    let events = [
        json!({"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":900,"cache_creation_input_tokens":90}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"done"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ];
    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    let (url, server) = answer_once(http("200 OK", "text/event-stream", &body)).await;
    let mut shown = [String::new(), String::new()];
    let request = claude_request(vec![chat("system", "rules"), chat("user", "hi")]);
    let answer = stream_anthropic(
        &url,
        "k",
        "claude-opus-5-6",
        request,
        None,
        |thinking, t| shown[usize::from(thinking)].push_str(t),
    )
    .await
    .unwrap();
    assert_eq!(answer.content, "done");
    assert_eq!(answer.prompt_tokens, Some(1000));
    assert_eq!(shown, ["done".to_string(), "hmm".to_string()]);

    let sent = server.await.unwrap();
    let sent: Value = serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(sent["thinking"]["type"], "adaptive");
    assert_eq!(sent["output_config"]["effort"], "medium");
    assert!(sent.get("temperature").is_none());
    assert_eq!(sent["system"][0]["cache_control"]["type"], "ephemeral");
}

#[tokio::test]
async fn a_declined_claude_request_is_an_error_not_a_cut_off_answer() {
    let ending = |delta: Value| {
        let events = [
            json!({"type":"message_start","message":{"usage":{"input_tokens":10}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"run_command","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"comm"}}),
            json!({"type":"message_delta","delta":delta,"usage":{"output_tokens":7}}),
            json!({"type":"message_stop"}),
        ];
        let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        async move {
            let (url, server) = answer_once(http("200 OK", "text/event-stream", &body)).await;
            let request = claude_request(vec![chat("user", "hi")]);
            let answer =
                stream_anthropic(&url, "k", "claude-opus-5-6", request, None, |_, _| {}).await;
            server.await.unwrap();
            answer
        }
    };

    let explained = json!({"stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber","explanation":"It could\nenable harm."}});
    let error = ending(explained).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Claude declined to answer this request (claude-opus-5-6): It could enable harm."
    );
    assert!(!error.is_transient());
    let bare = json!({"stop_reason":"refusal","stop_details":null});
    assert_eq!(
        ending(bare).await.unwrap_err().to_string(),
        "Claude declined to answer this request (claude-opus-5-6)"
    );

    // Out of room while writing a tool call: cut off, and the half-written call is dropped.
    let full = ending(json!({"stop_reason":"model_context_window_exceeded"})).await;
    let full = full.unwrap();
    assert_eq!(full.finish_reason.as_deref(), Some("length"));
    assert!(full.tool_calls.is_empty());
}

/// The answer to one streamed request and, going on from it with a tool result, the messages that
/// the next request would send.
async fn answer_and_next(chunks: &[Value]) -> (ChatResponse, Vec<Value>) {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    let (url, server) = answer_once(http("200 OK", "text/event-stream", &body)).await;
    let mut request = claude_request(vec![chat("user", "hi")]);
    let answer = stream_openai_compat(&url, "k", "thinker", request.clone(), None, |_, _| {})
        .await
        .unwrap();
    server.await.unwrap();
    let mut result = chat("tool", "text");
    result.tool_call_id = Some("c1".into());
    let said = ChatMessage::answer(&answer, answer.tool_calls.clone());
    request.messages.extend([said, result]);
    let next = openai_request_body(&url, "thinker", &request).unwrap();
    let other = openai_request_body(&url, "other", &request).unwrap();
    assert!(!other.to_string().contains("because"), "it is of one model");
    (answer, next["messages"].as_array().unwrap().clone())
}

fn delta(delta: Value) -> Value {
    json!({"choices": [{"delta": delta}]})
}

fn calls_read_file() -> [Value; 2] {
    let call =
        json!({"index": 0, "id": "c1", "function": {"name": "read_file", "arguments": "{}"}});
    [
        delta(json!({ "tool_calls": [call] })),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]
}

#[tokio::test]
async fn reasoning_goes_back_with_the_calls_it_led_to() {
    let mut chunks = vec![
        delta(json!({"reasoning_content": "because "})),
        delta(json!({"reasoning_content": "of this"})),
    ];
    chunks.extend(calls_read_file());
    let (answer, next) = answer_and_next(&chunks).await;
    assert_eq!(answer.tool_calls.len(), 1);
    assert_eq!(next[1]["reasoning_content"], "because of this");
    assert!(next[0].get("reasoning_content").is_none());

    let piece = |text: &str| {
        let detail = json!({"type": "reasoning.text", "index": 0, "text": text});
        delta(json!({ "reasoning": text, "reasoning_details": [detail] }))
    };
    let signed = json!({"type": "reasoning.text", "index": 0, "signature": "abc"});
    let mut chunks = vec![
        piece("because "),
        piece("of that"),
        delta(json!({ "reasoning_details": [signed] })),
    ];
    chunks.extend(calls_read_file());
    let (_, next) = answer_and_next(&chunks).await;
    assert_eq!(
        next[1]["reasoning_details"],
        json!([{"type": "reasoning.text", "index": 0, "text": "because of that", "signature": "abc"}])
    );
    assert!(next[1].get("reasoning_content").is_none());
}

#[test]
fn openai_reasoning_models_get_only_the_settings_they_accept() {
    let mut request = claude_request(vec![chat("user", "hi")]);
    request.max_tokens = Some(500);
    let body = |model| openai_request_body("https://api.openai.com/v1", model, &request).unwrap();
    for model in ["gpt-5.1", "o4-mini"] {
        let body = body(model);
        assert!(body.get("temperature").is_none(), "{model}");
        assert_eq!(body["max_completion_tokens"], 500, "{model}");
        assert_eq!(body["reasoning_effort"], "medium", "{model}");
    }
    for model in ["gpt-4o", "gpt-5-chat-latest"] {
        let body = body(model);
        assert_eq!(body["max_tokens"], 500, "{model}");
        assert!(body.get("reasoning_effort").is_none(), "{model}");
    }
    assert_eq!(body("gpt-4o")["stream_options"]["include_usage"], true);
}
