use super::*;
use crate::engine::types::GraphNodeData;
use serde_json::json;

#[tokio::test(start_paused = true)]
pub(super) async fn human_gate_resolves_routes_feedback_cancellation_and_expiry() {
    let workspace = tempfile::tempdir().unwrap();
    let graph: WorkflowGraph = serde_json::from_value(json!({
            "name": "Human Gate routing",
            "nodes": [
                {"id":"input","data":{"kind":"task_input","title":"Input","config":{
                    "workspace":workspace.path(),"prompt":"original goal"
                }}},
                {"id":"gate","data":{"kind":"human_gate","title":"Review","config":{
                    "message":"Review {{prompt}}","previewTemplate":"Preview {{prompt}}","timeoutMinutes":1
                }}},
                {"id":"approved","data":{"kind":"output","title":"Accept","config":{
                    "labelTemplate":"accepted {{gate_outcome}} {{gate_feedback}}"
                }}},
                {"id":"rejected","data":{"kind":"output","title":"Return","config":{
                    "labelTemplate":"returned {{gate_outcome}} {{gate_feedback}} | {{current_prompt}}"
                }}}
            ],
            "edges":[
                {"id":"request","source":"input","sourceHandle":"exec","target":"gate"},
                {"id":"approve","source":"gate","sourceHandle":"approved","target":"approved"},
                {"id":"reject","source":"gate","sourceHandle":"rejected","target":"rejected"}
            ]
        })).unwrap();
    for (approved, expires) in [
        (Some(true), false),
        (Some(false), false),
        (None, false),
        (None, true),
    ] {
        let started = tokio::time::Instant::now();
        let slot: GateSlot = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(Vec::new()));
        let emit: EventEmitter = {
            let slot = slot.clone();
            let cancel = cancel.clone();
            let events = events.clone();
            Arc::new(move |event| {
                if let EngineEvent::HumanGateWaiting {
                    request_id,
                    message,
                    git_diff,
                    ..
                } = &event
                {
                    assert_eq!(message, "Review original goal");
                    assert_eq!(git_diff, "Preview original goal");
                    if let Some(approved) = approved {
                        let (id, reply) = slot.lock().unwrap().take().unwrap();
                        assert_eq!(&id, request_id);
                        reply
                            .send(HumanDecision {
                                request_id: id,
                                approved,
                                feedback: Some("review feedback".into()),
                                channel: Some("desktop".into()),
                                decided_by: Some("fixture".into()),
                                data: None,
                            })
                            .map_err(|_| "approval receiver dropped")
                            .unwrap();
                    } else if !expires {
                        cancel.store(true, Ordering::SeqCst);
                    }
                }
                events.lock().unwrap().push(event);
            })
        };
        let limit = if expires { 65 } else { 5 };
        let outcome = tokio::time::timeout(
            Duration::from_secs(limit),
            execute_graph(
                format!("test-human-gate-{approved:?}-expiry-{expires}"),
                graph.clone(),
                RuntimeBackendKind::Cpu,
                LlamaCppManager::new(),
                slot.clone(),
                cancel,
                emit,
            ),
        )
        .await
        .expect("human gate did not resolve");
        assert!(slot.lock().unwrap().is_none());
        let events = events.lock().unwrap();
        let requests: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::HumanGateWaiting { request_id, .. } => Some(request_id),
                _ => None,
            })
            .collect();
        let resolutions: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::HumanGateResolved { request_id, .. } => Some(request_id),
                _ => None,
            })
            .collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests, resolutions);
        let summary = events
            .iter()
            .find_map(|event| match event {
                EngineEvent::RunFinished { summary, .. } => Some(summary),
                _ => None,
            })
            .expect("terminal event");
        match approved {
            Some(true) => {
                assert!(matches!(outcome, RunOutcomeKind::Completed));
                assert!(
                    summary.starts_with("accepted approved review feedback"),
                    "{summary}"
                );
            }
            Some(false) => {
                assert!(matches!(outcome, RunOutcomeKind::Completed));
                assert!(
                    summary.starts_with("returned rejected review feedback"),
                    "{summary}"
                );
                assert!(
                    summary.contains("Original goal:\noriginal goal"),
                    "{summary}"
                );
            }
            None => {
                assert!(matches!(outcome, RunOutcomeKind::Cancelled));
                assert!(!summary.contains("review feedback"), "{summary}");
                assert_eq!(summary.contains("approval expired"), expires, "{summary}");
                assert!(events.iter().all(|event| !matches!(event,
                    EngineEvent::NodeStatus { node_id, status: NodeStatusKind::Running, .. }
                        if node_id == "approved" || node_id == "rejected"
                )));
                if expires {
                    assert!(started.elapsed() >= Duration::from_secs(60));
                }
            }
        }
    }
}

#[tokio::test]
pub(super) async fn workspace_shell_and_condition_route_real_exit_codes() {
    let original = tempfile::tempdir().unwrap();
    let selected = tempfile::tempdir().unwrap();
    let node = |id: &str, kind: &str, config: Value| GraphNode {
        id: id.into(),
        data: GraphNodeData {
            kind: kind.into(),
            title: id.into(),
            config: serde_json::from_value(config).unwrap(),
        },
    };
    let edge = |source: &str, port: &str, target: &str| GraphEdge {
        id: format!("{source}-{port}"),
        source: source.into(),
        source_handle: Some(port.into()),
        target: target.into(),
        target_handle: Some("exec".into()),
    };
    for (code, expected) in [(0, "pass"), (7, "fail")] {
        let marker = format!("result-{code}.txt");
        let command = if cfg!(windows) {
            format!("Set-Content -LiteralPath {marker} -Value '{{{{prompt}}}}'; exit {code}")
        } else {
            format!("printf '%s' '{{{{prompt}}}}' > {marker}; exit {code}")
        };
        let graph = WorkflowGraph {
            name: "workspace-shell-routing".into(),
            nodes: vec![
                node(
                    "input",
                    "task_input",
                    json!({"workspace": original.path(), "prompt":"fixture-prompt"}),
                ),
                node("workspace", "workspace", json!({"path":selected.path()})),
                node("shell", "shell", json!({"command":command})),
                node(
                    "condition",
                    "condition",
                    json!({"expression":"exit_code == 0"}),
                ),
                node("pass", "output", json!({"label":"pass"})),
                node("fail", "output", json!({"label":"fail"})),
            ],
            edges: vec![
                edge("input", "exec", "workspace"),
                edge("workspace", "exec", "shell"),
                edge("shell", "exec", "condition"),
                edge("condition", "true", "pass"),
                edge("condition", "false", "fail"),
            ],
        };
        let summaries = Arc::new(Mutex::new(Vec::new()));
        let results = summaries.clone();
        let outcome = execute_graph(
            format!("test-shell-route-{code}"),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    results.lock().unwrap().push(summary);
                }
            }),
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
        let summaries = summaries.lock().unwrap();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].starts_with(expected), "{summaries:?}");
        assert!(
            summaries[0].contains(&format!("Some({code})")),
            "{summaries:?}"
        );
        assert!(!original.path().join(&marker).exists());
        assert_eq!(
            std::fs::read_to_string(selected.path().join(marker))
                .unwrap()
                .trim(),
            "fixture-prompt"
        );
    }
}

#[tokio::test]
pub(super) async fn deterministic_node_ports_and_state() {
    let llama = LlamaCppManager::new();
    let gate = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    let emit: EventEmitter = Arc::new(|_| {});
    let cases = [
        (
            "condition",
            json!({"expression":"exit_code == 0"}),
            Some(0),
            vec!["true"],
        ),
        (
            "condition",
            json!({"expression":"exit_code == 0"}),
            Some(1),
            vec!["false"],
        ),
        (
            "loop_guard",
            json!({"maxIterations":2,"feedbackTemplate":"retry: {{stderr}}"}),
            None,
            vec!["retry", "exhausted"],
        ),
        (
            "loop_guard",
            json!({"maxIterations":0}),
            None,
            vec!["retry", "retry", "retry"],
        ),
        (
            "for_each",
            json!({"itemsSource":"[\"uno\",\"dos\"]","maxItems":1}),
            None,
            vec!["each", "done", "each"],
        ),
        ("for_each", json!({"itemsSource":"[]"}), None, vec!["done"]),
        (
            "json_validator",
            json!({"sourceTemplate":"{\"id\":1}","requiredKeys":"id"}),
            None,
            vec!["valid"],
        ),
        (
            "json_validator",
            json!({"sourceTemplate":"{\"other\":1}","requiredKeys":"id"}),
            None,
            vec!["invalid"],
        ),
        (
            "json_validator",
            json!({"sourceTemplate":"[]","expectType":"object"}),
            None,
            vec!["invalid"],
        ),
        (
            "json_validator",
            json!({"sourceTemplate":"malformed"}),
            None,
            vec!["invalid"],
        ),
    ];
    for (kind, config, exit_code, ports) in cases {
        let node = GraphNode {
            id: kind.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: kind.into(),
                config: serde_json::from_value(config.clone()).unwrap(),
            },
        };
        let graph = WorkflowGraph {
            name: kind.into(),
            nodes: vec![node],
            edges: ["invalid", "exhausted"]
                .into_iter()
                .map(|port| GraphEdge {
                    id: port.into(),
                    source: kind.into(),
                    source_handle: Some(port.into()),
                    target: "sink".into(),
                    target_handle: None,
                })
                .collect(),
        };
        let node = &graph.nodes[0];
        let nodes = HashMap::from([(node.id.clone(), node)]);
        let mut ctx = ExecutionContext {
            last_exit_code: exit_code,
            last_stderr: "fixture error".into(),
            ..ExecutionContext::default()
        };
        for expected in ports {
            let result = run_node(
                "node-ports",
                node,
                &graph,
                &nodes,
                &RuntimeBackendKind::Cpu,
                &llama,
                &gate,
                0,
                &mut ctx,
                &cancel,
                &emit,
            )
            .await;
            let NodeStepOutcome::Continue(actual) = result else {
                panic!("{kind} {config} finished instead of taking {expected}");
            };
            assert_eq!(actual, expected, "{kind} {config}");
            match (kind, expected) {
                ("loop_guard", "retry") if config["maxIterations"] == 2 => {
                    assert_eq!(ctx.current_prompt, "retry: fixture error");
                }
                ("for_each", "each") => {
                    assert_eq!(ctx.current_item, "uno");
                    assert_eq!((ctx.current_item_index, ctx.current_item_total), (1, 1));
                }
                ("for_each", "done") => assert!(!ctx.for_each_queues.contains_key(kind)),
                ("json_validator", "valid") => {
                    assert_eq!(
                        serde_json::from_str::<Value>(&ctx.node_outputs[kind]).unwrap(),
                        json!({"id":1})
                    );
                }
                ("json_validator", "invalid") => {
                    assert_ne!(ctx.last_stderr, "fixture error");
                    assert!(!ctx.node_outputs.contains_key(kind));
                }
                _ => {}
            }
        }
    }
}

#[tokio::test]
pub(super) async fn json_validator_rules_route_bad_values_to_invalid_and_keep_the_data() {
    let llama = LlamaCppManager::new();
    let gate = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    let emit: EventEmitter = Arc::new(|_| {});
    let rules = r#"[{"field":"nif","check":"spanish_id"},{"check":"sum","fields":["base","iva"],"equals":"total"}]"#;
    for (source, expected) in [
        (
            r#"{"nif":"12345678Z","base":100,"iva":21,"total":121}"#,
            "valid",
        ),
        (
            r#"{"nif":"12345678A","base":100,"iva":21,"total":130}"#,
            "invalid",
        ),
    ] {
        let node = GraphNode {
            id: "v".into(),
            data: GraphNodeData {
                kind: "json_validator".into(),
                title: "v".into(),
                config: serde_json::from_value(json!({"sourceTemplate": source, "rules": rules}))
                    .unwrap(),
            },
        };
        let graph = WorkflowGraph {
            name: "v".into(),
            nodes: vec![node],
            edges: vec![GraphEdge {
                id: "e".into(),
                source: "v".into(),
                source_handle: Some("invalid".into()),
                target: "sink".into(),
                target_handle: None,
            }],
        };
        let node = &graph.nodes[0];
        let nodes = HashMap::from([(node.id.clone(), node)]);
        let mut ctx = ExecutionContext::default();
        let result = run_node(
            "rules",
            node,
            &graph,
            &nodes,
            &RuntimeBackendKind::Cpu,
            &llama,
            &gate,
            0,
            &mut ctx,
            &cancel,
            &emit,
        )
        .await;
        let NodeStepOutcome::Continue(port) = result else {
            panic!("finished instead of routing")
        };
        assert_eq!(port, expected);
        assert!(
            ctx.last_custom_output.contains("\"nif\""),
            "the data stays available to a reviewer"
        );
        if expected == "invalid" {
            assert!(
                ctx.last_stderr.contains("2 check(s) failed")
                    && ctx.last_stderr.contains("NIF")
                    && ctx.last_stderr.contains("130.00"),
                "{}",
                ctx.last_stderr
            );
        }
    }
    // Rules that cannot be read stop the run instead of silently checking nothing.
    let node = GraphNode {
        id: "v".into(),
        data: GraphNodeData {
            kind: "json_validator".into(),
            title: "v".into(),
            config: serde_json::from_value(
                json!({"sourceTemplate": "{}", "rules": "[{\"check\":\"nope\"}]"}),
            )
            .unwrap(),
        },
    };
    let graph = WorkflowGraph {
        name: "v".into(),
        nodes: vec![node],
        edges: vec![],
    };
    let node = &graph.nodes[0];
    let nodes = HashMap::from([(node.id.clone(), node)]);
    let mut ctx = ExecutionContext::default();
    let result = run_node(
        "rules",
        node,
        &graph,
        &nodes,
        &RuntimeBackendKind::Cpu,
        &llama,
        &gate,
        0,
        &mut ctx,
        &cancel,
        &emit,
    )
    .await;
    assert!(
        matches!(result, NodeStepOutcome::Finish(RunOutcomeKind::Failed, ref m) if m.contains("unknown check"))
    );
}

#[tokio::test]
pub(super) async fn document_nodes_pass_the_created_path_to_the_reader() {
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
        name: "Document round trip".into(),
        nodes: vec![
            node(
                "input",
                "task_input",
                json!({ "workspace": workspace.path() }),
            ),
            node(
                "excel",
                "create_excel",
                json!({
                    "path": "datos-{{run_id}}.xlsx", "sourceTemplate": "[{\"total\":42}]"
                }),
            ),
            node(
                "reader",
                "read_document",
                json!({ "path": "{{node:excel}}" }),
            ),
            node(
                "csv",
                "create_csv",
                json!({
                    "path": "datos.csv", "sourceTemplate": "[{\"total\":42}]"
                }),
            ),
            node(
                "csv_reader",
                "read_document",
                json!({ "path": "{{node:csv}}" }),
            ),
            node("end", "output", json!({})),
        ],
        edges: [
            ("input", "excel"),
            ("excel", "reader"),
            ("reader", "csv"),
            ("csv", "csv_reader"),
            ("csv_reader", "end"),
        ]
        .into_iter()
        .map(|(source, target)| GraphEdge {
            id: format!("{source}-{target}"),
            source: source.into(),
            source_handle: Some("exec".into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        })
        .collect(),
    };
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    let outcome = execute_graph(
        "document-nodes-test".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(move |event| captured.lock().unwrap().push(event)),
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed));
    assert!(workspace
        .path()
        .join("datos-document-nodes-test.xlsx")
        .is_file());
    let events = events.lock().unwrap();
    assert!(events.iter().any(|event| matches!(event,
        EngineEvent::NodeResult { node_id, value_preview: Some(preview), .. }
        if node_id == "reader" && preview.contains("| total |") && preview.contains("| 42 |")
    )));
    assert!(events.iter().any(|event| matches!(event,
        EngineEvent::NodeResult { node_id, value_preview: Some(preview), .. }
        if node_id == "csv_reader" && preview == "total\r\n42\r\n"
    )));
}

/// Runs a graph with a gate inside another run, answers it, and returns the requests that the
/// outer run announced as waiting and as resolved.
async fn answer_inner_gate(graph: WorkflowGraph) -> (Vec<String>, Vec<String>) {
    let slot: GateSlot = Arc::new(Mutex::new(None));
    let seen = Arc::new(Mutex::new((Vec::new(), Vec::new())));
    let emit: EventEmitter = {
        let (slot, seen) = (slot.clone(), seen.clone());
        Arc::new(move |event| match event {
            EngineEvent::HumanGateWaiting { request_id, .. } => {
                let (id, reply) = slot.lock().unwrap().take().unwrap();
                let decision = HumanDecision {
                    request_id: id,
                    approved: true,
                    feedback: None,
                    channel: Some("telegram".into()),
                    decided_by: Some("fixture".into()),
                    data: None,
                };
                assert!(reply.send(decision).is_ok());
                seen.lock().unwrap().0.push(request_id);
            }
            EngineEvent::HumanGateResolved { request_id, .. } => {
                seen.lock().unwrap().1.push(request_id);
            }
            _ => {}
        })
    };
    let run = execute_graph(
        format!("run-{}", crate::headless::generate_random_token()),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        slot,
        Arc::new(AtomicBool::new(false)),
        emit,
    );
    let outcome = tokio::time::timeout(Duration::from_secs(20), run).await;
    assert!(matches!(outcome, Ok(RunOutcomeKind::Completed)));
    let seen = seen.lock().unwrap();
    seen.clone()
}

#[tokio::test]
async fn a_gate_in_a_branch_or_a_sub_workflow_says_it_was_answered() {
    use super::git_changes::{graph, node};
    let ws = tempfile::tempdir().unwrap();
    let input = || {
        let config = json!({"workspace": ws.path(), "prompt": "go"});
        node("in", "task_input", config)
    };
    let gate = || node("gate", "human_gate", json!({"previewTemplate": "x"}));
    let done = |id: &str| node(id, "output", json!({"label": "done"}));

    let branches = graph(
        vec![
            input(),
            node("fork", "parallel_fanout", json!({"useWorktrees": false})),
            gate(),
            done("inner"),
            done("done"),
        ],
        &[
            ("in", "exec", "fork"),
            ("fork", "branch_a", "gate"),
            ("gate", "approved", "inner"),
            ("fork", "merged", "done"),
        ],
    );
    let inner = graph(
        vec![input(), gate(), done("inner")],
        &[("in", "exec", "gate"), ("gate", "approved", "inner")],
    );
    let file = ws.path().join("inner.loors.json");
    std::fs::write(file, serde_json::to_string(&inner).unwrap()).unwrap();
    let nested = graph(
        vec![
            input(),
            node(
                "sub",
                "subgraph",
                json!({"workflowPath": "inner.loors.json"}),
            ),
            done("done"),
        ],
        &[("in", "exec", "sub"), ("sub", "ok", "done")],
    );
    for outer in [branches, nested] {
        let (waiting, resolved) = answer_inner_gate(outer).await;
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting, resolved);
    }
}
