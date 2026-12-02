use loors_lib::headless::{
    dispatch_rpc, generate_random_token, inference_usage_snapshot, shutdown_signal, HeadlessState,
};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot};

pub const HELP: &str = "Usage: loors-cli agent [OPTIONS] <prompt>

OPTIONS:
  -w, --workspace <dir>         Workspace directory (default: current directory)
      --worktree                Start in a detached git worktree from HEAD
  -m, --model <path|cloud::...> Model GGUF path or cloud URI (or LOORS_MODEL env)
  -b, --backend <auto|cuda|vulkan|rocm|metal|cpu>
  -c, --context <tokens>        Requested context in tokens per local agent slot
  -p, --permission-mode <read_only|ask|auto_review|full_auto>
                                Tool execution policy (default: ask)
      --reasoning <off|low|medium|high>
                                Reasoning effort level
  -s, --session <id>            Resume an existing saved agent session by ID
      --max-iterations <n>      Max tool-loop iterations for this turn (1..=200)
      --max-inferences <n>      Max total LLM calls for this turn (1..=1000)
      --timeout <secs>          Max wall-clock seconds for this turn (exit code 2)
      --jsonl                   Stream structured JSONL events to stdout
  -q, --quiet                   Suppress stderr progress; print only assistant output

Tool approvals in 'ask' mode prompt on stdin with [y/a/N] (a = always allow tool).
--worktree keeps the created worktree under the Loors data dir for desktop review.";

#[derive(Debug, Clone)]
struct Options {
    workspace: PathBuf,
    workspace_explicit: bool,
    worktree: bool,
    model: String,
    model_explicit: bool,
    backend: String,
    context: Option<u32>,
    permission_mode: String,
    permission_explicit: bool,
    reasoning: Option<String>,
    session_id: Option<String>,
    max_iterations: Option<usize>,
    max_inferences: Option<usize>,
    timeout_secs: Option<u64>,
    jsonl: bool,
    quiet: bool,
    prompt: String,
}

fn expand_equals_flags(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    let mut after_double_dash = false;
    for arg in raw {
        if after_double_dash {
            out.push(arg.clone());
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.clone());
            continue;
        }
        if arg.starts_with("--") {
            if let Some((flag, val)) = arg.split_once('=') {
                out.push(flag.to_string());
                out.push(val.to_string());
                continue;
            }
        }
        out.push(arg.clone());
    }
    out
}

impl Options {
    fn parse(raw_args: &[String]) -> Result<Self, String> {
        let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
        let expanded = expand_equals_flags(raw_args);
        let mut workspace = cwd.clone();
        let mut workspace_explicit = false;
        let mut worktree = false;
        let mut model = std::env::var("LOORS_MODEL").unwrap_or_default();
        let mut model_explicit = false;
        let mut backend = "auto".to_string();
        let mut context = None;
        let mut permission_mode = "ask".to_string();
        let mut permission_explicit = false;
        let mut reasoning = None;
        let mut session_id = None;
        let mut max_iterations = None;
        let mut max_inferences = None;
        let mut timeout_secs = None;
        let mut jsonl = false;
        let mut quiet = false;
        let mut prompt = None;

        let mut args = expanded.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--worktree" => worktree = true,
                "--jsonl" | "--json" => jsonl = true,
                "--quiet" | "-q" => quiet = true,
                "--workspace" | "-w" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    workspace = cwd.join(value);
                    workspace_explicit = true;
                }
                "--model" | "-m" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    model = value.clone();
                    model_explicit = true;
                }
                "--backend" | "-b" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    let normalized = value.trim().to_ascii_lowercase();
                    if !matches!(
                        normalized.as_str(),
                        "auto" | "cuda" | "vulkan" | "rocm" | "metal" | "cpu"
                    ) {
                        return Err(format!("Unknown backend '{value}'"));
                    }
                    backend = normalized;
                }
                "--context" | "-c" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    context = Some(
                        value
                            .parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or("--context requires a positive number of tokens")?,
                    );
                }
                "--permission-mode" | "-p" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    let normalized = value.trim().to_ascii_lowercase();
                    if !matches!(
                        normalized.as_str(),
                        "read_only" | "ask" | "auto_review" | "full_auto"
                    ) {
                        return Err(format!(
                            "Unknown permission mode '{value}' (expected read_only, ask, auto_review, or full_auto)"
                        ));
                    }
                    permission_mode = normalized;
                    permission_explicit = true;
                }
                "--reasoning" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    let normalized = value.trim().to_ascii_lowercase();
                    if !matches!(normalized.as_str(), "off" | "low" | "medium" | "high") {
                        return Err(format!(
                            "Unknown reasoning effort '{value}' (expected off, low, medium, or high)"
                        ));
                    }
                    reasoning = Some(normalized);
                }
                "--session" | "-s" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    let trimmed = value.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 128
                        || !trimmed
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    {
                        return Err(format!("Invalid session ID '{value}'"));
                    }
                    session_id = Some(trimmed.to_string());
                }
                "--max-iterations" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    max_iterations = Some(
                        value
                            .parse::<usize>()
                            .ok()
                            .filter(|&n| (1..=200).contains(&n))
                            .ok_or("--max-iterations requires an integer between 1 and 200")?,
                    );
                }
                "--max-inferences" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    max_inferences = Some(
                        value
                            .parse::<usize>()
                            .ok()
                            .filter(|&n| (1..=1000).contains(&n))
                            .ok_or("--max-inferences requires an integer between 1 and 1000")?,
                    );
                }
                "--timeout" => {
                    let value = args
                        .next()
                        .ok_or_else(|| format!("Missing value for {arg}"))?;
                    timeout_secs = Some(
                        value
                            .parse::<u64>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or("--timeout requires a positive number of seconds")?,
                    );
                }
                "--" => {
                    let value = args
                        .next()
                        .ok_or("Missing prompt after '--'")?;
                    if prompt.is_some() || args.len() > 0 {
                        return Err("Pass exactly one quoted prompt".into());
                    }
                    prompt = Some(value.clone());
                }
                option if option.starts_with('-') => {
                    return Err(format!("Unknown option '{option}'"));
                }
                _ if prompt.is_none() => prompt = Some(arg.clone()),
                _ => return Err("Pass exactly one quoted prompt".into()),
            }
        }

        let prompt = prompt
            .filter(|s| !s.trim().is_empty())
            .ok_or("A prompt is required")?;

        if session_id.is_some() && worktree {
            return Err("--worktree cannot be combined with --session".into());
        }

        if session_id.is_none() || model_explicit {
            if model.trim().is_empty() {
                return Err(
                    "Select a model with --model or LOORS_MODEL. See loors-cli models.".into(),
                );
            }
            if !model.starts_with("cloud::") {
                let path = cwd.join(&model);
                if !path.is_file() {
                    return Err(format!("Model file not found: {}", path.display()));
                }
                model = path
                    .to_str()
                    .ok_or("Model path must be valid UTF-8")?
                    .to_string();
            }
        }

        if (session_id.is_none() || workspace_explicit) && !workspace.is_dir() {
            return Err(format!(
                "Workspace directory not found: {}",
                workspace.display()
            ));
        }

        Ok(Self {
            workspace,
            workspace_explicit,
            worktree,
            model,
            model_explicit,
            backend,
            context,
            permission_mode,
            permission_explicit,
            reasoning,
            session_id,
            max_iterations,
            max_inferences,
            timeout_secs,
            jsonl,
            quiet,
            prompt,
        })
    }
}

fn data_dir() -> Result<PathBuf, String> {
    if let Some(custom) = std::env::var_os("LOORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(custom));
    }
    dirs::data_local_dir()
        .map(|d| d.join("loors"))
        .ok_or_else(|| "Could not locate the local app data directory".to_string())
}

async fn create_worktree(source: &Path, destination: &Path) -> Result<(), String> {
    let parent = destination.parent().ok_or("Worktree parent missing")?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| err.to_string())?;
    let result = tokio::process::Command::new("git")
        .current_dir(source)
        .args(["worktree", "add", "--detach", "--"])
        .arg(destination)
        .arg("HEAD")
        .output()
        .await
        .map_err(|err| format!("Could not start git: {err}"))?;
    if !result.status.success() {
        return Err(format!(
            "Could not create worktree: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(())
}

async fn answer(prompt: String) -> String {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        eprint!("{prompt}");
        let _ = io::stderr().flush();
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        let _ = tx.send(line);
    });
    rx.await.unwrap_or_default()
}

fn print_token(event: &Value) {
    if event["is_thinking"] == false {
        if let Some(token) = event["token"].as_str() {
            print!("{token}");
            let _ = io::stdout().flush();
        }
    }
}

fn status_from_turn_finished(event: &Value) -> Result<i32, String> {
    match event["status"].as_str() {
        Some("completed") => Ok(0),
        Some("cancelled") => Ok(130),
        _ => Err(event["summary"]
            .as_str()
            .unwrap_or("Agent failed")
            .to_string()),
    }
}

fn apply_agent_limits(
    session: &mut Value,
    max_iterations: Option<usize>,
    max_inferences: Option<usize>,
) {
    if max_iterations.is_none() && max_inferences.is_none() {
        return;
    }
    let Some(obj) = session.as_object_mut() else {
        return;
    };
    let limits_entry = obj
        .entry("agentLimits".to_string())
        .or_insert_with(|| json!({}));
    if !limits_entry.is_object() {
        *limits_entry = json!({});
    }
    if let Some(limits) = limits_entry.as_object_mut() {
        if let Some(iters) = max_iterations {
            limits.insert("iterations".into(), json!(iters));
        }
        if let Some(infs) = max_inferences {
            limits.insert("totalInferences".into(), json!(infs));
        }
    }
}

pub async fn run(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    let state = HeadlessState::new_local();
    let usage_before = inference_usage_snapshot();

    let (id, mut session_json) = if let Some(ref existing_id) = options.session_id {
        let mut loaded = dispatch_rpc(
            state.clone(),
            "load_agent_session",
            json!({ "id": existing_id }),
        )
        .await
        .map_err(|err| format!("Could not load session '{existing_id}': {err}"))?;
        if let Some(obj) = loaded.as_object_mut() {
            if options.workspace_explicit {
                let ws = options
                    .workspace
                    .to_str()
                    .ok_or("Workspace path must be valid UTF-8")?;
                obj.insert("workspace".into(), json!(ws));
            }
            if options.model_explicit {
                obj.insert("modelPath".into(), json!(options.model));
            }
            if options.permission_explicit {
                obj.insert("permissionMode".into(), json!(options.permission_mode));
            }
            if let Some(ref reasoning) = options.reasoning {
                obj.insert("reasoningEffort".into(), json!(reasoning));
            }
        }
        let ws = loaded["workspace"].as_str().unwrap_or("");
        if !Path::new(ws).is_dir() {
            return Err(format!("Session workspace directory not found: {ws}"));
        }
        if !options.jsonl && !options.quiet {
            eprintln!(
                "Resuming session: {} ({existing_id})\nWorkspace: {ws}",
                loaded["title"].as_str().unwrap_or("CLI agent")
            );
        }
        (existing_id.clone(), loaded)
    } else {
        let id = generate_random_token();
        let title: String = options
            .prompt
            .lines()
            .next()
            .unwrap_or("CLI agent")
            .chars()
            .take(80)
            .collect();
        let workspace = if options.worktree {
            let path = data_dir()?.join("worktrees").join(&id);
            create_worktree(&options.workspace, &path).await?;
            path
        } else {
            options.workspace.clone()
        };
        let workspace = workspace
            .to_str()
            .ok_or("Workspace path must be valid UTF-8")?;
        if !options.jsonl && !options.quiet {
            eprintln!("Session: {title} ({id})\nWorkspace: {workspace}");
        }
        let mut session = json!({
            "id": id,
            "title": title,
            "workspace": workspace,
            "modelPath": options.model,
            "permissionMode": options.permission_mode,
        });
        if let (Some(reasoning), Some(obj)) = (&options.reasoning, session.as_object_mut()) {
            obj.insert("reasoningEffort".into(), json!(reasoning));
        }
        (id, session)
    };
    apply_agent_limits(
        &mut session_json,
        options.max_iterations,
        options.max_inferences,
    );

    let turn_id = generate_random_token();
    let rpc_args = json!({
        "session": session_json,
        "userPrompt": options.prompt,
        "backend": options.backend,
        "slotContext": options.context,
        "turnId": turn_id,
    });

    let mut events = state.events_tx.subscribe();
    let captured_finish: Arc<Mutex<Option<Result<i32, String>>>> = Arc::new(Mutex::new(None));
    let captured_finish_cb = captured_finish.clone();
    let turn = dispatch_rpc(state.clone(), "run_agent_turn", rpc_args);
    tokio::pin!(turn);

    let jsonl = options.jsonl;
    let quiet = options.quiet;
    let timeout_fut = async {
        match options.timeout_secs {
            Some(secs) => tokio::time::sleep(Duration::from_secs(secs)).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(timeout_fut);

    let result = {
        let interaction = async {
            loop {
                match events.recv().await {
                    Ok((channel, event)) => {
                        if jsonl && channel == "loors://agent-chat-event" {
                            if let Ok(line) = serde_json::to_string(&event) {
                                println!("{line}");
                            }
                        }
                        if channel == "loors://model-load-progress"
                            && event["stage"] == "ready"
                            && !jsonl
                            && !quiet
                        {
                            eprintln!("Model ready.");
                        }
                        if channel != "loors://agent-chat-event" {
                            continue;
                        }
                        let decision = match event["type"].as_str() {
                            Some("token") => {
                                if !jsonl {
                                    print_token(&event);
                                }
                                continue;
                            }
                            Some("tool_started") => {
                                if !jsonl && !quiet {
                                    let name = event["call"]["name"].as_str().unwrap_or("tool");
                                    eprintln!("\n[tool] {name} ...");
                                }
                                continue;
                            }
                            Some("tool_finished") => {
                                if !jsonl && !quiet {
                                    let name = event["call"]["name"].as_str().unwrap_or("tool");
                                    let status = event["call"]["status"].as_str().unwrap_or("done");
                                    let ms = event["call"]["durationMs"].as_u64().unwrap_or(0);
                                    eprintln!("[tool] {name} ({status}, {ms}ms)");
                                }
                                continue;
                            }
                            Some("turn_finished") => {
                                if let Ok(mut guard) = captured_finish_cb.lock() {
                                    *guard = Some(status_from_turn_finished(&event));
                                }
                                continue;
                            }
                            Some("permission_requested") => {
                                let tool = event["tool_name"].as_str().unwrap_or_default();
                                let preview = event["preview"].as_str().unwrap_or_default();
                                let response = answer(format!(
                                    "\n{tool} {preview}\nAllow? [y(es)/a(lways)/N] "
                                ))
                                .await;
                                let trimmed = response.trim().to_ascii_lowercase();
                                let always = matches!(trimmed.as_str(), "a" | "always");
                                let approved = always || matches!(trimmed.as_str(), "y" | "yes");
                                (
                                    "resolve_agent_permission",
                                    json!({
                                        "approved": approved,
                                        "alwaysAllowTool": always,
                                        "requestId": event["request_id"],
                                    }),
                                )
                            }
                            Some("question_requested") => {
                                let question = event["question"].as_str().unwrap_or_default();
                                let response = answer(format!(
                                    "\n{question}\nOptions: {}\n> ",
                                    event["options"]
                                ))
                                .await;
                                let answers: Vec<_> = response
                                    .trim()
                                    .lines()
                                    .filter(|s| !s.is_empty())
                                    .collect();
                                (
                                    "resolve_agent_question",
                                    json!({
                                        "requestId": event["request_id"],
                                        "answers": answers,
                                    }),
                                )
                            }
                            _ => continue,
                        };
                        dispatch_rpc(
                            state.clone(),
                            decision.0,
                            json!({"sessionId": id, "decision": decision.1}),
                        )
                        .await?;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err::<(), String>(
                            "Lost connection to the agent event stream".into(),
                        );
                    }
                }
            }
        };
        tokio::pin!(interaction);
        tokio::select! {
            biased;
            res = &mut interaction => {
                state.agent.stop_turn(Some(&id));
                let _ = (&mut turn).await;
                res.map(|_| 1)
            }
            res = &mut turn => res.map(|_| 0),
            _ = &mut timeout_fut => {
                if !jsonl {
                    eprintln!("\n[loors-cli] Turn timeout reached — cancelling...");
                }
                state.agent.stop_turn(Some(&id));
                let _ = tokio::time::timeout(Duration::from_secs(5), &mut turn).await;
                Ok(2)
            }
            _ = shutdown_signal() => {
                state.agent.stop_turn(Some(&id));
                let _ = tokio::time::timeout(Duration::from_secs(5), &mut turn).await;
                Ok(130)
            }
        }
    };

    state.shutdown_agent_runtime().await;
    let captured = captured_finish.lock().ok().and_then(|mut g| g.take());
    let status = finish_turn(result, captured, &mut events, jsonl);
    let usage = inference_usage_snapshot().delta(usage_before);
    if jsonl {
        println!(
            "{}",
            json!({
                "type": "run_usage",
                "calls": usage.calls,
                "promptTokens": usage.prompt_tokens,
                "completionTokens": usage.completion_tokens,
                "estimatedCostUsd": usage.estimated_cost_usd(),
            })
        );
    } else {
        println!();
        if !quiet && usage.calls > 0 {
            eprintln!(
                "[loors-cli] Usage: {} LLM call(s), {} prompt + {} completion tokens (est. ${:.4})",
                usage.calls,
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.estimated_cost_usd()
            );
        }
    }
    status
}

fn finish_turn(
    result: Result<i32, String>,
    captured: Option<Result<i32, String>>,
    events: &mut broadcast::Receiver<(String, Value)>,
    jsonl: bool,
) -> Result<i32, String> {
    let code = result?;
    if matches!(code, 2 | 130) {
        return Ok(code);
    }
    let mut final_status = captured;
    loop {
        match events.try_recv() {
            Ok((channel, event)) => {
                if channel != "loors://agent-chat-event" {
                    continue;
                }
                if jsonl {
                    if let Ok(line) = serde_json::to_string(&event) {
                        println!("{line}");
                    }
                } else if event["type"] == "token" {
                    print_token(&event);
                }
                if event["type"] == "turn_finished" {
                    final_status = Some(status_from_turn_finished(&event));
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                break;
            }
        }
    }
    final_status.unwrap_or_else(|| Err("Agent finished without a status event".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn options_parse_supports_enterprise_flags_and_equals_syntax() {
        let opts = Options::parse(&vec_s(&[
            "-m",
            "cloud::openai::gpt-4o-mini",
            "--backend=CPU",
            "-p",
            "full_auto",
            "--reasoning=high",
            "--max-iterations=12",
            "--max-inferences=40",
            "--timeout=90",
            "--jsonl",
            "Summarize this repo",
        ]))
        .unwrap();
        assert_eq!(opts.backend, "cpu");
        assert_eq!(opts.permission_mode, "full_auto");
        assert_eq!(opts.reasoning.as_deref(), Some("high"));
        assert_eq!(opts.max_iterations, Some(12));
        assert_eq!(opts.max_inferences, Some(40));
        assert_eq!(opts.timeout_secs, Some(90));
        assert!(opts.jsonl);
        assert_eq!(opts.prompt, "Summarize this repo");

        let mut sess = json!({"id": "s1"});
        apply_agent_limits(&mut sess, opts.max_iterations, opts.max_inferences);
        assert_eq!(sess["agentLimits"]["iterations"], json!(12));
        assert_eq!(sess["agentLimits"]["totalInferences"], json!(40));

        assert!(Options::parse(&vec_s(&[
            "-m",
            "cloud::openai::gpt-4o-mini",
            "--max-iterations=0",
            "hi",
        ]))
        .is_err());
        assert!(Options::parse(&vec_s(&[
            "-m",
            "cloud::openai::gpt-4o-mini",
            "--max-inferences=5000",
            "hi",
        ]))
        .is_err());
    }

    #[test]
    fn options_parse_rejects_invalid_permission_mode_and_session_worktree_combo() {
        assert!(Options::parse(&vec_s(&[
            "-m",
            "cloud::openai::gpt-4o-mini",
            "-p",
            "yolo",
            "hi",
        ]))
        .is_err());

        assert!(Options::parse(&vec_s(&[
            "-s",
            "sess-1",
            "--worktree",
            "continue",
        ]))
        .is_err());
    }

    #[test]
    fn finish_turn_uses_captured_status_and_handles_lagged_channel() {
        let (tx, mut rx) = broadcast::channel::<(String, Value)>(2);
        let _ = tx.send(("loors://agent-chat-event".into(), json!({"type": "token", "is_thinking": false, "token": "a"})));
        let _ = tx.send(("loors://agent-chat-event".into(), json!({"type": "token", "is_thinking": false, "token": "b"})));
        let _ = tx.send(("loors://agent-chat-event".into(), json!({"type": "turn_finished", "status": "completed"})));
        // Receiver is lagged on first try_recv; finish_turn must skip Lagged and still see turn_finished.
        assert_eq!(finish_turn(Ok(0), None, &mut rx, false).unwrap(), 0);

        let (_tx2, mut rx2) = broadcast::channel::<(String, Value)>(2);
        assert_eq!(finish_turn(Ok(0), Some(Ok(0)), &mut rx2, false).unwrap(), 0);
        assert_eq!(finish_turn(Ok(2), None, &mut rx2, false).unwrap(), 2);
    }
}
