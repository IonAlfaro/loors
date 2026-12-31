//! One terminal conversation: prints what the agent does and answers its questions.

use super::*;
use loors_lib::headless::{
    dispatch_rpc, generate_random_token, inference_usage_snapshot, shutdown_signal, HeadlessState,
};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// Turns started by background tasks in one command, so a task that keeps restarting cannot
/// run forever.
const MAX_WAKE_UPS: usize = 10;

/// Waits for the next background task of the session to end; `None` when nothing is running.
async fn next_background_notice(
    state: &Arc<HeadlessState>,
    id: &str,
) -> Result<Option<String>, String> {
    loop {
        let tasks =
            dispatch_rpc(state.clone(), "list_bg_tasks", json!({ "sessionId": id })).await?;
        let running = tasks
            .as_array()
            .is_some_and(|tasks| tasks.iter().any(|task| task["running"] == true));
        // Taken after listing, so a task that ends in between is not missed.
        let notices = dispatch_rpc(state.clone(), "take_bg_notices", json!({})).await?;
        let messages: Vec<&str> = notices
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|notice| notice["message"].as_str())
            .collect();
        if !messages.is_empty() {
            return Ok(Some(messages.join("\n\n")));
        }
        if !running {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

pub async fn run(args: &[String]) -> Result<i32, String> {
    let options = Options::parse(args)?;
    let state = HeadlessState::new_local();
    if let (Some(id), Some(file)) = (&options.session_id, &options.save_workflow) {
        return save_as_workflow(&state, id, file, options.quiet).await;
    }

    let (id, mut session_json) = open_session(&state, &options).await?;
    apply_agent_limits(
        &mut session_json,
        options.max_iterations,
        options.max_inferences,
    );

    let status = if options.prompt.is_empty() {
        interactive(&state, &id, &mut session_json, &options).await
    } else {
        run_prompt(
            &state,
            &id,
            &mut session_json,
            &options,
            options.prompt.clone(),
        )
        .await
    };
    let _ = dispatch_rpc(state.clone(), "stop_agent_turn", json!({ "sessionId": id })).await;
    state.shutdown_agent_runtime().await;
    status
}

async fn interactive(
    state: &Arc<HeadlessState>,
    id: &str,
    session: &mut Value,
    options: &Options,
) -> Result<i32, String> {
    loop {
        let line = tokio::select! {
            line = answer("loors> ".into()) => line,
            _ = shutdown_signal() => return Ok(130),
        };
        let prompt = line.trim();
        match prompt {
            "/exit" | "/quit" => return Ok(0),
            "" if line.is_empty() => return Ok(0),
            "" => continue,
            _ => {}
        }
        if session["modelPath"]
            .as_str()
            .is_none_or(|model| model.trim().is_empty())
        {
            eprintln!("Select a model with --model or LOORS_MODEL. See loors models.");
            continue;
        }
        match run_prompt(state, id, session, options, prompt.to_owned()).await {
            Ok(code @ (2 | 130)) => return Ok(code),
            Ok(_) => {}
            Err(error) => eprintln!("error: {error}"),
        }
    }
}

async fn run_prompt(
    state: &Arc<HeadlessState>,
    id: &str,
    session_json: &mut Value,
    options: &Options,
    mut prompt: String,
) -> Result<i32, String> {
    let usage_before = inference_usage_snapshot();
    let jsonl = options.jsonl;
    let quiet = options.quiet;
    let timeout_fut = async {
        match options.timeout_secs {
            Some(secs) => tokio::time::sleep(Duration::from_secs(secs)).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(timeout_fut);

    // One turn for the prompt, then one for each background task that ends afterwards.
    let mut wake_ups = 0;
    let status = loop {
        let mut updated_session = None;
        let turn_id = generate_random_token();
        let rpc_args = json!({
            "session": &*session_json,
            "userPrompt": prompt,
            "backend": options.backend,
            "slotContext": options.context,
            "turnId": turn_id,
        });

        let mut events = state.events_tx.subscribe();
        let captured_finish: Arc<Mutex<Option<Result<i32, String>>>> = Arc::new(Mutex::new(None));
        let captured_finish_cb = captured_finish.clone();
        let turn = dispatch_rpc(state.clone(), "run_agent_turn", rpc_args);
        tokio::pin!(turn);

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
                            let Some(decision) =
                                react_to_event(&event, jsonl, quiet, &captured_finish_cb).await
                            else {
                                continue;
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
                    state.agent.stop_turn(Some(id));
                    let _ = (&mut turn).await;
                    res.map(|_| 1)
                }
                res = &mut turn => res.map(|session| {
                    updated_session = Some(session);
                    0
                }),
                _ = &mut timeout_fut => {
                    if !jsonl {
                        eprintln!("\n[loors] Turn timeout reached — cancelling...");
                    }
                    state.agent.stop_turn(Some(id));
                    let _ = tokio::time::timeout(Duration::from_secs(5), &mut turn).await;
                    Ok(2)
                }
                _ = shutdown_signal() => {
                    state.agent.stop_turn(Some(id));
                    let _ = tokio::time::timeout(Duration::from_secs(5), &mut turn).await;
                    Ok(130)
                }
            }
        };

        let captured = captured_finish.lock().ok().and_then(|mut g| g.take());
        let status = finish_turn(result, captured, &mut events, jsonl);
        if let Some(session) = updated_session {
            *session_json = session;
        }
        if !matches!(status, Ok(0)) {
            break status;
        }
        if wake_ups == MAX_WAKE_UPS {
            break status;
        }
        let notice = tokio::select! {
            notice = next_background_notice(state, id) => match notice {
                Ok(notice) => notice,
                Err(error) => break Err(error),
            },
            _ = &mut timeout_fut => break Ok(2),
            _ = shutdown_signal() => break Ok(130),
        };
        let Some(notice) = notice else {
            break status;
        };
        wake_ups += 1;
        prompt = notice;
    };

    let usage = inference_usage_snapshot().delta(usage_before);
    print_usage(
        usage.calls,
        usage.prompt_tokens,
        usage.completion_tokens,
        usage.estimated_cost_usd(),
        jsonl,
        quiet,
    );
    status
}

/// Writes a session as a workflow file. It never replaces a file.
async fn save_as_workflow(
    state: &Arc<HeadlessState>,
    id: &str,
    file: &Path,
    quiet: bool,
) -> Result<i32, String> {
    let made = dispatch_rpc(
        state.clone(),
        "agent_session_as_workflow",
        json!({ "id": id }),
    )
    .await?;
    let text = serde_json::to_string_pretty(&made["workflow"]).map_err(|err| err.to_string())?;
    let create = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file);
    create
        .and_then(|mut out| std::io::Write::write_all(&mut out, text.as_bytes()))
        .map_err(|err| format!("Could not write '{}': {err}", file.display()))?;
    if !quiet {
        eprintln!("Workflow saved: {}", file.display());
        for left_out in made["leftOut"].as_array().into_iter().flatten() {
            eprintln!(
                "Not included: {}",
                match left_out.as_str() {
                    Some("check") => "a check, because none passed in the session",
                    Some("mcp_servers") => "the MCP servers it used",
                    _ => "the files attached to it",
                }
            );
        }
    }
    Ok(0)
}

/// Loads the session named by `--session`, or creates the one this run will use.
pub(super) async fn open_session(
    state: &Arc<HeadlessState>,
    options: &Options,
) -> Result<(String, Value), String> {
    if let Some(ref existing_id) = options.session_id {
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
            insert_turn_options(obj, options);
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
        Ok((existing_id.clone(), loaded))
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
        if let Some(obj) = session.as_object_mut() {
            insert_turn_options(obj, options);
        }
        Ok((id, session))
    }
}

/// Options that a new session and a resumed one take in the same way.
fn insert_turn_options(session: &mut serde_json::Map<String, Value>, options: &Options) {
    if let Some(check) = &options.final_check {
        session.insert("finalCheck".into(), json!(check));
    }
    if options.no_format {
        session.insert("formatEdits".into(), json!(false));
    }
    if let Some(attempts) = options.attempts {
        session.insert("attempts".into(), json!(attempts));
    }
    if let Some(model) = &options.helper_model {
        let model = (model != "same").then_some(model);
        session.insert("helperModel".into(), json!(model));
    }
}

/// Prints what the run cost, as a JSON line or a short summary.
pub(super) fn print_usage(
    calls: u64,
    prompt_tokens: u64,
    completion_tokens: u64,
    cost_usd: f64,
    jsonl: bool,
    quiet: bool,
) {
    if jsonl {
        println!(
            "{}",
            json!({
                "type": "run_usage",
                "calls": calls,
                "promptTokens": prompt_tokens,
                "completionTokens": completion_tokens,
                "estimatedCostUsd": cost_usd,
            })
        );
    } else {
        println!();
        if !quiet && calls > 0 {
            eprintln!(
                "[loors] Usage: {} LLM call(s), {} prompt + {} completion tokens (est. ${:.4})",
                calls, prompt_tokens, completion_tokens, cost_usd
            );
        }
    }
}

/// What the CLI does about one agent event: print it, remember how the turn ended, or ask the
/// user and return the RPC that carries the answer back.
pub(super) async fn react_to_event(
    event: &Value,
    jsonl: bool,
    quiet: bool,
    captured_finish: &Mutex<Option<Result<i32, String>>>,
) -> Option<(&'static str, Value)> {
    Some(match event["type"].as_str() {
        Some("token") => {
            if !jsonl {
                print_token(event);
            }
            return None;
        }
        Some("tool_started") => {
            if !jsonl && !quiet {
                let name = event["call"]["name"].as_str().unwrap_or("tool");
                eprintln!("\n[tool] {name} ...");
            }
            return None;
        }
        Some("tool_finished") => {
            if !jsonl && !quiet {
                let name = event["call"]["name"].as_str().unwrap_or("tool");
                let status = event["call"]["status"].as_str().unwrap_or("done");
                let ms = event["call"]["durationMs"].as_u64().unwrap_or(0);
                eprintln!("[tool] {name} ({status}, {ms}ms)");
            }
            return None;
        }
        Some("turn_finished") => {
            if !jsonl && !quiet {
                if let Some(report) = check_report(&event["check"]) {
                    eprintln!("\n{report}");
                }
            }
            if let Ok(mut guard) = captured_finish.lock() {
                *guard = Some(status_from_turn_finished(event));
            }
            return None;
        }
        Some("permission_requested") => {
            let tool = event["tool_name"].as_str().unwrap_or_default();
            let preview = event["preview"].as_str().unwrap_or_default();
            let kinds = event["always"].as_array().into_iter().flatten();
            let kinds: Vec<_> = kinds.filter_map(Value::as_str).collect();
            let choice = if kinds.is_empty() {
                "[y(es)/N]".to_owned()
            } else {
                format!("[y(es)/a(lways: {})/N]", kinds.join(", "))
            };
            let response = answer(format!("\n{tool} {preview}\nAllow? {choice} ")).await;
            let trimmed = response.trim().to_ascii_lowercase();
            let always = !kinds.is_empty() && matches!(trimmed.as_str(), "a" | "always");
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
            let response = answer(format!("\n{question}\nOptions: {}\n> ", event["options"])).await;
            let answers: Vec<_> = response.trim().lines().filter(|s| !s.is_empty()).collect();
            (
                "resolve_agent_question",
                json!({
                    "requestId": event["request_id"],
                    "answers": answers,
                }),
            )
        }
        _ => return None,
    })
}

/// How the finished work was checked, in one or two lines.
fn check_report(check: &Value) -> Option<String> {
    let list = |key: &str| {
        let items = check[key].as_array().into_iter().flatten();
        items
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (commands, detail) = (list("commands"), check["detail"].as_str().unwrap_or(""));
    let mut report = match check["status"].as_str()? {
        "passed" => format!("[check] Passed: {commands}"),
        "failed" => format!("[check] Failed ({detail}): {commands}"),
        _ if commands.is_empty() => format!("[check] Not run: {detail}"),
        _ => format!("[check] Not run, {detail}: {commands}"),
    };
    let attempt = check["attempt"].as_u64().unwrap_or(1);
    if attempt > 1 {
        report.push_str(&format!("\n[check] This is attempt {attempt}"));
    }
    let changed = list("changedTests");
    if !changed.is_empty() {
        report.push_str(&format!("\n[check] Existing tests changed: {changed}"));
    }
    Some(report)
}

pub(super) fn finish_turn(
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

    #[test]
    fn the_check_of_the_work_is_told_in_plain_lines() {
        let check = json!({"status": "failed", "commands": ["cargo test"], "detail": "exit code 101",
            "changedTests": ["tests/a.rs", "tests/b.rs"]});
        assert_eq!(
            check_report(&check).unwrap(),
            "[check] Failed (exit code 101): cargo test\n[check] Existing tests changed: tests/a.rs, tests/b.rs"
        );
        let later = json!({"status": "passed", "commands": ["npm test"], "attempt": 2});
        assert_eq!(
            check_report(&later).unwrap(),
            "[check] Passed: npm test\n[check] This is attempt 2"
        );
        let missing =
            json!({"status": "not_run", "commands": [], "detail": "why", "changedTests": []});
        assert_eq!(check_report(&missing).unwrap(), "[check] Not run: why");
        assert!(check_report(&Value::Null).is_none());
    }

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
            "--attempts=3",
            "--no-format",
            "--helper-model=cloud::openai::gpt-4o-nano",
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
        let parse = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            Options::parse(&args)
        };
        let saved = parse(&["-s", "abc", "--save-workflow", "a.loors.json"]).unwrap();
        assert!(saved.save_workflow.unwrap().ends_with("a.loors.json"));
        assert!(parse(&["--save-workflow", "a.loors.json"]).is_err());
        assert!(parse(&["-s", "abc", "--save-workflow=a.json", "and go on"]).is_err());
        let mut session = serde_json::Map::new();
        insert_turn_options(&mut session, &opts);
        assert_eq!(session["attempts"], 3);
        assert_eq!(session["formatEdits"], false);
        assert_eq!(session["helperModel"], "cloud::openai::gpt-4o-nano");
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

        assert!(Options::parse(&vec_s(&["-s", "sess-1", "--worktree", "continue",])).is_err());
    }

    #[test]
    fn finish_turn_uses_captured_status_and_handles_lagged_channel() {
        let (tx, mut rx) = broadcast::channel::<(String, Value)>(2);
        let _ = tx.send((
            "loors://agent-chat-event".into(),
            json!({"type": "token", "is_thinking": false, "token": "a"}),
        ));
        let _ = tx.send((
            "loors://agent-chat-event".into(),
            json!({"type": "token", "is_thinking": false, "token": "b"}),
        ));
        let _ = tx.send((
            "loors://agent-chat-event".into(),
            json!({"type": "turn_finished", "status": "completed"}),
        ));
        // Receiver is lagged on first try_recv; finish_turn must skip Lagged and still see turn_finished.
        assert_eq!(finish_turn(Ok(0), None, &mut rx, false).unwrap(), 0);

        let (_tx2, mut rx2) = broadcast::channel::<(String, Value)>(2);
        assert_eq!(finish_turn(Ok(0), Some(Ok(0)), &mut rx2, false).unwrap(), 0);
        assert_eq!(finish_turn(Ok(2), None, &mut rx2, false).unwrap(), 2);
    }
}
