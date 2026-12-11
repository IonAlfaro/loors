use super::*;

pub async fn capture_git_diff(workspace: &str) -> String {
    // Outside a repository git prints its usage text; that is noise, not a diff.
    if run_git(workspace, &["rev-parse", "--is-inside-work-tree"])
        .await
        .trim()
        != "true"
    {
        return String::new();
    }
    let diff = run_git(workspace, &["diff", "--no-color"]).await;
    if diff.trim().is_empty() {
        run_git(workspace, &["status", "--short"]).await
    } else {
        diff
    }
}

pub(super) async fn run_git(workspace: &str, args: &[&str]) -> String {
    let mut cmd = crate::host_env::host(Command::new("git"));
    cmd.args(args);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    if !workspace.trim().is_empty() && workspace != "." {
        cmd.current_dir(workspace);
    }
    match cmd.output().await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            if stdout.trim().is_empty() {
                String::from_utf8_lossy(&out.stderr).to_string()
            } else {
                stdout
            }
        }
        Err(e) => format!("git no disponible: {e}"),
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
