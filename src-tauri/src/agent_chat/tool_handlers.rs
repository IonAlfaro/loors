//! The tools that belong to the conversation itself: questions, artifacts, to-do list, sub-
//! agents, images.

use super::*;

pub(super) async fn tool_ask_question<F>(
    state: &AgentTurnState,
    call_id: &str,
    session_id: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    cancel: &Arc<AtomicBool>,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let question = parsed_args
        .get("question")
        .and_then(|v| v.as_str())
        .unwrap_or("Please choose an option:")
        .to_string();
    let options: Vec<String> = parsed_args
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let allow_multiple = parsed_args
        .get("allow_multiple")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let request_id = crate::random_token::generate_random_token();
    let (tx, rx) = oneshot::channel::<QuestionDecision>();
    if let Ok(mut slot) = state.pending_question.lock() {
        *slot = Some((request_id.clone(), tx));
    }
    let request = AgentChatEvent::QuestionRequested {
        session_id: session_id.to_string(),
        call_id: call_id.to_string(),
        request_id: request_id.clone(),
        question: question.clone(),
        options,
        allow_multiple,
    };
    state.set_awaiting(Some(request.clone()));
    emit(request);

    let decision = tokio::select! {
        res = rx => res.unwrap_or(QuestionDecision { request_id: request_id.clone(), answers: Vec::new() }),
        _ = async {
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(90)).await;
            }
        } => QuestionDecision { request_id: request_id.clone(), answers: Vec::new() },
    };
    state.set_awaiting(None);

    if cancel.load(Ordering::SeqCst) {
        record.status = "cancelled".into();
        return "User cancelled while answering question.".to_string();
    }
    if decision.answers.is_empty() {
        record.status = "cancelled".into();
        return format!("User dismissed question: '{question}'.");
    }
    format!(
        "User answered '{}': {}",
        question,
        decision.answers.join(", ")
    )
}

pub(super) async fn tool_write_artifact<F>(
    session_id: &str,
    workspace: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let raw_name = parsed_args
        .get("filename")
        .and_then(|v| v.as_str())
        .unwrap_or("artifact.md");
    let safe_name: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let title = parsed_args
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or(&safe_name)
        .to_string();
    let content = parsed_args
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    };
    let dir = base.join(".loors").join("artifacts");
    if let Err(e) = fs::create_dir_all(&dir) {
        record.status = "error".to_string();
        return format!("Failed creating artifacts dir: {e}");
    }
    let dest = dir.join(&safe_name);
    if let Err(e) = crate::safe_write::replace_file(&dest, content.as_bytes()) {
        record.status = "error".to_string();
        return format!("Failed writing artifact: {e}");
    }
    let kind = if safe_name.to_ascii_lowercase().ends_with(".html") {
        "html".to_string()
    } else {
        "markdown".to_string()
    };
    let path_str = dest.to_string_lossy().to_string();
    emit(AgentChatEvent::ArtifactUpdated {
        session_id: session_id.to_string(),
        title: title.clone(),
        path: path_str.clone(),
        kind,
        content,
    });
    format!("Artifact '{title}' saved to {path_str}.")
}

pub(super) async fn tool_list_artifacts(workspace: &str) -> String {
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    };
    let dir = base.join(".loors").join("artifacts");
    let Ok(entries) = fs::read_dir(&dir) else {
        return "No artifacts saved yet.".to_string();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    if names.is_empty() {
        return "No artifacts saved yet.".to_string();
    }
    format!(
        "Saved artifacts ({}):\n- {}",
        names.len(),
        names.join("\n- ")
    )
}

pub(super) async fn tool_schedule_task(
    session_id: &str,
    workspace: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
) -> String {
    let label = parsed_args
        .get("label")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let cmd = parsed_args
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let delay = parsed_args
        .get("delay_seconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(60);
    let interval = parsed_args
        .get("interval_seconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let max_runs = parsed_args
        .get("max_runs")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as u32;
    let result = match schedule_task(session_id, workspace, label, cmd, delay, interval, max_runs) {
        Ok(msg) => ToolResult::success(msg),
        Err(err) => ToolResult::failed(err),
    };
    record.apply_tool_result(result)
}

pub(super) async fn tool_generate_image(
    workspace: &str,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
) -> String {
    let prompt = parsed_args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let size = parsed_args
        .get("size")
        .and_then(|v| v.as_str())
        .unwrap_or("1024x1024");
    let model_opt = parsed_args.get("model").and_then(|v| v.as_str());
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    };
    let out_dir = base.join(".loors").join("generated");
    return match crate::inference::cloud::generate_image_cloud(prompt, size, model_opt, &out_dir)
        .await
    {
        Ok(path) => {
            record.screenshot_path = Some(path.clone());
            format!("Generated image saved to: {path}")
        }
        Err(err) => {
            record.status = "error".to_string();
            err
        }
    };
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_spawn_parallel_subagents(
    state: &AgentTurnState,
    workspace: &str,
    model_path: &str,
    llama: &LlamaCppManager,
    port: Option<u16>,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
) -> String {
    let tasks = parsed_args
        .get("tasks")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if tasks.is_empty() || tasks.len() > 4 {
        record.status = "error".to_string();
        return "spawn_parallel_subagents requires between one and four tasks; no tasks started."
            .to_string();
    }
    if tasks.iter().any(|item| {
        item.get("task")
            .and_then(Value::as_str)
            .is_none_or(|task| task.trim().is_empty())
    }) {
        record.status = "error".to_string();
        return "Every parallel subagent requires a non-empty task; no tasks started.".into();
    }
    if cancel.load(Ordering::Acquire) {
        record.status = "cancelled".into();
        return "Parallel subagents cancelled before dispatch.".into();
    }
    let mut futs = Vec::new();
    for item in tasks {
        let role = item
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("Research Subagent")
            .to_string();
        let task_str = item
            .get("task")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let max_steps = item
            .get("max_steps")
            .and_then(|v| v.as_u64())
            .unwrap_or(15)
            .clamp(2, 30) as usize;
        let ws = workspace.to_string();
        let mp = model_path.to_string();
        let llama_clone = llama.clone();
        let rag_ref = rag_index.clone();
        let cancel_clone = cancel.clone();
        futs.push(async move {
            run_subagent_loop(
                &ws,
                &mp,
                &llama_clone,
                port,
                &role,
                &task_str,
                max_steps,
                &rag_ref,
                &cancel_clone,
                state,
            )
            .await
        });
    }
    let parallelism = state
        .subagent_parallelism
        .load(Ordering::Acquire)
        .clamp(1, 4);
    use futures_util::StreamExt;
    let reports: Vec<SubagentReport> = futures_util::stream::iter(futs)
        .buffered(parallelism)
        .collect()
        .await;
    if cancel.load(Ordering::Acquire) {
        record.status = "cancelled".into();
    } else if reports.iter().any(|report| !report.completed) {
        record.status = "error".into();
    }
    reports
        .into_iter()
        .map(|report| report.text)
        .collect::<Vec<_>>()
        .join("\n\n---\n\n")
}

pub(super) async fn tool_update_todo_list<F>(
    state: &AgentTurnState,
    session_id: &str,
    parsed_args: &Value,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let items = parse_todo_items(parsed_args);
    if items.is_empty() {
        return "Send the todo list as items: [{title, status}].".into();
    }
    let count = items.len();
    if let Ok(mut slot) = state.todo_items.lock() {
        *slot = Some(items.clone());
    }
    emit(AgentChatEvent::TodoUpdated {
        session_id: session_id.to_string(),
        items,
    });
    format!("Todo list updated ({count} items).")
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_spawn_subagent(
    state: &AgentTurnState,
    workspace: &str,
    model_path: &str,
    llama: &LlamaCppManager,
    port: Option<u16>,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
) -> String {
    let role = parsed_args
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("Research Subagent");
    let task = parsed_args
        .get("task")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let max_steps = parsed_args
        .get("max_steps")
        .and_then(|v| v.as_u64())
        .unwrap_or(15)
        .clamp(2, 30) as usize;
    if task.trim().is_empty() {
        record.status = "error".to_string();
        return "spawn_subagent requires a non-empty 'task'.".to_string();
    }
    let report = run_subagent_loop(
        workspace, model_path, llama, port, role, task, max_steps, rag_index, cancel, state,
    )
    .await;
    if cancel.load(Ordering::Acquire) {
        record.status = "cancelled".into();
    } else if !report.completed {
        record.status = "error".into();
    }
    report.text
}
