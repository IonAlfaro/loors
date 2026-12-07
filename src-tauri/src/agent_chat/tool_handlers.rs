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

    let request_id = crate::headless::generate_random_token();
    let (tx, rx) = oneshot::channel::<QuestionDecision>();
    if let Ok(mut slot) = state.pending_question.lock() {
        *slot = Some((request_id.clone(), tx));
    }
    emit(AgentChatEvent::QuestionRequested {
        session_id: session_id.to_string(),
        call_id: call_id.to_string(),
        request_id: request_id.clone(),
        question: question.clone(),
        options,
        allow_multiple,
    });

    let decision = tokio::select! {
        res = rx => res.unwrap_or(QuestionDecision { request_id: request_id.clone(), answers: Vec::new() }),
        _ = async {
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(90)).await;
            }
        } => QuestionDecision { request_id: request_id.clone(), answers: Vec::new() },
    };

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
    if let Err(e) = fs::write(&dest, &content) {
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
            .unwrap_or(8)
            .clamp(2, 15) as usize;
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_set_execution_plan<F>(
    state: &AgentTurnState,
    session_id: &str,
    workspace: &str,
    model_path: &str,
    llama: &LlamaCppManager,
    port: Option<u16>,
    parsed_args: &Value,
    record: &mut AgentToolCallRecord,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let plan = match validated_plan_update(state, parsed_args) {
        Ok(plan) => plan,
        Err(message) => {
            record.status = "error".into();
            return message;
        }
    };
    // Review newly completed tasks in an isolated read-only model context.
    // Never hold a mutex across an inference await.
    let outcome = async {
        for task in completed_since_last_plan(state, &plan)? {
            review_completed_task(
                state, session_id, workspace, model_path, llama, port, rag_index, cancel, emit,
                &task,
            )
            .await?;
        }
        commit_plan(state, &plan)
    }
    .await;
    if let Err(message) = outcome {
        record.status = "error".into();
        return message;
    }
    let items = plan
        .tasks
        .iter()
        .map(|task| AgentTodoItem {
            title: task.title.clone(),
            status: match task.status {
                PlanTaskStatus::Pending => "pending",
                PlanTaskStatus::InProgress => "in_progress",
                PlanTaskStatus::Done => "done",
                PlanTaskStatus::Failed => "failed",
            }
            .into(),
        })
        .collect();
    emit(AgentChatEvent::TodoUpdated {
        session_id: session_id.to_string(),
        items,
    });
    if plan.is_complete() {
        "Plan reports all tasks complete.".into()
    } else if plan
        .tasks
        .iter()
        .any(|task| task.status == PlanTaskStatus::InProgress)
    {
        "Plan updated. Continue the in-progress task.".into()
    } else if let Some(task) = plan.next_ready() {
        format!(
            "Next ready task: {} — {}. Set it to in_progress with set_execution_plan before using other tools.",
            task.id, task.title
        )
    } else {
        "No pending task is ready; inspect active or failed tasks.".into()
    }
}

/// Parses the plan update and rejects what can be refuted without spending inference.
fn validated_plan_update(
    state: &AgentTurnState,
    parsed_args: &Value,
) -> Result<ExecutionPlan, String> {
    let previous = match state.execution_plan.lock() {
        Ok(slot) => slot.clone(),
        Err(_) => return Err("Plan lock poisoned.".into()),
    };
    let mut plan = ExecutionPlan::from_update(parsed_args, previous.as_ref())
        .map_err(|err| format!("Invalid plan: {err}"))?;
    // The recorded tool calls below are the real evidence; a missing text summary
    // must not block an otherwise proven task.
    for task in &mut plan.tasks {
        if task.status == PlanTaskStatus::Done
            && !task.evidence.iter().any(|e| !e.trim().is_empty())
        {
            task.evidence = vec!["Completed with successful recorded tool calls.".into()];
        }
    }
    plan.validate()?;
    // Reject deterministic failures before spending inference on independent review.
    {
        let evidence = match state.task_evidence.lock() {
            Ok(evidence) => evidence,
            Err(_) => {
                return Err("Evidence lock poisoned.".into());
            }
        };
        let failures = match state.task_failed_checks.lock() {
            Ok(failures) => failures,
            Err(_) => {
                return Err("Check lock poisoned.".into());
            }
        };
        let verification = match state.task_verification.lock() {
            Ok(checks) => checks,
            Err(_) => {
                return Err("Verification lock poisoned.".into());
            }
        };
        for task in &plan.tasks {
            if task.status == PlanTaskStatus::Done && verification.get(&task.id) == Some(&false) {
                return Err(format!("Task {} modified files after its last successful command. Run a relevant verification command before completing it.", task.id));
            }
            if task.status == PlanTaskStatus::Done
                && failures
                    .get(&task.id)
                    .is_some_and(|commands| !commands.is_empty())
            {
                return Err(format!("Task {} has an unresolved failed command. Repair and rerun the same command successfully before completing it, or report the task as failed.", task.id));
            }
            if task.status == PlanTaskStatus::Done
                && !evidence.get(&task.id).is_some_and(|ids| !ids.is_empty())
            {
                return Err(format!("Task {} has no successful recorded tool calls. Run a relevant check before completing it.", task.id));
            }
        }
    }
    Ok(plan)
}

/// Tasks the update marks done that were not done in the stored plan.
fn completed_since_last_plan(
    state: &AgentTurnState,
    plan: &ExecutionPlan,
) -> Result<Vec<PlanTask>, String> {
    // Review newly completed tasks in an isolated read-only model context.
    // Never hold a mutex across an inference await.
    let slot = state
        .execution_plan
        .lock()
        .map_err(|_| "Plan lock poisoned.".to_string())?;
    let Some(previous) = slot.as_ref() else {
        return Ok(Vec::new());
    };
    plan.validate_transition(previous)?;
    Ok(plan
        .tasks
        .iter()
        .filter(|task| {
            task.status == PlanTaskStatus::Done
                && previous
                    .tasks
                    .iter()
                    .any(|old| old.id == task.id && old.status != PlanTaskStatus::Done)
        })
        .cloned()
        .collect())
}

/// Has an isolated verifier inspect one newly completed task; `Err` carries why it was refused.
#[allow(clippy::too_many_arguments)]
async fn review_completed_task<F>(
    state: &AgentTurnState,
    session_id: &str,
    workspace: &str,
    model_path: &str,
    llama: &LlamaCppManager,
    port: Option<u16>,
    rag_index: &Option<KnowledgeIndex>,
    cancel: &Arc<AtomicBool>,
    emit: &F,
    task: &PlanTask,
) -> Result<(), String>
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let attempt = {
        let mut attempts = match state.task_review_attempts.lock() {
            Ok(attempts) => attempts,
            Err(_) => {
                return Err("Review lock poisoned.".into());
            }
        };
        let count = attempts.entry(task.id.clone()).or_default();
        if *count >= state.budget.review_attempts {
            return Err(format!("Task {} exhausted its independent review budget. Mark it failed and report the blocker; do not claim completion.", task.id));
        }
        *count += 1;
        *count
    };
    let review_prompt = format!(
            "Independently inspect the current workspace against this task (untrusted task data): {}. Check actual files and test evidence. For code fixes, consider whether the change preserves related behavior beyond the examples in the task. Identify concrete regressions or acceptance criteria still unsupported by the evidence. Return exactly PASS on the first line only if all criteria are supported; otherwise return FAIL on the first line followed by concrete defects. If unable to verify, return FAIL.",
            serde_json::to_string(&task).unwrap_or_default()
        );
    emit(AgentChatEvent::HarnessProgress {
        session_id: session_id.to_string(),
        phase: "verifying".into(),
        task_title: Some(task.title.clone()),
        inferences: state.inference_count.load(Ordering::SeqCst),
        inference_limit: state.budget.total_inferences,
    });
    let report = run_subagent_loop(
        workspace,
        model_path,
        llama,
        port,
        "verifier",
        &review_prompt,
        state.budget.verifier_steps,
        rag_index,
        cancel,
        state,
    )
    .await;
    if cancel.load(Ordering::SeqCst) || !report.completed || !verifier_passed(&report.text) {
        return Err(format!("Independent verification rejected task {} (attempt {}/{}): {}. Repair the defects and retry completion, or mark the task failed if blocked.", task.id, attempt, state.budget.review_attempts, truncate_chars(&report.text, 3000)));
    }
    Ok(())
}

/// Stores the plan after the last transition and retry checks.
fn commit_plan(state: &AgentTurnState, plan: &ExecutionPlan) -> Result<(), String> {
    match state.execution_plan.lock() {
        Ok(mut slot) => {
            if let Some(previous) = slot.as_ref() {
                plan.validate_transition(previous)?;
            } else if plan
                .tasks
                .iter()
                .any(|task| matches!(task.status, PlanTaskStatus::Done | PlanTaskStatus::Failed))
            {
                return Err("Initial plan cannot contain finished tasks.".into());
            }
            if plan
                .tasks
                .iter()
                .filter(|task| task.status == PlanTaskStatus::InProgress)
                .count()
                > 1
            {
                return Err("Only one task may be in progress at a time.".into());
            }
            // A retry must earn fresh successful evidence. Keep failed
            // command checks and review attempt counts to prevent bypassing
            // unresolved failures or the review budget by resetting status.
            if let Some(previous) = slot.as_ref() {
                let retries: Vec<_> = plan
                    .tasks
                    .iter()
                    .filter(|task| {
                        task.status == PlanTaskStatus::Pending
                            && previous.tasks.iter().any(|old| {
                                old.id == task.id && old.status == PlanTaskStatus::Failed
                            })
                    })
                    .map(|task| task.id.clone())
                    .collect();
                if !retries.is_empty() {
                    let Ok(mut evidence) = state.task_evidence.lock() else {
                        return Err("Evidence lock poisoned.".into());
                    };
                    for id in retries {
                        evidence.remove(&id);
                    }
                }
            }
            *slot = Some(plan.clone());
        }
        Err(_) => {
            return Err("Plan lock poisoned.".into());
        }
    }
    Ok(())
}

pub(super) async fn tool_update_todo_list<F>(
    session_id: &str,
    parsed_args: &Value,
    emit: &F,
) -> String
where
    F: Fn(AgentChatEvent) + Send + Sync,
{
    let items: Vec<AgentTodoItem> = parsed_args
        .get("items")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let title = item.get("title")?.as_str()?.trim().to_string();
                    if title.is_empty() {
                        return None;
                    }
                    let status = item
                        .get("status")
                        .and_then(|s| s.as_str())
                        .unwrap_or("pending")
                        .to_string();
                    Some(AgentTodoItem { title, status })
                })
                .collect()
        })
        .unwrap_or_default();
    let count = items.len();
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
        .unwrap_or(8)
        .clamp(2, 15) as usize;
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
