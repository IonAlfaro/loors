//! What makes a workflow valid, resuming from a node and the time budget.

use super::*;
use crate::engine::executor::graph_helpers::validate_graph_connections;
use crate::engine::executor::helpers::db_param;
use crate::engine::executor::shell::sandboxed_command;
use crate::engine::types::GraphNodeData;
use crate::engine::types::NodeStatusKind;
use crate::engine::types::{GraphEdge, HumanDecision, LastOutputs};
use crate::engine::workflow_contract;
use serde_json::json;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The flow that motivated the gate variables: a person approves by email, and a
/// database node in write mode records who, how, when and with which code.
#[tokio::test]
pub(super) async fn database_node_logs_the_human_gate_decision() {
    let ws = tempfile::tempdir().unwrap();
    let node = |id: &str, kind: &str, title: &str, cfg: Vec<(&str, Value)>| GraphNode {
        id: id.into(),
        data: GraphNodeData {
            kind: kind.into(),
            title: title.into(),
            config: cfg.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        },
    };
    let edge = |id: &str, from: &str, port: &str, to: &str| GraphEdge {
        id: id.into(),
        source: from.into(),
        source_handle: Some(port.into()),
        target: to.into(),
        target_handle: Some("exec".into()),
    };
    let graph = WorkflowGraph {
            name: "gate-log".into(),
            nodes: vec![
                node("in", "task_input", "Input", vec![
                    ("workspace", json!(ws.path().to_string_lossy())),
                    ("prompt", json!("revisar")),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ]),
                node("gate", "human_gate", "Validar", vec![
                    ("message", json!("Do you approve?")),
                    ("previewTemplate", json!("contenido a validar")),
                ]),
                node("log", "database", "Registrar", vec![
                    ("mode", json!("write")),
                    ("createIfMissing", json!(true)),
                    ("schemaSql", json!("CREATE TABLE validaciones (codigo TEXT, resultado TEXT, quien TEXT, canal TEXT, motivo TEXT, enviado TEXT);")),
                    ("query", json!("INSERT INTO validaciones VALUES (?, ?, ?, ?, ?, ?)")),
                    ("paramsTemplate", json!("[\"{{gate_code}}\", \"{{gate_outcome}}\", \"{{gate_decided_by}}\", \"{{gate_channel}}\", \"{{gate_feedback}}\", \"{{gate_sent_at}}\"]")),
                ]),
                node("out", "output", "Fin", vec![("label", json!("ok"))]),
            ],
            edges: vec![
                edge("e1", "in", "exec", "gate"),
                edge("e2", "gate", "approved", "log"),
                edge("e3", "log", "ok", "out"),
            ],
        };
    let slot = OpenGates::default();
    let resolver_slot = slot.clone();
    let resolver = tokio::spawn(async move {
        loop {
            let pending = resolver_slot.lock().unwrap().drain().next();
            if let Some((request_id, tx)) = pending {
                let _ = tx.send(HumanDecision {
                    request_id,
                    approved: true,
                    feedback: Some("todo correcto".into()),
                    channel: Some("email".into()),
                    decided_by: Some("email:ana@corp.com".into()),
                    data: None,
                });
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let emitter: EventEmitter = Arc::new(|_| {});
    let outcome = execute_graph(
        "test-gate-log".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        slot,
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;
    resolver.await.unwrap();
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");

    let rows = crate::db::execute(crate::db::DbRequest {
        engine: crate::db::Engine::Sqlite,
        path: ws.path().join(".loors/db/loors.sqlite"),
        query: "SELECT * FROM validaciones".into(),
        max_rows: 10,
        timeout: Duration::from_secs(5),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(rows.rows.len(), 1);
    let r = &rows.rows[0];
    assert_eq!(r["resultado"], json!("approved"));
    assert_eq!(r["quien"], json!("email:ana@corp.com"));
    assert_eq!(r["canal"], json!("email"));
    assert_eq!(r["motivo"], json!("todo correcto"));
    assert_eq!(r["codigo"].as_str().unwrap().len(), 6);
    assert!(r["enviado"].as_str().unwrap().ends_with('Z'));
}

#[test]
pub(super) fn database_params_can_be_typed_and_reject_bad_values() {
    let ctx = ExecutionContext {
        last: LastOutputs {
            agent_output: "42".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let p = |v: Value| db_param(&ctx, 0, v);
    assert_eq!(p(json!("id={{agent_output}}")).unwrap(), json!("id=42"));
    assert_eq!(
        p(json!({"type": "int", "value": "{{agent_output}}"})).unwrap(),
        json!(42)
    );
    assert_eq!(
        p(json!({"type": "float", "value": "2.5"})).unwrap(),
        json!(2.5)
    );
    assert_eq!(
        p(json!({"type": "bool", "value": "sí"})).unwrap(),
        json!(true)
    );
    assert_eq!(
        p(json!({"type": "json", "value": "{\"a\":1}"})).unwrap(),
        json!({"a": 1})
    );
    assert_eq!(
        p(json!({"type": "int", "value": null})).unwrap(),
        Value::Null
    );
    assert_eq!(p(json!(7)).unwrap(), json!(7));
    assert!(p(json!({"type": "int", "value": "abc"})).is_err());
    assert!(p(json!({"type": "date", "value": "x"})).is_err());
}

#[test]
pub(super) fn database_node_with_template_in_sql_is_rejected_at_validation() {
    let graph = WorkflowGraph {
        name: "bad-sql".into(),
        nodes: vec![GraphNode {
            id: "d".into(),
            data: GraphNodeData {
                kind: "database".into(),
                title: "DB".into(),
                config: HashMap::from([(
                    "query".into(),
                    json!("SELECT * FROM t WHERE a = '{{agent_output}}'"),
                )]),
            },
        }],
        edges: vec![],
    };
    assert!(validate_workflow_graph(&graph).is_err());
}

#[test]
pub(super) fn unknown_node_kind_is_rejected_before_execution() {
    let graph = WorkflowGraph {
        name: "unknown-node".into(),
        nodes: vec![GraphNode {
            id: "unknown".into(),
            data: GraphNodeData {
                kind: "newer_node".into(),
                title: "Newer node".into(),
                config: HashMap::new(),
            },
        }],
        edges: vec![],
    };
    let error = validate_workflow_graph(&graph).unwrap_err();
    assert!(
        error.contains("Newer node") && error.contains("newer_node"),
        "{error}"
    );
    assert!(workflow_contract::known_node("workspace"));
    assert!(!workflow_contract::known_node("newer_node"));
}

#[test]
pub(super) fn graph_contract_rejects_unknown_ports_and_accepts_dynamic_dispatcher_routes() {
    let mut graph: WorkflowGraph = serde_json::from_value(json!({
            "schemaVersion": 1,
            "nodes": [
                {"id":"dispatch","data":{"kind":"llm_dispatcher","title":"Dispatch","config":{"routes":[{"id":"support","label":"Support"}]}}},
                {"id":"done","data":{"kind":"output","title":"Done","config":{}}}
            ],
            "edges": [{"id":"route","source":"dispatch","sourceHandle":"support","target":"done","targetHandle":"exec"}]
        })).unwrap();
    assert!(validate_workflow_graph(&graph).is_ok());
    graph.edges[0].source_handle = Some("not_a_route".into());
    assert!(validate_workflow_graph(&graph)
        .unwrap_err()
        .contains("unknown output port"));
}

#[tokio::test]
pub(super) async fn resume_from_node_reuses_last_run_snapshot_without_rerunning_upstream() {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ws = std::env::temp_dir().join(format!("loors-test-resume-{ts}"));
    std::fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.to_string_lossy().to_string();

    let gen_cmd = if cfg!(target_os = "windows") {
        "Write-Output '{\"status\":\"cached\",\"score\":99}'"
    } else {
        "echo '{\"status\":\"cached\",\"score\":99}'"
    };

    let make_graph = |upstream_cmd: &str| WorkflowGraph {
        name: "resume-test".into(),
        nodes: vec![
            GraphNode {
                id: "in".into(),
                data: GraphNodeData {
                    kind: "task_input".into(),
                    title: "Input".into(),
                    config: HashMap::from([
                        ("workspace".into(), json!(ws_str.clone())),
                        ("prompt".into(), json!("Resume test")),
                    ]),
                },
            },
            GraphNode {
                id: "gen".into(),
                data: GraphNodeData {
                    kind: "shell".into(),
                    title: "Upstream".into(),
                    config: HashMap::from([("command".into(), json!(upstream_cmd))]),
                },
            },
            GraphNode {
                id: "val".into(),
                data: GraphNodeData {
                    kind: "json_validator".into(),
                    title: "Validate".into(),
                    config: HashMap::from([
                        ("sourceTemplate".into(), json!("{{stdout}}")),
                        ("expectType".into(), json!("object")),
                        ("requiredKeys".into(), json!("status, score")),
                    ]),
                },
            },
            GraphNode {
                id: "out".into(),
                data: GraphNodeData {
                    kind: "output".into(),
                    title: "Done".into(),
                    config: HashMap::from([("label".into(), json!("Resumed ok"))]),
                },
            },
        ],
        edges: vec![
            GraphEdge {
                id: "e1".into(),
                source: "in".into(),
                source_handle: Some("exec".into()),
                target: "gen".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e2".into(),
                source: "gen".into(),
                source_handle: Some("exec".into()),
                target: "val".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e3".into(),
                source: "val".into(),
                source_handle: Some("valid".into()),
                target: "out".into(),
                target_handle: Some("exec".into()),
            },
        ],
    };

    // Run 1: full execution populates this tab's LastRunSnapshot
    let resume_slot: ResumeSlot = Arc::new(Mutex::new(None));
    let outcome1 = execute_graph_run(GraphRun {
        run_id: "resume-run-1".into(),
        graph: make_graph(gen_cmd),
        backend: RuntimeBackendKind::Cpu,
        llama: LlamaCppManager::new(),
        open_gates: Arc::default(),
        cancel: Arc::new(AtomicBool::new(false)),
        emit: Arc::new(|_| {}),
        depth: 0,
        start_node_id: None,
        resume_slot: Some(resume_slot.clone()),
        checkpoint: None,
    })
    .await;
    assert!(matches!(outcome1, RunOutcomeKind::Completed));

    // Run 2: resume directly at "val" — upstream "gen" must NOT run
    let ran_nodes = Arc::new(Mutex::new(Vec::<String>::new()));
    let ran_clone = ran_nodes.clone();
    let emitter: EventEmitter = Arc::new(move |ev| {
        if let EngineEvent::NodeStatus {
            node_id,
            status: NodeStatusKind::Running,
            ..
        } = ev
        {
            ran_clone.lock().unwrap().push(node_id);
        }
    });

    let outcome2 = execute_graph_run(GraphRun {
        run_id: "resume-run-2".into(),
        graph: make_graph("exit 1"),
        backend: RuntimeBackendKind::Cpu,
        llama: LlamaCppManager::new(),
        open_gates: Arc::default(),
        cancel: Arc::new(AtomicBool::new(false)),
        emit: emitter,
        depth: 0,
        start_node_id: Some("val".into()),
        resume_slot: Some(resume_slot),
        checkpoint: None,
    })
    .await;

    assert!(matches!(outcome2, RunOutcomeKind::Completed));
    let executed = ran_nodes.lock().unwrap();
    assert!(
        !executed.contains(&"in".to_string()),
        "Upstream 'in' should not run on resume"
    );
    assert!(
        !executed.contains(&"gen".to_string()),
        "Upstream 'gen' should not run on resume"
    );
    assert_eq!(*executed, vec!["val".to_string(), "out".to_string()]);

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
pub(super) async fn global_run_budget_timeout_stops_loop_as_exhausted() {
    let slow_cmd = if cfg!(target_os = "windows") {
        "Start-Sleep -Milliseconds 1200; Write-Output 'done'"
    } else {
        "sleep 1.2 && echo done"
    };

    let graph = WorkflowGraph {
        name: "budget-timeout-test".into(),
        nodes: vec![
            GraphNode {
                id: "in".into(),
                data: GraphNodeData {
                    kind: "task_input".into(),
                    title: "Input".into(),
                    config: HashMap::from([
                        ("workspace".into(), json!(".")),
                        ("prompt".into(), json!("Timeout test")),
                        ("maxRunSeconds".into(), json!(1)),
                    ]),
                },
            },
            GraphNode {
                id: "slow".into(),
                data: GraphNodeData {
                    kind: "shell".into(),
                    title: "Slow Step".into(),
                    config: HashMap::from([("command".into(), json!(slow_cmd))]),
                },
            },
            GraphNode {
                id: "out".into(),
                data: GraphNodeData {
                    kind: "output".into(),
                    title: "Never Reached".into(),
                    config: HashMap::from([("label".into(), json!("Done"))]),
                },
            },
        ],
        edges: vec![
            GraphEdge {
                id: "e1".into(),
                source: "in".into(),
                source_handle: Some("exec".into()),
                target: "slow".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e2".into(),
                source: "slow".into(),
                source_handle: Some("exec".into()),
                target: "out".into(),
                target_handle: Some("exec".into()),
            },
        ],
    };

    let finish_summary = Arc::new(Mutex::new(String::new()));
    let slow_step_succeeded = Arc::new(AtomicBool::new(false));
    let sum_clone = finish_summary.clone();
    let success_clone = slow_step_succeeded.clone();
    let emitter: EventEmitter = Arc::new(move |ev| {
        if matches!(&ev, EngineEvent::NodeStatus { node_id, status: NodeStatusKind::Success, .. } if node_id == "slow")
        {
            success_clone.store(true, Ordering::SeqCst);
        }
        if let EngineEvent::RunFinished { summary, .. } = ev {
            *sum_clone.lock().unwrap() = summary;
        }
    });

    let outcome = execute_graph(
        "budget-timeout".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;

    assert!(matches!(outcome, RunOutcomeKind::Exhausted));
    assert!(!slow_step_succeeded.load(Ordering::SeqCst));
    assert!(
        finish_summary
            .lock()
            .unwrap()
            .contains("Run budget timeout reached"),
        "Expected timeout message, got: {}",
        finish_summary.lock().unwrap()
    );
}

#[test]
pub(super) fn graph_validation_rejects_ambiguous_outputs_and_allows_shared_resources() {
    let mut graph: WorkflowGraph = serde_json::from_value(json!({
            "nodes": [
                {"id":"a","data":{"kind":"local_model","title":"A"}},
                {"id":"b","data":{"kind":"agent","title":"B"}},
                {"id":"c","data":{"kind":"agent","title":"C"}}
            ],
            "edges": [
                {"id":"1","source":"a","sourceHandle":"model_ref","target":"b","targetHandle":"model_ref"},
                {"id":"2","source":"a","sourceHandle":"model_ref","target":"c","targetHandle":"model_ref"}
            ]
        })).unwrap();
    let nodes = graph
        .nodes
        .iter()
        .map(|node| (node.id.clone(), node))
        .collect();
    assert!(validate_graph_connections(&graph, &nodes).is_ok());
    for edge in &mut graph.edges {
        edge.source_handle = Some("exec".into());
        edge.target_handle = Some("exec".into());
        edge.source = "b".into();
        edge.target = "c".into();
    }
    assert!(validate_graph_connections(&graph, &nodes)
        .unwrap_err()
        .contains("has several outputs"));
    graph.edges.pop();
    graph.edges[0].target = "missing".into();
    assert!(validate_graph_connections(&graph, &nodes)
        .unwrap_err()
        .contains("missing"));
}

#[tokio::test]
pub(super) async fn compare_documents_node_publishes_redline_output() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "Clausula 1\nPlazo: 30 dias\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "Clausula 1\nPlazo: 15 dias\n").unwrap();

    let graph = WorkflowGraph {
        name: "compare-docs-test".into(),
        nodes: vec![
            GraphNode {
                id: "in".into(),
                data: GraphNodeData {
                    kind: "task_input".into(),
                    title: "Input".into(),
                    config: HashMap::from([
                        (
                            "workspace".into(),
                            json!(dir.path().to_string_lossy().to_string()),
                        ),
                        ("prompt".into(), json!("Compara contratos")),
                    ]),
                },
            },
            GraphNode {
                id: "cmp".into(),
                data: GraphNodeData {
                    kind: "compare_documents".into(),
                    title: "Redline".into(),
                    config: HashMap::from([
                        ("pathA".into(), json!("a.txt")),
                        ("pathB".into(), json!("b.txt")),
                        ("contextLines".into(), json!(2)),
                    ]),
                },
            },
            GraphNode {
                id: "out".into(),
                data: GraphNodeData {
                    kind: "output".into(),
                    title: "Fin".into(),
                    config: HashMap::from([("labelTemplate".into(), json!("{{node:cmp}}"))]),
                },
            },
        ],
        edges: vec![
            GraphEdge {
                id: "e1".into(),
                source: "in".into(),
                source_handle: Some("exec".into()),
                target: "cmp".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e2".into(),
                source: "cmp".into(),
                source_handle: Some("exec".into()),
                target: "out".into(),
                target_handle: Some("exec".into()),
            },
        ],
    };

    let finish_summary = Arc::new(Mutex::new(String::new()));
    let sum_clone = finish_summary.clone();
    let emitter: EventEmitter = Arc::new(move |ev| {
        if let EngineEvent::RunFinished { summary, .. } = ev {
            *sum_clone.lock().unwrap() = summary;
        }
    });

    let outcome = execute_graph(
        "cmp-test".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;

    assert!(matches!(outcome, RunOutcomeKind::Completed));
    let summary = finish_summary.lock().unwrap().clone();
    assert!(summary.contains("- Plazo: 30 dias"), "got: {summary}");
    assert!(summary.contains("+ Plazo: 15 dias"), "got: {summary}");
}

#[test]
pub(super) fn a_docker_step_hides_the_command_from_the_host_shell() {
    use base64::Engine as _;
    let command = r#"python -c "print('a $HOME')" && echo done"#;
    let (wrapped, mut container) =
        sandboxed_command(command, "python:3.12-slim", "/tmp/it's here", true);
    container.finished(); // nothing was started, so there is nothing to remove
    assert!(
        wrapped.starts_with("docker run --rm --name loors-step-"),
        "{wrapped}"
    );
    assert!(wrapped.contains(" --network none -v '"), "{wrapped}");
    assert!(
        !wrapped.contains('"') && !wrapped.contains('$'),
        "{wrapped}"
    );
    let encoded = wrapped
        .split("echo ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .unwrap();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    assert_eq!(decoded, command.as_bytes());
    let quoted = if cfg!(windows) { "it''s" } else { r"it'\''s" };
    assert!(wrapped.contains(quoted), "{wrapped}");
    assert_eq!(sandboxed_command(command, " ", "/tmp", false).0, command);
}
