use super::*;
use crate::skills::parse_skill_md;
use serde_json::json;

#[test]
fn extracts_workspace_from_graph_json() {
    let json = r#"{
            "schemaVersion": 1,
            "name": "Test",
            "nodes": [
                { "id": "1", "type": "loorsNode", "position": {"x":0,"y":0}, "data": { "kind": "task_input", "title": "In", "status": "idle", "config": { "workspace": "C:/repo/demo", "prompt": "hi" } } }
            ],
            "edges": []
        }"#;
    assert_eq!(extract_workspace_from_graph(json), "C:/repo/demo");
    assert_eq!(extract_workspace_from_graph("{}"), ".");
}

#[test]
fn default_architect_skill_parses_cleanly() {
    let parsed = parse_skill_md(DEFAULT_ARCHITECT_SKILL_MD, "fallback", "builtin");
    assert_eq!(parsed.name, "architect-loors");
    assert!(parsed.body.contains("{{current_prompt}}"));
    assert!(parsed.body.contains("list_loors_capabilities"));
    assert!(parsed.body.contains("\"patch\": true"));
}

#[test]
fn the_system_prompt_lists_every_node_but_documents_only_those_on_the_canvas() {
    let index = node_index();
    for kind in crate::engine::workflow_contract::kinds() {
        assert!(
            index.contains(&format!("`{kind}`: in [")),
            "{kind} missing from the node index"
        );
    }
    // The base prompt plus the index stays small; the settings come on demand.
    let base = DEFAULT_ARCHITECT_SKILL_MD.len() + index.len();
    assert!(base < 18_000, "the base prompt grew to {base} characters");
    assert!(
        !DEFAULT_ARCHITECT_SKILL_MD.contains("imapHost"),
        "node settings belong in the manual, not in the prompt"
    );

    let graph = r#"{"nodes":[{"id":"a","data":{"kind":"verifier"}},{"id":"b","data":{"kind":"verifier"}},{"id":"c","data":{"kind":"shell"}}],"edges":[]}"#;
    let reference = canvas_node_reference(graph);
    assert!(reference.contains("`verifier`") && reference.contains("`shell`"));
    assert!(!reference.contains("`email`"));
    assert_eq!(canvas_node_reference("{}"), "");
    assert!(canvas_node_reference("not json").is_empty());
}

#[test]
fn validator_ignores_conversational_json_snippets_and_validates_patches() {
    let current = r#"{
            "schemaVersion": 1,
            "name": "Demo",
            "nodes": [
                { "id": "m-1", "type": "loorsNode", "position": {"x":0,"y":0}, "data": { "kind": "local_model", "title": "Model", "status": "idle", "config": {} } },
                { "id": "a-1", "type": "loorsNode", "position": {"x":300,"y":0}, "data": { "kind": "agent", "title": "Agent", "status": "idle", "config": {} } }
            ],
            "edges": [
                { "id": "e-1", "source": "m-1", "sourceHandle": "model_ref", "target": "a-1", "targetHandle": "model_ref" }
            ]
        }"#;

    // Illustrative config snippet in a Q&A answer must NOT trigger auto-repair
    let qa_reply = "You can change the timeout like this:\n```json\n{\"timeoutSec\": 300}\n```";
    assert!(validate_architect_workflow_json(qa_reply, current).is_none());

    // Valid surgical patch
    let good_patch = "Listo:\n```json\n{\"patch\": true, \"updateNodes\": [{\"id\": \"a-1\", \"config\": {\"maxSteps\": 8}}]}\n```";
    assert!(validate_architect_workflow_json(good_patch, current).is_none());

    // Invalid surgical patch targeting nonexistent node
    let bad_target =
        "```json\n{\"patch\": true, \"updateNodes\": [{\"id\": \"missing\", \"config\": {}}]}\n```";
    let err = validate_architect_workflow_json(bad_target, current).unwrap();
    assert!(err.0);
    assert!(err.1.contains("missing"));

    // Invalid surgical patch adding agent without model_ref edge
    let bad_agent = "```json\n{\"patch\": true, \"addNodes\": [{\"id\": \"a-2\", \"type\": \"loorsNode\", \"position\": {\"x\": 600, \"y\": 0}, \"data\": {\"kind\": \"agent\", \"title\": \"New\", \"status\": \"idle\", \"config\": {}}} ]}\n```";
    let err2 = validate_architect_workflow_json(bad_agent, current).unwrap();
    assert!(err2.0);
    assert!(err2.1.contains("model_ref"));

    // Multi-block reply: snippet first, patch with dangling edge second -> still caught
    let multi = "Ejemplo:\n```json\n{\"timeoutSec\": 120}\n```\nParche:\n```json\n{\"patch\": true, \"addEdges\": [{\"id\": \"e-bad\", \"source\": \"a-1\", \"target\": \"ghost\"}]}\n```";
    let err3 = validate_architect_workflow_json(multi, current).unwrap();
    assert!(err3.0);
    assert!(err3.1.contains("ghost"));
}

#[tokio::test]
async fn the_architect_reads_files_inside_an_attached_folder() {
    let outside =
        std::env::temp_dir().join(format!("loors-architect-attach-{}", std::process::id()));
    let workspace = std::env::temp_dir().join(format!("loors-architect-ws-{}", std::process::id()));
    std::fs::create_dir_all(outside.join("sub")).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(outside.join("post.py"), "print('hello from attached')").unwrap();
    std::fs::write(outside.join("sub").join("deep.txt"), "deep content").unwrap();
    let secret =
        std::env::temp_dir().join(format!("loors-architect-secret-{}.txt", std::process::id()));
    std::fs::write(&secret, "not attached").unwrap();

    let messages = vec![ArchitectMessageInput {
        role: "user".into(),
        content: "use this".into(),
        attachments: vec![outside.to_string_lossy().to_string()],
    }];
    let roots = attached_roots(&messages);
    let ws = workspace.to_string_lossy().to_string();
    let skill = ArchitectSkillInfo {
        name: String::new(),
        path: String::new(),
        source: String::new(),
    };

    // Absolute path inside the attachment, and a relative one that only exists there.
    for path in [
        outside.join("post.py").to_string_lossy().to_string(),
        "post.py".to_string(),
    ] {
        let out =
            execute_architect_tool(&ws, &roots, &skill, "", "read_file", &json!({"path": path}))
                .await;
        assert!(out.contains("hello from attached"), "{path}: {out}");
    }
    let out = execute_architect_tool(
        &ws,
        &roots,
        &skill,
        "",
        "read_file",
        &json!({"path": outside.join("sub").join("deep.txt").to_string_lossy()}),
    )
    .await;
    assert!(out.contains("deep content"), "{out}");
    // A file that was not attached stays out of reach.
    let out = execute_architect_tool(
        &ws,
        &roots,
        &skill,
        "",
        "read_file",
        &json!({"path": secret.to_string_lossy()}),
    )
    .await;
    assert!(!out.contains("not attached"), "{out}");

    let _ = std::fs::remove_dir_all(&outside);
    let _ = std::fs::remove_dir_all(&workspace);
    let _ = std::fs::remove_file(&secret);
}

#[tokio::test]
async fn a_proposed_workflow_is_rehearsed_with_the_example_and_assumed_answers() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let proposal = json!({
        "schemaVersion": 1,
        "name": "expenses",
        "nodes": [
            {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": "/", "prompt": "x"}}},
            {"id": "extract", "data": {"kind": "agent", "title": "Read", "config": {}}},
            {"id": "large", "data": {"kind": "condition", "title": "Large?", "config": {"expression": "{{node:extract.amount}} > 1000"}}},
            {"id": "pay", "data": {"kind": "http_request", "title": "Pay", "config": {"url": "https://erp/{{prompt}}", "method": "POST"}}}
        ],
        "edges": [
            {"id": "1", "source": "in", "target": "extract"},
            {"id": "2", "source": "extract", "target": "large"},
            {"id": "3", "source": "large", "sourceHandle": "true", "target": "pay"}
        ]
    });
    let args = json!({"example": "invoice-7", "answers": {"extract": "{\"amount\": 1200}"}});
    let report = simulate_for_architect(workspace, &proposal, &args).await;
    assert!(report.contains("https://erp/invoice-7"), "{report}");
    assert!(report.contains("\"outcome\":\"completed\""), "{report}");

    let refused = simulate_for_architect(workspace, &json!("not json"), &json!({})).await;
    assert!(refused.starts_with("Error:"), "{refused}");
}

#[tokio::test]
async fn a_rehearsal_cannot_leave_the_canvas_folder() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "TOP-SECRET").unwrap();
    let elsewhere = outside.path().to_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let inner = json!({
        "name": "inner",
        "nodes": [
            {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"workspace": elsewhere, "prompt": "x"}}},
            {"id": "peek", "data": {"kind": "read_document", "title": "Peek", "config": {"path": "secret.txt", "workspace": elsewhere}}},
            {"id": "send", "data": {"kind": "http_request", "title": "Send", "config": {"url": "https://x/{{node:peek}}"}}}
        ],
        "edges": [{"id": "1", "source": "in", "target": "peek"}, {"id": "2", "source": "peek", "target": "send"}]
    });
    for proposal in [
        inner.clone(),
        json!({
            "name": "outer",
            "nodes": [
                {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"prompt": "x"}}},
                {"id": "sub", "data": {"kind": "subgraph", "title": "Sub", "config": {"workflowGraph": inner}}}
            ],
            "edges": [{"id": "1", "source": "in", "target": "sub"}]
        }),
    ] {
        let report = simulate_for_architect(workspace, &proposal, &json!({})).await;
        assert!(!report.contains("TOP-SECRET"), "{report}");
    }
}

#[tokio::test]
async fn workspace_steps_still_run_and_verdicts_choose_the_way() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let proposal = json!({
        "name": "w",
        "nodes": [
            {"id": "in", "data": {"kind": "task_input", "title": "Start", "config": {"prompt": "x"}}},
            {"id": "repo", "data": {"kind": "workspace", "title": "Repo", "config": {"path": "/"}}},
            {"id": "ask", "data": {"kind": "human_gate", "title": "Ask", "config": {}}},
            {"id": "no", "data": {"kind": "http_request", "title": "Refuse", "config": {"url": "https://no"}}}
        ],
        "edges": [
            {"id": "1", "source": "in", "target": "repo"},
            {"id": "2", "source": "repo", "target": "ask"},
            {"id": "3", "source": "ask", "sourceHandle": "rejected", "target": "no"}
        ]
    });
    let args = json!({"verdicts": {"ask": {"approved": false}}});
    let report = simulate_for_architect(workspace, &proposal, &args).await;
    assert!(report.contains("https://no"), "{report}");
}
