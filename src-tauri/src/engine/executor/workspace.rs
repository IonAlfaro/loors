//! The run's folder and its git state: diffs, worktrees and safe paths.

use std::path::Path;
use tokio::process::Command;

pub async fn capture_git_diff(workspace: &str) -> String {
    // Outside a repository git prints its usage text; that is noise, not a diff.
    if run_git(workspace, &["rev-parse", "--is-inside-work-tree"])
        .await
        .trim()
        != "true"
    {
        return String::new();
    }
    // Only what git prints as its answer: its warnings (line endings, on Windows) are no diff.
    let read = |args: &'static [&'static str]| async move {
        try_git(workspace, args).await.unwrap_or_else(|err| err)
    };
    let diff = read(&["diff", "--no-color"]).await;
    if diff.trim().is_empty() {
        return read(&["status", "--short"]).await;
    }
    // A diff leaves new files out, and whoever approves the changes has to know about them.
    match try_git(workspace, &["ls-files", "--others", "--exclude-standard"]).await {
        Ok(new) if !new.trim().is_empty() => {
            format!("{}\n\nNew files, not in the diff:\n{new}", diff.trim_end())
        }
        _ => diff,
    }
}

/// Everything that changed in a worktree since commit `base`: edits, new files and commits.
pub(super) async fn worktree_changes(workspace: &str, base: &str) -> String {
    // Lists the new files in the index without their content, which is what makes diff show them.
    if let Err(err) = try_git(workspace, &["add", "--intent-to-add", "--all"]).await {
        log::warn!("New files are missing from the diff: {err}");
    }
    match try_git(workspace, &["diff", "--no-color", base]).await {
        Ok(diff) => diff,
        Err(err) => format!("The changes could not be read: {err}"),
    }
}

/// What git printed, or why it failed.
pub(super) async fn try_git(workspace: &str, args: &[&str]) -> Result<String, String> {
    let out = git_command(workspace, args)
        .output()
        .await
        .map_err(|e| format!("git is not available: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Removes a worktree without needing the async runtime, which may be going away.
pub(super) fn remove_worktree(repository: &str, path: &str) {
    let removed = git_command(repository, &["worktree", "remove", "--force", path])
        .into_std()
        .output();
    if let Err(err) = removed {
        log::warn!("{path} could not be removed: {err}");
    }
}

fn git_command(workspace: &str, args: &[&str]) -> Command {
    let mut cmd = crate::host_env::host(Command::new("git"));
    cmd.args(args);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    if !workspace.trim().is_empty() && workspace != "." {
        cmd.current_dir(workspace);
    }
    cmd
}

pub(super) async fn run_git(workspace: &str, args: &[&str]) -> String {
    match git_command(workspace, args).output().await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            if stdout.trim().is_empty() {
                String::from_utf8_lossy(&out.stderr).to_string()
            } else {
                stdout
            }
        }
        Err(e) => format!("git is not available: {e}"),
    }
}

pub(super) fn resolve_workspace_file(
    workspace: &str,
    rel: &str,
) -> Result<std::path::PathBuf, String> {
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().map_err(|e| format!("Could not read the current directory: {e}"))?
    } else {
        std::path::PathBuf::from(workspace)
    };
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err("Memory File only accepts relative paths inside the workspace.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err(
                "Path rejected: leaving the workspace with '..' is not allowed.".to_string(),
            );
        }
    }
    Ok(base.join(rel_path))
}
