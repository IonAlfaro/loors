//! Builds the sandboxed shell of each system and streams its output.

use super::*;
use tokio::process::Command;

#[cfg(target_os = "linux")]
pub(super) fn linux_standard_shell_command(
    root: &std::path::Path,
    script: &str,
) -> Result<Command, String> {
    let binary = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        .ok_or("Linux shell sandbox requires bubblewrap (install the 'bubblewrap' package)")?;
    let root_text = root.to_str().ok_or("Project path is not valid UTF-8")?;
    let home = dirs::home_dir().ok_or("Home directory unavailable")?;
    let home_text = home.to_str().ok_or("Home directory is not valid UTF-8")?;
    let mut cmd = crate::host_env::host(Command::new(binary));
    cmd.env_clear()
        .env(
            "PATH",
            sandbox_path(
                home_text,
                crate::host_env::var("PATH").ok().as_deref(),
                false,
            ),
        )
        .env("HOME", &home)
        .env("TMPDIR", "/tmp")
        .env(
            "LANG",
            crate::host_env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into()),
        );
    for key in SANDBOX_TOOLCHAIN_ENV {
        if let Some(value) = crate::host_env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let ssh_auth_sock = std::env::var("SSH_AUTH_SOCK").ok();
    cmd.args(linux_standard_bwrap_args(
        root_text,
        home_text,
        ssh_auth_sock.as_deref(),
    ))
    .args(["--", "/bin/sh", "-c", script]);
    Ok(cmd)
}

pub(super) fn validate_sandbox_project(root: &std::path::Path) -> Result<(), String> {
    check_workspace_containment(root, root)?;
    #[cfg(unix)]
    {
        use std::path::Path;
        // Never expose OS trees, device files, runtime sockets, or the entire
        // user-data directory as a writable project.
        for protected in [
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/dev",
            "/proc",
            "/sys",
            "/run",
            "/var/run",
            "/boot",
            "/root",
            "/nix/store",
            "/System",
            "/Library",
            "/Applications",
        ] {
            if root.starts_with(Path::new(protected)) {
                return Err("Select a project outside protected system directories".into());
            }
        }
        if [
            "/home",
            "/Users",
            "/var",
            "/private",
            "/private/var",
            "/opt",
            "/mnt",
            "/media",
            "/Volumes",
        ]
        .iter()
        .any(|path| root == Path::new(path))
        {
            return Err("Select a specific project directory, not a system or volume root".into());
        }
        if let Some(data) = dirs::data_local_dir().and_then(|p| p.canonicalize().ok()) {
            if root.starts_with(&data) || data.starts_with(root) {
                return Err("Application data directory cannot be an isolated project".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
pub(super) fn automatic_shell_mode_selects_platform_backend_without_environment_settings() {
    assert_eq!(
        automatic_shell_mode("linux", ShellIsolation::Strict, false),
        "linux"
    );
    assert_eq!(
        automatic_shell_mode("macos", ShellIsolation::Strict, false),
        "macos"
    );
    assert_eq!(
        automatic_shell_mode("windows", ShellIsolation::Host, false),
        "host"
    );
    assert_eq!(
        automatic_shell_mode("windows", ShellIsolation::Sandbox, false),
        "windows-standard"
    );
    assert_eq!(
        automatic_shell_mode("unknown", ShellIsolation::default(), false),
        "unsupported"
    );
    assert!(!shell_mode_allowed(
        automatic_shell_mode("windows", ShellIsolation::Strict, true),
        true
    ));
}

fn powershell_command(program: &str, script: &str) -> Command {
    let mut cmd = crate::host_env::host(Command::new(program));
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &powershell_host_script(script),
    ]);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// The command in the sandbox of Windows.
#[cfg(windows)]
pub(super) fn low_shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
    let mut cmd = powershell_command(windows_low::PROGRAM, script);
    restrict_shell_environment(&mut cmd);
    windows_low::set_folders(&mut cmd);
    cmd.current_dir(host_shell_directory(root));
    Ok(cmd)
}

pub(crate) fn shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
    let checked_root = authorize_workspace(root)?;
    let root = checked_root.as_path();
    let mode = current_shell_mode()?;
    if !shell_mode_allowed(&mode, isolated_tools_required()) {
        return Err("Isolated tools policy requires a supported shell sandbox".into());
    }
    if matches!(
        mode.as_str(),
        "linux" | "linux-cgroup" | "macos" | "linux-standard" | "macos-standard"
    ) {
        validate_sandbox_project(root)?;
    }
    if matches!(mode.as_str(), "linux" | "linux-cgroup") {
        #[cfg(target_os = "linux")]
        {
            if !root.is_absolute() || root.parent().is_none() || !root.is_dir() {
                return Err("Invalid isolated workspace".into());
            }
            let binary = ["/usr/bin/bwrap", "/bin/bwrap"]
                .into_iter()
                .find(|path| std::path::Path::new(path).is_file())
                .ok_or("Linux shell isolation requires bubblewrap")?;
            let mut cmd = crate::host_env::host(Command::new(binary));
            cmd.env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", "/tmp")
                .env("TMPDIR", "/tmp")
                .env("LANG", "C");
            cmd.args([
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--cap-drop",
                "ALL",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
            ]);
            for path in ["/usr", "/bin", "/lib", "/lib64"] {
                if std::path::Path::new(path).is_dir() {
                    cmd.args(["--ro-bind", path, path]);
                }
            }
            if std::path::Path::new("/etc/ld.so.cache").is_file() {
                cmd.args(["--ro-bind", "/etc/ld.so.cache", "/etc/ld.so.cache"]);
            }
            // prlimit is launched inside the namespace. Both soft and hard
            // limits are set so an unprivileged child cannot raise them.
            let prlimit = ["/usr/bin/prlimit", "/bin/prlimit"]
                .into_iter()
                .find(|path| std::path::Path::new(path).is_file())
                .ok_or("Linux shell isolation requires util-linux prlimit")?;
            let memory_setting = match std::env::var("LOORS_LINUX_SHELL_MEMORY_MIB") {
                Ok(value) => Some(value),
                Err(std::env::VarError::NotPresent) => None,
                Err(_) => return Err("Invalid Linux shell memory configuration".into()),
            };
            let memory = linux_shell_memory_limit(memory_setting.as_deref())?;
            let address_limit = format!("--as={memory}:{memory}");
            cmd.arg("--bind")
                .arg(root)
                .arg("/workspace")
                .args(["--chdir", "/workspace", "--", prlimit])
                .arg(address_limit)
                .args([
                    "--core=0:0",
                    "--nofile=1024:1024",
                    "--fsize=1073741824:1073741824",
                    "--",
                    "/bin/sh",
                    "-c",
                    script,
                ]);
            if mode == "linux-cgroup" {
                return linux_cgroup_command(cmd, memory);
            }
            return Ok(cmd);
        }
        #[cfg(not(target_os = "linux"))]
        return Err("Linux shell isolation is unavailable on this platform".into());
    }
    if mode == "macos" {
        #[cfg(target_os = "macos")]
        return macos_shell_command(root, script);
        #[cfg(not(target_os = "macos"))]
        return Err("macOS shell isolation is unavailable on this platform".into());
    }
    if mode == "macos-standard" {
        #[cfg(target_os = "macos")]
        return macos_standard_shell_command(root, script);
        #[cfg(not(target_os = "macos"))]
        return Err("macOS shell sandbox is unavailable on this platform".into());
    }
    if mode == "linux-standard" {
        #[cfg(target_os = "linux")]
        return linux_standard_shell_command(root, script);
        #[cfg(not(target_os = "linux"))]
        return Err("Linux shell sandbox is unavailable on this platform".into());
    }
    if mode == "windows-standard" {
        #[cfg(windows)]
        {
            windows_low::check_project(root)?;
            return low_shell_command(root, script);
        }
        #[cfg(not(windows))]
        return Err("Windows shell sandbox is unavailable on this platform".into());
    }
    if mode != "host" {
        return Err(
            "No supported shell isolation backend for this platform or configuration".into(),
        );
    }
    let mut cmd = if cfg!(target_os = "windows") {
        powershell_command("powershell", script)
    } else {
        let mut c = crate::host_env::host(Command::new("sh"));
        c.args(["-c", script]);
        c
    };
    restrict_shell_environment(&mut cmd);
    cmd.current_dir(host_shell_directory(root));
    Ok(cmd)
}

/// Who waits for the commands that some work runs.
#[derive(Clone)]
pub(crate) struct Waiter {
    /// Gets a copy of what they print as they print it.
    pub(crate) live: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    /// The session that keeps, as a background task, a command that takes too long. Without
    /// one the command is stopped.
    pub(crate) owner: Option<String>,
}

tokio::task_local! {
    static WAITER: Waiter;
}

pub(crate) async fn waited_by<T>(waiter: Waiter, work: impl std::future::Future<Output = T>) -> T {
    WAITER.scope(waiter, work).await
}

pub(super) fn current_waiter() -> Option<Waiter> {
    WAITER.try_with(Waiter::clone).ok()
}

/// Drain a pipe without retaining more than the configured byte limit.
#[cfg(not(windows))]
pub(super) async fn bounded_read<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let _ = WAITER.try_with(|waiter| waiter.live.send(buf[..n].to_vec()));
        let take = n.min(limit.saturating_sub(kept.len()));
        kept.extend_from_slice(&buf[..take]);
        truncated |= take < n;
    }
    let mut result = String::from_utf8_lossy(&kept).into_owned();
    if truncated {
        result.push_str("\n... [truncated]");
    }
    Ok(result)
}

// On Unix, keep each command in its own process group and terminate that
// group when execution is cancelled or times out. This is not a sandbox.
#[cfg(unix)]
pub(super) struct ProcessGroupGuard(pub(super) Option<u32>);
#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            // Negative PID addresses the dedicated process group.
            let _ = crate::host_env::host(std::process::Command::new("/bin/kill"))
                .args(["-KILL", "--", &format!("-{pid}")])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

// Stage only byte buffers explicitly approved by the trusted parent. Never
// enumerate a real project or open a caller-supplied source path here.
// This is a conservative initial policy, not a general secret detector.

// Fixed location shared by startup and the eventual authorized writer.
#[cfg(windows)]
pub(crate) fn appcontainer_recovery_inventory() -> impl serde::Serialize {
    let Some(directory) = dirs::data_local_dir() else {
        return broker_workspace::RecoveryInventory {
            incomplete: true,
            ..Default::default()
        };
    };
    broker_workspace::scan_recovery(&directory.join("loors").join("appcontainer-recovery"))
}

#[cfg(windows)]
pub(crate) fn appcontainer_recovery_listing() -> impl serde::Serialize {
    let Some(directory) = dirs::data_local_dir() else {
        return serde_json::json!({"inventory":{"valid":0,"unreadable":0,"unbound":0,"creation_without_identity":0,"stored_bytes":0,"capacity_reached":false,"incomplete":true},"entries":[]});
    };
    serde_json::to_value(broker_workspace::list_recovery(
        &directory.join("loors").join("appcontainer-recovery")
    )).unwrap_or_else(|_| serde_json::json!({"inventory":{"valid":0,"unreadable":0,"unbound":0,"creation_without_identity":0,"stored_bytes":0,"capacity_reached":false,"incomplete":true},"entries":[]}))
}

#[cfg(windows)]
pub(crate) fn valid_appcontainer_recovery_id(id: &str) -> bool {
    broker_workspace::valid_id(id)
}

#[cfg(windows)]
pub(crate) fn inspect_appcontainer_recovery(
    id: &str,
    selected_project: &std::path::Path,
) -> Result<&'static str, String> {
    let directory = dirs::data_local_dir()
        .ok_or("Recovery directory unavailable")?
        .join("loors")
        .join("appcontainer-recovery");
    broker_workspace::inspect(&directory, id, selected_project)
        .map_err(|_| "Recovery record could not be verified".to_owned())
}

#[cfg(windows)]
pub(crate) fn preflight_appcontainer_recovery_batch(
    group_id: &str,
    project: &std::path::Path,
) -> Result<serde_json::Value, String> {
    let directory = dirs::data_local_dir()
        .ok_or("Recovery directory unavailable")?
        .join("loors")
        .join("appcontainer-recovery");
    let plan = broker_workspace::preflight_batch(&directory, group_id, project)
        .map_err(|_| "Recovery batch could not be verified")?;
    let fingerprint = plan
        .fingerprint()
        .map_err(|_| "Recovery plan unavailable")?;
    Ok(serde_json::json!({"plan": plan, "fingerprint": fingerprint}))
}

#[cfg(windows)]
pub(crate) fn execute_appcontainer_recovery_batch(
    group_id: &str,
    project: &std::path::Path,
    expected_fingerprint: &str,
    confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
) -> Result<serde_json::Value, String> {
    if expected_fingerprint.len() != 64
        || !expected_fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Invalid recovery plan fingerprint".into());
    }
    let directory = dirs::data_local_dir()
        .ok_or("Recovery directory unavailable")?
        .join("loors")
        .join("appcontainer-recovery");
    let result = broker_workspace::execute_reviewed_batch(
        &directory,
        group_id,
        project,
        expected_fingerprint,
        confirm,
    )
    .map_err(|_| "Recovery batch stopped; inspect recovery records before retrying")?;
    serde_json::to_value(result).map_err(|_| "Recovery result unavailable".to_owned())
}

#[cfg(windows)]
pub(crate) fn restore_any_appcontainer_recovery(
    id: &str,
    selected_project: &std::path::Path,
    confirm: impl FnOnce(&std::path::Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> Result<&'static str, String> {
    let directory = dirs::data_local_dir()
        .ok_or("Recovery directory unavailable")?
        .join("loors")
        .join("appcontainer-recovery");
    broker_workspace::restore_any(&directory, id, selected_project, confirm)
        .map_err(|_| "Recovery refused or failed; recovery records retained".to_owned())
}

#[cfg(windows)]
pub(crate) fn discard_appcontainer_recovery(
    id: &str,
    selected_project: &std::path::Path,
    confirm: impl FnOnce(&std::path::Path) -> bool,
) -> Result<&'static str, String> {
    let directory = dirs::data_local_dir()
        .ok_or("Recovery directory unavailable")?
        .join("loors")
        .join("appcontainer-recovery");
    broker_workspace::discard(&directory, id, selected_project, confirm)
        .map_err(|_| "Recovery record deletion refused or failed".to_owned())
}
