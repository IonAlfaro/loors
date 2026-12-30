//! The tools that run something: crash debugging, differential tests, SQL and Docker.

use super::bounded_output_tools::{bounded_known_tool_output, bounded_shell_output};
use super::sandbox_env::restrict_shell_environment;
use super::shell_runner::shell_command;
use crate::tools::status::{resolve_safe_path, workspace_root};
use serde_json::json;
use tokio::process::Command;

/// Runs a debug command with crash detection.
pub async fn run_debug_crash(
    workspace: &str,
    cmd_str: &str,
    timeout_sec: u64,
) -> super::super::ToolResult {
    use super::super::ToolResult;
    let root =
        match workspace_root(workspace).and_then(|p| p.canonicalize().map_err(|e| e.to_string())) {
            Ok(p) if p.is_dir() => p,
            _ => return ToolResult::failed("Error: invalid workspace"),
        };
    let mut cmd = match shell_command(&root, cmd_str) {
        Ok(cmd) => cmd,
        Err(e) => return ToolResult::failed(format!("Error: {e}")),
    };
    cmd.env(
        "ASAN_OPTIONS",
        "symbolize=1:abort_on_error=1:detect_leaks=0:halt_on_error=1",
    )
    .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
    .kill_on_drop(true);

    match tokio::time::timeout(std::time::Duration::from_secs(timeout_sec.clamp(1, 300)), bounded_shell_output(&mut cmd, 60))
        .await
    {
        Ok(Ok(out)) => {
            let code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let combined_lower = format!("{stdout}\n{stderr}").to_lowercase();
            let crash_detected = code != 0
                || combined_lower.contains("addresssanitizer")
                || combined_lower.contains("undefinedbehaviorsanitizer")
                || combined_lower.contains("assertion failed")
                || combined_lower.contains("sigsegv")
                || combined_lower.contains("segmentation fault");
            // A detected crash is a valid diagnostic result, not a transport failure.
            let mut result = ToolResult::success(json!({
                "crash_detected": crash_detected,
                "exit_code": code,
                "stdout": stdout.chars().take(6000).collect::<String>(),
                "stderr": stderr.chars().take(10000).collect::<String>()
            })
            .to_string());
            result.exit_code = out.status.code();
            result
        }
        Ok(Err(e)) => {
            let output = json!({ "crash_detected": false, "error": format!("Could not run: {e}") }).to_string();
            ToolResult::from_io_error("Could not run", e).with_output(output)
        },
        Err(_) => ToolResult::timeout(format!("Timed out after {timeout_sec}s")).with_output(json!({ "crash_detected": false, "timeout": true, "error": format!("Timed out after {timeout_sec}s") }).to_string()),
    }
}

/// Runs a differential test comparing two commands.
pub async fn run_differential_test(
    workspace: &str,
    cmd_a: &str,
    cmd_b: &str,
) -> super::super::ToolResult {
    use super::super::{ToolResult, ToolStatus};
    let run_one = |command_str: &str| {
        let ws = workspace.to_string();
        let cs = command_str.to_string();
        async move {
            let root = match workspace_root(&ws)
                .and_then(|p| p.canonicalize().map_err(|e| e.to_string()))
            {
                Ok(p) if p.is_dir() => p,
                _ => {
                    return (
                        -1,
                        String::new(),
                        "Invalid workspace".to_string(),
                        ToolStatus::Failed,
                    )
                }
            };
            let mut cmd = match shell_command(&root, &cs) {
                Ok(cmd) => cmd,
                Err(e) => return (-1, String::new(), e, ToolStatus::Failed),
            };
            cmd.kill_on_drop(true);
            match tokio::time::timeout(
                std::time::Duration::from_secs(30),
                bounded_shell_output(&mut cmd, 60),
            )
            .await
            {
                Ok(Ok(out)) => (
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stdout).trim().to_string(),
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                    ToolStatus::Success,
                ),
                Ok(Err(e)) => (
                    -1,
                    String::new(),
                    format!("Error: {e}"),
                    if e.kind() == std::io::ErrorKind::TimedOut {
                        ToolStatus::Timeout
                    } else {
                        ToolStatus::Failed
                    },
                ),
                Err(_) => (
                    -2,
                    String::new(),
                    "Timeout 30s".to_string(),
                    ToolStatus::Timeout,
                ),
            }
        }
    };

    let (code_a, out_a, err_a, status_a) = run_one(cmd_a).await;
    let (code_b, out_b, err_b, status_b) = run_one(cmd_b).await;
    let mismatch = code_a != code_b || out_a != out_b;

    let output = json!({
        "mismatch": mismatch,
        "a": { "cmd": cmd_a, "exit_code": code_a, "stdout": out_a, "stderr": err_a },
        "b": { "cmd": cmd_b, "exit_code": code_b, "stdout": out_b, "stderr": err_b }
    })
    .to_string();
    if status_a == ToolStatus::Timeout || status_b == ToolStatus::Timeout {
        ToolResult::timeout("Differential test timed out").with_output(output)
    } else if status_a != ToolStatus::Success || status_b != ToolStatus::Success {
        ToolResult::failed("Differential test could not execute both commands").with_output(output)
    } else {
        ToolResult::success(output)
    }
}

/// Runs a SQL query on the given engine.
pub async fn run_sql_query(
    workspace: &str,
    engine: &str,
    target: &str,
    query: &str,
) -> super::super::ToolResult {
    use super::super::ToolResult;
    if query.trim().is_empty() || query.len() > 64 * 1024 || target.len() > 4096 {
        return ToolResult::failed("Error: invalid SQL query or target size");
    }
    let mut cmd = match engine {
        "postgres" => {
            // psql -c also accepts backslash meta-commands, including shell execution.
            if query.trim_start().starts_with('\\') {
                return ToolResult::failed("Error: psql meta-commands are not permitted");
            }
            let mut cmd = crate::host_env::host(Command::new("psql"));
            cmd.args([
                "-X",
                "-w",
                "-v",
                "ON_ERROR_STOP=1",
                "-d",
                target,
                "-c",
                query,
            ]);
            cmd
        }
        "sqlite" => {
            let db = match resolve_safe_path(workspace, target) {
                Ok(p) if p.is_file() => p,
                _ => {
                    return ToolResult::failed(
                        "Error: SQLite database must be an existing workspace file",
                    )
                }
            };
            // Enforce policy at SQLite's authorizer, not by matching SQL text.
            let script = r#"
import sqlite3, json, sys
from pathlib import Path
c = sqlite3.connect(Path(sys.argv[1]).resolve().as_uri() + '?mode=rw', uri=True)
c.enable_load_extension(False)
c.execute('PRAGMA trusted_schema=OFF')
denied = {sqlite3.SQLITE_ATTACH, sqlite3.SQLITE_DETACH, sqlite3.SQLITE_PRAGMA}
def authorize(action, arg1, arg2, database, source):
    if action in denied:
        return sqlite3.SQLITE_DENY
    if action == sqlite3.SQLITE_FUNCTION and (arg2 or '').lower() in ('load_extension', 'readfile', 'writefile'):
        return sqlite3.SQLITE_DENY
    return sqlite3.SQLITE_OK
c.set_authorizer(authorize)
cur = c.execute(sys.argv[2])
rows = cur.fetchmany(201)
cols = [d[0] for d in cur.description] if cur.description else []
c.commit()
print(json.dumps({'columns':cols,'rows':rows[:200],'truncated':len(rows)>200},default=str))
"#;
            let mut cmd = crate::host_env::host(Command::new("python"));
            cmd.arg("-I").arg("-c").arg(script).arg(db).arg(query);
            cmd
        }
        _ => return ToolResult::failed("Error: unsupported SQL engine"),
    };
    restrict_shell_environment(&mut cmd);
    match bounded_known_tool_output(&mut cmd, 60).await {
        Ok(out) => ToolResult::command(
            out.status.code(),
            format!(
                "exit_code: {:?}\nstdout:\n{}\nstderr:\n{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ),
        Err(e) => ToolResult::from_io_error("Error executing SQL", e),
    }
}

/// Ejecuta un comando en un contenedor Docker.
pub(in crate::tools) struct ContainerCleanup(Option<String>);
impl Drop for ContainerCleanup {
    fn drop(&mut self) {
        if let Some(name) = self.0.take() {
            // Cleanup must survive cancellation of the async caller.
            let _ = std::thread::Builder::new()
                .name("loors-docker-cleanup".into())
                .spawn(move || {
                    let _ = crate::host_env::host(std::process::Command::new("docker"))
                        .args(["rm", "-f", "-v", &name])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                });
        }
    }
}

// Docker --mount has a CSV-like grammar: reject ambiguous source paths.
pub(in crate::tools) fn docker_workspace_mount(path: &std::path::Path) -> Result<String, String> {
    let raw = path.to_str().ok_or("Workspace path is not valid UTF-8")?;
    // On Windows, `Path::canonicalize` returns the `\\?\` extended-length (verbatim) prefix
    // (`\\?\UNC\server\share\...` for a UNC path). Docker Desktop's bind-mount parser does not
    // understand that prefix and rejects the whole mount as "not a valid Windows path"; strip it
    // back to the ordinary form, which names the same place on disk.
    let source = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .unwrap_or_else(|| raw.strip_prefix(r"\\?\").unwrap_or(raw).to_string());
    if !path.is_absolute()
        || path.parent().is_none()
        || source
            .chars()
            .any(|c| c == ',' || c == '"' || c.is_control())
    {
        return Err("Unsafe Docker workspace mount path".into());
    }
    Ok(format!(
        "type=bind,source={source},target=/workspace,readonly"
    ))
}

pub async fn run_docker_exec(
    workspace: &str,
    image: &str,
    command_str: &str,
) -> super::super::ToolResult {
    use super::super::ToolResult;
    let ws =
        match workspace_root(workspace).and_then(|p| p.canonicalize().map_err(|e| e.to_string())) {
            Ok(p) if p.is_dir() => p,
            _ => return ToolResult::failed("Error: invalid workspace"),
        };
    if image.is_empty()
        || image.starts_with('-')
        || !image
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/:._-@".contains(&b))
    {
        return ToolResult::failed("Error: invalid Docker image reference");
    }
    let mut random = [0u8; 16];
    if getrandom::fill(&mut random).is_err() {
        return ToolResult::failed("Error: cannot generate container identifier");
    }
    let name = format!("loors-{}", hex::encode(random));
    let mount = match docker_workspace_mount(&ws) {
        Ok(mount) => mount,
        Err(e) => return ToolResult::failed(format!("Error: {e}")),
    };
    // Run without root privileges, even if the image declares USER root.
    #[cfg(unix)]
    let user = {
        use std::os::unix::fs::MetadataExt;
        match std::fs::metadata(&ws) {
            Ok(meta) if meta.uid() != 0 && meta.gid() != 0 => {
                format!("{}:{}", meta.uid(), meta.gid())
            }
            _ => "65534:65534".to_string(),
        }
    };
    #[cfg(not(unix))]
    let user = "65534:65534".to_string();
    let mut cmd = crate::host_env::host(Command::new("docker"));
    cmd.args([
        "run",
        "--rm",
        "--name",
        &name,
        "--network",
        "none",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        &user,
        "--pull",
        "never",
        "--memory",
        "512m",
        "--cpus",
        "1",
        "--pids-limit",
        "128",
        "--read-only",
        "--tmpfs",
        "/tmp:rw,nosuid,nodev,noexec,size=64m",
        "--mount",
        &mount,
        "-w",
        "/workspace",
        "--entrypoint",
        "/bin/sh",
        image,
        "-c",
        command_str,
    ]);
    let mut cleanup_guard = ContainerCleanup(Some(name.clone()));
    let result = bounded_known_tool_output(&mut cmd, 120).await;
    if result.is_err() {
        let mut cleanup = crate::host_env::host(Command::new("docker"));
        cleanup.args(["rm", "-f", "-v", &name]);
        if matches!(bounded_known_tool_output(&mut cleanup, 15).await, Ok(out) if out.status.success())
        {
            cleanup_guard.0 = None;
        }
    } else {
        cleanup_guard.0 = None;
    }
    match result {
        Ok(out) => ToolResult::command(
            out.status.code(),
            format!(
                "exit_code: {:?}\nstdout:\n{}\nstderr:\n{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ),
        Err(e) => ToolResult::from_io_error("Error executing Docker", e),
    }
}

#[cfg(test)]
mod docker_mount_tests {
    use super::super::docker_workspace_mount;
    use std::path::Path;

    #[test]
    fn rejects_relative_and_ambiguous_mounts() {
        assert!(docker_workspace_mount(Path::new("relative")).is_err());
        let root = if cfg!(windows) {
            Path::new("C:\\")
        } else {
            Path::new("/")
        };
        assert!(docker_workspace_mount(root).is_err());
        assert!(docker_workspace_mount(&root.join("project,readonly=false")).is_err());
        let valid = docker_workspace_mount(&root.join("project with spaces")).unwrap();
        assert!(valid.ends_with(",target=/workspace,readonly"));
    }

    #[cfg(windows)]
    #[test]
    fn strips_the_verbatim_prefix_docker_cannot_parse() {
        let drive = docker_workspace_mount(Path::new(r"\\?\C:\work\project")).unwrap();
        assert_eq!(
            drive,
            r"type=bind,source=C:\work\project,target=/workspace,readonly"
        );
        let unc = docker_workspace_mount(Path::new(r"\\?\UNC\server\share\project")).unwrap();
        assert_eq!(
            unc,
            r"type=bind,source=\\server\share\project,target=/workspace,readonly"
        );
        assert!(docker_workspace_mount(Path::new(r"\\?\C:\a,b")).is_err());
    }
}
