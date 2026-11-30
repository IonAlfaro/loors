use super::*;
use crate::hardware::RuntimeBackendKind;
use std::time::{Duration, Instant};

const FILE: &str = "config.txt";
const BEFORE: &str = "app=loors\nmode=preview\nretries=3\n";
const AFTER: &str = "app=loors\nmode=active\nretries=3\n";
const PROMPT: &str = "Read config.txt, set only mode to active using edit_file, then read the file again to verify the change. Leave every other line untouched. Use the file tools and finish with a brief summary.";
const DISCOVERY_PROMPT: &str = "First use find_files with pattern config.txt to locate the file. Then read it, set only mode to active using edit_file, and read it again to verify the change. Leave every other line untouched. Finish with a brief summary.";

#[derive(Clone, Copy)]
enum ToolSet {
    Full,
    Reduced,
    Adaptive,
}

pub(super) struct BenchmarkConfig {
    pub(super) sessions: PathBuf,
    pub(super) reduced_tools: bool,
    pub(super) adaptive_tools: bool,
    pub(super) gpu_layers: Option<i32>,
    pub(super) project: bool,
    pub(super) reasoning_budget: Option<u32>,
}

const CHAT_FILE: &str = "src/main/resources/static/js/chat.js";
const CHAT_TEST: &str = "node --test scripts/tests/chat-history.test.mjs";
const SNAPSHOT_TEST: &str =
    "node ../check-snapshot-contract.cjs src/main/resources/static/js/chat.js";

pub(super) fn restriction(name: &str) -> String {
    if name == "run_cmd" {
        format!("Evaluation command rejected. Use an exact requested check without wrappers: {CHAT_TEST} or {SNAPSHOT_TEST}")
    } else {
        "This evaluation limits tool execution to its workspace, target file and test command."
            .into()
    }
}

impl BenchmarkConfig {
    pub(super) fn allows_tool(&self, name: &str, args: &Value) -> bool {
        if !self.project {
            return fixture_tool(name, args);
        }
        let path = args["path"].as_str().unwrap_or(".");
        let relative = Path::new(path).components().all(|component| {
            matches!(
                component,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        });
        match name {
            "edit_file" => path.replace('\\', "/") == CHAT_FILE,
            "run_cmd" => args["command"] == CHAT_TEST || args["command"] == SNAPSHOT_TEST,
            "read_file" | "find_files" | "grep_search" | "list_files" | "code_symbols"
            | "git_diff" | "set_execution_plan" | "update_todo_list" => relative,
            _ => false,
        }
    }
}

fn approved_edit(name: &str, args: &Value) -> bool {
    name == "edit_file"
        && args["path"] == FILE
        && args["old_text"] == "mode=preview"
        && args["new_text"] == "mode=active"
        && args["replace_all"].as_bool() != Some(true)
}

pub(super) fn fixture_tool(name: &str, args: &Value) -> bool {
    (name == "read_file" && args["path"] == FILE)
        || (name == "find_files" && args["pattern"] == FILE)
        || approved_edit(name, args)
}

fn verified_edit<'a>(calls: impl IntoIterator<Item = (&'a str, &'a str)>, contents: &str) -> bool {
    let mut sequence = 0;
    for (name, output) in calls {
        match (sequence, name) {
            (0, "read_file") if output.contains("mode=preview") => sequence = 1,
            (1, "edit_file") => sequence = 2,
            (2, "read_file") if output.contains("mode=active") => sequence = 3,
            _ => {}
        }
    }
    sequence == 3 && contents == AFTER
}

#[test]
fn benchmark_requires_read_edit_read_and_exact_contents() {
    let complete = [
        ("read_file", BEFORE),
        ("edit_file", ""),
        ("read_file", AFTER),
    ];
    assert!(verified_edit(complete, AFTER));
    assert!(!verified_edit(complete, BEFORE));
    assert!(!verified_edit(complete[..2].iter().copied(), AFTER));
    assert!(!verified_edit(
        [complete[0], complete[1], ("read_file", "retries=3")],
        AFTER
    ));
    assert!(!approved_edit("run_cmd", &json!({"cmd": "anything"})));
    assert!(!fixture_tool(
        "read_file",
        &json!({"path": "../config.txt"})
    ));
    assert!(!approved_edit(
        "edit_file",
        &json!({
            "path": "../config.txt", "old_text": "mode=preview", "new_text": "mode=active",
        })
    ));
}

#[derive(Default)]
struct TrialStats {
    status: Option<String>,
    summary: String,
    input_tokens: usize,
    inference_steps: usize,
    calls: Vec<AgentToolCallRecord>,
}

async fn benchmark_trial(
    model: &str,
    binary: &str,
    context: Option<u32>,
    gpu_layers: Option<i32>,
    trial: usize,
    tool_set: ToolSet,
) -> Result<Value, Box<dyn std::error::Error>> {
    let fixture = tempfile::tempdir()?;
    let workspace = fixture.path().join("workspace");
    fs::create_dir(&workspace)?;
    let target = workspace.join(FILE);
    fs::write(&target, BEFORE)?;
    let state = Arc::new(AgentChatState {
        benchmark: Some(BenchmarkConfig {
            sessions: fixture.path().join("sessions"),
            reduced_tools: matches!(tool_set, ToolSet::Reduced),
            adaptive_tools: matches!(tool_set, ToolSet::Adaptive),
            gpu_layers,
            project: false,
            reasoning_budget: None,
        }),
        ..Default::default()
    });
    let session: AgentSession = serde_json::from_value(json!({
        "id": "benchmark",
        "title": "Local model tool benchmark",
        "workspace": workspace,
        "modelPath": model,
        "permissionMode": "ask",
        "useRag": false,
        "agentLimits": {"iterations": 8, "totalInferences": 8, "recoveryAttempts": 0},
    }))?;
    let llama = LlamaCppManager::new();
    let stats = Arc::new(Mutex::new(TrialStats::default()));
    let event_stats = Arc::clone(&stats);
    let event_state = Arc::clone(&state);
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(300),
        run_agent_turn(
            &llama,
            binary.to_owned(),
            &state,
            session,
            match tool_set {
                ToolSet::Adaptive => DISCOVERY_PROMPT,
                _ => PROMPT,
            }
            .into(),
            context,
            Vec::new(),
            move |event| match event {
                AgentChatEvent::PermissionRequested {
                    request_id,
                    session_id,
                    tool_name,
                    preview,
                    ..
                } => {
                    let approved = serde_json::from_str(&preview)
                        .is_ok_and(|args| approved_edit(&tool_name, &args));
                    let _ = event_state.resolve_permission(
                        Some(&session_id),
                        PermissionDecision {
                            request_id,
                            approved,
                            always_allow_tool: false,
                        },
                    );
                }
                AgentChatEvent::QuestionRequested { session_id, request_id, .. } => {
                    let _ = event_state.resolve_question(
                        Some(&session_id),
                        QuestionDecision {
                            request_id,
                            answers: vec!["Follow the original task.".into()],
                        },
                    );
                }
                AgentChatEvent::ContextUsage { used_tokens, .. } => {
                    let mut stats = event_stats.lock().unwrap();
                    stats.input_tokens += used_tokens;
                    stats.inference_steps += 1;
                }
                AgentChatEvent::ToolFinished { call, .. } => {
                    event_stats.lock().unwrap().calls.push(call);
                }
                AgentChatEvent::TurnFinished {
                    status, summary, ..
                } => {
                    let mut stats = event_stats.lock().unwrap();
                    stats.status = Some(status);
                    stats.summary = summary;
                }
                _ => {}
            },
        ),
    )
    .await;
    let elapsed = started.elapsed();
    llama.shutdown().await;
    let contents = fs::read_to_string(target)?;
    let stats = stats.lock().unwrap();
    let successful_calls = stats.calls.iter().filter(|call| call.status == "success");
    let observations =
        successful_calls.map(|call| (call.name.as_str(), call.output_preview.as_str()));
    let discovery_succeeded = stats.calls.iter().any(|call| {
        call.status == "success"
            && call.name == "find_files"
            && call.output_preview.lines().any(|line| line.trim() == FILE)
    });
    let completed = stats.status.as_deref() == Some("completed")
        && verified_edit(observations, &contents)
        && (!matches!(tool_set, ToolSet::Adaptive) || discovery_succeeded);
    let invalid_json_calls = stats
        .calls
        .iter()
        .filter(|call| {
            !call.args_json.trim().is_empty()
                && serde_json::from_str::<Value>(&call.args_json).is_err()
        })
        .count();
    let error = match result {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(error),
        Err(_) => Some("Trial timed out after 300 seconds".to_owned()),
    };
    Ok(json!({
        "trial": trial, "model": model, "tools": match tool_set {
            ToolSet::Full => "full",
            ToolSet::Reduced => "reduced",
            ToolSet::Adaptive => "adaptive",
        },
        "discovery_succeeded": discovery_succeeded,
        "completed": completed, "status": stats.status, "elapsed_ms": elapsed.as_millis(),
        "gpu_layers_override": gpu_layers,
        "tool_calls": stats.calls.len(),
        "failed_calls": stats.calls.iter().filter(|call| call.status != "success").count(),
        "invalid_json_calls": invalid_json_calls,
        "estimated_input_tokens": stats.input_tokens, "inference_steps": stats.inference_steps,
        "summary": stats.summary, "error": error,
    }))
}

#[tokio::test]
#[ignore = "requires a local Mushimu evaluation workspace and the Qwen GGUF"]
async fn mushimu_real_agent_run() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("LOORS_REAL_EVAL_ROOT")?);
    let workspace = root.join("project");
    let model = std::env::var("LOORS_BENCH_MODEL")?;
    let gpu_layers = std::env::var("LOORS_BENCH_GPU_LAYERS")?.parse()?;
    let reasoning_effort = std::env::var("LOORS_REAL_EVAL_REASONING").ok();
    let followup = std::env::var("LOORS_REAL_EVAL_FOLLOWUP").as_deref() == Ok("1");
    let reasoning_budget = std::env::var("LOORS_REAL_EVAL_THINK_BUDGET")
        .ok()
        .map(|value| value.parse::<u32>())
        .transpose()?;
    let context = std::env::var("LOORS_BENCH_CONTEXT")
        .ok()
        .map(|value| value.parse::<u32>())
        .transpose()?
        .unwrap_or(140_000);
    let binary = crate::runtime::find_installed_binary(RuntimeBackendKind::Vulkan)
        .ok_or("llama.cpp runtime not installed")?
        .binary_path;
    let llama = LlamaCppManager::new();
    let state = Arc::new(AgentChatState {
        benchmark: Some(BenchmarkConfig {
            sessions: root.join("sessions"),
            adaptive_tools: true,
            reduced_tools: false,
            gpu_layers: Some(gpu_layers),
            project: true,
            reasoning_budget,
        }),
        ..Default::default()
    });
    let event_state = Arc::clone(&state);
    let session = serde_json::from_value(json!({
        "id": "mushimu-chat-history", "title": "Mushimu chat history regression",
        "workspace": workspace, "modelPath": model, "permissionMode": "ask",
        "useRag": false, "compactAtTokens": 95_000, "reasoningEffort": reasoning_effort,
        "agentLimits": {"iterations": 20, "totalInferences": 24, "recoveryAttempts": 1},
    }))?;
    let prompt = format!(
        "Hay una regresión intermitente en el historial de chat de Mushimu. Con el chat abierto, cuando otra persona edita o retira un mensaje, a veces la vista conserva el contenido antiguo hasta que llega un mensaje nuevo. Investiga la causa y corrígela con el menor cambio posible. Antes de editar, ejecuta `{CHAT_TEST}`. Después ejecuta la misma prueba y explica qué casos verificaste. Limita el trabajo a esta regresión y no cambies las pruebas."
    );
    let (session, prompt, log_name, session_name) = if followup {
        (
            serde_json::from_slice(&fs::read(root.join("agent-session.json"))?)?,
            format!("La prueba original está verde, pero el parche aún deja obsoletos el retiro de mensajes, las preferencias y los participantes cuando la revisión no cambia. Antes de editar, ejecuta `{SNAPSHOT_TEST}` exactamente. Corrige la clave de caché preservando todos los datos del snapshot y el ahorro de renderizado para snapshots idénticos. Tras editar, ejecuta `{SNAPSHOT_TEST}` y `{CHAT_TEST}` tal cual. No cambies las pruebas."),
            "followup-events.jsonl",
            "followup-session.json",
        )
    } else {
        (session, prompt, "agent-events.jsonl", "agent-session.json")
    };
    let log = Arc::new(Mutex::new(fs::File::create(root.join(log_name))?));
    let started = Instant::now();
    let pending_calls = Mutex::new(HashMap::<String, String>::new());
    println!("START context={context} compact=95000 gpu_layers={gpu_layers} reasoning={reasoning_effort:?} server_budget={reasoning_budget:?}");
    let result = tokio::time::timeout(
        Duration::from_secs(1_500),
        run_agent_turn(&llama, binary, &state, session, prompt, Some(context), Vec::new(), move |event| {
            use std::io::Write;
            if let Ok(mut log) = log.lock() {
                let _ = writeln!(log, "{}", json!({"ms": started.elapsed().as_millis(), "event": &event}));
            }
            match event {
                AgentChatEvent::ToolStarted { call, .. } => {
                    if tool_requires_permission(&call.name) {
                        pending_calls.lock().unwrap().insert(call.id, call.args_json);
                    }
                }
                AgentChatEvent::PermissionRequested { request_id, session_id, tool_name, call_id, preview, .. } => {
                    let arguments = pending_calls.lock().unwrap().remove(&call_id);
                    let approved = arguments.as_deref().and_then(|args| serde_json::from_str::<Value>(args).ok()).is_some_and(|args| {
                        event_state.benchmark.as_ref().unwrap().allows_tool(&tool_name, &args)
                    });
                    println!("PERMISSION {approved} {tool_name} {preview}");
                    let _ = event_state.resolve_permission(Some(&session_id), PermissionDecision {
                        request_id,
                        approved, always_allow_tool: false,
                    });
                }
                AgentChatEvent::QuestionRequested { session_id, request_id, .. } => {
                    let _ = event_state.resolve_question(Some(&session_id), QuestionDecision {
                        request_id,
                        answers: vec!["Continúa con el diagnóstico y la verificación de la regresión.".into()],
                    });
                }
                AgentChatEvent::ContextUsage { used_tokens, max_tokens, compact_at_tokens, .. } => {
                    println!("CONTEXT {used_tokens}/{max_tokens} compact={compact_at_tokens}");
                }
                AgentChatEvent::ToolFinished { call, .. } => {
                    println!("TOOL {} {} {}ms {}", call.name, call.status, call.duration_ms, truncate_chars(&call.output_preview, 330));
                }
                AgentChatEvent::TurnFinished { status, summary, .. } => println!("FINISH {status} {summary}"),
                _ => {}
            }
        }),
    ).await;
    llama.shutdown().await;
    let session = result??;
    fs::write(
        root.join(session_name),
        serde_json::to_vec_pretty(&session)?,
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a configured local model"]
async fn local_model_tool_benchmark() -> Result<(), Box<dyn std::error::Error>> {
    let model = std::env::var("LOORS_BENCH_MODEL")?;
    let adaptive = match std::env::var("LOORS_BENCH_TOOLS").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("compare") => false,
        Ok("adaptive") => true,
        _ => return Err("LOORS_BENCH_TOOLS must be compare or adaptive".into()),
    };
    let context = std::env::var("LOORS_BENCH_CONTEXT")
        .ok()
        .map(|value| value.parse::<u32>())
        .transpose()?;
    let repeats = std::env::var("LOORS_BENCH_REPEATS")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(3);
    let gpu_layers = std::env::var("LOORS_BENCH_GPU_LAYERS")
        .ok()
        .map(|value| value.parse::<i32>())
        .transpose()?;
    assert!(repeats > 0, "LOORS_BENCH_REPEATS must be positive");
    assert!(context != Some(0), "LOORS_BENCH_CONTEXT must be positive");
    assert!(
        gpu_layers.is_none_or(|layers| layers >= 0),
        "LOORS_BENCH_GPU_LAYERS must be non-negative"
    );
    let binary = if crate::inference::cloud::is_local_api_model(&model) {
        String::new()
    } else {
        assert!(
            Path::new(&model).is_file(),
            "Use an existing GGUF or an Ollama/LM Studio model ID"
        );
        crate::runtime::find_installed_binary(RuntimeBackendKind::Auto)
            .ok_or("No llama.cpp runtime installed")?
            .binary_path
    };
    let mut runs_with_requests = 0;
    let mut completed = 0;
    for trial in 0..repeats {
        let tool_sets = if adaptive {
            &[ToolSet::Adaptive][..]
        } else if trial % 2 == 0 {
            &[ToolSet::Full, ToolSet::Reduced]
        } else {
            &[ToolSet::Reduced, ToolSet::Full]
        };
        for &tool_set in tool_sets {
            let result =
                benchmark_trial(&model, &binary, context, gpu_layers, trial + 1, tool_set).await?;
            if result["inference_steps"].as_u64().unwrap_or_default() > 0
                && result["status"] != "error"
                && result["error"].is_null()
            {
                runs_with_requests += 1;
            }
            completed += usize::from(result["completed"] == true);
            println!("{result}");
        }
    }
    assert!(
        runs_with_requests > 0,
        "No trial reached a usable model response"
    );
    assert!(
        !adaptive || completed > 0,
        "No adaptive trial completed the fixture"
    );
    Ok(())
}
