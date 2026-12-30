//! End-to-end test of the to-do list, artifacts, questions, background tasks and scheduler tools.

use super::*;

#[tokio::test]
async fn e2e_todo_artifacts_question_bg_and_scheduler_tools() {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ws = std::env::temp_dir().join(format!("loors-agent-tools-{ts}"));
    fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.to_string_lossy().to_string();

    let state = Arc::new(AgentTurnState::default());
    let llama = LlamaCppManager::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut mcp_sessions = Vec::new();
    let mcp_routes = std::collections::HashMap::new();
    let events = Arc::new(Mutex::new(Vec::<AgentChatEvent>::new()));
    let ev_clone = events.clone();
    let emit = move |ev: AgentChatEvent| {
        ev_clone.lock().unwrap().push(ev);
    };

    let make_rec = |name: &str| AgentToolCallRecord {
        id: format!("c-{name}"),
        name: name.to_string(),
        args_json: "{}".into(),
        status: "running".into(),
        output_preview: String::new(),
        duration_ms: 0,
        exit_code: None,
        task_id: None,
        file_path: None,
        previous_content: None,
        undo_expected_state: None,
        file_existed: false,
        diff_preview: None,
        added_lines: 0,
        removed_lines: 0,
        screenshot_path: None,
        cursor_x: None,
        cursor_y: None,
        undone: false,
    };

    // 1. Live Todo List
    let mut r1 = make_rec("update_todo_list");
    let out1 = dispatch_agent_tool(
        &state,
        "c1",
        "sess-1",
        &ws_str,
        "",
        &llama,
        None,
        "update_todo_list",
        &json!({
            "items": [
                { "title": "Inspect repo", "status": "done" },
                { "title": "Build feature", "status": "in_progress" }
            ]
        }),
        &mut r1,
        &None,
        &mut mcp_sessions,
        &mcp_routes,
        &cancel,
        &emit,
    )
    .await;
    assert!(out1.contains("2 items"));

    // 2. Persistent Artifacts (Markdown + HTML)
    let mut r2 = make_rec("write_artifact");
    let out2 = dispatch_agent_tool(
        &state,
        "c2",
        "sess-1",
        &ws_str,
        "",
        &llama,
        None,
        "write_artifact",
        &json!({
            "filename": "report.md",
            "title": "Audit Report",
            "content": "# OK\nAll checks passed."
        }),
        &mut r2,
        &None,
        &mut mcp_sessions,
        &mcp_routes,
        &cancel,
        &emit,
    )
    .await;
    assert!(out2.contains("Audit Report"));
    assert!(ws.join(".loors/artifacts/report.md").exists());

    let mut r2b = make_rec("write_artifact");
    let _ = dispatch_agent_tool(
        &state,
        "c2b",
        "sess-1",
        &ws_str,
        "",
        &llama,
        None,
        "write_artifact",
        &json!({
            "filename": "widget.html",
            "title": "Widget",
            "content": "<h1>Hello</h1>"
        }),
        &mut r2b,
        &None,
        &mut mcp_sessions,
        &mcp_routes,
        &cancel,
        &emit,
    )
    .await;

    let mut r3 = make_rec("list_artifacts");
    let out3 = dispatch_agent_tool(
        &state,
        "c3",
        "sess-1",
        &ws_str,
        "",
        &llama,
        None,
        "list_artifacts",
        &json!({}),
        &mut r3,
        &None,
        &mut mcp_sessions,
        &mcp_routes,
        &cancel,
        &emit,
    )
    .await;
    assert!(out3.contains("report.md") && out3.contains("widget.html"));

    // 3. Interactive ask_question resolved asynchronously
    let state_bg = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let request_id = state_bg
            .pending_question
            .lock()
            .unwrap()
            .as_ref()
            .map(|(id, _)| id.clone())
            .unwrap_or_default();
        // A client that lost the event can still find out what is being asked.
        let awaiting = state_bg.awaiting.lock().unwrap().clone();
        assert!(
            matches!(awaiting, Some(AgentChatEvent::QuestionRequested { request_id: ref id, .. }) if *id == request_id)
        );
        let _ = state_bg.resolve_question(QuestionDecision {
            request_id,
            answers: vec!["Option B".to_string()],
        });
    });
    let mut r4 = make_rec("ask_question");
    let out4 = dispatch_agent_tool(
        &state,
        "c4",
        "sess-1",
        &ws_str,
        "",
        &llama,
        None,
        "ask_question",
        &json!({
            "question": "Pick database?",
            "options": ["Option A", "Option B"],
            "allow_multiple": false
        }),
        &mut r4,
        &None,
        &mut mcp_sessions,
        &mcp_routes,
        &cancel,
        &emit,
    )
    .await;
    assert!(out4.contains("Option B"), "Expected Option B in: {out4}");
    assert!(state.awaiting.lock().unwrap().is_none());

    // Verify emitted UI events
    let evs = events.lock().unwrap();
    assert!(evs
        .iter()
        .any(|e| matches!(e, AgentChatEvent::TodoUpdated { items, .. } if items.len() == 2)));
    assert!(evs
        .iter()
        .any(|e| matches!(e, AgentChatEvent::ArtifactUpdated { kind, .. } if kind == "markdown")));
    assert!(evs
        .iter()
        .any(|e| matches!(e, AgentChatEvent::ArtifactUpdated { kind, .. } if kind == "html")));
    assert!(evs.iter().any(|e| matches!(e, AgentChatEvent::QuestionRequested { question, .. } if question == "Pick database?")));

    let _ = fs::remove_dir_all(&ws);
}
