//! Human gates, also in branches and sub-workflows, and the ports of the nodes without a model.

use super::*;
use crate::engine::executor::run_steps::within_run_deadline;
use crate::engine::types::GraphNodeData;
use crate::engine::types::NodeStatusKind;
use crate::engine::types::{GraphEdge, HumanDecision, LastOutputs};
use serde_json::json;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::Duration;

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
        let slot = OpenGates::default();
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
                        let (id, reply) = slot.lock().unwrap().drain().next().unwrap();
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
        assert!(slot.lock().unwrap().is_empty());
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
            Arc::default(),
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
    let gate = OpenGates::default();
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
            last: LastOutputs {
                exit_code,
                stderr: "fixture error".into(),
                ..Default::default()
            },
            ..ExecutionContext::default()
        };
        for expected in ports {
            let result = run_node(
                NodeCall {
                    run_id: "node-ports",
                    node,
                    graph: &graph,
                    node_map: &nodes,
                    backend: &RuntimeBackendKind::Cpu,
                    llama: &llama,
                    open_gates: &gate,
                    depth: 0,
                    cancel: &cancel,
                    emit: &emit,
                },
                &mut ctx,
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
                    assert_eq!(ctx.item.value, "uno");
                    assert_eq!((ctx.item.index, ctx.item.total), (1, 1));
                }
                ("for_each", "done") => assert!(!ctx.for_each_queues.contains_key(kind)),
                ("json_validator", "valid") => {
                    assert_eq!(
                        serde_json::from_str::<Value>(&ctx.node_outputs[kind]).unwrap(),
                        json!({"id":1})
                    );
                }
                ("json_validator", "invalid") => {
                    assert_ne!(ctx.last.stderr, "fixture error");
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
    let gate = OpenGates::default();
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
            NodeCall {
                run_id: "rules",
                node,
                graph: &graph,
                node_map: &nodes,
                backend: &RuntimeBackendKind::Cpu,
                llama: &llama,
                open_gates: &gate,
                depth: 0,
                cancel: &cancel,
                emit: &emit,
            },
            &mut ctx,
        )
        .await;
        let NodeStepOutcome::Continue(port) = result else {
            panic!("finished instead of routing")
        };
        assert_eq!(port, expected);
        assert!(
            ctx.last.custom_output.contains("\"nif\""),
            "the data stays available to a reviewer"
        );
        if expected == "invalid" {
            assert!(
                ctx.last.stderr.contains("2 check(s) failed")
                    && ctx.last.stderr.contains("NIF")
                    && ctx.last.stderr.contains("130.00"),
                "{}",
                ctx.last.stderr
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
        NodeCall {
            run_id: "rules",
            node,
            graph: &graph,
            node_map: &nodes,
            backend: &RuntimeBackendKind::Cpu,
            llama: &llama,
            open_gates: &gate,
            depth: 0,
            cancel: &cancel,
            emit: &emit,
        },
        &mut ctx,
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
        Arc::default(),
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
    let slot = OpenGates::default();
    let seen = Arc::new(Mutex::new((Vec::new(), Vec::new())));
    let emit: EventEmitter = {
        let (slot, seen) = (slot.clone(), seen.clone());
        Arc::new(move |event| match event {
            EngineEvent::HumanGateWaiting { request_id, .. } => {
                let (id, reply) = slot.lock().unwrap().drain().next().unwrap();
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
        format!("run-{}", crate::random_token::generate_random_token()),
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

/// Two attempts of a `parallel_map` that wait at the same gate at the same time. The run starts
/// in the tab `t`; what it emits is added to `events`.
fn start_two_gates(
    workspace: &std::path::Path,
    map_config: Value,
    events: &Arc<Mutex<Vec<EngineEvent>>>,
) -> EngineManager {
    use super::git_changes::{graph, node};
    let graph = graph(
        vec![
            node(
                "in",
                "task_input",
                json!({"workspace": workspace, "prompt": "go"}),
            ),
            node("map", "parallel_map", map_config),
            node(
                "gate",
                "human_gate",
                json!({"message": "Attempt {{branch_index}}", "previewTemplate": "x"}),
            ),
            node("inner", "output", json!({"label": "done"})),
            node("done", "output", json!({"label": "done"})),
        ],
        &[
            ("in", "exec", "map"),
            ("map", "each", "gate"),
            ("gate", "approved", "inner"),
            ("map", "merged", "done"),
        ],
    );
    let engine = EngineManager::default();
    let sink = events.clone();
    engine
        .start_run_in_tab(
            Some("t".into()),
            graph,
            RuntimeBackendKind::Cpu,
            None,
            move |event| sink.lock().unwrap().push(event),
        )
        .unwrap();
    engine
}

/// Waits until `found` sees what it looks for in the events of a run.
async fn once_seen<T>(
    events: &Mutex<Vec<EngineEvent>>,
    found: impl Fn(&[EngineEvent]) -> Option<T>,
) -> T {
    let seen = async {
        loop {
            if let Some(it) = found(&events.lock().unwrap()) {
                return it;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), seen)
        .await
        .unwrap_or_else(|_| panic!("not seen in {:?}", events.lock().unwrap()))
}

/// The gates announced so far, by message.
fn waiting_gates(events: &[EngineEvent]) -> HashMap<String, String> {
    let gates = events.iter().filter_map(|event| match event {
        EngineEvent::HumanGateWaiting {
            message,
            request_id,
            ..
        } => Some((message.clone(), request_id.clone())),
        _ => None,
    });
    gates.collect()
}

fn resolved_gates(events: &[EngineEvent]) -> Vec<String> {
    let gates = events.iter().filter_map(|event| match event {
        EngineEvent::HumanGateResolved { request_id, .. } => Some(request_id.clone()),
        _ => None,
    });
    gates.collect()
}

fn run_end(events: &[EngineEvent]) -> Option<RunOutcomeKind> {
    events.iter().find_map(|event| match event {
        EngineEvent::RunFinished { outcome, .. } => Some(outcome.clone()),
        _ => None,
    })
}

fn approval(request_id: &str) -> HumanDecision {
    HumanDecision {
        request_id: request_id.into(),
        approved: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn two_gates_open_at_once_are_answered_each_on_its_own() {
    let ws = tempfile::tempdir().unwrap();
    let events = Arc::default();
    let engine = start_two_gates(ws.path(), json!({"count": 2}), &events);
    let both = |seen: &[EngineEvent]| Some(waiting_gates(seen)).filter(|gates| gates.len() == 2);
    let gates = once_seen(&events, both).await;
    let (first, second) = (&gates["Attempt 1"], &gates["Attempt 2"]);

    engine
        .resolve_human_gate_for(Some("t"), approval(second))
        .unwrap();
    let answered = |seen: &[EngineEvent]| Some(resolved_gates(seen)).filter(|g| !g.is_empty());
    assert_eq!(
        once_seen(&events, answered).await,
        std::slice::from_ref(second)
    );
    let again = engine.resolve_human_gate_for(Some("t"), approval(second));
    assert!(again.is_err(), "a gate is answered once");
    engine
        .resolve_human_gate_for(Some("t"), approval(first))
        .unwrap();
    let end = once_seen(&events, run_end).await;
    assert!(matches!(end, RunOutcomeKind::Completed));
    assert_eq!(resolved_gates(&events.lock().unwrap()).len(), 2);
}

#[tokio::test]
async fn stopping_a_run_closes_every_gate_it_had_open() {
    let ws = tempfile::tempdir().unwrap();
    let events = Arc::default();
    let engine = start_two_gates(ws.path(), json!({"count": 2}), &events);
    let both = |seen: &[EngineEvent]| (waiting_gates(seen).len() == 2).then_some(());
    once_seen(&events, both).await;
    engine.stop_run_for(Some("t")).unwrap();
    let end = once_seen(&events, run_end).await;
    assert!(matches!(end, RunOutcomeKind::Cancelled));
    assert_eq!(resolved_gates(&events.lock().unwrap()).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_branch_that_runs_out_of_time_leaves_the_gates_of_the_others_open() {
    let open = OpenGates::default();
    let (other, _still_waiting) = tokio::sync::oneshot::channel();
    open.lock().unwrap().insert("other".into(), other);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let emit: EventEmitter = Arc::new(move |event| sink.lock().unwrap().push(event));
    let step = async {
        let (own, answer) = tokio::sync::oneshot::channel::<HumanDecision>();
        open.lock().unwrap().insert("own".into(), own);
        let _ = answer.await;
        NodeStepOutcome::Continue("approved".into())
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    let end = within_run_deadline(step, Some(deadline), &open, "run", &emit).await;
    assert!(matches!(
        end,
        NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, _)
    ));
    assert!(open.lock().unwrap().keys().eq(["other"]));
    assert_eq!(resolved_gates(&events.lock().unwrap()), ["own"]);
}

#[tokio::test(start_paused = true)]
async fn a_gate_left_by_a_branch_out_of_time_is_closed_in_the_history() {
    let db = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&db.path().join("loors.db")).unwrap());
    for request_id in ["own", "other"] {
        let run_id = format!("run-{request_id}");
        store.record(&EngineEvent::RunStarted {
            run_id: run_id.clone(),
            workflow_name: "branch".into(),
        });
        let gate = crate::runstore::NewGate {
            request_id: request_id.into(),
            run_id,
            node_id: "gate".into(),
            ..Default::default()
        };
        store.open_gate(&gate).unwrap();
    }
    let open = OpenGates::default();
    let (other, _still_waiting) = tokio::sync::oneshot::channel();
    open.lock().unwrap().insert("other".into(), other);
    let step = async {
        let (own, answer) = tokio::sync::oneshot::channel::<HumanDecision>();
        open.lock().unwrap().insert("own".into(), own);
        let _ = answer.await;
        NodeStepOutcome::Continue("approved".into())
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    let emit: EventEmitter = Arc::new(|_| {});
    crate::runstore::with_store(
        store.clone(),
        within_run_deadline(step, Some(deadline), &open, "run-own", &emit),
    )
    .await;
    let status = |request_id| store.get_gate(request_id).unwrap().unwrap().status;
    assert_eq!(status("own"), "closed");
    assert_eq!(status("other"), "pending");
}
