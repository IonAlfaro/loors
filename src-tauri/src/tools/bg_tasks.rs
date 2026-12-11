use std::collections::{HashMap, VecDeque};
#[cfg(not(windows))]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
#[cfg(not(windows))]
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::oneshot;

const MAX_LOG_LINES: usize = 200;

struct BgTaskRecord {
    owner: String,
    id: String,
    workspace: String,
    started_at: Instant,
    running: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
    logs: Arc<Mutex<VecDeque<String>>>,
    kill_tx: Option<oneshot::Sender<()>>,
}

static BG_TASKS: OnceLock<Mutex<HashMap<String, BgTaskRecord>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, BgTaskRecord>> {
    BG_TASKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn push_log(logs: &Arc<Mutex<VecDeque<String>>>, line: String) {
    if let Ok(mut buf) = logs.lock() {
        if buf.len() >= MAX_LOG_LINES {
            buf.pop_front();
        }
        buf.push_back(line);
    }
}

#[cfg(not(windows))]
async fn read_logs<R: AsyncRead + Unpin>(
    mut reader: R,
    logs: Arc<Mutex<VecDeque<String>>>,
    prefix: &str,
) {
    let mut chunk = [0u8; 4096];
    let mut line = Vec::with_capacity(4096);
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        for &byte in &chunk[..n] {
            if byte == b'\n' || line.len() == 4096 {
                push_log(&logs, format!("{prefix}{}", String::from_utf8_lossy(&line)));
                line.clear();
            }
            if byte != b'\n' {
                line.push(byte);
            }
        }
    }
    if !line.is_empty() {
        push_log(&logs, format!("{prefix}{}", String::from_utf8_lossy(&line)));
    }
}

#[cfg(windows)]
fn append_native_lines(
    logs: &Arc<Mutex<VecDeque<String>>>,
    pending: &mut Vec<u8>,
    bytes: &[u8],
    prefix: &str,
) {
    for &byte in bytes {
        if byte == b'\n' || pending.len() == 4096 {
            push_log(
                logs,
                format!("{prefix}{}", String::from_utf8_lossy(pending)),
            );
            pending.clear();
        }
        if byte != b'\n' {
            pending.push(byte);
        }
    }
}

#[cfg(windows)]
async fn run_native_background(
    mut child: super::commands::NativeBackgroundShell,
    mut kill_rx: oneshot::Receiver<()>,
    logs: Arc<Mutex<VecDeque<String>>>,
    running: Arc<AtomicBool>,
    exit_code: Arc<Mutex<Option<i32>>>,
) {
    let deadline = Instant::now() + Duration::from_secs(3600);
    let mut stdout_line = Vec::with_capacity(4096);
    let mut stderr_line = Vec::with_capacity(4096);
    loop {
        if Instant::now() >= deadline {
            break;
        }
        tokio::select! {
            biased;
            _ = &mut kill_rx => break,
            _ = tokio::time::sleep(Duration::from_millis(5)) => {},
        }
        match child.poll() {
            Ok((stdout, stderr, status)) => {
                append_native_lines(&logs, &mut stdout_line, &stdout, "");
                append_native_lines(&logs, &mut stderr_line, &stderr, "[stderr] ");
                if let Some(code) = status {
                    if let Ok(mut slot) = exit_code.lock() {
                        *slot = Some(code);
                    }
                    break;
                }
            }
            Err(_) => {
                push_log(
                    &logs,
                    "[system] Failed to read background process output.".into(),
                );
                break;
            }
        }
    }
    // Dropping the owner closes the job and terminates descendants on every
    // path, including cancellation of this task by the async runtime.
    drop(child);
    if !stdout_line.is_empty() {
        push_log(&logs, String::from_utf8_lossy(&stdout_line).into_owned());
    }
    if !stderr_line.is_empty() {
        push_log(
            &logs,
            format!("[stderr] {}", String::from_utf8_lossy(&stderr_line)),
        );
    }
    running.store(false, Ordering::SeqCst);
}

pub fn start_bg_task(owner: &str, workspace: &str, command_str: &str) -> Result<String, String> {
    if owner.trim().is_empty() {
        return Err("Missing task owner".into());
    }
    let trimmed = command_str.trim();
    if trimmed.is_empty() {
        return Err("Command cannot be empty.".to_string());
    }

    if trimmed.len() > 16384 {
        return Err("Command exceeds size limit".into());
    }
    let root = std::fs::canonicalize(workspace).map_err(|_| "Invalid workspace")?;
    if !root.is_dir() {
        return Err("Workspace must be a directory".into());
    }
    let mut map = registry()
        .lock()
        .map_err(|_| "Background registry unavailable")?;
    map.retain(|_, rec| {
        rec.running.load(Ordering::SeqCst) || rec.started_at.elapsed() < Duration::from_secs(3600)
    });
    if map
        .values()
        .filter(|rec| rec.running.load(Ordering::SeqCst))
        .count()
        >= 32
    {
        return Err("Background task limit reached".into());
    }

    let cmd = super::commands::shell_command(&root, trimmed)?;
    #[cfg(windows)]
    let child = super::commands::NativeBackgroundShell::start(&cmd)
        .map_err(|e| format!("Failed to start background task: {e}"))?;
    #[cfg(windows)]
    let pid = child.id();
    #[cfg(target_os = "linux")]
    let scope = super::commands::LinuxScopeGuard::for_command(&cmd);
    #[cfg(not(windows))]
    let mut child = {
        let mut cmd = cmd;
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        cmd.spawn()
            .map_err(|e| format!("Failed to start background task: {e}"))?
    };
    #[cfg(not(windows))]
    let pid = child.id().unwrap_or(0);
    let task_id = format!("bg-{}", crate::headless::generate_random_token());

    let running = Arc::new(AtomicBool::new(true));
    let exit_code = Arc::new(Mutex::new(None));
    let logs = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES)));
    let (kill_tx, kill_rx) = oneshot::channel::<()>();

    #[cfg(not(windows))]
    let stdout_task = child
        .stdout
        .take()
        .map(|stdout| tokio::spawn(read_logs(stdout, logs.clone(), "")));
    #[cfg(not(windows))]
    let stderr_task = child
        .stderr
        .take()
        .map(|stderr| tokio::spawn(read_logs(stderr, logs.clone(), "[stderr] ")));

    let run_flag = running.clone();
    let code_slot = exit_code.clone();
    #[cfg(windows)]
    tokio::spawn(run_native_background(
        child,
        kill_rx,
        logs.clone(),
        run_flag,
        code_slot,
    ));
    #[cfg(not(windows))]
    tokio::spawn(async move {
        let mut kill_rx = kill_rx;
        #[cfg(target_os = "linux")]
        let _scope = scope;
        tokio::select! {
            status = child.wait() => {
                if let Ok(st) = status {
                    if let Ok(mut guard) = code_slot.lock() {
                        *guard = st.code();
                    }
                }
            }
            _ = &mut kill_rx => {},
            _ = tokio::time::sleep(Duration::from_secs(3600)) => {},
        }
        #[cfg(unix)]
        if child.id().is_some() && pid != 0 {
            let _ = crate::host_env::host(tokio::process::Command::new("/bin/kill"))
                .args(["-KILL", "--", &format!("-{pid}")])
                .status()
                .await;
        }
        let _ = child.kill().await;
        if let Some(task) = stdout_task {
            task.abort();
        }
        if let Some(task) = stderr_task {
            task.abort();
        }
        run_flag.store(false, Ordering::SeqCst);
    });

    {
        map.insert(
            task_id.clone(),
            BgTaskRecord {
                owner: owner.to_string(),
                id: task_id.clone(),
                workspace: workspace.to_string(),
                started_at: Instant::now(),
                running,
                exit_code,
                logs,
                kill_tx: Some(kill_tx),
            },
        );
    }

    Ok(format!(
        "Background task started: id='{task_id}' (pid={pid}). Use bg_task_status(task_id='{task_id}') to inspect output or kill_bg_task(task_id='{task_id}') to stop it."
    ))
}

pub fn get_bg_task_status(
    owner: &str,
    task_id: Option<&str>,
    tail_lines: usize,
) -> super::ToolResult {
    let tail = tail_lines.clamp(5, MAX_LOG_LINES);
    let Ok(map) = registry().lock() else {
        return super::ToolResult::failed("Background task registry unavailable.");
    };

    if let Some(id) = task_id.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let Some(rec) = map.get(id).filter(|rec| rec.owner == owner) else {
            return super::ToolResult::failed(format!("Background task '{id}' not found."));
        };
        let is_running = rec.running.load(Ordering::SeqCst);
        let code = rec.exit_code.lock().ok().and_then(|g| *g);
        let elapsed = rec.started_at.elapsed().as_secs();
        let state = if is_running {
            format!("running ({elapsed}s)")
        } else {
            format!("exited (code={:?}, {elapsed}s)", code)
        };
        let lines: Vec<String> = rec
            .logs
            .lock()
            .map(|buf| {
                let skip = buf.len().saturating_sub(tail);
                buf.iter().skip(skip).cloned().collect()
            })
            .unwrap_or_default();
        let output = if lines.is_empty() {
            "(no output yet)".to_string()
        } else {
            lines.join("\n")
        };
        return super::ToolResult::success(format!(
            "Task: {}\nWorkspace: {}\nState: {}\n--- Last {} lines ---\n{}",
            rec.id,
            rec.workspace,
            state,
            lines.len(),
            output
        ));
    }

    if map.is_empty() {
        return super::ToolResult::success("No background tasks have been started.");
    }

    let mut rows = Vec::new();
    for rec in map.values().filter(|rec| rec.owner == owner) {
        let is_running = rec.running.load(Ordering::SeqCst);
        let code = rec.exit_code.lock().ok().and_then(|g| *g);
        let elapsed = rec.started_at.elapsed().as_secs();
        let st = if is_running {
            format!("running ({elapsed}s)")
        } else {
            format!("exited code={:?}", code)
        };
        rows.push(format!("- {} [{}]", rec.id, st));
    }
    rows.sort();
    super::ToolResult::success(format!(
        "Background tasks ({}):\n{}",
        rows.len(),
        rows.join("\n")
    ))
}

pub fn kill_bg_task(owner: &str, task_id: &str) -> super::ToolResult {
    let id = task_id.trim();
    let Ok(mut map) = registry().lock() else {
        return super::ToolResult::failed("Background task registry unavailable.");
    };
    let Some(rec) = map.get_mut(id).filter(|rec| rec.owner == owner) else {
        return super::ToolResult::failed(format!("Background task '{id}' not found."));
    };
    if let Some(tx) = rec.kill_tx.take() {
        let _ = tx.send(());
        super::ToolResult::success(format!("Stopped background task '{id}'."))
    } else {
        super::ToolResult::success(format!("Background task '{id}' was already stopped."))
    }
}

pub(crate) fn cancel_session_bg_tasks(owner: &str) -> Result<(), String> {
    let mut map = registry().lock().map_err(|_| "Task registry unavailable")?;
    for rec in map.values_mut().filter(|rec| rec.owner == owner) {
        if let Some(tx) = rec.kill_tx.take() {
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
    use std::time::Duration;

    #[tokio::test]
    async fn starts_reads_and_kills_background_task() {
        let cmd = if cfg!(target_os = "windows") {
            "Write-Output 'bg-hello'; Start-Sleep -Seconds 60"
        } else {
            "echo bg-hello; exec sleep 60"
        };
        let msg = start_bg_task("test-owner", ".", cmd).expect("should spawn bg task");
        let id = msg
            .split("id='")
            .nth(1)
            .and_then(|s| s.split('\'').next())
            .expect("should return task id")
            .to_string();

        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            let status = get_bg_task_status("test-owner", Some(&id), 20).into_message();
            if status.contains("bg-hello")
                || status.contains("State: exited")
                || Instant::now() >= deadline
            {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(
            status.contains("bg-hello"),
            "Expected bg-hello in:\n{status}"
        );
        assert!(
            status.contains("running"),
            "Expected running state in:\n{status}"
        );

        assert!(
            get_bg_task_status("other-owner", Some(&id), 20).status
                == super::super::ToolStatus::Failed
        );
        assert!(kill_bg_task("other-owner", &id).status == super::super::ToolStatus::Failed);
        let killed = kill_bg_task("test-owner", &id).into_message();
        assert!(killed.contains("Stopped"));
        let deadline = Instant::now() + Duration::from_secs(10);
        let after = loop {
            let status = get_bg_task_status("test-owner", Some(&id), 20).into_message();
            if status.contains("State: exited") || Instant::now() >= deadline {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(
            after.contains("exited"),
            "Expected exited after kill:\n{after}"
        );
    }
}
