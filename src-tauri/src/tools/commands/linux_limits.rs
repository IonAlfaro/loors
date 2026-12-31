//! Memory and process limits of a command on Linux.

use tokio::process::Command;

// Opt-in Linux isolation. Never fall back to a host shell when requested.
#[cfg(target_os = "linux")]
pub(in crate::tools) fn linux_shell_memory_limit(value: Option<&str>) -> Result<u64, String> {
    let mib = match value {
        None => 4096,
        Some(value) => value
            .parse::<u64>()
            .ok()
            .filter(|n| (256..=32768).contains(n))
            .ok_or("LOORS_LINUX_SHELL_MEMORY_MIB must be between 256 and 32768")?,
    };
    Ok(mib * 1024 * 1024)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_shell_limits_tests {
    use super::super::linux_shell_memory_limit;

    #[test]
    fn memory_limit_validates_operator_configuration() {
        assert_eq!(linux_shell_memory_limit(None).unwrap(), 4096 * 1024 * 1024);
        assert_eq!(
            linux_shell_memory_limit(Some("512")).unwrap(),
            512 * 1024 * 1024
        );
        for value in ["0", "255", "32769", "unlimited", "-1", ""] {
            assert!(linux_shell_memory_limit(Some(value)).is_err());
        }
    }
}

// Check the effective cgroup files before any agent-controlled code runs.
// systemd may accept settings even when a controller is not delegated.
#[cfg(target_os = "linux")]
pub(in crate::tools) fn linux_cgroup_command(
    sandbox: Command,
    memory: u64,
) -> Result<Command, String> {
    if !std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").is_file() {
        return Err("linux-cgroup isolation requires cgroup v2".into());
    }
    let binary = ["/usr/bin/systemd-run", "/bin/systemd-run"]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        .ok_or("linux-cgroup isolation requires systemd-run")?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| "Cannot generate cgroup scope name")?;
    let unit = format!("loors-{}.scope", hex::encode(random));
    let guard = r#"
set -eu
unit=$1
limit=$2
shift 2
IFS= read -r group < /proc/self/cgroup
case "$group" in
    0::/*/"$unit") ;;
    *) echo 'Loors: unexpected cgroup membership' >&2; exit 125 ;;
esac
dir=/sys/fs/cgroup/${group#0::}
IFS= read -r mem < "$dir/memory.max"
IFS= read -r swap < "$dir/memory.swap.max"
IFS= read -r tasks < "$dir/pids.max"
read -r quota period < "$dir/cpu.max"
if ! [ "$mem" -gt 0 ] || ! [ "$mem" -le "$limit" ] ||
   ! [ "$swap" -eq 0 ] || ! [ "$tasks" -gt 0 ] || ! [ "$tasks" -le 128 ] ||
   ! [ "$period" -gt 0 ] || ! [ "$quota" -gt 0 ] ||
   ! [ "$quota" -le "$((period * 2))" ]; then
    echo 'Loors: effective cgroup limits unavailable' >&2
    exit 125
fi
exec "$@"
"#;
    let mut cmd = crate::host_env::host(Command::new(binary));
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C");
    // These are only for contacting the user systemd manager, not the sandbox.
    for key in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
        if let Some(value) = crate::host_env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.args([
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--no-ask-password",
        "--expand-environment=no",
        "--property=TasksMax=128",
        "--property=CPUQuota=200%",
        "--property=MemorySwapMax=0",
        "--property=RuntimeMaxSec=3600",
        "--property=TimeoutStopSec=5s",
        "--property=KillMode=control-group",
        "--property=OOMPolicy=kill",
    ])
    .arg(format!("--unit={unit}"))
    .arg(format!("--property=MemoryMax={memory}"))
    .args(["--", "/bin/sh", "-c", guard, "loors-cgroup-guard", &unit])
    .arg(memory.to_string())
    .arg(sandbox.as_std().get_program())
    .args([
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "LANG",
        "C",
    ])
    .args(sandbox.as_std().get_args());
    Ok(cmd)
}

// Stop the transient scope, not merely the systemd-run client or its process group.
#[cfg(target_os = "linux")]
pub(in crate::tools) struct LinuxScopeGuard(Option<String>);

#[cfg(target_os = "linux")]
impl LinuxScopeGuard {
    pub(in crate::tools) fn for_command(cmd: &Command) -> Self {
        let command = cmd.as_std();
        let program = command.get_program().to_str();
        if !matches!(program, Some("/usr/bin/systemd-run" | "/bin/systemd-run")) {
            return Self(None);
        }
        let unit = command
            .get_args()
            .take_while(|arg| *arg != "--")
            .filter_map(|arg| arg.to_str()?.strip_prefix("--unit="))
            .find(|unit| valid_loors_scope(unit));
        Self(unit.map(str::to_owned))
    }
}

#[cfg(target_os = "linux")]
pub(in crate::tools) fn valid_loors_scope(unit: &str) -> bool {
    unit.strip_prefix("loors-")
        .and_then(|s| s.strip_suffix(".scope"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(target_os = "linux")]
impl Drop for LinuxScopeGuard {
    fn drop(&mut self) {
        let Some(unit) = self.0.take() else {
            return;
        };
        // Do not block the async executor during cancellation.
        let _ = std::thread::Builder::new()
            .name("loors-scope-cleanup".into())
            .spawn(move || {
                let Some(binary) = ["/usr/bin/systemctl", "/bin/systemctl"]
                    .into_iter()
                    .find(|path| std::path::Path::new(path).is_file())
                else {
                    return;
                };
                let mut cmd = crate::host_env::host(std::process::Command::new(binary));
                cmd.env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("LANG", "C");
                for key in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
                    if let Some(value) = crate::host_env::var_os(key) {
                        cmd.env(key, value);
                    }
                }
                let Ok(mut child) = cmd
                    .args(["--user", "--no-ask-password", "--no-block", "stop", &unit])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                else {
                    return;
                };
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while std::time::Instant::now() < deadline {
                    match child.try_wait() {
                        Ok(Some(_)) => return,
                        Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
                        Err(_) => break,
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
            });
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
pub(in crate::tools) fn scope_cleanup_accepts_only_generated_unit_names() {
    assert!(valid_loors_scope(
        "loors-0123456789abcdef0123456789abcdef.scope"
    ));
    assert!(!valid_loors_scope("user.slice"));
    assert!(!valid_loors_scope("loors-*.scope"));
    assert!(!valid_loors_scope(
        "loors-0123456789abcdef0123456789abcdef.service"
    ));
}
