//! Module for command execution and related tools.
//! Extracts the run_cmd, debug_crash, differential_test, sql_query and docker_exec functions
//! of the main tools/mod.rs module to reduce its size.

use serde_json::{json, Value};
use tokio::process::Command;

use super::{resolve_safe_path, workspace_root};

// Host shell commands should not inherit provider tokens or application secrets.
// This reduces accidental disclosure; it is not filesystem or network isolation.
pub(super) fn restrict_shell_environment(cmd: &mut Command) {
    cmd.env_clear();
    for key in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "PATHEXT",
        "COMSPEC",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    // Piped Python otherwise uses the ANSI code page on Windows.
    cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
}

// Opt-in Linux isolation. Never fall back to a host shell when requested.
#[cfg(target_os = "linux")]
fn linux_shell_memory_limit(value: Option<&str>) -> Result<u64, String> {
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
    use super::linux_shell_memory_limit;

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
fn linux_cgroup_command(sandbox: Command, memory: u64) -> Result<Command, String> {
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
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C");
    // These are only for contacting the user systemd manager, not the sandbox.
    for key in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
        if let Some(value) = std::env::var_os(key) {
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
pub(super) struct LinuxScopeGuard(Option<String>);

#[cfg(target_os = "linux")]
impl LinuxScopeGuard {
    pub(super) fn for_command(cmd: &Command) -> Self {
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
fn valid_loors_scope(unit: &str) -> bool {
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
                let mut cmd = std::process::Command::new(binary);
                cmd.env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("LANG", "C");
                for key in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
                    if let Some(value) = std::env::var_os(key) {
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
fn scope_cleanup_accepts_only_generated_unit_names() {
    assert!(valid_loors_scope(
        "loors-0123456789abcdef0123456789abcdef.scope"
    ));
    assert!(!valid_loors_scope("user.slice"));
    assert!(!valid_loors_scope("loors-*.scope"));
    assert!(!valid_loors_scope(
        "loors-0123456789abcdef0123456789abcdef.service"
    ));
}

// Experimental Seatbelt profile. sandbox-exec is deprecated by Apple;
// do not use it as a fallback or claim full App Sandbox support.
#[cfg(target_os = "macos")]
fn macos_shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
    let root = root
        .canonicalize()
        .map_err(|_| "Invalid isolated workspace")?;
    if !root.is_dir()
        || root.parent().is_none()
        || [
            "/Users",
            "/private",
            "/Volumes",
            "/System",
            "/Library",
            "/usr",
            "/Applications",
        ]
        .iter()
        .any(|path| root == std::path::Path::new(path))
        || dirs::home_dir()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|home| home.starts_with(&root))
    {
        return Err("Select a specific project directory for macOS isolation".into());
    }
    let binary = "/usr/bin/sandbox-exec";
    if !std::path::Path::new(binary).is_file() {
        return Err("macOS shell isolation requires sandbox-exec".into());
    }
    // The project path is a parameter, never interpolated into SBPL source.
    let profile = r#"
(version 1)
(deny default)
(allow process-fork)
(allow process-exec)
(allow process-info* (target same-sandbox))
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read*
    (subpath "/System/Library")
    (subpath "/usr/lib")
    (subpath "/usr/bin")
    (subpath "/usr/share")
    (subpath "/bin")
    (literal "/dev/null")
    (literal "/dev/urandom")
    (literal "/dev/random"))
(allow file-read* file-write* (subpath (param "WORKSPACE")))
(allow file-write* (literal "/dev/null"))
(deny network*)
"#;
    let mut parameter = std::ffi::OsString::from("WORKSPACE=");
    parameter.push(&root);
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .env("TMPDIR", &root)
        .env("LANG", "C")
        .current_dir(&root)
        .args(["-p", profile, "-D"])
        .arg(parameter)
        .args(["/bin/sh", "-c", script]);
    Ok(cmd)
}

#[cfg(all(test, target_os = "macos"))]
mod macos_isolation_tests {
    use super::*;

    #[tokio::test]
    async fn project_write_allowed_and_external_file_access_denied() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "outside").unwrap();
        let root = project.path().canonicalize().unwrap();
        let mut cmd = macos_shell_command(&root,
            "printf allowed > result.txt && ! /bin/cat \"$OUTSIDE\" && ! (printf denied > \"$OUTSIDE\")").unwrap();
        cmd.env("OUTSIDE", &secret);
        let output = bounded_output(&mut cmd, 15).await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(root.join("result.txt")).unwrap(),
            "allowed"
        );
        assert_eq!(std::fs::read_to_string(secret).unwrap(), "outside");
    }
}

// Operator policy; unknown nonempty settings fail closed.
pub(crate) fn isolated_tools_required() -> bool {
    match std::env::var("LOORS_REQUIRE_ISOLATED_TOOLS") {
        Err(std::env::VarError::NotPresent) => false,
        Ok(value) => !matches!(value.as_str(), "0" | "false"),
        Err(_) => true,
    }
}

// Resolve both sides before checking containment; never trust a client-supplied root.
pub(crate) fn authorize_workspace(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let root = root
        .canonicalize()
        .map_err(|_| "Invalid workspace directory")?;
    if !root.is_dir() {
        return Err("Workspace must be a directory".into());
    }
    if !isolated_tools_required() {
        return Ok(root);
    }
    let configured = std::env::var_os("LOORS_ISOLATED_WORKSPACE")
        .ok_or("LOORS_ISOLATED_WORKSPACE is required in isolated tools mode")?;
    let configured = std::path::PathBuf::from(configured);
    if !configured.is_absolute() {
        return Err("Authorized workspace must be absolute".into());
    }
    let allowed = configured
        .canonicalize()
        .map_err(|_| "Invalid authorized workspace")?;
    check_workspace_containment(&root, &allowed)?;
    Ok(root)
}

fn check_workspace_containment(
    root: &std::path::Path,
    allowed: &std::path::Path,
) -> Result<(), String> {
    if !allowed.is_dir()
        || allowed.parent().is_none()
        || dirs::home_dir()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|home| home.starts_with(allowed))
    {
        return Err("Select a specific project directory as authorized workspace".into());
    }
    if !root.starts_with(allowed) {
        return Err("Workspace outside authorized project directory".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn workspace_policy_uses_component_containment() {
    let parent = tempfile::tempdir().unwrap();
    let allowed = parent.path().join("project");
    let sibling = parent.path().join("project-other");
    std::fs::create_dir_all(allowed.join("nested")).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    let allowed = allowed.canonicalize().unwrap();
    assert!(check_workspace_containment(&allowed.join("nested"), &allowed).is_ok());
    assert!(check_workspace_containment(&sibling.canonicalize().unwrap(), &allowed).is_err());
}

// Only the strict backends satisfy the operator-required isolation policy.
fn shell_mode_allowed(mode: &str, required: bool) -> bool {
    !required || matches!(mode, "linux" | "linux-cgroup" | "macos")
}

/// User-selectable command isolation on Linux and macOS. Windows always runs
/// host commands, each still subject to the agent permission policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellIsolation {
    /// Read-only system and developer toolchains, network, writes limited to
    /// the project and package caches.
    #[default]
    Sandbox,
    /// Original policy: system binaries only, no network, project writes only.
    Strict,
    /// No sandbox.
    Host,
}

fn shell_preference_path() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("loors").join("shell.json"))
}

pub fn load_shell_isolation() -> ShellIsolation {
    #[derive(serde::Deserialize)]
    struct Saved {
        mode: ShellIsolation,
    }
    shell_preference_path()
        .and_then(|path| std::fs::read(path).ok())
        .filter(|raw| raw.len() <= 4096)
        .and_then(|raw| serde_json::from_slice::<Saved>(&raw).ok())
        .map_or_else(ShellIsolation::default, |saved| saved.mode)
}

pub fn save_shell_isolation(mode: ShellIsolation) -> Result<(), String> {
    use std::io::Write;
    let path = shell_preference_path().ok_or("Application data directory unavailable")?;
    let dir = path.parent().ok_or("Invalid settings path")?;
    std::fs::create_dir_all(dir).map_err(|_| "Cannot create settings directory")?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot write shell settings")?;
    tmp.write_all(json!({ "mode": mode }).to_string().as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Cannot write shell settings")?;
    tmp.persist(&path)
        .map_err(|_| "Cannot save shell settings")?;
    Ok(())
}

/// Whether LOORS_SHELL_ISOLATION or the isolated-tools policy fixes the mode,
/// so the UI preference has no effect.
pub fn shell_isolation_overridden() -> bool {
    std::env::var_os("LOORS_SHELL_ISOLATION").is_some() || isolated_tools_required()
}

#[cfg(test)]
#[test]
fn required_isolation_rejects_host_shell() {
    assert!(!shell_mode_allowed("host", true));
    assert!(!shell_mode_allowed("windows", true));
    assert!(shell_mode_allowed("linux-cgroup", true));
    assert!(shell_mode_allowed("macos", true));
    assert!(shell_mode_allowed("host", false));
}

// Automatically choose the supported platform's isolation mechanism.
// Windows Job Objects provide resource/process containment, not filesystem or
// network isolation; the restrictive policy must still reject that backend.
fn automatic_shell_mode(
    platform: &str,
    preference: ShellIsolation,
    required: bool,
) -> &'static str {
    let preference = if required {
        ShellIsolation::Strict
    } else {
        preference
    };
    match (platform, preference) {
        ("windows", _) => "host",
        ("linux" | "macos", ShellIsolation::Host) => "host",
        ("linux", ShellIsolation::Strict) => "linux",
        ("linux", ShellIsolation::Sandbox) => "linux-standard",
        ("macos", ShellIsolation::Strict) => "macos",
        ("macos", ShellIsolation::Sandbox) => "macos-standard",
        _ => "unsupported",
    }
}

// The "sandbox" mode confines writes, not reads: commands can read the whole
// system and HOME (toolchains, git and ssh configuration) and use the network,
// but may only modify the project, temporary files and these per-user
// toolchain and package-cache directories (relative to HOME).
#[cfg(any(test, target_os = "linux"))]
const SANDBOX_HOME_WRITABLE: &[&str] = &[
    ".cache",
    ".cargo",
    ".rustup",
    ".npm",
    ".nvm",
    ".volta",
    ".fnm",
    ".bun",
    ".deno",
    ".pyenv",
    ".rbenv",
    ".sdkman",
    ".local/bin",
    ".local/lib",
    ".local/share/pnpm",
    ".local/share/fnm",
    "go",
    ".gradle",
    ".m2",
    ".yarn",
    "Library/Caches",
    "Library/pnpm",
];

// Sensitive user credential stores masked in the Linux standard sandbox
// whenever present on the host (unless LOORS_SANDBOX_EXPOSE_HOME_SECRETS=1).
#[cfg(any(test, target_os = "linux"))]
const SANDBOX_HOME_HIDDEN_DIRS: &[&str] = &[
    ".ssh",
    ".aws",
    ".kube",
    ".gnupg",
    ".azure",
    ".docker",
    ".config/gcloud",
    ".config/gh",
    ".local/share/keyrings",
    ".local/share/loors",
];

#[cfg(any(test, target_os = "linux"))]
const SANDBOX_HOME_HIDDEN_FILES: &[&str] = &[
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials",
    ".cargo/credentials.toml",
];

/// PATH for sandboxed commands: the host PATH plus common per-user toolchain
/// directories (desktop launchers often start apps with a minimal PATH).
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn sandbox_path(home: &str, host_path: Option<&str>, macos: bool) -> String {
    let mut entries: Vec<String> = host_path
        .unwrap_or("")
        .split(':')
        .filter(|entry| entry.starts_with('/'))
        .map(str::to_owned)
        .collect();
    let mut extra = vec![
        format!("{home}/.cargo/bin"),
        format!("{home}/.local/bin"),
        format!("{home}/.bun/bin"),
        format!("{home}/.deno/bin"),
        format!("{home}/go/bin"),
        format!("{home}/.volta/bin"),
    ];
    if macos {
        extra.extend(
            ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"].map(String::from),
        );
    } else {
        extra.push("/home/linuxbrew/.linuxbrew/bin".into());
    }
    extra.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(String::from));
    for entry in extra {
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries.join(":")
}

/// bubblewrap arguments for the Linux "sandbox" mode: the filesystem is
/// mounted read-only, the network is shared, and only the project, private
/// temporary directories, toolchains and package caches are writable. /run is
/// replaced so commands cannot reach the session D-Bus or keyring daemons;
/// DNS configuration and the ssh agent socket are mounted back.
#[cfg(any(test, target_os = "linux"))]
fn linux_standard_bwrap_args_with_hidden(
    root: &str,
    home: &str,
    ssh_auth_sock: Option<&str>,
    hidden_dirs: &[String],
    hidden_files: &[String],
) -> Vec<String> {
    let mut args: Vec<String> = [
        "--unshare-all",
        "--share-net",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/var/tmp",
        "--tmpfs",
        "/run",
        "--ro-bind-try",
        "/run/systemd/resolve",
        "/run/systemd/resolve",
        "--ro-bind-try",
        "/run/NetworkManager",
        "/run/NetworkManager",
        "--ro-bind-try",
        "/run/resolvconf",
        "/run/resolvconf",
    ]
    .map(String::from)
    .to_vec();
    if let Some(socket) = ssh_auth_sock.filter(|path| path.starts_with('/')) {
        args.extend(["--bind-try".into(), socket.into(), socket.into()]);
    }
    if home.starts_with('/') && home != "/" {
        for relative in SANDBOX_HOME_WRITABLE {
            let path = format!("{home}/{relative}");
            args.extend(["--bind-try".into(), path.clone(), path]);
        }
        // Mask sensitive credential directories & files AFTER writable mounts
        // (e.g. .cargo/credentials.toml stays hidden even though .cargo is writable).
        for path in hidden_dirs {
            args.extend(["--tmpfs".into(), path.clone()]);
        }
        for path in hidden_files {
            args.extend(["--ro-bind".into(), "/dev/null".into(), path.clone()]);
        }
    }
    // Mounted last so the project is writable wherever it lives.
    args.extend([
        "--bind".into(),
        root.into(),
        root.into(),
        "--chdir".into(),
        root.into(),
    ]);
    args
}

#[cfg(any(test, target_os = "linux"))]
fn linux_standard_bwrap_args(root: &str, home: &str, ssh_auth_sock: Option<&str>) -> Vec<String> {
    let expose = std::env::var("LOORS_SANDBOX_EXPOSE_HOME_SECRETS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut hidden_dirs = Vec::new();
    let mut hidden_files = Vec::new();
    if !expose && home.starts_with('/') && home != "/" {
        for relative in SANDBOX_HOME_HIDDEN_DIRS {
            let path = format!("{home}/{relative}");
            if std::path::Path::new(&path).is_dir() {
                hidden_dirs.push(path);
            }
        }
        for relative in SANDBOX_HOME_HIDDEN_FILES {
            let path = format!("{home}/{relative}");
            if std::path::Path::new(&path).is_file() {
                hidden_files.push(path);
            }
        }
    }
    linux_standard_bwrap_args_with_hidden(root, home, ssh_auth_sock, &hidden_dirs, &hidden_files)
}

/// Seatbelt profile for the macOS "sandbox" mode. Later rules take
/// precedence: everything is allowed (reads, network, processes), all writes
/// are denied, then the project, temporary files, toolchains and package
/// caches are writable again. Paths are parameters, never interpolated.
#[cfg(any(test, target_os = "macos"))]
const MACOS_STANDARD_PROFILE: &str = r#"
(version 1)
(allow default)
(deny file-write*)
(allow file-write*
    (subpath (param "WORKSPACE"))
    (subpath (param "TMPDIR"))
    (subpath "/private/var/folders")
    (subpath "/private/tmp")
    (literal "/dev/null") (literal "/dev/zero") (literal "/dev/tty")
    (literal "/dev/dtracehelper") (regex #"^/dev/fd/")
    (subpath (string-append (param "HOME") "/.cache"))
    (subpath (string-append (param "HOME") "/.cargo"))
    (subpath (string-append (param "HOME") "/.rustup"))
    (subpath (string-append (param "HOME") "/.npm"))
    (subpath (string-append (param "HOME") "/.nvm"))
    (subpath (string-append (param "HOME") "/.volta"))
    (subpath (string-append (param "HOME") "/.fnm"))
    (subpath (string-append (param "HOME") "/.bun"))
    (subpath (string-append (param "HOME") "/.deno"))
    (subpath (string-append (param "HOME") "/.pyenv"))
    (subpath (string-append (param "HOME") "/.rbenv"))
    (subpath (string-append (param "HOME") "/.sdkman"))
    (subpath (string-append (param "HOME") "/.local/bin"))
    (subpath (string-append (param "HOME") "/.local/lib"))
    (subpath (string-append (param "HOME") "/go"))
    (subpath (string-append (param "HOME") "/.gradle"))
    (subpath (string-append (param "HOME") "/.m2"))
    (subpath (string-append (param "HOME") "/.yarn"))
    (subpath (string-append (param "HOME") "/Library/Caches"))
    (subpath (string-append (param "HOME") "/Library/pnpm")))
"#;

#[cfg(any(target_os = "linux", target_os = "macos"))]
const SANDBOX_TOOLCHAIN_ENV: &[&str] = &[
    "CARGO_HOME",
    "RUSTUP_HOME",
    "NVM_DIR",
    "PYENV_ROOT",
    "GOPATH",
    "GOROOT",
    "JAVA_HOME",
    "VOLTA_HOME",
    "BUN_INSTALL",
    "SSH_AUTH_SOCK",
    "TERM",
];

#[cfg(target_os = "macos")]
fn macos_standard_shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
    let binary = "/usr/bin/sandbox-exec";
    if !std::path::Path::new(binary).is_file() {
        return Err("macOS shell sandbox requires sandbox-exec".into());
    }
    let home = dirs::home_dir().ok_or("Home directory unavailable")?;
    let home_text = home.to_str().ok_or("Home directory is not valid UTF-8")?;
    let tmp = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    let param = |name: &str, value: &std::path::Path| {
        let mut parameter = std::ffi::OsString::from(format!("{name}="));
        parameter.push(value);
        parameter
    };
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env(
            "PATH",
            sandbox_path(home_text, std::env::var("PATH").ok().as_deref(), true),
        )
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env(
            "LANG",
            std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into()),
        );
    for key in SANDBOX_TOOLCHAIN_ENV {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.current_dir(root)
        .args(["-p", MACOS_STANDARD_PROFILE])
        .arg("-D")
        .arg(param("WORKSPACE", root))
        .arg("-D")
        .arg(param("HOME", &home))
        .arg("-D")
        .arg(param("TMPDIR", &tmp))
        .args(["/bin/sh", "-c", script]);
    Ok(cmd)
}

#[cfg(target_os = "linux")]
fn linux_standard_shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
    let binary = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        .ok_or("Linux shell sandbox requires bubblewrap (install the 'bubblewrap' package)")?;
    let root_text = root.to_str().ok_or("Project path is not valid UTF-8")?;
    let home = dirs::home_dir().ok_or("Home directory unavailable")?;
    let home_text = home.to_str().ok_or("Home directory is not valid UTF-8")?;
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env(
            "PATH",
            sandbox_path(home_text, std::env::var("PATH").ok().as_deref(), false),
        )
        .env("HOME", &home)
        .env("TMPDIR", "/tmp")
        .env(
            "LANG",
            std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into()),
        );
    for key in SANDBOX_TOOLCHAIN_ENV {
        if let Some(value) = std::env::var_os(key) {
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

#[cfg(test)]
mod standard_sandbox_tests {
    use super::*;

    #[test]
    fn linux_sandbox_confines_writes_but_keeps_reads_network_and_ssh_agent() {
        let args = linux_standard_bwrap_args(
            "/home/ana/src/app",
            "/home/ana",
            Some("/run/user/1000/ssh.sock"),
        );
        let joined = args.join(" ");
        assert!(joined.contains("--share-net"));
        assert!(joined.starts_with("--unshare-all"));
        // Everything readable (including HOME), nothing writable by default.
        assert!(joined.contains("--ro-bind / /"));
        assert!(!joined.contains("--tmpfs /home"));
        // Session runtime (D-Bus, keyrings) hidden; DNS and the ssh agent restored.
        assert!(joined.contains("--tmpfs /run "));
        assert!(joined.contains("--ro-bind-try /run/systemd/resolve /run/systemd/resolve"));
        assert!(joined.contains("--bind-try /run/user/1000/ssh.sock /run/user/1000/ssh.sock"));
        assert!(joined.contains("--bind-try /home/ana/.cargo /home/ana/.cargo"));
        assert!(joined.contains("--bind-try /home/ana/.cache /home/ana/.cache"));
        assert!(
            !joined.contains(".ssh ")
                && !joined.contains(".config")
                && !joined.contains("keyrings")
        );
        // Writable mounts come after the read-only root and /run replacement.
        let position = |needle: &str| args.iter().position(|arg| arg == needle).unwrap();
        assert!(position("/home/ana/.cargo") > position("/run"));
        assert_eq!(
            &args[args.len() - 5..],
            [
                "--bind",
                "/home/ana/src/app",
                "/home/ana/src/app",
                "--chdir",
                "/home/ana/src/app"
            ]
        );
        assert!(!linux_standard_bwrap_args("/p", "/h", Some("relative"))
            .iter()
            .any(|arg| arg == "relative"));
    }

    #[test]
    fn linux_sandbox_hides_existing_home_credentials() {
        let hidden_dirs = vec![
            "/home/ana/.ssh".to_string(),
            "/home/ana/.aws".to_string(),
            "/home/ana/.kube".to_string(),
            "/home/ana/.local/share/loors".to_string(),
        ];
        let hidden_files = vec![
            "/home/ana/.netrc".to_string(),
            "/home/ana/.cargo/credentials.toml".to_string(),
        ];
        let args = linux_standard_bwrap_args_with_hidden(
            "/home/ana/src/app",
            "/home/ana",
            None,
            &hidden_dirs,
            &hidden_files,
        );
        let joined = args.join(" ");
        assert!(joined.contains("--tmpfs /home/ana/.ssh"));
        assert!(joined.contains("--tmpfs /home/ana/.aws"));
        assert!(joined.contains("--tmpfs /home/ana/.kube"));
        assert!(joined.contains("--tmpfs /home/ana/.local/share/loors"));
        assert!(joined.contains("--ro-bind /dev/null /home/ana/.netrc"));
        assert!(joined.contains("--ro-bind /dev/null /home/ana/.cargo/credentials.toml"));
        // Cargo credentials must be masked AFTER .cargo is bind-mounted writable.
        let cargo_pos = args.iter().position(|a| a == "/home/ana/.cargo").unwrap();
        let cred_pos = args
            .iter()
            .position(|a| a == "/home/ana/.cargo/credentials.toml")
            .unwrap();
        assert!(cred_pos > cargo_pos);
    }

    #[test]
    fn sandbox_path_adds_user_toolchains_without_duplicates() {
        let path = sandbox_path("/Users/ana", Some("/usr/bin:/bin:relative"), true);
        assert!(path.starts_with("/usr/bin:/bin:"));
        assert!(path.contains("/Users/ana/.cargo/bin"));
        assert!(path.contains("/opt/homebrew/bin"));
        assert!(!path.contains("relative"));
        assert_eq!(path.matches("/usr/bin:").count(), 1);
    }

    #[test]
    fn macos_profile_confines_writes_and_keeps_paths_as_parameters() {
        assert!(MACOS_STANDARD_PROFILE.contains("(allow default)\n(deny file-write*)"));
        assert!(!MACOS_STANDARD_PROFILE.contains("deny file-read"));
        assert!(!MACOS_STANDARD_PROFILE.contains("deny network"));
        assert!(!MACOS_STANDARD_PROFILE.contains("/Users/"));
        assert!(!MACOS_STANDARD_PROFILE.contains(".ssh"));
        assert_eq!(
            MACOS_STANDARD_PROFILE.matches('(').count(),
            MACOS_STANDARD_PROFILE.matches(')').count()
        );
    }

    #[test]
    fn preference_selects_backend_and_required_policy_forces_strict() {
        use ShellIsolation::*;
        assert_eq!(
            automatic_shell_mode("linux", Sandbox, false),
            "linux-standard"
        );
        assert_eq!(
            automatic_shell_mode("macos", Sandbox, false),
            "macos-standard"
        );
        assert_eq!(automatic_shell_mode("linux", Strict, false), "linux");
        assert_eq!(automatic_shell_mode("macos", Host, false), "host");
        assert_eq!(automatic_shell_mode("linux", Host, true), "linux");
        assert_eq!(automatic_shell_mode("macos", Sandbox, true), "macos");
        assert_eq!(automatic_shell_mode("windows", Strict, false), "host");
        assert!(!shell_mode_allowed("linux-standard", true));
        assert!(!shell_mode_allowed("macos-standard", true));
    }
}

fn validate_sandbox_project(root: &std::path::Path) -> Result<(), String> {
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
fn automatic_shell_mode_selects_platform_backend_without_environment_settings() {
    assert_eq!(
        automatic_shell_mode("linux", ShellIsolation::Strict, false),
        "linux"
    );
    assert_eq!(
        automatic_shell_mode("macos", ShellIsolation::Strict, false),
        "macos"
    );
    assert_eq!(
        automatic_shell_mode("windows", ShellIsolation::default(), false),
        "host"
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

pub(crate) fn shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
    let checked_root = authorize_workspace(root)?;
    let root = checked_root.as_path();
    let mode = match std::env::var("LOORS_SHELL_ISOLATION") {
        Ok(mode) => mode,
        Err(std::env::VarError::NotPresent) => automatic_shell_mode(
            std::env::consts::OS,
            load_shell_isolation(),
            isolated_tools_required(),
        )
        .into(),
        Err(_) => return Err("Invalid shell isolation setting".into()),
    };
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
            let mut cmd = Command::new(binary);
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
    if mode != "host" {
        return Err(
            "No supported shell isolation backend for this platform or configuration".into(),
        );
    }
    let mut cmd = if cfg!(target_os = "windows") {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &powershell_host_script(script),
        ]);
        #[cfg(target_os = "windows")]
        c.creation_flags(0x0800_0000);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    };
    restrict_shell_environment(&mut cmd);
    cmd.current_dir(host_shell_directory(root));
    Ok(cmd)
}

// Windows PowerShell 5.1 turns any stderr output of a native program into an
// error record and exits with 1 even when the program succeeded (cargo, npm
// and python report progress on stderr). Report the native exit code instead,
// and fail only for genuine PowerShell errors. Emit UTF-8 so non-ASCII text
// (for example Spanish error messages) is not garbled.
fn powershell_host_script(script: &str) -> String {
    format!(
        "try {{ [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) }} catch {{ }}\n\
         $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         $ErrorActionPreference = 'Continue'\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         $global:LASTEXITCODE = 0\n\
         $Error.Clear()\n\
         {script}\n\
         $loorsNativeExit = $global:LASTEXITCODE\n\
         $loorsErrors = @($Error | Where-Object {{ \"$($_.FullyQualifiedErrorId)\" -notlike 'NativeCommandError*' }}).Count\n\
         if ($loorsNativeExit) {{ exit $loorsNativeExit }}\n\
         if ($loorsErrors -gt 0) {{ exit 1 }}\n\
         exit 0"
    )
}

// canonicalize() returns verbatim `\\?\C:\...` paths on Windows. PowerShell
// cannot resolve relative provider paths (Set-Content, New-Item, Get-Item)
// against a verbatim working directory, so use the equivalent drive path.
fn host_shell_directory(root: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Some(rest) = root.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return std::path::PathBuf::from(rest);
        }
    }
    root.to_path_buf()
}

#[cfg(all(test, windows))]
#[test]
fn host_shell_directory_drops_only_drive_verbatim_prefix() {
    use std::path::Path;
    assert_eq!(
        host_shell_directory(Path::new(r"\\?\C:\work\repo")),
        Path::new(r"C:\work\repo")
    );
    assert_eq!(
        host_shell_directory(Path::new(r"\\?\UNC\server\share")),
        Path::new(r"\\?\UNC\server\share")
    );
    assert_eq!(
        host_shell_directory(Path::new(r"C:\work")),
        Path::new(r"C:\work")
    );
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn host_powershell_reports_native_exit_codes_and_utf8_output() {
    let dir = tempfile::tempdir().unwrap();
    let run = |script: &'static str| {
        let root = dir.path().to_path_buf();
        async move {
            let mut cmd = shell_command(&root, script).unwrap();
            let out = bounded_output(&mut cmd, 60).await.unwrap();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        }
    };
    // Progress on stderr from a successful native program is not a failure.
    assert_eq!(run("cmd /c 'echo progress 1>&2 & exit 0'").await.0, Some(0));
    assert_eq!(
        run("cmd /c 'echo progress 1>&2' 2>&1 | Select-Object -First 5")
            .await
            .0,
        Some(0)
    );
    // Real native failures keep their exit code.
    assert_eq!(run("cmd /c 'echo boom 1>&2 & exit 3'").await.0, Some(3));
    // PowerShell errors still fail, and explicit exits are preserved.
    assert_eq!(
        run("Get-Item -LiteralPath 'missing-loors-file.txt'")
            .await
            .0,
        Some(1)
    );
    assert_eq!(run("exit 5").await.0, Some(5));
    let (code, stdout) = run("Write-Output 'línea acción'").await;
    assert_eq!(code, Some(0));
    assert_eq!(stdout.trim(), "línea acción");
}

/// Runs a debug command with crash detection.
pub async fn run_debug_crash(
    workspace: &str,
    cmd_str: &str,
    timeout_sec: u64,
) -> super::ToolResult {
    use super::ToolResult;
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
        Err(_) => ToolResult::timeout(format!("Timeout tras {timeout_sec}s")).with_output(json!({ "crash_detected": false, "timeout": true, "error": format!("Timeout tras {timeout_sec}s") }).to_string()),
    }
}

/// Runs a differential test comparing two commands.
pub async fn run_differential_test(workspace: &str, cmd_a: &str, cmd_b: &str) -> super::ToolResult {
    use super::{ToolResult, ToolStatus};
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
) -> super::ToolResult {
    use super::ToolResult;
    if query.trim().is_empty() || query.len() > 64 * 1024 || target.len() > 4096 {
        return ToolResult::failed("Error: invalid SQL query or target size");
    }
    let mut cmd = match engine {
        "postgres" => {
            // psql -c also accepts backslash meta-commands, including shell execution.
            if query.trim_start().starts_with('\\') {
                return ToolResult::failed("Error: psql meta-commands are not permitted");
            }
            let mut cmd = Command::new("psql");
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
            let mut cmd = Command::new("python");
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
struct ContainerCleanup(Option<String>);
impl Drop for ContainerCleanup {
    fn drop(&mut self) {
        if let Some(name) = self.0.take() {
            // Cleanup must survive cancellation of the async caller.
            let _ = std::thread::Builder::new()
                .name("loors-docker-cleanup".into())
                .spawn(move || {
                    let _ = std::process::Command::new("docker")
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
fn docker_workspace_mount(path: &std::path::Path) -> Result<String, String> {
    let source = path.to_str().ok_or("Workspace path is not valid UTF-8")?;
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

#[cfg(test)]
mod docker_mount_tests {
    use super::docker_workspace_mount;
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
}

pub async fn run_docker_exec(workspace: &str, image: &str, command_str: &str) -> super::ToolResult {
    use super::ToolResult;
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
    let mut cmd = Command::new("docker");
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
        let mut cleanup = Command::new("docker");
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

/// Drain a pipe without retaining more than the configured byte limit.
#[cfg(not(windows))]
async fn bounded_read<R: tokio::io::AsyncRead + Unpin>(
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
        let take = n.min(limit.saturating_sub(kept.len()));
        kept.extend_from_slice(&buf[..take]);
        truncated |= take < n;
    }
    let mut result = String::from_utf8_lossy(&kept).into_owned();
    if truncated {
        result.push_str("\n... [truncado]");
    }
    Ok(result)
}

// On Unix, keep each command in its own process group and terminate that
// group when execution is cancelled or times out. This is not a sandbox.
#[cfg(unix)]
struct ProcessGroupGuard(Option<u32>);
#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            // Negative PID addresses the dedicated process group.
            let _ = std::process::Command::new("/bin/kill")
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
#[cfg(any(windows, test))]
#[allow(dead_code)]
mod broker_workspace;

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
pub(crate) use broker_workspace::RecoveryBatchPlan;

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

#[cfg(windows)]
pub(crate) fn export_appcontainer_recovery(
    id: &str,
    destination: &std::path::Path,
    confirm: impl FnOnce(&std::path::Path) -> bool,
) -> Result<&'static str, String> {
    let directory = dirs::data_local_dir()
        .ok_or("Recovery directory unavailable")?
        .join("loors")
        .join("appcontainer-recovery");
    broker_workspace::export(&directory, id, destination, confirm)
        .map_err(|_| "Recovery export refused or failed; backup retained".to_owned())
}

// Native AppContainer building blocks. Do not select this backend until
// workspace ACL provisioning, stdio isolation and process lifecycle are
// validated end-to-end and all concurrent process launch paths are audited.
#[cfg(windows)]
#[allow(dead_code)]
mod windows_appcontainer;

#[cfg(windows)]
pub(crate) fn cleanup_abandoned_appcontainer_profiles() -> std::io::Result<usize> {
    windows_appcontainer::cleanup_idle_profiles()
}

#[cfg(windows)]
pub(crate) fn run_appcontainer_pipe_diagnostic(nonce: &str, parent_pid: u32) -> i32 {
    windows_appcontainer::run_pipe_diagnostic(nonce, parent_pid)
}

// Fixed, one-shot diagnostic for a future dedicated broker process.
// No caller-controlled executable, command line, environment or workspace.
// This is not a general command execution entry point.
#[cfg(windows)]
pub(crate) fn windows_appcontainer_self_test() -> std::io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    use std::time::Duration;

    // Resolve the native system directory without trusting PATH, COMSPEC or
    // SystemRoot from the caller's environment.
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if len == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if len as usize >= buffer.len() {
        return Err(std::io::Error::other("Invalid Windows system directory"));
    }
    let system = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len as usize]));
    let cmd = system.join("cmd.exe");
    let child = windows_appcontainer::ContainedProcess::launch_in_private_workspace(
        &cmd,
        r#"cmd.exe /d /c "echo loors-stdout&echo loors-stderr 1>&2&exit 37""#,
    )?;
    let output = child.capture(Duration::from_secs(15))?;
    if output.exit_code != 37
        || output.stdout_truncated
        || output.stderr_truncated
        || String::from_utf8_lossy(&output.stdout).trim() != "loors-stdout"
        || String::from_utf8_lossy(&output.stderr).trim() != "loors-stderr"
    {
        return Err(std::io::Error::other(
            "AppContainer diagnostic output did not match",
        ));
    }
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "requires a Windows user profile with AppContainer support"]
fn windows_broker_fixed_diagnostic_succeeds() {
    windows_appcontainer_self_test().expect("AppContainer broker diagnostic");
}

// Only call from the desktop executable; current_exe() in a test harness
// or the separate CLI is not the desktop broker entry point.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) async fn supervise_appcontainer_diagnostic(
    cancelled: &std::sync::atomic::AtomicBool,
) -> std::io::Result<()> {
    windows_appcontainer::supervise_fixed_broker(cancelled).await
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct AppContainerCommandResult {
    pub(crate) exit_code: u32,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) stdout_truncated: bool,
    pub(crate) stderr_truncated: bool,
}

#[cfg(windows)]
struct BrokerCancelOnDrop {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    armed: bool,
}

#[cfg(windows)]
impl Drop for BrokerCancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

// Trusted backend entry point only, deliberately not a Tauri command.
// The caller must implement an actual user authorization callback, not
// a boolean supplied by the frontend or generated by the model.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) async fn verify_appcontainer_project_files(
    project: std::path::PathBuf,
    names: Vec<String>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    approve: impl FnOnce(&std::path::Path, &[String]) -> bool + Send + 'static,
) -> std::io::Result<()> {
    // A dropped request cancels any future transfer. A blocking filesystem
    // read already in progress may still finish.
    let mut guard = BrokerCancelOnDrop {
        flag: cancelled.clone(),
        armed: true,
    };
    let worker_flag = cancelled.clone();
    let result = async {
        let snapshot = tokio::task::spawn_blocking(move || {
            broker_workspace::prepare_authorized_snapshot(&project, &names, &worker_flag, approve)
        })
        .await
        .map_err(|_| std::io::Error::other("Snapshot preparation unavailable"))??;
        windows_appcontainer::supervise_approved_snapshot(&snapshot, &cancelled).await
    }
    .await;
    guard.armed = false;
    result
}

// The approval callback must authorize this exact script and file list
// together. No approval flags or arbitrary executable paths cross the IPC.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) async fn execute_appcontainer_project_files(
    project: std::path::PathBuf,
    names: Vec<String>,
    script: String,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    approve: impl FnOnce(&std::path::Path, &[String], &str) -> bool + Send + 'static,
) -> std::io::Result<AppContainerCommandResult> {
    windows_appcontainer::isolated_script_line(&script)?;
    let mut guard = BrokerCancelOnDrop {
        flag: cancelled.clone(),
        armed: true,
    };
    let worker_flag = cancelled.clone();
    let approved_script = script.clone();
    let result = async {
        let snapshot = tokio::task::spawn_blocking(move || {
            broker_workspace::prepare_authorized_snapshot(
                &project,
                &names,
                &worker_flag,
                |root, files| approve(root, files, &approved_script),
            )
        })
        .await
        .map_err(|_| std::io::Error::other("Snapshot preparation unavailable"))??;
        windows_appcontainer::supervise_snapshot_execution(&snapshot, &script, &cancelled).await
    }
    .await;
    guard.armed = false;
    result
}

// Pending results remain in backend memory. The original snapshot is kept
// for a future approval/apply step; no write authority is granted here.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) struct PendingAppContainerChanges {
    pub(crate) output: AppContainerCommandResult,
    project: std::path::PathBuf,
    pinned_root: std::fs::File,
    original: broker_workspace::ApprovedSnapshot,
    proposals: Vec<broker_workspace::ProposedReplacement>,
}

#[cfg(windows)]
#[allow(dead_code)]
impl PendingAppContainerChanges {
    pub(crate) fn changed_paths(&self) -> Vec<&str> {
        self.proposals
            .iter()
            .map(|proposal| proposal.relative.as_str())
            .collect()
    }

    // Borrow the exact before/after bytes for review, not a reconstruction
    // from stdout or a mutable path supplied by the UI.
    pub(crate) fn review(&self, relative: &str) -> Option<(&[u8], &[u8])> {
        let proposal = self.proposals.iter().find(|p| p.relative == relative)?;
        let before = self
            .original
            .files()
            .into_iter()
            .find(|f| f.relative == relative)?;
        Some((before.bytes, &proposal.replacement))
    }

    // Intentionally apply one file at a time: a multi-file in-place write
    // is not a crash-atomic transaction. No IPC exposure and no auto-apply.
    // The caller must supply a trusted, explicit confirmation callback.
    pub(crate) fn apply_one(
        &mut self,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        approve: impl FnOnce(&std::path::Path, &[u8], &[u8]) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        let base = dirs::data_local_dir()
            .ok_or_else(|| std::io::Error::other("Local application data unavailable"))?;
        self.apply_one_in(&base, relative, cancelled, approve)
    }

    fn apply_one_in(
        &mut self,
        base: &std::path::Path,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        approve: impl FnOnce(&std::path::Path, &[u8], &[u8]) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        use std::io::{Error, ErrorKind};
        use std::sync::atomic::Ordering;
        let interrupted = || Error::new(ErrorKind::Interrupted, "Proposal application cancelled");
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        let index = self
            .proposals
            .iter()
            .position(|p| p.relative == relative)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "No pending proposal for this file"))?;
        let (before, after) = self
            .review(relative)
            .ok_or_else(|| Error::other("Missing approved original"))?;
        broker_workspace::verify_native_handle(&self.pinned_root, &self.project, true)?;
        // The confirmation receives both complete byte sequences and the
        // exact canonical target. A display layer must render them safely.
        if !approve(&self.project.join(relative), before, after) {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "Replacement not approved",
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
        // Once the synchronous journal/write operation starts it must
        // finish or roll back. Never interrupt a partially written file.
        let journal = broker_workspace::apply_pinned_replacement(
            &self.project,
            Some(&self.pinned_root),
            &recovery,
            &self.original,
            &self.proposals[index],
        )?
        .ok_or_else(|| Error::other("Unexpected empty replacement"))?;
        self.proposals.remove(index);
        Ok(journal)
    }
}

// Session-owned, bounded in-memory review registry. Identifiers are opaque,
// never paths. The caller must derive the session from trusted application
// state; knowing an ID is not a substitute for authorization.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) mod pending_review;

// This is an internal backend operation, not a frontend IPC command.
// Successful execution only prepares changes for subsequent review.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) async fn propose_appcontainer_project_changes(
    project: std::path::PathBuf,
    names: Vec<String>,
    script: String,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    approve: impl FnOnce(&std::path::Path, &[String], &str) -> bool + Send + 'static,
) -> std::io::Result<PendingAppContainerChanges> {
    windows_appcontainer::isolated_script_line(&script)?;
    let mut guard = BrokerCancelOnDrop {
        flag: cancelled.clone(),
        armed: true,
    };
    let worker_flag = cancelled.clone();
    let approved_script = script.clone();
    let result = async {
        let (project, pinned_root, snapshot) = tokio::task::spawn_blocking(move || {
            let mut approved_root = None;
            let mut pinned_root = None;
            let snapshot = broker_workspace::prepare_authorized_snapshot(
                &project,
                &names,
                &worker_flag,
                |root, files| {
                    let Ok(handle) = broker_workspace::open_native_directory(root) else {
                        return false;
                    };
                    if !approve(root, files, &approved_script) {
                        return false;
                    }
                    approved_root = Some(root.to_path_buf());
                    pinned_root = Some(handle);
                    true
                },
            )?;
            let root = approved_root
                .ok_or_else(|| std::io::Error::other("Missing approved project root"))?;
            let handle =
                pinned_root.ok_or_else(|| std::io::Error::other("Missing pinned project root"))?;
            Ok::<_, std::io::Error>((root, handle, snapshot))
        })
        .await
        .map_err(|_| std::io::Error::other("Snapshot preparation unavailable"))??;
        let (output, proposals) =
            windows_appcontainer::supervise_snapshot_proposals(&snapshot, &script, &cancelled)
                .await?;
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "AppContainer proposals cancelled",
            ));
        }
        Ok(PendingAppContainerChanges {
            output,
            project,
            pinned_root,
            original: snapshot,
            proposals,
        })
    }
    .await;
    guard.armed = false;
    result
}

// Deliberately separate from PendingAppContainerChanges: the existing
// replacement-only registry and recovery journal must not silently treat
// creation/deletion as ordinary replacements. No writer or IPC entry point
// accepts this value yet.
/// One reviewed path: operation name, content before and content after.
/// `None` means the file is absent on that side.
#[cfg(windows)]
pub(crate) type ReviewEntry<'a> = (&'static str, Option<&'a [u8]>, Option<&'a [u8]>);

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) struct PendingAppContainerLifecycle {
    pub(crate) output: AppContainerCommandResult,
    project: std::path::PathBuf,
    pinned_root: std::fs::File,
    original: broker_workspace::LifecycleSnapshot,
    changes: Vec<broker_workspace::LifecycleChange>,
}

#[cfg(windows)]
#[allow(dead_code)]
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

    fn apply_one_grouped(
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

    fn apply_one_in(
        &mut self,
        base: &std::path::Path,
        relative: &str,
        cancelled: &std::sync::atomic::AtomicBool,
        approve: impl FnOnce(&std::path::Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> std::io::Result<std::path::PathBuf> {
        self.apply_one_grouped_in(base, relative, cancelled, None, approve)
    }

    fn apply_one_grouped_in(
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
pub(super) fn windows_readonly_text(
    root: &std::path::Path,
    path: &std::path::Path,
    limit: u64,
) -> Result<String, String> {
    broker_workspace::readonly_text(root, path, limit)
        .map_err(|_| "Cannot securely read the requested workspace file".into())
}

#[cfg(windows)]
pub(super) fn windows_readonly_list(
    root: &std::path::Path,
    path: &std::path::Path,
    recursive: bool,
    limit: usize,
) -> Result<(Vec<String>, bool), String> {
    broker_workspace::readonly_list(root, path, recursive, limit)
        .map_err(|_| "Cannot securely list the requested workspace directory".into())
}

#[cfg(windows)]
#[allow(dead_code)]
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

#[cfg(test)]
mod broker_supervisor_tests {
    #[cfg(windows)]
    #[test]
    fn pending_replacement_requires_review_and_journals_before_apply() {
        use super::*;
        use std::sync::atomic::{AtomicBool, Ordering};
        let outer = tempfile::tempdir().unwrap();
        let project = outer.path().join("project");
        let base = outer.path().join("data");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&base).unwrap();
        let path = project.join("a.txt");
        std::fs::write(&path, b"before").unwrap();
        let project = project.canonicalize().unwrap();
        let original = broker_workspace::read_approved(&project, &["a.txt"]).unwrap();
        let wire = broker_workspace::encode_wire(&[broker_workspace::ApprovedFile {
            relative: "a.txt",
            bytes: b"after",
        }])
        .unwrap();
        let proposals = broker_workspace::proposals_from_wire(&original.files(), &wire).unwrap();
        let pinned_root = broker_workspace::open_native_directory(&project).unwrap();
        let mut pending = PendingAppContainerChanges {
            output: AppContainerCommandResult {
                exit_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
                stdout_truncated: false,
                stderr_truncated: false,
            },
            project,
            pinned_root,
            original,
            proposals,
        };
        let cancelled = AtomicBool::new(false);
        assert!(pending
            .apply_one_in(&base, "missing.txt", &cancelled, |_, _, _| panic!(
                "unknown file"
            ))
            .is_err());
        let denied = pending
            .apply_one_in(&base, "a.txt", &cancelled, |target, before, after| {
                assert_eq!(target, pending_path(&path));
                assert_eq!(before, b"before");
                assert_eq!(after, b"after");
                false
            })
            .unwrap_err();
        assert_eq!(denied.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!base.join("loors").exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"before");
        let interrupted = pending
            .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| {
                cancelled.store(true, Ordering::Release);
                true
            })
            .unwrap_err();
        assert_eq!(interrupted.kind(), std::io::ErrorKind::Interrupted);
        cancelled.store(false, Ordering::Release);
        // Changes made while reviewing invalidate the pending replacement.
        assert!(pending
            .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| {
                std::fs::write(&path, b"user edit").unwrap();
                true
            })
            .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"user edit");
        assert_eq!(pending.changed_paths(), vec!["a.txt"]);
        std::fs::write(&path, b"before").unwrap();
        let journal = pending
            .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| true)
            .unwrap();
        assert!(journal.is_file());
        assert_eq!(std::fs::read(&path).unwrap(), b"after");
        assert!(pending.changed_paths().is_empty());
        assert!(pending
            .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| panic!(
                "already applied"
            ))
            .is_err());

        fn pending_path(path: &std::path::Path) -> std::path::PathBuf {
            path.parent()
                .unwrap()
                .canonicalize()
                .unwrap()
                .join(path.file_name().unwrap())
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn pre_cancelled_broker_never_spawns() {
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        let result = super::supervise_appcontainer_diagnostic(&cancelled).await;
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    }
}

#[cfg(windows)]
pub(crate) use windows_appcontainer::NativeBackgroundShell;

// The owned, non-inheritable handle terminates the assigned process tree on drop.
#[cfg(windows)]
pub(super) struct WindowsJob(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
fn windows_job_memory_limit(value: Option<&str>) -> std::io::Result<usize> {
    // JobMemoryLimit is aggregate committed memory, not working-set size.
    // Keep the default large enough for normal builds and allow operator tuning.
    let mib = match value {
        None => 4096usize,
        Some(value) => value
            .parse::<usize>()
            .ok()
            .filter(|n| (256..=32768).contains(n))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "LOORS_WINDOWS_JOB_MEMORY_MIB must be between 256 and 32768",
                )
            })?,
    };
    mib.checked_mul(1024 * 1024).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Windows job memory limit overflows platform size",
        )
    })
}

#[cfg(windows)]
fn windows_job_cpu_rate(value: Option<&str>) -> std::io::Result<u32> {
    let percent = match value {
        None => 50,
        Some(value) => value
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "LOORS_WINDOWS_JOB_CPU_PERCENT must be between 1 and 100",
                )
            })?,
    };
    Ok(percent * 100)
}

#[cfg(windows)]
impl WindowsJob {
    // A separate outer job prevents orphaned broker descendants without
    // competing with the nested AppContainer resource-control job.
    fn new_broker_supervisor() -> std::io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(super) fn new() -> std::io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: null security attributes and name create a private unnamed job.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a uniquely owned handle.
        let job = Self(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) });
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        use windows_sys::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        };
        let memory_setting = match std::env::var("LOORS_WINDOWS_JOB_MEMORY_MIB") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Invalid Windows job memory configuration",
                ))
            }
        };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.BasicLimitInformation.ActiveProcessLimit = 128;
        info.JobMemoryLimit = windows_job_memory_limit(memory_setting.as_deref())?;
        // SAFETY: info points to a valid structure for this information class.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        use windows_sys::Win32::System::JobObjects::{
            JobObjectCpuRateControlInformation, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
            JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        };
        let cpu_setting = match std::env::var("LOORS_WINDOWS_JOB_CPU_PERCENT") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Invalid Windows job CPU configuration",
                ))
            }
        };
        let cpu = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous:
                windows_sys::Win32::System::JobObjects::JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
                    CpuRate: windows_job_cpu_rate(cpu_setting.as_deref())?,
                },
        };
        // SAFETY: cpu contains the rate-control structure for this information class.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectCpuRateControlInformation,
                (&cpu as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

#[cfg(all(test, windows))]
mod windows_job_tests {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::Duration;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    #[test]
    fn job_cpu_configuration_rejects_invalid_values() {
        assert_eq!(windows_job_cpu_rate(None).unwrap(), 5000);
        assert_eq!(windows_job_cpu_rate(Some("1")).unwrap(), 100);
        assert_eq!(windows_job_cpu_rate(Some("100")).unwrap(), 10000);
        for value in ["0", "101", "-1", "unlimited", ""] {
            assert!(windows_job_cpu_rate(Some(value)).is_err());
        }
    }

    #[test]
    fn job_cpu_hard_cap_is_applied() {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectCpuRateControlInformation, QueryInformationJobObject,
            JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
            JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        };
        let job = WindowsJob::new().expect("create job");
        let mut info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectCpuRateControlInformation,
                (&mut info as *mut JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0);
        let flags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
        assert_eq!(info.ControlFlags & flags, flags);
        let rate = unsafe { info.Anonymous.CpuRate };
        assert!((100..=10000).contains(&rate));
    }

    #[test]
    fn job_memory_configuration_rejects_invalid_values() {
        assert_eq!(
            windows_job_memory_limit(Some("512")).unwrap(),
            512 * 1024 * 1024
        );
        assert!(windows_job_memory_limit(Some("0")).is_err());
        assert!(windows_job_memory_limit(Some("128")).is_err());
        assert!(windows_job_memory_limit(Some("32769")).is_err());
        assert!(windows_job_memory_limit(Some("unlimited")).is_err());
    }

    #[tokio::test]
    async fn atomic_job_child_can_run() {
        let root = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Write('loors-job-ok')",
        ])
        .current_dir(root.path());
        restrict_shell_environment(&mut cmd);
        let output = bounded_output(&mut cmd, 15)
            .await
            .expect("atomic process output");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"loors-job-ok");
    }

    #[tokio::test]
    async fn closing_job_terminates_child_and_descendant() {
        let root = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command",
            "$p = Start-Process powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 120' -WindowStyle Hidden -PassThru; [Console]::WriteLine($p.Id); Start-Sleep -Seconds 120"])
            .current_dir(root.path());
        restrict_shell_environment(&mut cmd);
        let mut child = NativeBackgroundShell::start(&cmd).expect("spawn parent");
        fn open(pid: u32) -> OwnedHandle {
            let raw = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            };
            assert!(!raw.is_null(), "open process");
            unsafe { OwnedHandle::from_raw_handle(raw) }
        }
        let parent = open(child.id());
        let pid: u32 = tokio::time::timeout(Duration::from_secs(30), async {
            let mut bytes = Vec::new();
            loop {
                let (stdout, _, status) = child.poll().expect("poll parent");
                bytes.extend(stdout);
                assert!(bytes.len() <= 1024, "unexpected stdout");
                if let Some(end) = bytes.iter().position(|&byte| byte == b'\n') {
                    break String::from_utf8_lossy(&bytes[..end])
                        .trim()
                        .parse()
                        .expect("descendant PID");
                }
                assert!(status.is_none(), "parent exited prematurely");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("descendant PID timeout");
        let descendant = open(pid);
        assert!(child.contains_process(parent.as_raw_handle()));
        assert!(child.contains_process(descendant.as_raw_handle()));
        drop(child);
        let result = tokio::task::spawn_blocking(move || unsafe {
            (
                WaitForSingleObject(parent.as_raw_handle(), 15_000),
                WaitForSingleObject(descendant.as_raw_handle(), 15_000),
            )
        })
        .await
        .expect("process wait task");
        assert_eq!(result, (0, 0), "parent and descendant must terminate");
    }
}

/// Execute a host command with bounded output and time. This is not a sandbox.
pub(super) async fn execute_command_result(workspace: &str, args: &Value) -> super::ToolResult {
    use super::ToolResult;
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
    let timeout = args
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(300)
        .clamp(1, 900);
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
async fn bounded_shell_output(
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
async fn bounded_known_tool_output(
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
