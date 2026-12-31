//! Tasks an agent leaves for later.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::oneshot;

struct ScheduledTaskRecord {
    owner: String,
    id: String,
    label: String,
    workspace: String,
    interval_secs: u64,
    max_runs: u32,
    runs_completed: Arc<AtomicU32>,
    active: Arc<AtomicBool>,
    last_output: Arc<Mutex<String>>,
    cancel_tx: Option<oneshot::Sender<()>>,
}

static SCHEDULED_TASKS: OnceLock<Mutex<HashMap<String, ScheduledTaskRecord>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, ScheduledTaskRecord>> {
    SCHEDULED_TASKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn schedule_task(
    owner: &str,
    workspace: &str,
    label: &str,
    command: &str,
    delay_secs: u64,
    interval_secs: u64,
    max_runs: u32,
) -> Result<String, String> {
    if owner.trim().is_empty() {
        return Err("Missing task owner".into());
    }
    let clean_cmd = command.trim();
    if clean_cmd.is_empty() {
        return Err("schedule_task requires a non-empty 'command'.".to_string());
    }
    let effective_interval = if interval_secs > 0 {
        interval_secs
    } else {
        delay_secs.max(1)
    };
    let effective_max = if interval_secs == 0 {
        1
    } else if max_runs == 0 {
        100
    } else {
        max_runs
    };

    if clean_cmd.len() > 16384
        || label.len() > 256
        || delay_secs > 604800
        || interval_secs > 604800
        || (interval_secs > 0 && interval_secs < 10)
        || effective_max > 100
    {
        return Err("Scheduled task exceeds resource limits".into());
    }
    let root = std::fs::canonicalize(workspace).map_err(|_| "Invalid scheduled task workspace")?;
    if !root.is_dir() {
        return Err("Scheduled task workspace must be a directory".into());
    }
    let mut map = registry()
        .lock()
        .map_err(|_| "Scheduler registry unavailable")?;
    map.retain(|_, rec| rec.active.load(Ordering::SeqCst));
    if map.len() >= 32 {
        return Err("Scheduled task limit reached".into());
    }
    let id = format!("sched-{}", crate::random_token::generate_random_token());
    let runs_completed = Arc::new(AtomicU32::new(0));
    let active = Arc::new(AtomicBool::new(true));
    let last_output = Arc::new(Mutex::new(String::new()));
    let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

    let cmd_owned = clean_cmd.to_string();
    let ws_owned = root.to_string_lossy().into_owned();
    let runs_clone = runs_completed.clone();
    let active_clone = active.clone();
    let out_clone = last_output.clone();

    tokio::spawn(async move {
        let initial_wait = if delay_secs > 0 {
            delay_secs
        } else {
            effective_interval
        };
        let mut wait_secs = initial_wait;

        for _ in 0..effective_max {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                _ = &mut cancel_rx => {
                    active_clone.store(false, Ordering::SeqCst);
                    return;
                }
            }

            let root = match std::fs::canonicalize(&ws_owned) {
                Ok(root) if root.is_dir() => root,
                _ => {
                    if let Ok(mut guard) = out_clone.lock() {
                        *guard = "Execution rejected: invalid workspace".into();
                    }
                    active_clone.store(false, Ordering::SeqCst);
                    return;
                }
            };
            let mut cmd = match super::commands::shell_command(&root, &cmd_owned) {
                Ok(cmd) => cmd,
                Err(e) => {
                    if let Ok(mut guard) = out_clone.lock() {
                        *guard = e;
                    }
                    active_clone.store(false, Ordering::SeqCst);
                    return;
                }
            };
            cmd.stdin(std::process::Stdio::null());
            let result = tokio::select! {
                result = super::commands::bounded_output(&mut cmd, 120) => result,
                _ = &mut cancel_rx => {
                    active_clone.store(false, Ordering::SeqCst);
                    return;
                }
            };
            let res_text = match result {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if !out.status.success() {
                        format!(
                            "Execution failed (exit {:?})\n{}\n{}",
                            out.status.code(),
                            stdout,
                            stderr
                        )
                    } else if stderr.is_empty() {
                        stdout
                    } else if stdout.is_empty() {
                        format!("[stderr] {stderr}")
                    } else {
                        format!("{stdout}\n[stderr] {stderr}")
                    }
                }
                Err(e) => format!("Execution error: {e}"),
            };

            if let Ok(mut guard) = out_clone.lock() {
                *guard = res_text;
            }
            runs_clone.fetch_add(1, Ordering::SeqCst);
            wait_secs = effective_interval;
        }
        active_clone.store(false, Ordering::SeqCst);
    });

    {
        map.insert(
            id.clone(),
            ScheduledTaskRecord {
                owner: owner.to_string(),
                id: id.clone(),
                label: if label.trim().is_empty() {
                    "Scheduled command".to_string()
                } else {
                    label.trim().to_string()
                },
                workspace: workspace.to_string(),
                interval_secs: effective_interval,
                max_runs: effective_max,
                runs_completed,
                active,
                last_output,
                cancel_tx: Some(cancel_tx),
            },
        );
    }

    Ok(format!(
        "Scheduled task '{id}' (interval={}s, max_runs={}). Use list_scheduled_tasks to check output or cancel_scheduled_task(task_id='{id}') to stop.",
        effective_interval, effective_max
    ))
}

pub fn list_scheduled_tasks(owner: &str) -> super::ToolResult {
    let Ok(map) = registry().lock() else {
        return super::ToolResult::failed("Scheduler registry unavailable.");
    };
    if map.is_empty() {
        return super::ToolResult::success("No scheduled tasks.");
    }
    let mut rows = Vec::new();
    for rec in map.values().filter(|rec| rec.owner == owner) {
        let is_active = rec.active.load(Ordering::SeqCst);
        let done = rec.runs_completed.load(Ordering::SeqCst);
        let preview = rec
            .last_output
            .lock()
            .map(|s| {
                let t = s.trim();
                if t.is_empty() {
                    "(pending)".to_string()
                } else if t.chars().count() > 160 {
                    format!("{}...", t.chars().take(160).collect::<String>())
                } else {
                    t.to_string()
                }
            })
            .unwrap_or_default();
        rows.push(format!(
            "- {} [{}] '{}' ({}/{} runs, every {}s, ws={}) -> {}",
            rec.id,
            if is_active { "active" } else { "finished" },
            rec.label,
            done,
            rec.max_runs,
            rec.interval_secs,
            rec.workspace,
            preview
        ));
    }
    rows.sort();
    super::ToolResult::success(format!(
        "Scheduled tasks ({}):\n{}",
        rows.len(),
        rows.join("\n")
    ))
}

pub fn cancel_scheduled_task(owner: &str, task_id: &str) -> super::ToolResult {
    let id = task_id.trim();
    let Ok(mut map) = registry().lock() else {
        return super::ToolResult::failed("Scheduler registry unavailable.");
    };
    let Some(rec) = map.get_mut(id).filter(|rec| rec.owner == owner) else {
        return super::ToolResult::failed(format!("Scheduled task '{id}' not found."));
    };
    if let Some(tx) = rec.cancel_tx.take() {
        let _ = tx.send(());
        rec.active.store(false, Ordering::SeqCst);
        super::ToolResult::success(format!("Cancelled scheduled task '{id}'."))
    } else {
        super::ToolResult::success(format!(
            "Scheduled task '{id}' was already cancelled or finished."
        ))
    }
}

pub(crate) fn cancel_session_scheduled_tasks(owner: &str) -> Result<(), String> {
    let mut map = registry().lock().map_err(|_| "Task registry unavailable")?;
    for rec in map.values_mut().filter(|rec| rec.owner == owner) {
        if let Some(tx) = rec.cancel_tx.take() {
            let _ = tx.send(());
        }
    }
    // Remove records and their sensitive output; workers retain their own cancellation handles.
    map.retain(|_, rec| rec.owner != owner);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn schedules_executes_and_cancels_task() {
        let cmd = if cfg!(target_os = "windows") {
            "Write-Output 'tick-ok'"
        } else {
            "echo tick-ok"
        };
        let msg =
            schedule_task("test-owner", ".", "quick-tick", cmd, 1, 0, 1).expect("should schedule");
        let id = msg
            .split("task '")
            .nth(1)
            .and_then(|s| s.split('\'').next())
            .expect("should include id")
            .to_string();

        assert!(!list_scheduled_tasks("other-owner")
            .into_message()
            .contains(&id));
        assert!(
            cancel_scheduled_task("other-owner", &id).status == super::super::ToolStatus::Failed
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let list = loop {
            let list = list_scheduled_tasks("test-owner").into_message();
            if list.contains("[finished]") || tokio::time::Instant::now() >= deadline {
                break list;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(list.contains(&id), "Expected {id} in:\n{list}");
        assert!(
            list.contains("[finished]") && list.contains("(1/1 runs"),
            "Expected completed run in:\\n{list}"
        );
        assert!(list.contains("tick-ok"), "Expected tick-ok in:\n{list}");
    }
}
