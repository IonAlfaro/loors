//! Applying reviewed changes, and running commands with limits on time and output.

use super::super::workspace_root;
use super::*;
use serde_json::Value;
use tokio::process::Command;

#[cfg(windows)]
impl PendingAppContainerLifecycle {
    pub(crate) fn changed_paths(&self) -> Vec<&str> {
        use broker_workspace::LifecycleChange;
        self.changes
            .iter()
            .map(|change| match change {
                LifecycleChange::Create { relative, .. }
                | LifecycleChange::Replace { relative, .. }
                | LifecycleChange::Delete { relative, .. } => relative.as_str(),
            })
            .collect()
    }

    // The operation is explicit even when the file contains zero bytes.
    // Return complete bytes to a trusted reviewer; absence is None.
    pub(crate) fn review(&self, relative: &str) -> Option<ReviewEntry<'_>> {
        use broker_workspace::LifecycleChange;
        let before = self.original.state(relative)?;
        for change in &self.changes {
            match change {
                LifecycleChange::Create {
                    relative: name,
                    bytes,
                } if name == relative => return Some(("create", before, Some(bytes))),
                LifecycleChange::Replace {
                    relative: name,
                    bytes,
                    ..
                } if name == relative => return Some(("replace", before, Some(bytes))),
                LifecycleChange::Delete { relative: name, .. } if name == relative => {
                    return Some(("delete", before, None))
                }
                _ => (),
            }
        }
        None
    }

    // Internal only. The lifecycle registry/UI must provide a complete
    // review and native confirmation before invoking this method.
    pub(crate) fn apply_one(
        &mut self,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        approve: impl FnOnce(&std::path::Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        self.apply_one_grouped(relative, cancelled, None, approve)
    }

    pub(super) fn apply_one_grouped(
        &mut self,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        group: Option<&broker_workspace::RecoveryGroup>,
        approve: impl FnOnce(&std::path::Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        let base = dirs::data_local_dir()
            .ok_or_else(|| std::io::Error::other("Local application data unavailable"))?;
        self.apply_one_grouped_in(&base, relative, cancelled, group, approve)
    }

    pub(super) fn apply_one_in(
        &mut self,
        base: &std::path::Path,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        approve: impl FnOnce(&std::path::Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        self.apply_one_grouped_in(base, relative, cancelled, None, approve)
    }

    pub(super) fn apply_one_grouped_in(
        &mut self,
        base: &std::path::Path,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        group: Option<&broker_workspace::RecoveryGroup>,
        approve: impl FnOnce(&std::path::Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        use broker_workspace::LifecycleChange;
        use std::io::{Error, ErrorKind};
        use std::sync::atomic::Ordering;
        let interrupted = || Error::new(ErrorKind::Interrupted, "Lifecycle review cancelled");
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        let index = self
            .changes
            .iter()
            .position(|change| match change {
                LifecycleChange::Create { relative: name, .. }
                | LifecycleChange::Replace { relative: name, .. }
                | LifecycleChange::Delete { relative: name, .. } => name == relative,
            })
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "No pending lifecycle change"))?;
        let (operation, before, after) = self
            .review(relative)
            .ok_or_else(|| Error::other("Missing review content"))?;
        broker_workspace::verify_native_handle(&self.pinned_root, &self.project, true)?;
        if !approve(&self.project.join(relative), operation, before, after) {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "Lifecycle change not approved",
            ));
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        let (recovery, _handles) =
            broker_workspace::prepare_recovery_directory(base, &self.project)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        // Consume an attempted change even on error. Its journal may exist
        // and a partial write may require manual review; never replay it.
        let change = self.changes.remove(index);
        broker_workspace::apply_grouped_lifecycle(
            &self.project,
            &self.pinned_root,
            &recovery,
            &self.original,
            &change,
            group,
        )
    }
}

#[cfg(windows)]
pub(in super::super) fn windows_readonly_text(
    root: &std::path::Path,
    path: &std::path::Path,
    limit: u64,
) -> Result<String, String> {
    broker_workspace::readonly_text(root, path, limit)
        .map_err(|_| "Cannot securely read the requested workspace file".into())
}

#[cfg(windows)]
pub(in super::super) fn windows_readonly_list(
    root: &std::path::Path,
    path: &std::path::Path,
    recursive: bool,
    limit: usize,
) -> Result<(Vec<String>, bool), String> {
    broker_workspace::readonly_list(root, path, recursive, limit)
        .map_err(|_| "Cannot securely list the requested workspace directory".into())
}

#[cfg(windows)]
pub(crate) async fn propose_appcontainer_lifecycle(
    project: std::path::PathBuf,
    names: Vec<String>,
    script: String,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    approve_lifecycle: impl FnOnce(&std::path::Path, &[String], &str) -> bool + Send + 'static,
) -> std::io::Result<PendingAppContainerLifecycle> {
    windows_appcontainer::isolated_script_line(&script)?;
    let mut guard = BrokerCancelOnDrop {
        flag: cancelled.clone(),
        armed: true,
    };
    let worker_flag = cancelled.clone();
    let approved_script = script.clone();
    let result = async {
        let (project, pinned_root, original) = tokio::task::spawn_blocking(move || {
            broker_workspace::prepare_authorized_lifecycle(
                &project,
                &names,
                &worker_flag,
                |root, files| approve_lifecycle(root, files, &approved_script),
            )
        })
        .await
        .map_err(|_| std::io::Error::other("Lifecycle snapshot preparation unavailable"))??;
        let (output, changes) =
            windows_appcontainer::supervise_lifecycle(&original, &script, &cancelled).await?;
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Lifecycle proposals cancelled",
            ));
        }
        Ok(PendingAppContainerLifecycle {
            output,
            project,
            pinned_root,
            original,
            changes,
        })
    }
    .await;
    guard.armed = false;
    result
}

/// Execute a host command with bounded output and time. This is not a sandbox.
pub(in super::super) async fn execute_command_result(
    workspace: &str,
    args: &Value,
) -> super::super::ToolResult {
    use super::super::ToolResult;
    let Some(cmd_str) = args.get("command").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Error: missing command");
    };
    let workspace_dir =
        match workspace_root(workspace).and_then(|p| p.canonicalize().map_err(|e| e.to_string())) {
            Ok(p) if p.is_dir() => p,
            _ => return ToolResult::failed("Error: invalid workspace directory"),
        };
    let cmd = match shell_command(&workspace_dir, cmd_str) {
        Ok(cmd) => cmd,
        Err(e) => return ToolResult::failed(format!("Error: {e}")),
    };
    #[cfg(target_os = "linux")]
    let _scope = LinuxScopeGuard::for_command(&cmd);
    let limit = args
        .get("max_output")
        .and_then(Value::as_u64)
        .unwrap_or(1_048_576)
        .clamp(1, 1_048_576) as usize;
    let timeout = command_timeout_secs(args);
    #[cfg(windows)]
    {
        return match windows_appcontainer::host_shell_output(&cmd, timeout, limit).await {
            Ok(out) => ToolResult::command(
                out.status.code(),
                format!(
                    "exit_code: {}\nstdout:\n{}\nstderr:\n{}",
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                ToolResult::timeout("Error: timeout executing command")
            }
            Err(error) => ToolResult::failed(format!("Error executing command: {error}")),
        };
    }
    #[cfg(not(windows))]
    {
        let mut cmd = cmd;
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let spawned = cmd.spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => return ToolResult::failed(format!("Error executing command: {e}")),
        };
        #[cfg(unix)]
        let mut group = ProcessGroupGuard(child.id());
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let result = tokio::time::timeout(std::time::Duration::from_secs(timeout), async {
            tokio::try_join!(
                child.wait(),
                bounded_read(stdout, limit),
                bounded_read(stderr, limit)
            )
        })
        .await;
        match result {
            Ok(Ok((status, stdout, stderr))) => {
                #[cfg(unix)]
                {
                    group.0 = None;
                }
                ToolResult::command(
                    status.code(),
                    format!(
                        "exit_code: {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                        status.code().unwrap_or(-1)
                    ),
                )
            }
            Ok(Err(e)) => {
                let _ = child.kill().await;
                ToolResult::failed(format!("Error executing command: {e}"))
            }
            Err(_) => {
                let _ = child.kill().await;
                ToolResult::timeout("Error: timeout executing command")
            }
        }
    }
}

// Only accepts commands from shell_command; generic tools keep their
// existing launcher until input and environment semantics are migrated.
pub(super) async fn bounded_shell_output(
    cmd: &mut Command,
    seconds: u64,
) -> std::io::Result<std::process::Output> {
    #[cfg(windows)]
    {
        windows_appcontainer::host_shell_output(cmd, seconds, 1_048_576).await
    }
    #[cfg(not(windows))]
    {
        bounded_output(cmd, seconds).await
    }
}

// Only known SQL and Docker executables use this explicit environment
// contract. Other Command consumers retain their original semantics.
pub(super) async fn bounded_known_tool_output(
    cmd: &mut Command,
    seconds: u64,
) -> std::io::Result<std::process::Output> {
    #[cfg(windows)]
    {
        if cmd.as_std().get_program() == std::ffi::OsStr::new("docker") {
            restrict_shell_environment(cmd);
            // Preserve explicit Docker connection/context settings, not
            // unrelated credentials from the parent process.
            for key in [
                "DOCKER_HOST",
                "DOCKER_CONTEXT",
                "DOCKER_CONFIG",
                "DOCKER_TLS_VERIFY",
                "DOCKER_CERT_PATH",
                "DOCKER_API_VERSION",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    cmd.env(key, value);
                }
            }
        }
        windows_appcontainer::known_tool_output(cmd, seconds, None).await
    }
    #[cfg(not(windows))]
    {
        bounded_output(cmd, seconds).await
    }
}

pub(crate) async fn bounded_output(
    cmd: &mut Command,
    seconds: u64,
) -> std::io::Result<std::process::Output> {
    bounded_output_with_input(cmd, seconds, None).await
}

pub(crate) async fn bounded_output_with_input(
    cmd: &mut Command,
    seconds: u64,
    input: Option<&[u8]>,
) -> std::io::Result<std::process::Output> {
    if input.is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Command input exceeds 4 MiB",
        ));
    }
    #[cfg(windows)]
    {
        let program = cmd.as_std().get_program().to_str().unwrap_or("").to_owned();
        if program == "powershell" {
            // Callers of shell_command already authorize the workspace and
            // build an explicitly cleared environment.
            return windows_appcontainer::host_shell_output_with_input(
                cmd, seconds, 1_048_576, input,
            )
            .await;
        }
        if !matches!(
            program.as_str(),
            "git" | "llvm-objdump" | "objdump" | "dumpbin" | "psql" | "python" | "docker"
        ) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "No atomic Windows launcher for this executable",
            ));
        }
        // Keep only explicit caller overrides plus the shell allowlist.
        // Capture removals as well so intentional exclusions survive reset.
        let overrides: Vec<_> = cmd
            .as_std()
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(|value| value.to_os_string())))
            .collect();
        restrict_shell_environment(cmd);
        if program == "git" {
            // Never inherit Git environment-based config injection.
            cmd.env("GIT_OPTIONAL_LOCKS", "0")
                .env("GIT_TERMINAL_PROMPT", "0");
        }
        if program == "docker" {
            for key in [
                "DOCKER_HOST",
                "DOCKER_CONTEXT",
                "DOCKER_CONFIG",
                "DOCKER_TLS_VERIFY",
                "DOCKER_CERT_PATH",
                "DOCKER_API_VERSION",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    cmd.env(key, value);
                }
            }
        }
        for (key, value) in overrides {
            if let Some(value) = value {
                cmd.env(key, value);
            } else {
                cmd.env_remove(key);
            }
        }
        return windows_appcontainer::known_tool_output(cmd, seconds, input).await;
    }
    #[cfg(not(windows))]
    {
        use tokio::io::AsyncWriteExt;
        #[cfg(target_os = "linux")]
        let _scope = LinuxScopeGuard::for_command(cmd);
        cmd.stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn()?;
        #[cfg(unix)]
        let mut group = ProcessGroupGuard(child.id());
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let stdin = child.stdin.take();
        let send_input = async move {
            if let (Some(mut stdin), Some(bytes)) = (stdin, input) {
                stdin.write_all(bytes).await?;
                stdin.shutdown().await?;
            }
            Ok::<(), std::io::Error>(())
        };
        let (status, stdout, stderr, ()) =
            tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
                tokio::try_join!(
                    child.wait(),
                    bounded_read(stdout, 1_048_576),
                    bounded_read(stderr, 1_048_576),
                    send_input
                )
            })
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "Command timed out")
            })??;
        #[cfg(unix)]
        {
            group.0 = None;
        }
        Ok(std::process::Output {
            status,
            stdout: stdout.into_bytes(),
            stderr: stderr.into_bytes(),
        })
    }
}

/// The seconds `run_cmd` waits. Models often send milliseconds: a value too large to be
/// seconds (over the 900 s cap) is read as milliseconds rather than as a 15-minute wait.
pub(super) fn command_timeout_secs(args: &Value) -> u64 {
    match args.get("timeout").and_then(Value::as_u64) {
        None => 300,
        Some(value) if value > 900 => (value / 1000).clamp(1, 900),
        Some(value) => value.clamp(1, 900),
    }
}

#[cfg(test)]
mod command_timeout_tests {
    use super::command_timeout_secs;
    use serde_json::json;

    #[test]
    fn reads_seconds_and_large_values_as_milliseconds() {
        assert_eq!(command_timeout_secs(&json!({})), 300);
        assert_eq!(command_timeout_secs(&json!({"timeout": 30})), 30);
        assert_eq!(command_timeout_secs(&json!({"timeout": 900})), 900);
        assert_eq!(command_timeout_secs(&json!({"timeout": 2000})), 2);
        assert_eq!(command_timeout_secs(&json!({"timeout": 120000})), 120);
        assert_eq!(command_timeout_secs(&json!({"timeout": 5_000_000})), 900);
    }
}
