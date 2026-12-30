//! Runs a workflow's commands, on the host sandbox or in a container.

use super::isolated_policy::isolated_workflow_workspace;
use crate::engine::types::LogStreamKind;
use crate::text::truncate;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(super) enum ShellRunError {
    Cancelled,
    Failed(String),
}

/// The command to run: as given, or inside a throwaway Docker container with the workspace
/// mounted when `docker_image` is set. `offline` also cuts the container off the network.
///
/// The returned [`StepContainer`] removes the container unless the step is marked finished.
///
/// The command reaches the container base64-encoded, so the host shell (PowerShell on Windows,
/// `sh` elsewhere) never reads its quotes or `$`: only the container's shell does.
pub(super) fn sandboxed_command(
    command: &str,
    docker_image: &str,
    workspace: &str,
    offline: bool,
) -> (String, StepContainer) {
    use base64::Engine as _;
    if docker_image.trim().is_empty() {
        return (command.to_string(), StepContainer(None));
    }
    // Only has to be unique among the containers of this machine.
    static STEP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = format!(
        "loors-step-{}-{}",
        std::process::id(),
        STEP.fetch_add(1, Ordering::Relaxed)
    );
    let ws_abs = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string())
    } else {
        workspace.to_string()
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(command);
    let network = if offline { "--network none " } else { "" };
    let mount = host_quote(&format!("{ws_abs}:/workspace"));
    let wrapped = format!(
        "docker run --rm --name {name} {network}-v {mount} -w /workspace {} sh -c 'echo {encoded} | base64 -d > /tmp/loors-step.sh && . /tmp/loors-step.sh'",
        docker_image.trim()
    );
    (wrapped, StepContainer(Some(name)))
}

/// The container of a Docker step. Killing the `docker` client (a timeout, a Stop, the run's
/// deadline) leaves the container running, so dropping this removes it.
pub(super) struct StepContainer(Option<String>);

impl StepContainer {
    /// The command ran to its end, so `--rm` already took care of the container.
    pub(super) fn finished(&mut self) {
        self.0 = None;
    }
}

impl Drop for StepContainer {
    fn drop(&mut self) {
        if let Some(name) = self.0.take() {
            crate::kernel::remove_container(&name);
        }
    }
}

/// A literal single-quoted argument for the host shell.
pub(super) fn host_quote(value: &str) -> String {
    let quote = if cfg!(windows) { "''" } else { "'\\''" };
    format!("'{}'", value.replace('\'', quote))
}

pub(super) async fn run_shell_command<F>(
    command_str: &str,
    workspace: &str,
    timeout_sec: u64,
    cancel: &Arc<AtomicBool>,
    on_line: F,
) -> Result<(i32, String, String), ShellRunError>
where
    F: Fn(LogStreamKind, String),
{
    if cancel.load(Ordering::SeqCst) {
        return Err(ShellRunError::Cancelled);
    }
    let workspace_path = if workspace.trim().is_empty() {
        "."
    } else {
        workspace
    };
    let root = Path::new(workspace_path)
        .canonicalize()
        .map_err(|_| ShellRunError::Failed("Invalid workflow workspace".into()))?;
    if !root.is_dir() {
        return Err(ShellRunError::Failed(
            "Workflow workspace is not a directory".into(),
        ));
    }
    if crate::tools::commands::isolated_tools_required() {
        let configured = std::env::var_os("LOORS_ISOLATED_WORKSPACE").ok_or_else(|| {
            ShellRunError::Failed(
                "LOORS_ISOLATED_WORKSPACE is required for isolated workflow shell nodes".into(),
            )
        })?;
        let configured = std::path::PathBuf::from(configured);
        if !configured.is_absolute() {
            return Err(ShellRunError::Failed(
                "LOORS_ISOLATED_WORKSPACE must be absolute".into(),
            ));
        }
        let allowed = configured
            .canonicalize()
            .map_err(|_| ShellRunError::Failed("Invalid operator-authorized workspace".into()))?;
        isolated_workflow_workspace(&root, &allowed).map_err(ShellRunError::Failed)?;
    }
    let mut cmd =
        crate::tools::commands::shell_command(&root, command_str).map_err(ShellRunError::Failed)?;
    let output = crate::tools::commands::bounded_output(&mut cmd, timeout_sec.clamp(1, 900));
    tokio::pin!(output);
    let result = loop {
        tokio::select! {
            result = &mut output => break result,
            _ = tokio::time::sleep(Duration::from_millis(80)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(ShellRunError::Cancelled);
                }
            }
        }
    }
    .map_err(|e| ShellRunError::Failed(format!("Workflow command failed: {e}")))?;
    if cancel.load(Ordering::SeqCst) {
        return Err(ShellRunError::Cancelled);
    }
    let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    // Keep event output bounded as well as the captured process output.
    for (stream, text) in [
        (LogStreamKind::Stdout, &stdout),
        (LogStreamKind::Stderr, &stderr),
    ] {
        for line in text.lines().take(256) {
            on_line(stream.clone(), truncate(line, 2048));
        }
        if text.lines().nth(256).is_some() {
            on_line(stream, "[Further lines omitted from workflow log]".into());
        }
    }
    Ok((result.status.code().unwrap_or(-1), stdout, stderr))
}
