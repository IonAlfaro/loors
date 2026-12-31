//! The `database` node and error edges.

use crate::engine::types::GraphEdge;
use crate::engine::types::NodeStatusKind;
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::engine::types::GraphNodeData;
use serde_json::json;

#[tokio::test]
pub(super) async fn e2e_for_each_json_validator_retry_loop_and_metrics() {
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
        Arc::default(),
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
pub(super) async fn failing_node_with_an_error_edge_routes_there_and_memory_path_is_templated() {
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
        Arc::default(),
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
        Arc::default(),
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
pub(super) async fn database_node_binds_prompt_as_a_parameter_and_routes_errors() {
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
        Arc::default(),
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
pub(super) async fn database_node_postgres_url_from_env_with_typed_params() {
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
        Arc::default(),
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
