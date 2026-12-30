//! The git tools: diff and log.

use crate::tools::commands;
use crate::tools::status::{resolve_safe_path, workspace_root, ToolResult};
use serde_json::Value;
use tokio::process::Command;

pub(super) async fn git_diff(workspace: &str, args: &Value) -> ToolResult {
    let target = args.get("path").and_then(|v| v.as_str());
    let root =
        match workspace_root(workspace).and_then(|p| p.canonicalize().map_err(|e| e.to_string())) {
            Ok(p) if p.is_dir() => p,
            _ => return ToolResult::failed("Error: invalid workspace"),
        };
    if let Some(p) = target {
        if let Err(e) = resolve_safe_path(workspace, p) {
            return ToolResult::failed(format!("Error: {e}"));
        }
    }
    let mut status_cmd = crate::host_env::host(Command::new("git"));
    let mut diff_cmd = crate::host_env::host(Command::new("git"));
    for cmd in [&mut status_cmd, &mut diff_cmd] {
        cmd.current_dir(&root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_EXTERNAL_DIFF")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "--no-pager",
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=",
                "-c",
                "diff.external=",
                "-c",
                "submodule.recurse=false",
            ]);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x0800_0000);
    }
    status_cmd.args(["status", "--short", "--ignore-submodules=all"]);
    diff_cmd.args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
    ]);
    if let Some(p) = target {
        diff_cmd.arg("--").arg(p);
    }
    let status_out = match commands::bounded_output(&mut status_cmd, 30).await {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(o) => {
            return ToolResult::failed(format!(
                "Error: git status exited with {:?}",
                o.status.code()
            ))
        }
        Err(e) => return ToolResult::from_io_error("Error: git status", e),
    };
    let diff_out = match commands::bounded_output(&mut diff_cmd, 30).await {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(o) => {
            return ToolResult::failed(format!("Error: git diff exited with {:?}", o.status.code()))
        }
        Err(e) => return ToolResult::from_io_error("Error: git diff", e),
    };
    ToolResult::success(format!("STATUS:\n{status_out}\nDIFF:\n{diff_out}"))
}

pub(super) async fn git_log(workspace: &str, args: &Value) -> ToolResult {
    let commit = args.get("commit").and_then(|v| v.as_str());
    let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(15);
    let rel_path = args.get("path").and_then(|v| v.as_str());

    let mut cmd = crate::host_env::host(Command::new("git"));
    cmd.kill_on_drop(true);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    if let Some(hash) = commit {
        cmd.args(["show", "--stat", "--patch", "--no-color", hash]);
        if let Some(p) = rel_path {
            if !p.trim().is_empty() {
                cmd.arg("--").arg(p);
            }
        }
    } else {
        cmd.args(["log", "-n", &count.to_string(), "--oneline", "--no-color"]);
        if let Some(p) = rel_path {
            if !p.trim().is_empty() {
                cmd.arg("--").arg(p);
            }
        }
    }
    if !workspace.trim().is_empty() && workspace != "." {
        cmd.current_dir(workspace);
    }
    cmd.kill_on_drop(true);
    match commands::bounded_output(&mut cmd, 60).await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let combined = if stdout.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            let output = if combined.len() > 16_000 {
                let end = combined.floor_char_boundary(16_000);
                format!("{}... [truncated]", &combined[..end])
            } else {
                combined
            };
            ToolResult::command(out.status.code(), output)
        }
        Err(e) => ToolResult::from_io_error("Could not run git log", e),
    }
}
