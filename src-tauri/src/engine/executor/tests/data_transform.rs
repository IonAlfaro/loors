//! Routing, data transformation, compaction and the limits a run shares.

use super::*;
use crate::engine::executor::helpers::DispatcherRoute;
use crate::engine::executor::parsing::{
    parse_dispatcher_routes, parse_dispatcher_verdict, transform_json, validate_json_output,
};
use crate::engine::types::GraphNodeData;
use crate::engine::types::{GraphEdge, LastOutputs};
use crate::inference::context_window::{
    compact_agent_messages, compact_local_agent_messages, compaction_threshold,
    local_compaction_threshold,
};
use crate::inference::ChatMessage;
use serde_json::json;
use serde_json::Value;
use std::sync::Mutex;

#[test]
pub(super) fn dispatcher_verdict_matches_route_id_label_and_fallback() {
    assert_eq!(parse_dispatcher_routes(None).len(), 3);
    assert_eq!(sanitize_route_id(" Sales /  EU ", "other"), "sales_eu");
    let routes = vec![
        DispatcherRoute {
            id: "facturacion".into(),
            label: "Billing".into(),
            description: "".into(),
        },
        DispatcherRoute {
            id: "soporte".into(),
            label: "Technical Support".into(),
            description: "".into(),
        },
    ];
    assert_eq!(
        parse_dispatcher_verdict(
            r#"{"route":"facturacion","reason":"Pide factura"}"#,
            &routes
        ),
        Some(("facturacion".into(), "Pide factura".into()))
    );
    assert_eq!(
        parse_dispatcher_verdict(
            r#"{"route":"Technical Support","reason":"Login error"}"#,
            &routes
        ),
        Some(("soporte".into(), "Login error".into()))
    );
    assert_eq!(
        parse_dispatcher_verdict(r#"{"route":"fallback","reason":"Otro tema"}"#, &routes),
        Some(("fallback".into(), "Otro tema".into()))
    );
    assert_eq!(
        parse_dispatcher_verdict(r#"{"route":"inexistente","reason":"x"}"#, &routes),
        None
    );
}

#[tokio::test]
pub(super) async fn email_node_draft_writes_eml_into_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let node = |id: &str, kind: &str, config: Value| GraphNode {
        id: id.into(),
        data: crate::engine::types::GraphNodeData {
            kind: kind.into(),
            title: id.into(),
            config: serde_json::from_value(config).unwrap(),
        },
    };
    let graph = WorkflowGraph {
        name: "Email draft test".into(),
        nodes: vec![
            node(
                "input",
                "task_input",
                json!({ "workspace": workspace.path(), "prompt": "Hola cliente" }),
            ),
            node(
                "draft",
                "email",
                json!({
                    "action": "draft",
                    "from": "soporte@empresa.com",
                    "to": "cliente@ejemplo.com",
                    "subject": "Re: Tu consulta",
                    "bodyTemplate": "{{prompt}}",
                    "emlPath": ".loors/drafts/reply-{{run_id}}.eml"
                }),
            ),
            node("end", "output", json!({})),
        ],
        edges: [("input", "exec", "draft"), ("draft", "ok", "end")]
            .into_iter()
            .map(|(source, sh, target)| GraphEdge {
                id: format!("{source}-{target}"),
                source: source.into(),
                source_handle: Some(sh.into()),
                target: target.into(),
                target_handle: Some("exec".into()),
            })
            .collect(),
    };
    let outcome = execute_graph(
        "eml-test".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed));
    let eml = workspace.path().join(".loors/drafts/reply-eml-test.eml");
    assert!(eml.is_file());
    let raw = std::fs::read_to_string(eml).unwrap();
    assert!(raw.contains("To: cliente@ejemplo.com"));
    assert!(raw.contains("Subject: Re: Tu consulta"));
}

#[tokio::test]
pub(super) async fn data_transform_projects_json_and_feeds_for_each() {
    let node = |id: &str, kind: &str, config: Value| GraphNode {
        id: id.into(),
        data: crate::engine::types::GraphNodeData {
            kind: kind.into(),
            title: id.into(),
            config: serde_json::from_value(config).unwrap(),
        },
    };
    let edge = |from: &str, port: &str, to: &str| GraphEdge {
        id: format!("{from}-{to}"),
        source: from.into(),
        source_handle: Some(port.into()),
        target: to.into(),
        target_handle: Some("exec".into()),
    };
    let graph = WorkflowGraph {
        name: "Transform data".into(),
        nodes: vec![
            node("input", "task_input", json!({})),
            node(
                "transform",
                "data_transform",
                json!({
                    "sourceTemplate": r#"{"results":[{"id":42,"metadata":{"title":"Informe"}},{"id":43,"metadata":{"title":null}}]}"#,
                    "rootPointer": "/results",
                    "fields": [{ "pointer": "/metadata/title", "name": "label" }]
                }),
            ),
            node(
                "iterate",
                "for_each",
                json!({
                    "itemsSource": "{{node:transform}}",
                    "splitMode": "json_array"
                }),
            ),
            node("output", "output", json!({ "labelTemplate": "{{item}}" })),
        ],
        edges: vec![
            edge("input", "exec", "transform"),
            edge("transform", "exec", "iterate"),
            edge("iterate", "each", "output"),
        ],
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    let outcome = execute_graph(
        "data-transform-test".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(move |event| captured.lock().unwrap().push(event)),
    )
    .await;

    assert!(matches!(outcome, RunOutcomeKind::Completed));
    let events = events.lock().unwrap();
    assert!(events.iter().any(|event| matches!(event,
        EngineEvent::NodeResult { node_id, value_preview: Some(preview), .. }
        if node_id == "transform" && preview == r#"[{"label":"Informe"},{"label":null}]"#
    )));
    assert!(events.iter().any(|event| matches!(event,
        EngineEvent::RunFinished { summary, .. } if summary.starts_with(r#"{"label":"Informe"}"#)
    )));
}

#[test]
pub(super) fn data_transform_reports_missing_fields_without_treating_null_as_missing() {
    let fields = json!([{ "pointer": "/title", "name": "title" }]);
    assert_eq!(
        transform_json(r#"[{"title":null},{}]"#, "", Some(&fields)).unwrap_err(),
        "Item 2: Field path \"/title\" was not found for \"title\"."
    );
    assert_eq!(
        transform_json(r#"{"results":[]}"#, "/results", None).unwrap(),
        "[]"
    );
}

#[test]
pub(super) fn local_compaction_reserves_generation_space() {
    assert_eq!(local_compaction_threshold(4096, 4096, None), 3072);
    assert_eq!(local_compaction_threshold(4096, 4096, Some(256)), 3840);
    assert_eq!(local_compaction_threshold(4096, 4096, Some(0)), 3072);
    assert_eq!(local_compaction_threshold(4096, 1000, Some(8192)), 1000);
    assert_eq!(local_compaction_threshold(0, 1000, None), 1000);
    assert_eq!(local_compaction_threshold(2, 2, None), 1);
}

#[test]
pub(super) fn resolves_compaction_threshold_in_tokens() {
    assert_eq!(compaction_threshold(4096, 0), 3072);
    assert_eq!(compaction_threshold(4096, 3500), 3500);
    assert_eq!(compaction_threshold(4096, u32::MAX), 4096);
    assert_eq!(compaction_threshold(0, 3500), 3500);
}

#[test]
pub(super) fn tool_schemas_can_trigger_compaction_in_a_short_history() {
    let mut messages: Vec<_> = ["system", "user", "tool"]
        .into_iter()
        .map(|role| ChatMessage {
            role: role.into(),
            content: Some(if role == "tool" {
                "x".repeat(1000)
            } else {
                "keep".into()
            }),
            tool_calls: None,
            tool_call_id: None,
            image_paths: Vec::new(),
            reasoning: None,
        })
        .collect();
    assert!(!compact_agent_messages(&mut messages, 0, 500));
    assert!(compact_agent_messages(&mut messages, 500, 500));
    assert!(chat_prompt_tokens(&messages, 500) < 500);
    assert_eq!(messages[0].content.as_deref(), Some("keep"));
    assert_eq!(messages[1].content.as_deref(), Some("keep"));
    assert!(!compact_agent_messages(&mut messages, 500, 500));
}

#[test]
pub(super) fn local_compaction_keeps_terminal_diagnostics() {
    let output = format!(
        "exit_code: 1\n{}\nerror[E0308]: tipos incompatibles",
        "dependency build\n".repeat(500)
    );
    let mut original = vec![ChatMessage {
        role: "tool".into(),
        content: Some(local_tool_preview(&output, 7680)),
        tool_calls: None,
        tool_call_id: Some("check-1".into()),
        image_paths: Vec::new(),
        reasoning: None,
    }];
    let mut local = original.clone();
    let before = chat_prompt_tokens(&original, 0);
    assert!(compact_agent_messages(&mut original, 0, 500));
    assert!(compact_local_agent_messages(&mut local, 0, 500));
    let local_tokens = chat_prompt_tokens(&local, 0);
    assert!(local_tokens < 500);
    assert!(!original[0]
        .content
        .as_deref()
        .unwrap()
        .contains("error[E0308]"));
    let preview = local[0].content.as_deref().unwrap();
    assert!(preview.starts_with("exit_code: 1\n"));
    assert!(preview.contains("error[E0308]: tipos incompatibles"));
    assert_eq!(local[0].tool_call_id.as_deref(), Some("check-1"));
    println!(
        "estimated prompt tokens: before={before}, current={}, local={local_tokens}",
        chat_prompt_tokens(&original, 0)
    );
}

#[test]
pub(super) fn validates_json_output_and_required_keys() {
    let ok = validate_json_output(
        "```json\n{\"title\":\"Hi\",\"url\":\"https://x.com\"}\n```",
        "object",
        &["title".to_string(), "url".to_string()],
    );
    assert!(ok.is_ok());

    let missing = validate_json_output(
        "{\"title\":\"Hi\"}",
        "object",
        &["title".to_string(), "url".to_string()],
    );
    assert!(missing.is_err());
}

#[tokio::test]
pub(super) async fn cyclic_loop_guard_retries_until_exhausted() {
    let graph = WorkflowGraph {
        name: "test-loop".to_string(),
        nodes: vec![
            GraphNode {
                id: "in".into(),
                data: GraphNodeData {
                    kind: "task_input".into(),
                    title: "Input".into(),
                    config: HashMap::from([
                        ("workspace".into(), json!(".")),
                        ("prompt".into(), json!("Fix bug")),
                    ]),
                },
            },
            GraphNode {
                id: "cond".into(),
                data: GraphNodeData {
                    kind: "condition".into(),
                    title: "Always fail".into(),
                    config: HashMap::from([("expression".into(), json!("exit_code == 0"))]),
                },
            },
            GraphNode {
                id: "guard".into(),
                data: GraphNodeData {
                    kind: "loop_guard".into(),
                    title: "Guard".into(),
                    config: HashMap::from([("maxIterations".into(), json!(3))]),
                },
            },
        ],
        edges: vec![
            GraphEdge {
                id: "e1".into(),
                source: "in".into(),
                source_handle: Some("exec".into()),
                target: "cond".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e2".into(),
                source: "cond".into(),
                source_handle: Some("false".into()),
                target: "guard".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e3".into(),
                source: "guard".into(),
                source_handle: Some("retry".into()),
                target: "cond".into(),
                target_handle: Some("exec".into()),
            },
        ],
    };

    let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
    let events_clone = events.clone();

    let test_emitter: EventEmitter = Arc::new(move |ev| {
        events_clone.lock().unwrap().push(ev);
    });
    let outcome = execute_graph(
        "test-run".into(),
        graph,
        RuntimeBackendKind::Auto,
        LlamaCppManager::new(),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        test_emitter,
    )
    .await;

    assert!(matches!(outcome, RunOutcomeKind::Exhausted));
    let collected = events.lock().unwrap();
    let iter_changes = collected
        .iter()
        .filter(|e| matches!(e, EngineEvent::IterationChanged { .. }))
        .count();
    assert_eq!(iter_changes, 2); // iter 1 -> 2 -> 3, then exhausted on 3rd attempt
}

#[test]
pub(super) fn snapshot_keeps_database_and_gate_variables_for_resumed_runs() {
    let active = ExecutionContext {
        last: LastOutputs {
            db: crate::engine::types::DbAnswer {
                result: "[{\"id\":1}]".into(),
                row_count: 1,
            },
            gate: crate::engine::types::GateAnswer {
                code: "ABC123".into(),
                outcome: "approved".into(),
                decided_by: "email:ana@corp.com".into(),
                feedback: "ok".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let mut resumed = ExecutionContext::default();
    LastRunSnapshot::from_ctx(&active).hydrate_into(&mut resumed);
    assert_eq!(resumed.last.db.row_count, 1);
    assert_eq!(
        resumed.render_template(
            "{{db_result}} {{gate_code}} {{gate_outcome}} {{gate_decided_by}} {{gate_feedback}}"
        ),
        "[{\"id\":1}] ABC123 approved email:ana@corp.com ok"
    );
}

#[test]
pub(super) fn snapshot_restores_the_workspace_selected_during_execution() {
    let active = ExecutionContext {
        workspace: "delivery-worktree".into(),
        ..Default::default()
    };
    let mut resumed = ExecutionContext {
        workspace: "original-project".into(),
        ..Default::default()
    };
    LastRunSnapshot::from_ctx(&active).hydrate_into(&mut resumed);
    assert_eq!(resumed.workspace, active.workspace);
}

#[tokio::test]
pub(super) async fn concurrent_workers_share_the_run_call_limit() {
    let budget = Arc::new(RunLlmBudget {
        limit: 1,
        remaining: Mutex::new(1),
    });
    let (first, second) = tokio::join!(
        RUN_LLM_BUDGET.scope(budget.clone(), async { reserve_run_llm_call() }),
        RUN_LLM_BUDGET.scope(budget, async { reserve_run_llm_call() }),
    );
    assert_eq!(
        [first, second]
            .iter()
            .filter(|result| result.is_ok())
            .count(),
        1
    );
}

#[tokio::test]
pub(super) async fn a_spent_budget_stops_the_run_before_its_next_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap());
    store.record(&EngineEvent::RunStarted {
        run_id: "run-b".into(),
        workflow_name: "wf".into(),
    });
    store.set_budget("global", "day", 1_000, 80).unwrap();
    crate::runstore::with_store(store.clone(), async {
        crate::runstore::with_run_scope("run-b".into(), async {
            let mut ctx = ExecutionContext::default();
            assert!(reserve_llm_call(&mut ctx).is_ok());
            // The first call costs the whole budget.
            crate::runstore::record_usage("gpt-4o-mini", 1, 1, 1_000);
            store.flush();
            match reserve_llm_call(&mut ctx) {
                Err(NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, message)) => {
                    assert!(message.contains("Budget reached"), "{message}")
                }
                other => panic!("expected the budget to stop the run, got {}", other.is_ok()),
            }
            assert_eq!(ctx.llm_call_count, 1, "a refused call is not counted");
        })
        .await;
    })
    .await;
}

#[tokio::test]
pub(super) async fn the_remaining_call_budget_can_be_read_for_checkpoints() {
    assert_eq!(
        run_llm_budget_remaining(),
        None,
        "outside a run there is no budget"
    );
    let limited = Arc::new(RunLlmBudget {
        limit: 5,
        remaining: Mutex::new(5),
    });
    let left = RUN_LLM_BUDGET
        .scope(limited, async {
            reserve_run_llm_call().unwrap();
            reserve_run_llm_call().unwrap();
            run_llm_budget_remaining()
        })
        .await;
    assert_eq!(left, Some(3));
    let unlimited = Arc::new(RunLlmBudget {
        limit: 0,
        remaining: Mutex::new(0),
    });
    assert_eq!(
        RUN_LLM_BUDGET
            .scope(unlimited, async { run_llm_budget_remaining() })
            .await,
        None
    );
}

pub(super) fn checkpoint_graph(ws: &std::path::Path, tail: Value) -> WorkflowGraph {
    let mut graph = json!({
        "name": "Checkpointed",
        "nodes": [
            {"id":"input","data":{"kind":"task_input","title":"Input","config":{
                "workspace":ws,"prompt":"batch","maxLlmCalls":7
            }}},
            tail
        ],
        "edges":[{"id":"e1","source":"input","sourceHandle":"exec","target":"next"}]
    });
    graph["nodes"][1]["id"] = json!("next");
    serde_json::from_value(graph).unwrap()
}

pub(super) async fn run_with_store(
    store: &Arc<crate::runstore::RunStore>,
    run_id: &str,
    graph: WorkflowGraph,
) -> RunOutcomeKind {
    let emitter: EventEmitter = Arc::new(|event| crate::runstore::record_event(&event));
    let outcome = crate::runstore::with_store(
        store.clone(),
        execute_graph(
            run_id.into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::default(),
            Arc::new(AtomicBool::new(false)),
            emitter,
        ),
    )
    .await;
    store.flush();
    outcome
}

#[tokio::test(start_paused = true)]
pub(super) async fn a_run_that_stops_keeps_a_checkpoint_pointing_at_the_node_that_stopped_it() {
    let db = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&db.path().join("loors.db")).unwrap());
    // The gate expires, which ends the run as cancelled while it waits at `next`.
    let graph = checkpoint_graph(
        ws.path(),
        json!({"data":{"kind":"human_gate","title":"Review","config":{
            "message":"ok?","previewTemplate":"x","timeoutMinutes":1
        }}}),
    );
    let hash = hex::encode(graph_fingerprint(&graph).unwrap());

    let outcome = run_with_store(&store, "run-stopped", graph.clone()).await;
    assert!(matches!(outcome, RunOutcomeKind::Cancelled), "{outcome:?}");

    let cp = store
        .latest_checkpoint("run-stopped")
        .unwrap()
        .expect("a stopped run keeps its checkpoint");
    assert_eq!(
        cp.next_node.as_deref(),
        Some("next"),
        "resume at the node that was about to run"
    );
    assert_eq!(cp.steps, 1, "the task_input node had completed");
    assert_eq!(cp.graph_hash, hash);
    assert_eq!(cp.llm_budget_remaining, Some(7));
    assert_eq!(cp.ctx.max_llm_calls, 7);
    assert!(!cp.ctx.workspace.is_empty());

    let (stored_hash, stored_graph) = store.run_graph("run-stopped").unwrap().unwrap();
    assert_eq!(stored_hash, hash);
    let stored: WorkflowGraph = serde_json::from_str(&stored_graph).unwrap();
    assert_eq!(
        hex::encode(graph_fingerprint(&stored).unwrap()),
        hash,
        "the stored graph is the one that ran"
    );
}
