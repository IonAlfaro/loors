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
    let usage_before = inference_usage_snapshot();

    let (id, mut session_json) = open_session(&state, &options).await?;
    apply_agent_limits(
        &mut session_json,
        options.max_iterations,
        options.max_inferences,
    );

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
    let mut prompt = options.prompt.clone();
    let mut wake_ups = 0;
    let status = loop {
        let mut updated_session = None;
        let turn_id = generate_random_token();
        let rpc_args = json!({
            "session": session_json,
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
                    state.agent.stop_turn(Some(&id));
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

        let captured = captured_finish.lock().ok().and_then(|mut g| g.take());
        let status = finish_turn(result, captured, &mut events, jsonl);
        let (Ok(0), Some(session)) = (&status, updated_session) else {
            break status;
        };
        if wake_ups == MAX_WAKE_UPS {
            break status;
        }
        let notice = tokio::select! {
            notice = next_background_notice(&state, &id) => notice?,
            _ = &mut timeout_fut => break Ok(2),
            _ = shutdown_signal() => break Ok(130),
        };
        let Some(notice) = notice else {
            break status;
        };
        wake_ups += 1;
        session_json = session;
        prompt = notice;
    };

    // Nothing this command started may outlive it.
    let _ = dispatch_rpc(state.clone(), "stop_agent_turn", json!({ "sessionId": id })).await;
    state.shutdown_agent_runtime().await;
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
        Ok((id, session))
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
            if let Ok(mut guard) = captured_finish.lock() {
                *guard = Some(status_from_turn_finished(event));
            }
            return None;
        }
        Some("permission_requested") => {
            let tool = event["tool_name"].as_str().unwrap_or_default();
            let preview = event["preview"].as_str().unwrap_or_default();
            let response = answer(format!("\n{tool} {preview}\nAllow? [y(es)/a(lways)/N] ")).await;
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
