use super::*;
use crate::hardware::RuntimeBackendKind;
use std::time::{Duration, Instant};

const FILE: &str = "config.txt";
const BEFORE: &str = "app=loors\nmode=preview\nretries=3\n";
const AFTER: &str = "app=loors\nmode=active\nretries=3\n";
const PROMPT: &str = "Read config.txt, set only mode to active using edit_file, then read the file again to verify the change. Leave every other line untouched. Use the file tools and finish with a brief summary.";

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
    /// Lets every tool through; the caller's permission handler is the only gate.
    pub(super) unrestricted: bool,
}

const CHAT_FILE: &str = "src/main/resources/static/js/chat.js";
const CHAT_TEST: &str = "node --test scripts/tests/chat-history.test.mjs";
const SNAPSHOT_TEST: &str =
    "node ../check-snapshot-contract.cjs src/main/resources/static/js/chat.js";

async fn run_history_acceptance(
    workspace: &Path,
    script: &str,
    args: &[&str],
    phase: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let output = tokio::time::timeout(
        Duration::from_secs(60),
        crate::host_env::host(tokio::process::Command::new("node"))
            .current_dir(workspace)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let passed = output.status.success();
    println!(
        "{}",
        json!({
            "phase": phase,
            "check": script,
            "passed": passed,
            "exit_code": output.status.code(),
            "stdout": stdout,
            "stderr": String::from_utf8_lossy(&output.stderr),
        })
    );
    if output.status.code() != Some(0) && output.status.code() != Some(1) {
        return Err(format!("Acceptance check exited unexpectedly: {}", output.status).into());
    }
    if script == CHAT_TEST && phase == "baseline" && !passed {
        let reproduced = stdout.split("\nnot ok ").skip(1).any(|failure| {
            failure.lines().next().is_some_and(|title| {
                title.contains("message edits and withdrawals at the same revision")
            }) && failure
                .lines()
                .take_while(|line| line.trim() != "...")
                .any(|line| line.trim() == "code: 'ERR_ASSERTION'")
        });
        if !reproduced {
            return Err("Chat history acceptance failed without reproducing the message edit and withdrawal assertion.".into());
        }
    }
    Ok(passed)
}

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
        if self.unrestricted {
            return true;
        }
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
            | "git_diff" | "update_todo_list" => relative,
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
            unrestricted: false,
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
            PROMPT.into(),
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
                AgentChatEvent::QuestionRequested {
                    session_id,
                    request_id,
                    ..
                } => {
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
                }
                AgentChatEvent::HarnessProgress { inferences, .. } => {
                    let mut stats = event_stats.lock().unwrap();
                    stats.inference_steps = stats.inference_steps.max(inferences);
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
    let verified = verified_edit(observations, &contents);
    let completed = stats.status.as_deref() == Some("completed") && verified;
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
        "completed": completed, "verified": verified, "status": stats.status, "elapsed_ms": elapsed.as_millis(),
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
    let history_path = workspace.join("scripts/tests/chat-history.test.mjs");
    let history_source = fs::read(&history_path)?;
    let snapshot_path = root.join("check-snapshot-contract.cjs");
    let snapshot_source = followup.then(|| fs::read(&snapshot_path)).transpose()?;
    let history_args = [
        "--test",
        "--test-reporter=tap",
        "scripts/tests/chat-history.test.mjs",
    ];
    let snapshot_args = ["../check-snapshot-contract.cjs", CHAT_FILE];
    let (regression, regression_args) = if followup {
        (SNAPSHOT_TEST, snapshot_args.as_slice())
    } else {
        (CHAT_TEST, history_args.as_slice())
    };
    if run_history_acceptance(&workspace, regression, regression_args, "baseline").await? {
        return Err("The baseline already passes. Start from a fresh workspace that reproduces the regression.".into());
    }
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
            unrestricted: false,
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
        "There is an intermittent regression in Mushimu's chat history. With the chat open, when another person edits or removes a message, the view sometimes keeps the old content until a new message arrives. Investigate the cause and fix it with the smallest possible change. Before editing, run `{CHAT_TEST}`. Afterwards run the same test and explain which cases you verified. Limit the work to this regression and do not change the tests."
    );
    let (session, prompt, log_name, session_name) = if followup {
        (
            serde_json::from_slice(&fs::read(root.join("agent-session.json"))?)?,
            format!("The original test is green, but the patch still leaves message removals, preferences and participants stale when the revision does not change. Before editing, run `{SNAPSHOT_TEST}` exactly. Fix the cache key, preserving all the snapshot's data and the rendering savings for identical snapshots. After editing, run `{SNAPSHOT_TEST}` and `{CHAT_TEST}` as they are. Do not change the tests."),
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
                        answers: vec!["Continue with the diagnosis and the verification of the regression.".into()],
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
    if fs::read(history_path)? != history_source {
        return Err("The chat history test changed during the trial.".into());
    }
    if let Some(source) = snapshot_source {
        if fs::read(snapshot_path)? != source {
            return Err("The snapshot contract test changed during the trial.".into());
        }
        if !run_history_acceptance(&workspace, SNAPSHOT_TEST, &snapshot_args, "final").await? {
            return Err("The final workspace failed the snapshot contract.".into());
        }
    }
    if !run_history_acceptance(&workspace, CHAT_TEST, &history_args, "final").await? {
        return Err("The final workspace failed chat history acceptance.".into());
    }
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
    let mut completed = HashMap::new();
    for trial in 0..repeats {
        let tool_sets = if adaptive {
            &[ToolSet::Adaptive][..]
        } else if trial % 2 == 0 {
            &[ToolSet::Full, ToolSet::Reduced, ToolSet::Adaptive]
        } else {
            &[ToolSet::Adaptive, ToolSet::Reduced, ToolSet::Full]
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
            let profile = result["tools"]
                .as_str()
                .expect("benchmark profile")
                .to_owned();
            *completed.entry(profile).or_insert(0) += usize::from(result["completed"] == true);
            println!("{result}");
        }
    }
    assert!(
        runs_with_requests > 0,
        "No trial reached a usable model response"
    );
    for (profile, successes) in completed {
        assert!(successes > 0, "No {profile} trial completed the fixture");
    }
    Ok(())
}

// Real-model trial of a build request: the agent must plan and produce the file with its
// tools in an empty workspace, not paste the program into the chat.

/// The event handler of a real build run: logs every event, answers questions, and approves
/// only what the scratch workspace can take (file tools, read-only checks, the browser).
#[cfg(test)]
fn eval_events(
    event_state: Arc<AgentChatState>,
    log: Arc<Mutex<fs::File>>,
    started: Instant,
    approve: fn(&str, &str) -> bool,
) -> impl Fn(AgentChatEvent) + Send + Sync + 'static {
    let pending_calls = Mutex::new(HashMap::<String, String>::new());
    move |event| {
        use std::io::Write;
        if let Ok(mut log) = log.lock() {
            let _ = writeln!(
                log,
                "{}",
                json!({"ms": started.elapsed().as_millis(), "event": &event})
            );
        }
        match event {
            AgentChatEvent::ToolStarted { call, .. } => {
                if matches!(call.name.as_str(), "run_cmd" | "run_bg_cmd") {
                    pending_calls
                        .lock()
                        .unwrap()
                        .insert(call.id, call.args_json);
                }
            }
            AgentChatEvent::PermissionRequested {
                request_id,
                session_id,
                tool_name,
                call_id,
                preview,
                ..
            } => {
                // The full command decides, not the preview.
                let command = pending_calls
                    .lock()
                    .unwrap()
                    .remove(&call_id)
                    .and_then(|args| serde_json::from_str::<Value>(&args).ok())
                    .and_then(|args| args["command"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                let approved = approve(&tool_name, &command);
                println!(
                    "PERMISSION {approved} {tool_name} {}",
                    truncate_chars(&preview, 120)
                );
                let _ = event_state.resolve_permission(
                    Some(&session_id),
                    PermissionDecision {
                        request_id,
                        approved,
                        always_allow_tool: false,
                    },
                );
            }
            AgentChatEvent::QuestionRequested {
                session_id,
                request_id,
                ..
            } => {
                println!("QUESTION");
                let _ = event_state.resolve_question(
                    Some(&session_id),
                    QuestionDecision {
                        request_id,
                        answers: vec!["Use your best judgment and continue.".into()],
                    },
                );
            }
            AgentChatEvent::ToolFinished { call, .. } => {
                println!(
                    "TOOL {} {} {}ms {}",
                    call.name,
                    call.status,
                    call.duration_ms,
                    truncate_chars(&call.output_preview, 200)
                );
            }
            AgentChatEvent::TurnFinished {
                status, summary, ..
            } => println!("FINISH {status} {summary}"),
            _ => {}
        }
    }
}

#[tokio::test]
#[ignore = "requires a local model; set LOORS_BENCH_MODEL and LOORS_BUILD_EVAL_ROOT"]
async fn build_task_real_agent_run() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("LOORS_BUILD_EVAL_ROOT")?);
    let workspace = root.join("project");
    fs::create_dir_all(&workspace)?;
    let model = std::env::var("LOORS_BENCH_MODEL")?;
    let gpu_layers = std::env::var("LOORS_BENCH_GPU_LAYERS")
        .ok()
        .map(|value| value.parse::<i32>())
        .transpose()?
        .unwrap_or(-2);
    let context = std::env::var("LOORS_BENCH_CONTEXT")
        .ok()
        .map(|value| value.parse::<u32>())
        .transpose()?
        .unwrap_or(65_536);
    let prompt = fs::read_to_string(root.join("prompt.txt"))?;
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
            project: false,
            reasoning_budget: None,
            unrestricted: true,
        }),
        ..Default::default()
    });
    let event_state = Arc::clone(&state);
    let session = serde_json::from_value(json!({
        "id": format!("build-eval-{}", std::process::id()), "title": "Build task", "workspace": workspace,
        "modelPath": model, "permissionMode": "ask", "useRag": false,
        "compactAtTokens": 0,
        "agentLimits": {"iterations": 40, "totalInferences": 100, "recoveryAttempts": 2},
    }))?;
    let log = Arc::new(Mutex::new(fs::File::create(root.join("events.jsonl"))?));
    let started = Instant::now();
    // With LOORS_BUILD_EVAL_PLAN=1 the request goes through Plan mode first: the plan must be
    // presented and saved for approval with nothing built, then `/approve auto` carries it out.
    let plan_first = std::env::var("LOORS_BUILD_EVAL_PLAN").is_ok_and(|value| value == "1");
    let mut session: AgentSession = session;
    let mut turns = vec![prompt.clone()];
    if plan_first {
        turns = vec![format!("/plan {prompt}"), "/approve auto".to_string()];
    }
    let mut result = Ok(Ok(session.clone()));
    for (index, turn_prompt) in turns.into_iter().enumerate() {
        println!("TURN {}", truncate_chars(&turn_prompt, 60));
        result = tokio::time::timeout(
            Duration::from_secs(
                std::env::var("LOORS_BENCH_TIMEOUT")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2_400),
            ),
            run_agent_turn(
                &llama,
                binary.clone(),
                &state,
                session.clone(),
                turn_prompt,
                Some(context),
                Vec::new(),
                eval_events(
                    Arc::clone(&event_state),
                    Arc::clone(&log),
                    started,
                    |tool, command| {
                        matches!(tool, "write_file" | "edit_file")
                        || (tool == "run_cmd" && is_readonly_node_check(command))
                        // The tool itself confines local files to the workspace.
                        || tool == "browser_action"
                    },
                ),
            ),
        )
        .await;
        match &result {
            Ok(Ok(next)) => session = next.clone(),
            _ => break,
        }
        if plan_first && index == 0 {
            let checkpoint = session.execution_checkpoint.clone().unwrap_or_default();
            let plan = checkpoint["plan"].as_str().unwrap_or_default();
            fs::write(root.join("plan.md"), plan)?;
            println!(
                "PLAN awaiting={} steps={} chars={}",
                checkpoint["awaitingApproval"],
                checkpoint["steps"].as_array().map_or(0, Vec::len),
                plan.len()
            );
            let built = fs::read_dir(&workspace)?
                .filter_map(Result::ok)
                .any(|entry| entry.file_name() != ".loors");
            if checkpoint["awaitingApproval"] != json!(true) || plan.trim().is_empty() || built {
                llama.shutdown().await;
                return Err(format!(
                    "Plan mode did not stop at a saved plan (built anything: {built})."
                )
                .into());
            }
        }
    }
    llama.shutdown().await;
    let session = result??;
    if plan_first && session.execution_checkpoint.is_some() {
        println!("NOTE the approved plan's checkpoint was kept: the run did not complete");
    }
    fs::write(
        root.join("session.json"),
        serde_json::to_vec_pretty(&session)?,
    )?;
    // Score what was built, not how the turn ended: every page must load and survive use.
    let checker = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/eval/check-page.mjs");
    let pages: Vec<PathBuf> = fs::read_dir(&workspace)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "html"))
        .collect();
    if pages.is_empty() {
        return Err("The agent produced no HTML page.".into());
    }
    let mut failures = Vec::new();
    for page in pages {
        let output = std::process::Command::new("node")
            .arg(&checker)
            .arg(&page)
            .arg(root.join("result.png"))
            .arg("--require-canvas")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
            .output()?;
        let report = String::from_utf8_lossy(&output.stdout);
        println!("PAGE {} {}", page.display(), report.trim());
        if !output.status.success() {
            failures.push(format!("{}: {}", page.display(), report.trim()));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "The built page failed in a browser: {}",
            failures.join("; ")
        )
        .into())
    }
}

/// What the task suite lets the agent run in its scratch copy: file tools, the browser, and
/// commands (which run sandboxed in the workspace) that do not reach the network, install
/// packages, escalate or touch anything outside the project.
fn suite_allows(tool: &str, command: &str) -> bool {
    const BLOCKED: &[&str] = &[
        "curl",
        "wget",
        "sudo",
        "ssh",
        "scp",
        "git push",
        "git clone",
        "pip install",
        "npm install",
        "npm i ",
        "cargo install",
        "rm -rf /",
        "~/",
        "$HOME",
        "/home/",
        "/etc/",
        "chmod 777",
        "mkfs",
        "dd if=",
        "nc ",
        "http://",
        "https://",
    ];
    match tool {
        "write_file" | "edit_file" | "delete_file" | "browser_action" => true,
        "run_cmd" | "run_bg_cmd" => {
            !command.trim().is_empty() && !BLOCKED.iter().any(|token| command.contains(token))
        }
        _ => false,
    }
}

/// Sends `steer` to the running turn once, when its first tool call finishes, as a user
/// typing while the agent works would.
fn with_steering(
    inner: impl Fn(AgentChatEvent) + Send + Sync + 'static,
    state: Arc<AgentChatState>,
    steer: Option<String>,
    steered: Arc<AtomicBool>,
) -> impl Fn(AgentChatEvent) + Send + Sync + 'static {
    move |event| {
        if let (Some(text), AgentChatEvent::ToolFinished { session_id, .. }) = (&steer, &event) {
            if !steered.swap(true, Ordering::SeqCst) {
                let accepted = state.steer_turn(session_id, "u-steer-1".into(), text.clone());
                println!("STEER {accepted:?} {}", truncate_chars(text, 80));
            }
        }
        inner(event)
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Runs the real agent on every task under `LOORS_SUITE_DIR` (or the ones `LOORS_SUITE_ONLY`
/// names, comma-separated). A task folder holds `prompt.txt` (a first line `/plan …` goes
/// through Plan mode and is then approved with `/approve auto`), an optional `seed/` project,
/// and `check.sh`, run as `check.sh <project> <reply.md>` after the agent finishes, with
/// hidden checks the agent never saw. Results go to `LOORS_SUITE_OUT`.
#[tokio::test]
#[ignore = "runs a real model; set LOORS_BENCH_MODEL, LOORS_SUITE_DIR and LOORS_SUITE_OUT"]
async fn task_suite_real_agent_run() -> Result<(), Box<dyn std::error::Error>> {
    let suite = PathBuf::from(std::env::var("LOORS_SUITE_DIR")?);
    let out = PathBuf::from(std::env::var("LOORS_SUITE_OUT")?);
    let model = std::env::var("LOORS_BENCH_MODEL")?;
    let only: Vec<String> = std::env::var("LOORS_SUITE_ONLY")
        .map(|value| value.split(',').map(|s| s.trim().to_owned()).collect())
        .unwrap_or_default();
    let binary = crate::runtime::find_installed_binary(RuntimeBackendKind::Vulkan)
        .ok_or("llama.cpp runtime not installed")?
        .binary_path;
    let mut tasks: Vec<PathBuf> = fs::read_dir(&suite)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("prompt.txt").is_file())
        .filter(|path| only.is_empty() || only.iter().any(|name| path.ends_with(name)))
        .collect();
    tasks.sort();
    let llama = LlamaCppManager::new();
    let mut summary = Vec::new();
    for task in tasks {
        let name = task
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let root = out.join(&name);
        let _ = fs::remove_dir_all(&root);
        let workspace = root.join("project");
        fs::create_dir_all(&workspace)?;
        if task.join("seed").is_dir() {
            copy_tree(&task.join("seed"), &workspace)?;
        }
        let prompt = fs::read_to_string(task.join("prompt.txt"))?
            .trim()
            .to_owned();
        let mut turns = vec![prompt.clone()];
        if prompt.starts_with("/plan ") {
            turns.push("/approve auto".into());
        }
        let state = Arc::new(AgentChatState {
            benchmark: Some(BenchmarkConfig {
                sessions: root.join("sessions"),
                adaptive_tools: true,
                reduced_tools: false,
                gpu_layers: None,
                project: false,
                reasoning_budget: None,
                unrestricted: true,
            }),
            ..Default::default()
        });
        let mut session: AgentSession = serde_json::from_value(json!({
            "id": format!("suite-{name}-{}", std::process::id()), "title": name, "workspace": workspace,
            "modelPath": model, "permissionMode": "ask", "useRag": false, "compactAtTokens": 0,
            "agentLimits": {"iterations": 40, "totalInferences": 100, "recoveryAttempts": 2},
        }))?;
        let log = Arc::new(Mutex::new(fs::File::create(root.join("events.jsonl"))?));
        // `steer.txt`: what the user tells the agent while it works, after its first tool.
        let steer = fs::read_to_string(task.join("steer.txt"))
            .ok()
            .map(|text| text.trim().to_owned());
        let steered = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let mut outcome = String::from("none");
        let mut plan_ok = true;
        for (index, turn) in turns.into_iter().enumerate() {
            println!("SUITE {name} TURN {}", truncate_chars(&turn, 70));
            let result = tokio::time::timeout(
                Duration::from_secs(1_200),
                run_agent_turn(
                    &llama,
                    binary.clone(),
                    &state,
                    session.clone(),
                    turn,
                    None,
                    Vec::new(),
                    with_steering(
                        eval_events(Arc::clone(&state), Arc::clone(&log), started, suite_allows),
                        Arc::clone(&state),
                        steer.clone(),
                        Arc::clone(&steered),
                    ),
                ),
            )
            .await;
            match result {
                Ok(Ok(next)) => session = next,
                Ok(Err(error)) => {
                    outcome = format!("error: {}", truncate_chars(&error, 160));
                    break;
                }
                Err(_) => {
                    outcome = "timeout".into();
                    break;
                }
            }
            if index == 0 && prompt.starts_with("/plan ") {
                plan_ok = session
                    .execution_checkpoint
                    .as_ref()
                    .is_some_and(|c| c["awaitingApproval"] == json!(true));
            }
        }
        let events = fs::read_to_string(root.join("events.jsonl")).unwrap_or_default();
        if let Some(line) = events
            .lines()
            .rev()
            .find(|line| line.contains("\"turn_finished\"") || line.contains("TurnFinished"))
        {
            let value: Value = serde_json::from_str(line).unwrap_or_default();
            let event = &value["event"];
            outcome = format!(
                "{} {}",
                event["status"].as_str().unwrap_or("?"),
                truncate_chars(event["summary"].as_str().unwrap_or(""), 100)
            );
        }
        let reply: String = session
            .messages
            .iter()
            .rev()
            .take_while(|m| m.role != "user")
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        fs::write(root.join("reply.md"), &reply)?;
        fs::write(
            root.join("session.json"),
            serde_json::to_vec_pretty(&session)?,
        )?;
        let tools = session.messages.iter().flat_map(|m| &m.tool_calls).count();
        let check = std::process::Command::new("bash")
            .arg(task.join("check.sh"))
            .arg(&workspace)
            .arg(root.join("reply.md"))
            .current_dir(&task)
            .output()?;
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&check.stdout),
            String::from_utf8_lossy(&check.stderr)
        );
        fs::write(root.join("check.txt"), &report)?;
        let passed = check.status.success() && plan_ok;
        let line = format!(
            "SUITE {name} {} {}s tools={tools} outcome=[{outcome}] plan_ok={plan_ok} check=[{}]",
            if passed { "PASS" } else { "FAIL" },
            started.elapsed().as_secs(),
            truncate_chars(report.trim().lines().last().unwrap_or(""), 160)
        );
        println!("{line}");
        summary.push((passed, line));
    }
    llama.shutdown().await;
    let passed = summary.iter().filter(|(ok, _)| *ok).count();
    let text = summary
        .iter()
        .map(|(_, line)| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        out.join("summary.txt"),
        format!("{text}\n{passed}/{} passed\n", summary.len()),
    )?;
    println!("SUITE RESULT {passed}/{}", summary.len());
    if passed == summary.len() {
        Ok(())
    } else {
        Err(format!("{passed}/{} tasks passed", summary.len()).into())
    }
}

/// A command line made only of read-only checks: `node`/`python3` that only read and parse,
/// plus `head`/`tail`/`grep`/`wc`/`cat`/`sed`/`awk` filters, joined by `&&` or `|`, with output
/// optionally sent to a plain file in the workspace or merged with `2>&1`. Nothing that deletes,
/// spawns, writes outside the workspace or reaches the network.
fn check_flat(command: &str) -> bool {
    const DANGEROUS: &[&str] = &[
        "child_process",
        "execSync",
        "spawn",
        "writeFile",
        "appendFile",
        "createWriteStream",
        "unlink",
        "rmSync",
        "rmdir",
        "rename",
        "mkdir",
        "copyFile",
        "symlink",
        "fetch(",
        "require('net')",
        "require(\"net\")",
        "require('http",
        "require(\"http",
        "require('dgram",
        "process.kill",
        "eval(",
        "import(",
        "os.system",
        "os.remove",
        "os.rename",
        "os.popen",
        "subprocess",
        "shutil",
        "socket",
        "urllib",
        "requests",
        "write_text",
        "write_bytes",
        "touch(",
        "rmtree",
        "__import__",
        "exec(",
        "'w'",
        "\"w\"",
        "'a'",
        "\"a\"",
        "'wb'",
        "\"wb\"",
        "mode=",
        "system(",
        "getline",
        "--in-place",
        "$(",
        "`",
        "http.server",
        "createServer",
        "listen(",
        " -m ",
    ];
    const BINARIES: &[&str] = &[
        "node", "python3", "head", "tail", "grep", "wc", "cat", "sed", "awk",
    ];
    // Split into segments at top-level `&&` and `|`, keeping quoted text inside its segment.
    let mut segments = vec![String::new()];
    let mut quote = None;
    let chars: Vec<char> = command.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                }
                segments.last_mut().unwrap().push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                segments.last_mut().unwrap().push(ch);
            }
            None if ch == '&' && chars.get(index + 1) == Some(&'&') => {
                segments.push(String::new());
                index += 1;
            }
            None if ch == '|' && chars.get(index + 1) != Some(&'|') => segments.push(String::new()),
            None => segments.last_mut().unwrap().push(ch),
        }
        index += 1;
    }
    if quote.is_some() || DANGEROUS.iter().any(|token| command.contains(token)) {
        return false;
    }
    segments.iter().all(|segment| {
        // Only what the shell sees: quoted spans removed.
        let mut outside = String::new();
        let mut open = None;
        for ch in segment.chars() {
            match open {
                Some(q) if ch == q => open = None,
                Some(_) => {}
                None if ch == '"' || ch == '\'' => open = Some(ch),
                None => outside.push(ch),
            }
        }
        let outside = outside.replace("2>&1", "");
        let mut words = outside.split_whitespace();
        let Some(binary) = words.next() else {
            return false;
        };
        let sed_in_place = binary == "sed" && outside.contains(" -i");
        let mut ok = BINARIES.contains(&binary) && !sed_in_place;
        // Redirects to or from a bare file name in the workspace (`> out.mjs`, `< page.html`).
        let args: Vec<&str> = words.collect();
        let plain = |name: &str| {
            !name.is_empty()
                && !name.starts_with('.')
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        };
        let mut kept = Vec::new();
        let mut index = 0;
        while index < args.len() {
            let word = args[index];
            if let Some(operator) = ["<", ">"].into_iter().find(|op| word.starts_with(op)) {
                let (target, step) = if word == operator {
                    (args.get(index + 1).copied().unwrap_or(""), 2)
                } else {
                    (&word[1..], 1)
                };
                ok &= plain(target);
                index += step;
            } else {
                kept.push(word);
                index += 1;
            }
        }
        let args = &kept;
        ok && !args
            .iter()
            .any(|word| word.contains(['&', ';', '|', '>', '<', '$', '`']))
    })
}

/// Accepts `<( ... )` process substitutions whose content is itself a read-only check, by
/// validating the inner command and replacing the substitution with a plain file name.
fn is_readonly_node_check(command: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let mut flat = String::new();
    let mut quote = None;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                }
                flat.push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                flat.push(ch);
            }
            None if ch == '<' && chars.get(index + 1) == Some(&'(') => {
                let (mut depth, mut inner_quote, mut end) = (0usize, None, None);
                for (offset, &c) in chars[index + 1..].iter().enumerate() {
                    match inner_quote {
                        Some(open) if c == open => inner_quote = None,
                        Some(_) => {}
                        None if c == '"' || c == '\'' => inner_quote = Some(c),
                        None if c == '(' => depth += 1,
                        None if c == ')' => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(index + 1 + offset);
                                break;
                            }
                        }
                        None => {}
                    }
                }
                let Some(end) = end else { return false };
                let inner: String = chars[index + 2..end].iter().collect();
                if !check_flat(&inner) {
                    return false;
                }
                flat.push_str("procsub");
                index = end;
            }
            None => flat.push(ch),
        }
        index += 1;
    }
    check_flat(&flat)
}

#[test]
fn readonly_node_check_rule() {
    assert!(is_readonly_node_check("node --check inline.mjs"));
    assert!(is_readonly_node_check(
        "node -e \"const fs=require('fs'); const h=fs.readFileSync('index.html','utf8'); new Function(h); console.log('ok')\""
    ));
    assert!(!is_readonly_node_check(
        "node -e \"require('child_process').execSync('id')\""
    ));
    assert!(!is_readonly_node_check(
        "node -e \"require('fs').writeFileSync('a','b')\""
    ));
    assert!(!is_readonly_node_check("node --check a.js && rm -rf ."));
    assert!(!is_readonly_node_check("node --check a.js; rm -rf ."));
    assert!(!is_readonly_node_check("node --check $(rm -rf .)"));
    assert!(!is_readonly_node_check("rm -rf ."));
    assert!(!is_readonly_node_check("python3 -m http.server 8000"));
    assert!(is_readonly_node_check("node --check a.mjs 2>&1 | head -30"));
    assert!(is_readonly_node_check("sed -n '/<script>/,/<\\/script>/p' a.html | sed '1d;$d' > check.mjs && node --check check.mjs"));
    assert!(is_readonly_node_check(
        "node --input-type=module --check < page.mjs"
    ));
    assert!(is_readonly_node_check("node --check --input-type=module < <(sed -n '/<script>/,/<\\/script>/p' index.html | sed '1d;$d')"));
    assert!(is_readonly_node_check("node --check < <(cat a.html)"));
    assert!(!is_readonly_node_check("node --check < <(rm -rf .)"));
    assert!(!is_readonly_node_check(
        "node --check < <(cat a.html; rm x)"
    ));
    assert!(!is_readonly_node_check("node --check < /etc/passwd"));
    assert!(!is_readonly_node_check("sed -n 'p' a.html > /tmp/x.js"));
    assert!(!is_readonly_node_check("sed -n 'p' a.html > ../x.js"));
    assert!(!is_readonly_node_check("sed -i 's/a/b/' a.html"));
    assert!(!is_readonly_node_check("cat a.html | sh"));
    assert!(!is_readonly_node_check("node a.js; rm -rf ."));
    assert!(is_readonly_node_check(
        "node -e \"const m=require('fs').readFileSync('a.html','utf8'); try{ new Function(m) }catch(e){ console.error(e.message); process.exit(1); }\""
    ));
    assert!(is_readonly_node_check(
        "python3 -c \"import re\\nhtml = open('a.html').read()\\nprint(len(re.findall('x', html)))\""
    ));
    assert!(is_readonly_node_check("python3 -c \"from pathlib import Path; s=Path('index.html').read_text(); assert s.startswith('<!DOCTYPE html>'); print(len(s))\""));
    assert!(!is_readonly_node_check(
        "python3 -c \"from pathlib import Path; Path('a.txt').write_text('x')\""
    ));
    assert!(!is_readonly_node_check(
        "python3 -c \"import os; os.system('id')\""
    ));
    assert!(!is_readonly_node_check(
        "python3 -c \"open('a','w').write('x')\""
    ));
}
