use super::*;

#[tokio::test(start_paused = true)]
async fn human_gate_resolves_routes_feedback_cancellation_and_expiry() {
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
async fn workspace_shell_and_condition_route_real_exit_codes() {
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
async fn deterministic_node_ports_and_state() {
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
async fn json_validator_rules_route_bad_values_to_invalid_and_keep_the_data() {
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
async fn document_nodes_pass_the_created_path_to_the_reader() {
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

#[test]
fn dispatcher_verdict_matches_route_id_label_and_fallback() {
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
async fn email_node_draft_writes_eml_into_workspace() {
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
        Arc::new(Mutex::new(None)),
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
async fn data_transform_projects_json_and_feeds_for_each() {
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
        Arc::new(Mutex::new(None)),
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
fn data_transform_reports_missing_fields_without_treating_null_as_missing() {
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
fn local_compaction_reserves_generation_space() {
    assert_eq!(local_compaction_threshold(4096, 4096, None), 3072);
    assert_eq!(local_compaction_threshold(4096, 4096, Some(256)), 3840);
    assert_eq!(local_compaction_threshold(4096, 4096, Some(0)), 3072);
    assert_eq!(local_compaction_threshold(4096, 1000, Some(8192)), 1000);
    assert_eq!(local_compaction_threshold(0, 1000, None), 1000);
    assert_eq!(local_compaction_threshold(2, 2, None), 1);
}

#[test]
fn resolves_compaction_threshold_in_tokens() {
    assert_eq!(compaction_threshold(4096, 0), 3072);
    assert_eq!(compaction_threshold(4096, 3500), 3500);
    assert_eq!(compaction_threshold(4096, u32::MAX), 4096);
    assert_eq!(compaction_threshold(0, 3500), 3500);
}

#[test]
fn tool_schemas_can_trigger_compaction_in_a_short_history() {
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
fn local_compaction_keeps_terminal_diagnostics() {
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
fn validates_json_output_and_required_keys() {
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
use crate::engine::types::GraphNodeData;
use serde_json::json;

#[tokio::test]
async fn cyclic_loop_guard_retries_until_exhausted() {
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
        Arc::new(Mutex::new(None)),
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
fn snapshot_keeps_database_and_gate_variables_for_resumed_runs() {
    let active = ExecutionContext {
        last_db_result: "[{\"id\":1}]".into(),
        last_db_row_count: 1,
        last_gate_code: "ABC123".into(),
        last_gate_outcome: "approved".into(),
        last_gate_decided_by: "email:ana@corp.com".into(),
        last_gate_feedback: "ok".into(),
        ..Default::default()
    };
    let mut resumed = ExecutionContext::default();
    LastRunSnapshot::from_ctx(&active).hydrate_into(&mut resumed);
    assert_eq!(resumed.last_db_row_count, 1);
    assert_eq!(
        resumed.render_template(
            "{{db_result}} {{gate_code}} {{gate_outcome}} {{gate_decided_by}} {{gate_feedback}}"
        ),
        "[{\"id\":1}] ABC123 approved email:ana@corp.com ok"
    );
}

#[test]
fn snapshot_restores_the_workspace_selected_during_execution() {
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
async fn concurrent_workers_share_the_run_call_limit() {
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
async fn a_spent_budget_stops_the_run_before_its_next_model_call() {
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
async fn the_remaining_call_budget_can_be_read_for_checkpoints() {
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

fn checkpoint_graph(ws: &std::path::Path, tail: Value) -> WorkflowGraph {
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

async fn run_with_store(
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
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            emitter,
        ),
    )
    .await;
    store.flush();
    outcome
}

#[tokio::test(start_paused = true)]
async fn a_run_that_stops_keeps_a_checkpoint_pointing_at_the_node_that_stopped_it() {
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

#[tokio::test]
async fn a_completed_run_leaves_no_checkpoint_but_keeps_its_graph() {
    let db = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&db.path().join("loors.db")).unwrap());
    let graph = checkpoint_graph(
        ws.path(),
        json!({"data":{"kind":"output","title":"Done","config":{"label":"ok"}}}),
    );

    let outcome = run_with_store(&store, "run-done", graph).await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
    assert!(store.latest_checkpoint("run-done").unwrap().is_none());
    assert!(store.run_graph("run-done").unwrap().is_some());
    assert_eq!(
        store.get_run("run-done").unwrap().unwrap().status,
        "completed"
    );
}

#[tokio::test]
async fn without_a_store_the_engine_writes_nothing_and_still_runs() {
    let ws = tempfile::tempdir().unwrap();
    let graph = checkpoint_graph(
        ws.path(),
        json!({"data":{"kind":"output","title":"Done","config":{"label":"ok"}}}),
    );
    let emitter: EventEmitter = Arc::new(|_| {});
    let outcome = execute_graph(
        "run-nostore".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
}

#[test]
fn judge_json_parser_extracts_decision_and_reason() {
    let (ok, reason) = parse_judge_json(
        "```json\n{\"decision\": \"keep\", \"reason\": \"Tests pasan y el diff es limpio\"}\n```",
    );
    assert!(ok);
    assert_eq!(reason, "Tests pasan y el diff es limpio");

    let (ok2, reason2) =
        parse_judge_json("{\"decision\":\"fail\",\"reason\":\"Falta validar null\"}");
    assert!(!ok2);
    assert_eq!(reason2, "Falta validar null");
}

#[test]
fn strict_judge_requires_valid_pass_and_nonempty_reason() {
    assert!(parse_judge_verdict(r#"{"decision":"pass","reason":"Tests passed"}"#, true).0);
    for invalid in [
        "PASS",
        r#"{"decision":"pass","reason":"#,
        r#"{"decision":"pass","reason":" "}"#,
        r#"{"decision":"pass"}"#,
        r#"{"decision":"keep","reason":"Looks good"}"#,
        r#"{"decision":"fail","reason":"Tests failed"}"#,
    ] {
        assert!(!parse_judge_verdict(invalid, true).0, "{invalid}");
    }
}

#[tokio::test]
#[ignore]
async fn e2e_webkit_qwen36_real_run() {
    let hw = crate::hardware::detect_hardware_profile();
    println!(
        "[E2E] Hardware: {:?} | Recommended: {:?}",
        hw.gpus, hw.recommended_backend
    );

    let rt = crate::runtime::get_runtime_status();
    println!("[E2E] Installed runtimes: {:?}", rt.installed);
    assert!(!rt.installed.is_empty(), "No llama.cpp runtime installed");

    let hf_repos = crate::models::search_hf_models("Qwen3.6-35B-A3B", None).await;
    println!(
        "[E2E] HF search Qwen3.6-35B-A3B => {:?}",
        hf_repos.as_ref().map(|v| v.len())
    );

    let model_path = std::env::var("LOORS_E2E_MODEL")
        .expect("Set LOORS_E2E_MODEL to a local .gguf path before running this ignored E2E test");
    assert!(
        Path::new(&model_path).exists(),
        "Model GGUF not found at {model_path}"
    );

    let ws = std::env::var("LOORS_E2E_WORKSPACE").expect(
        "Set LOORS_E2E_WORKSPACE to a test repo directory before running this ignored E2E test",
    );
    assert!(Path::new(&ws).exists(), "E2E test workspace not found");

    let graph = WorkflowGraph {
            name: "webkit-605-e2e".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "WebKit 605 Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(ws)),
                            (
                                "prompt".into(),
                                json!("Audit Source/JavaScriptCore/wasm in WebKit 605. Use list_files or find_files to see the files, read 1 key file with read_file (use start_line and end_line to avoid reading everything) and look for a possible bounds-check bug, integer overflow or UAF. Write a concise report to .loors/REPORT.md with write_file."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "model".into(),
                    data: GraphNodeData {
                        kind: "local_model".into(),
                        title: "Qwen3.6-35B-A3B".into(),
                        config: HashMap::from([
                            ("modelPath".into(), json!(model_path)),
                            ("contextSize".into(), json!(16384)),
                            ("gpuLayers".into(), json!(-1)),
                            ("temperature".into(), json!(0.2)),
                        ]),
                    },
                },
                GraphNode {
                    id: "skill".into(),
                    data: GraphNodeData {
                        kind: "skill".into(),
                        title: "WebKit Security Skill".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("inject")),
                            (
                                "inlineInstructions".into(),
                                json!("In WebKit WASM look for unchecked integer arithmetic, raw pointers without RefPtr, or missing bounds checks. Be brief and concrete."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "agent".into(),
                    data: GraphNodeData {
                        kind: "agent".into(),
                        title: "WebKit Auditor".into(),
                        config: HashMap::from([
                            (
                                "systemPrompt".into(),
                                json!("You are a WebKit/C++ security auditor. Use the tools efficiently (at most 5 steps) and write the finding to .loors/REPORT.md."),
                            ),
                            (
                                "tools".into(),
                                json!(["list_files", "find_files", "grep_search", "read_file", "write_file"]),
                            ),
                            ("maxSteps".into(), json!(6)),
                        ]),
                    },
                },
                GraphNode {
                    id: "judge".into(),
                    data: GraphNodeData {
                        kind: "llm_judge".into(),
                        title: "Judge Reporte".into(),
                        config: HashMap::from([
                            (
                                "rubric".into(),
                                json!("Pass if the auditor analysed real WebKit code and produced a concrete technical analysis."),
                            ),
                            ("inputTemplate".into(), json!("Auditor analysis:\n{{agent_output}}")),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "Fin E2E".into(),
                        config: HashMap::from([("label".into(), json!("WebKit audit completed"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge {
                    id: "e1".into(),
                    source: "in".into(),
                    source_handle: Some("exec".into()),
                    target: "agent".into(),
                    target_handle: Some("exec".into()),
                },
                GraphEdge {
                    id: "em1".into(),
                    source: "model".into(),
                    source_handle: Some("model_ref".into()),
                    target: "agent".into(),
                    target_handle: Some("model_ref".into()),
                },
                GraphEdge {
                    id: "esk".into(),
                    source: "skill".into(),
                    source_handle: Some("skill_ref".into()),
                    target: "agent".into(),
                    target_handle: Some("skill_ref".into()),
                },
                GraphEdge {
                    id: "e2".into(),
                    source: "agent".into(),
                    source_handle: Some("exec".into()),
                    target: "judge".into(),
                    target_handle: Some("exec".into()),
                },
                GraphEdge {
                    id: "em2".into(),
                    source: "model".into(),
                    source_handle: Some("model_ref".into()),
                    target: "judge".into(),
                    target_handle: Some("model_ref".into()),
                },
                GraphEdge {
                    id: "e3".into(),
                    source: "judge".into(),
                    source_handle: Some("pass".into()),
                    target: "out".into(),
                    target_handle: Some("exec".into()),
                },
            ],
        };

    let llama = LlamaCppManager::new();
    let emitter: EventEmitter = Arc::new(|ev| match ev {
        EngineEvent::NodeLog {
            node_title,
            stream,
            text,
            ..
        } => {
            println!("[{node_title} | {:?}] {text}", stream);
        }
        EngineEvent::RunFinished {
            outcome, summary, ..
        } => {
            println!("[FINISHED] {:?} — {summary}", outcome);
        }
        _ => {}
    });

    let outcome = execute_graph(
        "e2e-webkit".into(),
        graph,
        RuntimeBackendKind::Vulkan,
        llama.clone(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;

    llama.shutdown().await;
    println!("[E2E] Final outcome: {:?}", outcome);
    assert!(matches!(outcome, RunOutcomeKind::Completed));
}

#[tokio::test]
#[ignore]
async fn e2e_audit_qwen38_27b_full() {
    let repo_id = "unsloth/Qwen3.8-27B-GGUF";
    let filename = "Qwen3.8-27B-UD-Q4_K_M.gguf";
    let expected_path = crate::models::models_dir().join(filename);

    let model_path = if expected_path.exists() {
        println!(
            "[AUDIT] Model already downloaded: {}",
            expected_path.display()
        );
        expected_path.to_string_lossy().to_string()
    } else {
        println!("[AUDIT] Descargando {repo_id}/{filename} con Loors models::download_hf_model...");
        let last_pct = std::sync::atomic::AtomicU32::new(0);
        let manager = crate::models::ModelDownloadManager::default();
        crate::models::run_managed_download(&manager, repo_id, filename, None, move |ev| {
            if let Some(p) = ev.percent {
                let bucket = (p as u32) / 10;
                if bucket > last_pct.load(Ordering::Relaxed) {
                    last_pct.store(bucket, Ordering::Relaxed);
                    println!("[DOWNLOAD] {} ({:.0}%)", ev.message, p);
                }
            }
        })
        .await
        .expect("Could not download Qwen3.8-27B from Hugging Face")
    };

    let auto_ctx = crate::inference::load_model_profile(&model_path).effective_context_size;
    println!("[AUDIT] Auto context size calculado para este equipo: {auto_ctx} tokens");

    let ws = std::env::var("LOORS_E2E_WORKSPACE").expect(
        "Set LOORS_E2E_WORKSPACE to a test repo directory before running this ignored E2E test",
    );
    let _ = std::fs::remove_dir_all(Path::new(&ws).join(".loors"));

    let graph = WorkflowGraph {
            name: "webkit-605-qwen38-audit".into(),
            nodes: vec![
                GraphNode {
                    id: "in".into(),
                    data: GraphNodeData {
                        kind: "task_input".into(),
                        title: "WebKit 605 Input".into(),
                        config: HashMap::from([
                            ("workspace".into(), json!(ws)),
                            (
                                "prompt".into(),
                                json!("Audit Source/JavaScriptCore/wasm and Source/JavaScriptCore/dfg in AppleWebKit 605. In each cycle: 1) review the memory so you do not repeat yourself, 2) inspect a file with grep_search/read_file, 3) write your concrete finding to .loors/REPORT.md using write_file, and reply with a brief summary."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "model".into(),
                    data: GraphNodeData {
                        kind: "local_model".into(),
                        title: "Qwen3.8-27B-UD-Q4_K_M".into(),
                        config: HashMap::from([
                            ("modelPath".into(), json!(model_path)),
                            ("contextSize".into(), json!(0)),
                            ("gpuLayers".into(), json!(-1)),
                            ("temperature".into(), json!(0.2)),
                            ("topP".into(), json!(0.95)),
                            ("flashAttn".into(), json!(true)),
                        ]),
                    },
                },
                GraphNode {
                    id: "skill".into(),
                    data: GraphNodeData {
                        kind: "skill".into(),
                        title: "WebKit Security Skill".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("inject")),
                            (
                                "inlineInstructions".into(),
                                json!("In WebKit/JSC look for integer overflows, missing bounds checks or raw pointers without RefPtr/CheckedPtr. Use at most 4 tool calls before writing .loors/REPORT.md with write_file."),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "mem_r".into(),
                    data: GraphNodeData {
                        kind: "memory_file".into(),
                        title: "Leer AUDITED.md".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("read")),
                            ("filePath".into(), json!(".loors/AUDITED.md")),
                        ]),
                    },
                },
                GraphNode {
                    id: "agent".into(),
                    data: GraphNodeData {
                        kind: "agent".into(),
                        title: "WebKit Auditor".into(),
                        config: HashMap::from([
                            (
                                "systemPrompt".into(),
                                json!("You are a C++/WebKit security auditor. Previous memory:\n{{memory}}\nDo not repeat files already audited. Write the report to .loors/REPORT.md and return a concrete summary."),
                            ),
                            (
                                "tools".into(),
                                json!(["list_files", "find_files", "grep_search", "code_symbols", "read_file", "write_file"]),
                            ),
                            ("maxSteps".into(), json!(8)),
                        ]),
                    },
                },
                GraphNode {
                    id: "judge".into(),
                    data: GraphNodeData {
                        kind: "llm_judge".into(),
                        title: "Judge Reporte".into(),
                        config: HashMap::from([
                            (
                                "rubric".into(),
                                json!("Pass if the auditor analysed real WebKit code, citing the file, function and concrete lines."),
                            ),
                            ("inputTemplate".into(), json!("Auditor analysis:\n{{agent_output}}")),
                        ]),
                    },
                },
                GraphNode {
                    id: "mem_w".into(),
                    data: GraphNodeData {
                        kind: "memory_file".into(),
                        title: "Guardar AUDITED.md".into(),
                        config: HashMap::from([
                            ("mode".into(), json!("append")),
                            ("filePath".into(), json!(".loors/AUDITED.md")),
                            (
                                "template".into(),
                                json!("## Ciclo {{iteration}}\n- Judge: {{judge_reason}}\n- Resumen: {{agent_output}}\n"),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "guard".into(),
                    data: GraphNodeData {
                        kind: "loop_guard".into(),
                        title: "Loop Guard (2 ciclos)".into(),
                        config: HashMap::from([
                            ("maxIterations".into(), json!(2)),
                            (
                                "feedbackTemplate".into(),
                                json!("Cycle {{iteration}}: audit a DIFFERENT file in Source/JavaScriptCore/dfg or wasm. Previous evaluation: {{judge_reason}}"),
                            ),
                        ]),
                    },
                },
                GraphNode {
                    id: "out".into(),
                    data: GraphNodeData {
                        kind: "output".into(),
                        title: "End of audit".into(),
                        config: HashMap::from([("label".into(), json!("2 audit cycles completed"))]),
                    },
                },
            ],
            edges: vec![
                GraphEdge { id: "e1".into(), source: "in".into(), source_handle: Some("exec".into()), target: "mem_r".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "em1".into(), source: "model".into(), source_handle: Some("model_ref".into()), target: "agent".into(), target_handle: Some("model_ref".into()) },
                GraphEdge { id: "em2".into(), source: "model".into(), source_handle: Some("model_ref".into()), target: "judge".into(), target_handle: Some("model_ref".into()) },
                GraphEdge { id: "esk".into(), source: "skill".into(), source_handle: Some("skill_ref".into()), target: "agent".into(), target_handle: Some("skill_ref".into()) },
                GraphEdge { id: "e2".into(), source: "mem_r".into(), source_handle: Some("exec".into()), target: "agent".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e3".into(), source: "agent".into(), source_handle: Some("exec".into()), target: "judge".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e4".into(), source: "judge".into(), source_handle: Some("pass".into()), target: "mem_w".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e5".into(), source: "judge".into(), source_handle: Some("fail".into()), target: "guard".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e6".into(), source: "mem_w".into(), source_handle: Some("exec".into()), target: "guard".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e7".into(), source: "guard".into(), source_handle: Some("retry".into()), target: "mem_r".into(), target_handle: Some("exec".into()) },
                GraphEdge { id: "e8".into(), source: "guard".into(), source_handle: Some("exhausted".into()), target: "out".into(), target_handle: Some("exec".into()) },
            ],
        };

    let llama = LlamaCppManager::new();
    let log_file = open_run_log_file("audit-qwen38", false);
    let log_arc = Arc::new(Mutex::new(log_file));
    let log_arc_clone = log_arc.clone();

    let emitter: EventEmitter = Arc::new(move |ev| {
        write_event_to_log(&log_arc_clone, &ev);
        match &ev {
            EngineEvent::ModelState {
                loaded,
                model_name,
                context_size,
            } => {
                println!("[MODEL_STATE] loaded={loaded} name={model_name:?} ctx={context_size:?}");
            }
            EngineEvent::NodeLog {
                node_title,
                iteration,
                stream,
                text,
                ..
            } => {
                println!(
                    "[#{iteration} | {node_title} | {:?}] {}",
                    stream,
                    truncate(text, 180)
                );
            }
            EngineEvent::RunFinished {
                outcome,
                total_iterations,
                summary,
                ..
            } => {
                println!(
                    "[FINISHED] {:?} iters={total_iterations} — {summary}",
                    outcome
                );
            }
            _ => {}
        }
    });

    let outcome = execute_graph(
        "audit-qwen38".into(),
        graph,
        RuntimeBackendKind::Vulkan,
        llama.clone(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;

    llama.shutdown().await;
    println!("[AUDIT] Outcome final: {:?}", outcome);
    assert!(matches!(outcome, RunOutcomeKind::Completed));
}

#[test]
fn renders_node_outputs_and_loop_ledger_and_rescues_inline_tool_calls() {
    let mut ctx = ExecutionContext::default();
    ctx.node_outputs
        .insert("wk-auditor".into(), "Hallazgo en Foo.cpp:42".into());
    ctx.loop_ledger.push("- Cycle #1: PASS".into());
    let rendered = ctx.render_template("A={{node:wk-auditor}} | L={{loop_ledger}}");
    assert_eq!(rendered, "A=Hallazgo en Foo.cpp:42 | L=- Cycle #1: PASS");

    let rescued = parse_inline_tool_calls(
            "Voy a leerlo\n<tool_call>\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a.rs\"}}\n</tool_call>",
        );
    assert_eq!(rescued.len(), 1);
    assert_eq!(rescued[0].function.name, "read_file");
    assert!(rescued[0].function.arguments.contains("a.rs"));
}

#[tokio::test]
async fn e2e_for_each_json_validator_retry_loop_and_metrics() {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ws = std::env::temp_dir().join(format!("loors-test-loop-{ts}"));
    std::fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.to_string_lossy().to_string();

    // Worker command: emits invalid JSON (missing keys) on the first attempt for "beta",
    // then valid JSON wrapped in markdown fences for every other call.
    let worker_cmd = if cfg!(target_os = "windows") {
        "$flag = '.loors\\beta_failed'; if ('{{item}}' -eq 'beta' -and -not (Test-Path $flag)) { New-Item -ItemType Directory -Force -Path '.loors' | Out-Null; Set-Content -Path $flag -Value '1'; Write-Output '{\"item\":\"beta\"}' } else { Write-Output ('```json\n{\"item\":\"{{item}}\",\"status\":\"ok\",\"idx\":\"{{item_index}}/{{item_total}}\"}\n```') }"
    } else {
        "if [ '{{item}}' = 'beta' ] && [ ! -f .loors/beta_failed ]; then mkdir -p .loors && touch .loors/beta_failed && echo '{\"item\":\"beta\"}'; else printf '```json\\n{\"item\":\"{{item}}\",\"status\":\"ok\",\"idx\":\"{{item_index}}/{{item_total}}\"}\\n```\\n'; fi"
    };

    let gen_cmd = if cfg!(target_os = "windows") {
        "Write-Output '[\"alpha\", \"beta\", \"gamma\"]'"
    } else {
        "echo '[\"alpha\", \"beta\", \"gamma\"]'"
    };

    let graph = WorkflowGraph {
        name: "batch-json-loop-test".into(),
        nodes: vec![
            GraphNode {
                id: "in".into(),
                data: GraphNodeData {
                    kind: "task_input".into(),
                    title: "Input".into(),
                    config: HashMap::from([
                        ("workspace".into(), json!(ws_str)),
                        ("prompt".into(), json!("Process batch items")),
                        ("maxLlmCalls".into(), json!(10)),
                        ("maxRunMinutes".into(), json!(5)),
                    ]),
                },
            },
            GraphNode {
                id: "gen".into(),
                data: GraphNodeData {
                    kind: "shell".into(),
                    title: "Generate List".into(),
                    config: HashMap::from([("command".into(), json!(gen_cmd))]),
                },
            },
            GraphNode {
                id: "each".into(),
                data: GraphNodeData {
                    kind: "for_each".into(),
                    title: "For Each".into(),
                    config: HashMap::from([
                        ("itemsSource".into(), json!("{{stdout}}")),
                        ("splitMode".into(), json!("auto")),
                        ("maxItems".into(), json!(10)),
                    ]),
                },
            },
            GraphNode {
                id: "worker".into(),
                data: GraphNodeData {
                    kind: "shell".into(),
                    title: "Process Item".into(),
                    config: HashMap::from([("command".into(), json!(worker_cmd))]),
                },
            },
            GraphNode {
                id: "val".into(),
                data: GraphNodeData {
                    kind: "json_validator".into(),
                    title: "Validate JSON".into(),
                    config: HashMap::from([
                        ("sourceTemplate".into(), json!("{{stdout}}")),
                        ("expectType".into(), json!("object")),
                        ("requiredKeys".into(), json!("item, status, idx")),
                    ]),
                },
            },
            GraphNode {
                id: "guard".into(),
                data: GraphNodeData {
                    kind: "loop_guard".into(),
                    title: "Retry Guard".into(),
                    config: HashMap::from([
                        ("maxIterations".into(), json!(5)),
                        (
                            "feedbackTemplate".into(),
                            json!("Retry {{item}}: {{stderr}}"),
                        ),
                    ]),
                },
            },
            GraphNode {
                id: "mem".into(),
                data: GraphNodeData {
                    kind: "memory_file".into(),
                    title: "Save Valid JSON".into(),
                    config: HashMap::from([
                        ("mode".into(), json!("append")),
                        ("filePath".into(), json!(".loors/results.jsonl")),
                        ("template".into(), json!("{{custom_output}}")),
                    ]),
                },
            },
            GraphNode {
                id: "out".into(),
                data: GraphNodeData {
                    kind: "output".into(),
                    title: "Done".into(),
                    config: HashMap::from([("label".into(), json!("Batch complete"))]),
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
                target: "each".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e3".into(),
                source: "each".into(),
                source_handle: Some("each".into()),
                target: "worker".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e4".into(),
                source: "each".into(),
                source_handle: Some("done".into()),
                target: "out".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e5".into(),
                source: "worker".into(),
                source_handle: Some("exec".into()),
                target: "val".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e6".into(),
                source: "val".into(),
                source_handle: Some("valid".into()),
                target: "mem".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e7".into(),
                source: "val".into(),
                source_handle: Some("invalid".into()),
                target: "guard".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e8".into(),
                source: "guard".into(),
                source_handle: Some("retry".into()),
                target: "worker".into(),
                target_handle: Some("exec".into()),
            },
            GraphEdge {
                id: "e9".into(),
                source: "mem".into(),
                source_handle: Some("exec".into()),
                target: "each".into(),
                target_handle: Some("exec".into()),
            },
        ],
    };

    let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
    let ev_clone = events.clone();
    let emitter: EventEmitter = Arc::new(move |ev| {
        ev_clone.lock().unwrap().push(ev);
    });

    let outcome = execute_graph(
        "test-batch-loop".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;

    assert!(matches!(outcome, RunOutcomeKind::Completed));

    // 1. Verify all 3 items were processed and persisted as valid JSON
    let saved = std::fs::read_to_string(ws.join(".loors/results.jsonl"))
        .expect("results.jsonl should exist");
    let lines: Vec<&str> = saved.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 3, "Expected 3 validated items, got:\n{saved}");
    let parsed: Vec<Value> = lines
        .iter()
        .map(|l| serde_json::from_str::<Value>(l).expect("Each saved line must be valid JSON"))
        .collect();
    assert_eq!(parsed[0]["item"], "alpha");
    assert_eq!(parsed[0]["idx"], "1/3");
    assert_eq!(parsed[1]["item"], "beta");
    assert_eq!(parsed[1]["idx"], "2/3");
    assert_eq!(parsed[2]["item"], "gamma");
    assert_eq!(parsed[2]["idx"], "3/3");

    // 2. Verify JSON validator caught the invalid attempt and loop_guard triggered retry
    let recorded = events.lock().unwrap();
    let saw_invalid_log = recorded.iter().any(|ev| {
            matches!(ev, EngineEvent::NodeLog { node_id, text, .. } if node_id == "val" && text.contains("JSON invalid"))
        });
    assert!(
        saw_invalid_log,
        "Expected json_validator to log an invalid JSON error for beta"
    );

    // A retry reports the iteration that chose it, before the guard advances the counter.
    let retry = recorded
        .iter()
        .find_map(|event| match event {
            EngineEvent::NodeResult {
                node_id,
                iteration,
                step,
                out_port: Some(port),
                ..
            } if node_id == "guard" && port == "retry" => Some((*iteration, *step)),
            _ => None,
        })
        .expect("Expected a recorded retry decision");
    assert!(recorded.iter().any(|event| matches!(event,
        EngineEvent::NodeResult { node_id, iteration, step, .. }
            if node_id == "worker" && *iteration == retry.0 + 1 && *step > retry.1
    )));

    // 3. Verify per-node latency metrics were emitted on Success status events
    let success_durations: Vec<(String, String)> = recorded
        .iter()
        .filter_map(|ev| match ev {
            EngineEvent::NodeStatus {
                node_id,
                status: NodeStatusKind::Success,
                message: Some(msg),
                ..
            } if msg.ends_with("ms") || msg.ends_with('s') => Some((node_id.clone(), msg.clone())),
            _ => None,
        })
        .collect();
    for expected_node in ["in", "gen", "each", "worker", "val", "mem"] {
        assert!(
                success_durations.iter().any(|(id, _)| id == expected_node),
                "Expected latency metric on Success for node '{expected_node}', got: {success_durations:?}"
            );
    }

    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn failing_node_with_an_error_edge_routes_there_and_memory_path_is_templated() {
    let ws = tempfile::tempdir().unwrap();
    let ws_str = ws.path().to_string_lossy().to_string();
    let node = |id: &str, kind: &str, cfg: Vec<(&str, Value)>| GraphNode {
        id: id.into(),
        data: GraphNodeData {
            kind: kind.into(),
            title: id.into(),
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
        name: "error-route-test".into(),
        nodes: vec![
            node(
                "in",
                "task_input",
                vec![
                    ("workspace", json!(ws_str)),
                    ("prompt", json!("lote-7")),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ],
            ),
            // Leaves the workspace, so it fails with Finish(Failed) unless an error edge catches it.
            node(
                "bad",
                "memory_file",
                vec![
                    ("mode", json!("append")),
                    ("filePath", json!("../fuera.md")),
                    ("template", json!("x")),
                ],
            ),
            node(
                "ok",
                "memory_file",
                vec![
                    ("mode", json!("append")),
                    ("filePath", json!("salida-{{prompt}}.md")),
                    ("template", json!("fallo: {{stderr}}")),
                ],
            ),
            node("out", "output", vec![("label", json!("fin"))]),
        ],
        edges: vec![
            edge("e1", "in", "exec", "bad"),
            edge("e2", "bad", "error", "ok"),
            edge("e3", "ok", "exec", "out"),
        ],
    };
    let mut unhandled = graph.clone();
    unhandled
        .edges
        .retain(|edge| edge.source_handle.as_deref() != Some("error"));
    let outcome = execute_graph(
        "test-unhandled-node-error".into(),
        unhandled,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Failed), "{outcome:?}");
    assert!(!ws.path().join("salida-lote-7.md").exists());

    let outcome = execute_graph(
        "test-error-route".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
    let written = std::fs::read_to_string(ws.path().join("salida-lote-7.md")).unwrap();
    assert!(written.starts_with("fallo: "), "{written}");
    assert!(
        written.len() > "fallo: ".len(),
        "the failure message must reach {{stderr}}"
    );
}

#[tokio::test]
async fn database_node_binds_prompt_as_a_parameter_and_routes_errors() {
    let ws = tempfile::tempdir().unwrap();
    let ws_str = ws.path().to_string_lossy().to_string();
    let evil = "x'); DROP TABLE notas; --";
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
        name: "db-node-test".into(),
        nodes: vec![
            node(
                "in",
                "task_input",
                "Input",
                vec![
                    ("workspace", json!(ws_str)),
                    ("prompt", json!(evil)),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ],
            ),
            node(
                "w",
                "database",
                "Guardar",
                vec![
                    ("mode", json!("write")),
                    ("createIfMissing", json!(true)),
                    (
                        "schemaSql",
                        json!("CREATE TABLE notas (id INTEGER PRIMARY KEY, texto TEXT);"),
                    ),
                    ("query", json!("INSERT INTO notas (texto) VALUES (?)")),
                    ("paramsTemplate", json!("[\"{{prompt}}\"]")),
                ],
            ),
            node(
                "r",
                "database",
                "Leer",
                vec![("query", json!("SELECT texto FROM notas"))],
            ),
            node(
                "bad",
                "database",
                "Falla",
                vec![
                    ("path", json!(".loors/db/no-existe.sqlite")),
                    ("query", json!("SELECT 1")),
                ],
            ),
            node("out", "output", "Fin", vec![("label", json!("ok"))]),
        ],
        edges: vec![
            edge("e1", "in", "exec", "w"),
            edge("e2", "w", "ok", "r"),
            edge("e3", "r", "ok", "bad"),
            edge("e4", "bad", "error", "out"),
        ],
    };
    let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
    let ev_clone = events.clone();
    let emitter: EventEmitter = Arc::new(move |ev| ev_clone.lock().unwrap().push(ev));
    let outcome = execute_graph(
        "test-db".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");

    let ports: Vec<(String, String)> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|ev| match ev {
            EngineEvent::NodeResult {
                node_id,
                out_port: Some(p),
                ..
            } => Some((node_id.clone(), p.clone())),
            _ => None,
        })
        .collect();
    assert!(ports.contains(&("w".into(), "ok".into())), "{ports:?}");
    assert!(ports.contains(&("r".into(), "ok".into())), "{ports:?}");
    assert!(ports.contains(&("bad".into(), "error".into())), "{ports:?}");

    // The injection attempt was stored as plain text and the table survived.
    let rows = crate::db::execute(crate::db::DbRequest {
        engine: crate::db::Engine::Sqlite,
        url: String::new(),
        path: ws.path().join(".loors/db/loors.sqlite"),
        write: false,
        create_if_missing: false,
        schema_sql: String::new(),
        query: "SELECT texto FROM notas".into(),
        params: vec![],
        max_rows: 10,
        timeout: Duration::from_secs(5),
    })
    .await
    .unwrap();
    assert_eq!(rows.rows.len(), 1);
    assert_eq!(rows.rows[0]["texto"], json!(evil));
}

/// Runs only with LOORS_TEST_PG_URL set: the URL reaches the node through `${ENV}`.
#[tokio::test]
async fn database_node_postgres_url_from_env_with_typed_params() {
    if std::env::var("LOORS_TEST_PG_URL").is_err() {
        eprintln!("skipped: LOORS_TEST_PG_URL not set");
        return;
    }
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
    let common = |extra: Vec<(&'static str, Value)>| {
        let mut v = vec![
            ("engine", json!("postgres")),
            ("connectionUrl", json!("${LOORS_TEST_PG_URL}")),
        ];
        v.extend(extra);
        v
    };
    let graph = WorkflowGraph {
        name: "db-pg-env".into(),
        nodes: vec![
            node(
                "in",
                "task_input",
                "Input",
                vec![
                    ("workspace", json!(ws.path().to_string_lossy())),
                    ("prompt", json!("41")),
                    ("maxLlmCalls", json!(5)),
                    ("maxRunMinutes", json!(2)),
                ],
            ),
            node(
                "sel",
                "database",
                "Seleccionar",
                common(vec![
                    ("query", json!("SELECT $1::int + 1 AS answer")),
                    (
                        "paramsTemplate",
                        json!("[{\"type\":\"int\",\"value\":\"{{prompt}}\"}]"),
                    ),
                ]),
            ),
            node(
                "bad",
                "database",
                "Escribir en lectura",
                common(vec![("query", json!("CREATE TEMP TABLE x (a int)"))]),
            ),
            node("out", "output", "Fin", vec![("label", json!("ok"))]),
        ],
        edges: vec![
            edge("e1", "in", "exec", "sel"),
            edge("e2", "sel", "ok", "bad"),
            edge("e3", "bad", "error", "out"),
        ],
    };
    let events = Arc::new(Mutex::new(Vec::<EngineEvent>::new()));
    let ev_clone = events.clone();
    let emitter: EventEmitter = Arc::new(move |ev| ev_clone.lock().unwrap().push(ev));
    let outcome = execute_graph(
        "test-db-pg".into(),
        graph,
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
    let recorded = events.lock().unwrap();
    let logs: Vec<String> = recorded
        .iter()
        .filter_map(|ev| match ev {
            EngineEvent::NodeLog { node_id, text, .. } if node_id == "sel" => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        logs.iter()
            .any(|l| l.contains("Database (postgres): 1 row")),
        "{logs:?}"
    );
    let ports: Vec<(String, String)> = recorded
        .iter()
        .filter_map(|ev| match ev {
            EngineEvent::NodeResult {
                node_id,
                out_port: Some(p),
                ..
            } => Some((node_id.clone(), p.clone())),
            _ => None,
        })
        .collect();
    assert!(ports.contains(&("sel".into(), "ok".into())), "{ports:?}");
    assert!(ports.contains(&("bad".into(), "error".into())), "{ports:?}");
}

/// The flow that motivated the gate variables: a person approves by email, and a
/// database node in write mode records who, how, when and with which code.
#[tokio::test]
async fn database_node_logs_the_human_gate_decision() {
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
    let slot: GateSlot = Arc::new(Mutex::new(None));
    let resolver_slot = slot.clone();
    let resolver = tokio::spawn(async move {
        loop {
            let pending = resolver_slot.lock().unwrap().take();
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
fn database_params_can_be_typed_and_reject_bad_values() {
    let ctx = ExecutionContext {
        last_agent_output: "42".into(),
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
fn database_node_with_template_in_sql_is_rejected_at_validation() {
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
fn unknown_node_kind_is_rejected_before_execution() {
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
fn graph_contract_rejects_unknown_ports_and_accepts_dynamic_dispatcher_routes() {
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
async fn resume_from_node_reuses_last_run_snapshot_without_rerunning_upstream() {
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
    let outcome1 = execute_graph_with_depth(
        "resume-run-1".into(),
        make_graph(gen_cmd),
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(|_| {}),
        0,
        None,
        Some(resume_slot.clone()),
    )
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

    let outcome2 = execute_graph_with_depth(
        "resume-run-2".into(),
        make_graph("exit 1"),
        RuntimeBackendKind::Cpu,
        LlamaCppManager::new(),
        Arc::new(Mutex::new(None)),
        Arc::new(AtomicBool::new(false)),
        emitter,
        0,
        Some("val".into()),
        Some(resume_slot),
    )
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
async fn global_run_budget_timeout_stops_loop_as_exhausted() {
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
        Arc::new(Mutex::new(None)),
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
fn graph_validation_rejects_ambiguous_outputs_and_allows_shared_resources() {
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
async fn compare_documents_node_publishes_redline_output() {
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
        Arc::new(Mutex::new(None)),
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
fn a_docker_step_hides_the_command_from_the_host_shell() {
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
