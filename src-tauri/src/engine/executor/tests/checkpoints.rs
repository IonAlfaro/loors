//! Checkpoints of a run, reading a judge's answer, and two full runs with real models.

use super::*;
use crate::engine::executor::run_log::{open_run_log_file, write_event_to_log};
use crate::engine::types::GraphEdge;
use crate::engine::types::GraphNodeData;
use crate::inference::parse_inline_tool_calls;
use crate::text::truncate;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

#[tokio::test]
pub(super) async fn a_completed_run_leaves_no_checkpoint_but_keeps_its_graph() {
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
pub(super) async fn without_a_store_the_engine_writes_nothing_and_still_runs() {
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
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;
    assert!(matches!(outcome, RunOutcomeKind::Completed), "{outcome:?}");
}

#[test]
pub(super) fn judge_json_parser_extracts_decision_and_reason() {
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
pub(super) fn strict_judge_requires_valid_pass_and_nonempty_reason() {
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
pub(super) async fn e2e_webkit_qwen36_real_run() {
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
        Arc::default(),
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
pub(super) async fn e2e_audit_qwen38_27b_full() {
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
                ..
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
        Arc::default(),
        Arc::new(AtomicBool::new(false)),
        emitter,
    )
    .await;

    llama.shutdown().await;
    println!("[AUDIT] Outcome final: {:?}", outcome);
    assert!(matches!(outcome, RunOutcomeKind::Completed));
}

#[test]
pub(super) fn renders_node_outputs_and_loop_ledger_and_rescues_inline_tool_calls() {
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
pub(super) async fn a_rehearsal_opens_no_checkpoint() {
    let db = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::runstore::RunStore::open(&db.path().join("loors.db")).unwrap());
    let graph = checkpoint_graph(
        ws.path(),
        json!({"data":{"kind":"output","title":"Done","config":{"label":"ok"}}}),
    );
    let ctx = ExecutionContext::default();
    let open = || {
        super::super::run_steps::open_run_checkpoint(
            &graph,
            "run-x",
            &ctx,
            "input",
            0,
            tokio::time::Instant::now(),
        )
    };
    let policy = crate::engine::effects::EffectPolicy::new(
        crate::engine::effects::Mode::DryRun,
        &serde_json::Map::new(),
    );
    let (real, rehearsed) = crate::runstore::with_store(store.clone(), async {
        (open(), policy.scope(async { open() }).await)
    })
    .await;
    assert!(real.is_some());
    assert!(rehearsed.is_none());
}
