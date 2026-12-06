//! Module for command execution and related tools.
//! Extrae las funciones de run_cmd, debug_crash, differential_test, sql_query y docker_exec
//! del módulo principal tools/mod.rs para reducir su tamaño.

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
            let output = json!({ "crash_detected": false, "error": format!("No se pudo ejecutar: {e}") }).to_string();
            ToolResult::from_io_error("No se pudo ejecutar", e).with_output(output)
        },
        Err(_) => ToolResult::timeout(format!("Timeout tras {timeout_sec}s")).with_output(json!({ "crash_detected": false, "timeout": true, "error": format!("Timeout tras {timeout_sec}s") }).to_string()),
    }
}

/// Ejecuta una prueba diferencial comparando dos comandos.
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

/// Ejecuta una consulta SQL en el motor especificado.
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
mod broker_workspace {
    use std::collections::{HashMap, HashSet};
    use std::io::{self, Write};
    use std::path::Path;

    const MAX_FILES: usize = 512;
    const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
    const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

    pub(super) struct ApprovedFile<'a> {
        pub(super) relative: &'a str,
        pub(super) bytes: &'a [u8],
    }

    fn invalid() -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid staged workspace manifest",
        )
    }

    // Restrict non-ASCII names to Latin-1 letters with simple case pairs.
    // Avoid compatibility characters, combining marks and ambiguous NTFS aliases.
    fn path_key(path: &str) -> String {
        path.to_lowercase()
    }

    fn validate_path(path: &str) -> io::Result<String> {
        if path.is_empty() || path.len() > 240 {
            return Err(invalid());
        }
        let mut depth = 0;
        for component in path.split('/') {
            depth += 1;
            let lower = path_key(component);
            let safe_hidden = matches!(
                lower.as_str(),
                ".gitignore"
                    | ".gitattributes"
                    | ".editorconfig"
                    | ".dockerignore"
                    | ".prettierignore"
                    | ".eslintignore"
            );
            if depth > 16 || component.is_empty() || component.len() > 100
                || (component.starts_with('.') && !safe_hidden)
                || component.starts_with(' ') || component.ends_with(' ') || component.ends_with('.')
                || !component.chars().all(|c| c.is_ascii_alphanumeric()
                    || matches!(c, '.' | '_' | '-' | ' ' | '\u{00c0}'..='\u{00d6}'
                        | '\u{00d8}'..='\u{00de}' | '\u{00e0}'..='\u{00f6}' | '\u{00f8}'..='\u{00fe}'))
            {
                return Err(invalid());
            }
            let stem = lower.split('.').next().unwrap_or("").trim_end_matches(' ');
            if matches!(
                stem,
                "con"
                    | "prn"
                    | "aux"
                    | "nul"
                    | "com0"
                    | "com1"
                    | "com2"
                    | "com3"
                    | "com4"
                    | "com5"
                    | "com6"
                    | "com7"
                    | "com8"
                    | "com9"
                    | "lpt0"
                    | "lpt1"
                    | "lpt2"
                    | "lpt3"
                    | "lpt4"
                    | "lpt5"
                    | "lpt6"
                    | "lpt7"
                    | "lpt8"
                    | "lpt9"
                    | "credentials"
                    | "secrets"
                    | "id_rsa"
                    | "id_ed25519"
            ) || [".pem", ".key", ".pfx", ".p12", ".kdbx"]
                .iter()
                .any(|suffix| lower.ends_with(*suffix))
            {
                return Err(invalid());
            }
        }
        Ok(path_key(path))
    }

    pub(super) fn validate(files: &[ApprovedFile<'_>]) -> io::Result<()> {
        if files.len() > MAX_FILES {
            return Err(invalid());
        }
        let mut total = 0usize;
        let mut names = HashSet::new();
        let mut directories = HashMap::<String, &str>::new();
        for file in files {
            if file.bytes.len() > MAX_FILE_BYTES {
                return Err(invalid());
            }
            total = total.checked_add(file.bytes.len()).ok_or_else(invalid)?;
            if total > MAX_TOTAL_BYTES || !names.insert(validate_path(file.relative)?) {
                return Err(invalid());
            }
            // Reject inconsistent directory spelling, not just duplicate
            // filenames. Windows and case-sensitive test hosts must stage
            // the same directory structure.
            let mut prefix = file.relative;
            while let Some((parent, _)) = prefix.rsplit_once('/') {
                let key = path_key(parent);
                if let Some(previous) = directories.insert(key, parent) {
                    if previous != parent {
                        return Err(invalid());
                    }
                }
                prefix = parent;
            }
        }
        for name in &names {
            let mut prefix = name.as_str();
            while let Some((parent, _)) = prefix.rsplit_once('/') {
                if names.contains(parent) {
                    return Err(invalid());
                }
                prefix = parent;
            }
        }
        Ok(())
    }

    // Binary wire manifest. All lengths are little-endian and checked before
    // allocation. Digest protects against accidental transfer corruption;
    // authorization comes from the supervisor, not from this digest.
    pub(super) const MAX_WIRE_BYTES: usize = MAX_TOTAL_BYTES + 2 + MAX_FILES * (2 + 4 + 32 + 240);

    pub(super) fn encode_wire(files: &[ApprovedFile<'_>]) -> io::Result<Vec<u8>> {
        validate(files)?;
        let mut frame = Vec::new();
        frame.extend_from_slice(&(files.len() as u16).to_le_bytes());
        for file in files {
            frame.extend_from_slice(&(file.relative.len() as u16).to_le_bytes());
            frame.extend_from_slice(&(file.bytes.len() as u32).to_le_bytes());
            frame.extend_from_slice(&digest(file.bytes));
            frame.extend_from_slice(file.relative.as_bytes());
            frame.extend_from_slice(file.bytes);
        }
        Ok(frame)
    }

    pub(super) fn decode_wire(frame: &[u8]) -> io::Result<ApprovedSnapshot> {
        if frame.len() > MAX_WIRE_BYTES {
            return Err(invalid());
        }
        fn take<'a>(input: &mut &'a [u8], count: usize) -> io::Result<&'a [u8]> {
            if count > input.len() {
                return Err(invalid());
            }
            let (head, rest) = input.split_at(count);
            *input = rest;
            Ok(head)
        }
        let mut input = frame;
        let count =
            u16::from_le_bytes(take(&mut input, 2)?.try_into().map_err(|_| invalid())?) as usize;
        if count > MAX_FILES {
            return Err(invalid());
        }
        let mut files = Vec::with_capacity(count);
        let mut total = 0usize;
        for _ in 0..count {
            let name_len =
                u16::from_le_bytes(take(&mut input, 2)?.try_into().map_err(|_| invalid())?)
                    as usize;
            let data_len =
                u32::from_le_bytes(take(&mut input, 4)?.try_into().map_err(|_| invalid())?)
                    as usize;
            if name_len == 0 || name_len > 240 || data_len > MAX_FILE_BYTES {
                return Err(invalid());
            }
            total = total.checked_add(data_len).ok_or_else(invalid)?;
            if total > MAX_TOTAL_BYTES {
                return Err(invalid());
            }
            let expected = take(&mut input, 32)?;
            let name = std::str::from_utf8(take(&mut input, name_len)?).map_err(|_| invalid())?;
            validate_path(name)?;
            let bytes = take(&mut input, data_len)?;
            if digest(bytes).as_slice() != expected {
                return Err(invalid());
            }
            files.push((name.to_owned(), bytes.to_vec()));
        }
        if !input.is_empty() {
            return Err(invalid());
        }
        let snapshot = ApprovedSnapshot { files };
        validate(&snapshot.files())?;
        Ok(snapshot)
    }

    #[cfg(windows)]
    pub(super) fn prepare_authorized_snapshot(
        project: &Path,
        names: &[String],
        cancelled: &std::sync::atomic::AtomicBool,
        approve: impl FnOnce(&Path, &[String]) -> bool,
    ) -> io::Result<ApprovedSnapshot> {
        use std::sync::atomic::Ordering;
        let interrupted = || {
            io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer transfer cancelled",
            )
        };
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        if !project.is_absolute() || names.is_empty() || names.len() > MAX_FILES {
            return Err(invalid());
        }
        let manifest: Vec<_> = names
            .iter()
            .map(|name| ApprovedFile {
                relative: name.as_str(),
                bytes: &[],
            })
            .collect();
        validate(&manifest)?;
        let root = super::authorize_workspace(project).map_err(|_| invalid())?;
        super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        // Hold the canonical project root through approval and snapshot.
        // Never allow the journal, wire manifest, or model to select a
        // different root during the transfer.
        let _root = open_native_directory(&root)?;
        if !approve(&root, names) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Project file transfer not approved",
            ));
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        let current = super::authorize_workspace(&root).map_err(|_| invalid())?;
        if current != root {
            return Err(invalid());
        }
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let snapshot = read_verified_root(&root, &names)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        Ok(snapshot)
    }

    // The approval must explicitly cover possible creation, replacement
    // and deletion of each named path. This operation is distinct from
    // replacement-only approval; never reuse an existing command grant.
    #[cfg(windows)]
    pub(super) fn prepare_authorized_lifecycle(
        project: &Path,
        names: &[String],
        cancelled: &std::sync::atomic::AtomicBool,
        approve_lifecycle: impl FnOnce(&Path, &[String]) -> bool,
    ) -> io::Result<(std::path::PathBuf, std::fs::File, LifecycleSnapshot)> {
        use std::sync::atomic::Ordering;
        let interrupted =
            || io::Error::new(io::ErrorKind::Interrupted, "Lifecycle transfer cancelled");
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        if !project.is_absolute() || names.is_empty() || names.len() > MAX_FILES {
            return Err(invalid());
        }
        let manifest: Vec<_> = names
            .iter()
            .map(|name| ApprovedFile {
                relative: name.as_str(),
                bytes: &[],
            })
            .collect();
        validate(&manifest)?;
        let root = super::authorize_workspace(project).map_err(|_| invalid())?;
        super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        let pinned = open_native_directory(&root)?;
        if !approve_lifecycle(&root, names) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Lifecycle transfer not approved",
            ));
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        let current = super::authorize_workspace(&root).map_err(|_| invalid())?;
        if current != root {
            return Err(invalid());
        }
        verify_native_handle(&pinned, &root, true)?;
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let snapshot = read_lifecycle_root(&root, &names, true)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        Ok((root, pinned, snapshot))
    }

    fn plain_directory(path: &Path) -> io::Result<()> {
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(invalid());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(invalid());
            }
        }
        Ok(())
    }

    // The caller must pass a project root chosen by trusted policy/UI, not
    // by the sandbox or model. Only explicitly approved relative names are
    // read; the broker itself never receives unrestricted filesystem access.
    #[cfg(any(windows, test))]
    pub(super) struct ApprovedSnapshot {
        files: Vec<(String, Vec<u8>)>,
    }

    #[cfg(any(windows, test))]
    impl ApprovedSnapshot {
        pub(super) fn files(&self) -> Vec<ApprovedFile<'_>> {
            self.files
                .iter()
                .map(|(relative, bytes)| ApprovedFile {
                    relative: relative.as_str(),
                    bytes: bytes.as_slice(),
                })
                .collect()
        }
    }

    // A lifecycle snapshot records the state of every explicitly selected
    // path, including absent destinations. Empty files are not absent files.
    // No directory mutation or unrestricted discovery is authorized here.
    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct LifecycleSnapshot {
        entries: Vec<(String, Option<Vec<u8>>)>,
        // Native host-only metadata. It is never included in the broker
        // wire format or accepted from a decoded sandbox reply.
        bindings: HashMap<String, LifecycleBinding>,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct LifecycleBinding {
        directories: Vec<RecoveryFileIdentity>,
        identity: Option<RecoveryFileIdentity>,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum LifecycleChange {
        Create {
            relative: String,
            bytes: Vec<u8>,
        },
        Replace {
            relative: String,
            original_sha256: [u8; 32],
            bytes: Vec<u8>,
        },
        Delete {
            relative: String,
            original_sha256: [u8; 32],
        },
    }

    pub(super) const MAX_ABSENT_WIRE_BYTES: usize = 2 + MAX_FILES * (2 + 4 + 32 + 240);
    pub(super) const MAX_LIFECYCLE_BYTES: usize = 8 + MAX_WIRE_BYTES + MAX_ABSENT_WIRE_BYTES;

    impl LifecycleSnapshot {
        pub(super) fn state(&self, relative: &str) -> Option<Option<&[u8]>> {
            self.entries
                .iter()
                .find(|(name, _)| name == relative)
                .map(|(_, bytes)| bytes.as_deref())
        }

        pub(super) fn paths(&self) -> Vec<&str> {
            self.entries
                .iter()
                .map(|(relative, _)| relative.as_str())
                .collect()
        }

        fn validate(&self) -> io::Result<()> {
            let paths: Vec<_> = self
                .entries
                .iter()
                .map(|(relative, bytes)| ApprovedFile {
                    relative,
                    bytes: bytes.as_deref().unwrap_or(&[]),
                })
                .collect();
            validate(&paths)
        }

        // Separate manifests encode present files and explicitly absent
        // paths. Both are validated again as one namespace after decoding.
        // No absent entry can carry bytes or collide with a present entry.
        pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
            self.validate()?;
            let mut present = Vec::new();
            let mut absent = Vec::new();
            for (relative, bytes) in &self.entries {
                match bytes {
                    Some(bytes) => present.push(ApprovedFile { relative, bytes }),
                    None => absent.push(ApprovedFile {
                        relative,
                        bytes: &[],
                    }),
                }
            }
            let present = encode_wire(&present)?;
            let absent = encode_wire(&absent)?;
            let mut wire = b"LOL1".to_vec();
            wire.extend_from_slice(&(present.len() as u32).to_le_bytes());
            wire.extend_from_slice(&present);
            wire.extend_from_slice(&absent);
            Ok(wire)
        }

        pub(super) fn decode(wire: &[u8]) -> io::Result<Self> {
            if wire.len() < 12 || wire.len() > MAX_LIFECYCLE_BYTES || &wire[..4] != b"LOL1" {
                return Err(invalid());
            }
            let length = u32::from_le_bytes(wire[4..8].try_into().map_err(|_| invalid())?) as usize;
            if length > MAX_WIRE_BYTES
                || length > wire.len() - 8
                || wire.len() - 8 - length > MAX_ABSENT_WIRE_BYTES
            {
                return Err(invalid());
            }
            let present = decode_wire(&wire[8..8 + length])?;
            let absent = decode_wire(&wire[8 + length..])?;
            if present.files.len() + absent.files.len() > MAX_FILES
                || absent.files.iter().any(|(_, bytes)| !bytes.is_empty())
            {
                return Err(invalid());
            }
            let mut entries: Vec<_> = present
                .files
                .into_iter()
                .map(|(name, bytes)| (name, Some(bytes)))
                .collect();
            entries.extend(absent.files.into_iter().map(|(name, _)| (name, None)));
            let snapshot = Self {
                entries,
                bindings: HashMap::new(),
            };
            snapshot.validate()?;
            Ok(snapshot)
        }

        pub(super) fn changes(&self, after: Self) -> io::Result<Vec<LifecycleChange>> {
            self.validate()?;
            after.validate()?;
            if self.entries.len() != after.entries.len() {
                return Err(invalid());
            }
            let mut after: HashMap<_, _> = after.entries.into_iter().collect();
            let mut changes = Vec::new();
            // Derive every proposal from the supervisor's original state.
            // A missing entry in a reply is malformed, not a deletion.
            for (relative, before) in &self.entries {
                let current = after.remove(relative).ok_or_else(invalid)?;
                match (before, current) {
                    (None, None) => (),
                    (None, Some(bytes)) => changes.push(LifecycleChange::Create {
                        relative: relative.clone(),
                        bytes,
                    }),
                    (Some(before), None) => changes.push(LifecycleChange::Delete {
                        relative: relative.clone(),
                        original_sha256: digest(before),
                    }),
                    (Some(before), Some(bytes)) if before != &bytes => {
                        changes.push(LifecycleChange::Replace {
                            relative: relative.clone(),
                            original_sha256: digest(before),
                            bytes,
                        })
                    }
                    (Some(_), Some(_)) => (),
                }
            }
            if !after.is_empty() {
                return Err(invalid());
            }
            Ok(changes)
        }
    }

    // Existing replacement-only protocol remains unchanged until lifecycle
    // approval, recovery and application are implemented end to end.
    // No implicit creations, deletions, or writes to the original project.
    pub(super) struct ProposedReplacement {
        pub(super) relative: String,
        pub(super) original_sha256: [u8; 32],
        pub(super) replacement: Vec<u8>,
    }

    fn digest(bytes: &[u8]) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).into()
    }

    pub(super) fn propose(
        original: &ApprovedSnapshot,
        modified: ApprovedSnapshot,
    ) -> io::Result<Vec<ProposedReplacement>> {
        validate(&original.files())?;
        validate(&modified.files())?;
        if original.files.len() != modified.files.len() {
            return Err(invalid());
        }
        let mut proposals = Vec::new();
        // Both snapshots are read in the order of the approved manifest.
        for ((name, before), (after_name, after)) in original.files.iter().zip(modified.files) {
            if *name != after_name {
                return Err(invalid());
            }
            if *before != after {
                proposals.push(ProposedReplacement {
                    relative: name.clone(),
                    original_sha256: digest(before),
                    replacement: after,
                });
            }
        }
        Ok(proposals)
    }

    // The broker returns changed file bytes, not authority to write a path
    // or a claimed original digest. Reconstruct proposals using the exact
    // snapshot retained by the supervisor.
    pub(super) fn proposals_from_wire(
        original: &[ApprovedFile<'_>],
        wire: &[u8],
    ) -> io::Result<Vec<ProposedReplacement>> {
        validate(original)?;
        let modified = decode_wire(wire)?;
        let mut proposals = Vec::new();
        for file in modified.files() {
            let before = original
                .iter()
                .find(|entry| entry.relative == file.relative)
                .ok_or_else(invalid)?;
            if before.bytes == file.bytes {
                return Err(invalid());
            }
            proposals.push(ProposedReplacement {
                relative: file.relative.to_owned(),
                original_sha256: digest(before.bytes),
                replacement: file.bytes.to_vec(),
            });
        }
        Ok(proposals)
    }

    // Preflight only. The eventual writer must recheck the original bytes
    // under an exclusive write protocol, not rely on this check alone.
    pub(super) fn verify_originals(
        proposals: &[ProposedReplacement],
        current: &ApprovedSnapshot,
    ) -> io::Result<()> {
        if proposals.len() > MAX_FILES {
            return Err(invalid());
        }
        validate(&current.files())?;
        let manifest: Vec<_> = proposals
            .iter()
            .map(|p| ApprovedFile {
                relative: &p.relative,
                bytes: &p.replacement,
            })
            .collect();
        validate(&manifest)?;
        for proposal in proposals {
            let (_, bytes) = current
                .files
                .iter()
                .find(|(name, _)| name == &proposal.relative)
                .ok_or_else(invalid)?;
            if digest(bytes) != proposal.original_sha256 {
                return Err(io::Error::other(
                    "Original project file changed since approval",
                ));
            }
        }
        Ok(())
    }

    // Journal records are authenticated and encrypted using user-scoped
    // DPAPI on Windows. Do not persist the original bytes in plaintext.
    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RecoveryRecord {
        version: u32,
        project: String,
        relative: String,
        original_sha256: [u8; 32],
        replacement_sha256: [u8; 32],
        original_base64: String,
        // Missing and empty files are distinct. Version 1 records omit
        // both flags; version 2 permits exactly one absent endpoint.
        #[serde(default, skip_serializing_if = "is_false")]
        original_absent: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        replacement_absent: bool,
        // Version 3 deletion records preserve native file timestamps.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original_times: Option<RecoveryTimes>,
        // Version 4 also retains the security descriptor returned by the
        // operating system. Never pass decoded journal bytes to native APIs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original_security: Option<String>,
        // Version 5 adds an OS-generated SDDL representation of a
        // protected DACL. Decoded binary descriptors remain comparison-only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original_protected_dacl: Option<String>,
        // Version 6 identifies a successfully created native file object.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_identity: Option<RecoveryFileIdentity>,
        // Version 7 binds in-place replacement to the actual file and
        // every directory from the approved project root to its parent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement_identity: Option<RecoveryFileIdentity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement_directories: Option<Vec<RecoveryFileIdentity>>,
        // Optional association with an agent review batch. This is metadata
        // only, not authorization to apply or undo the entire batch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<RecoveryGroup>,
        // Source journal for an inverse performed by a batch. This link
        // is persisted inside DPAPI, never accepted from the renderer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inverse_of: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct RecoveryGroup {
        pub(super) id: String,
        pub(super) ordinal: usize,
        pub(super) proposed: usize,
    }

    impl RecoveryGroup {
        fn validate(&self) -> io::Result<()> {
            if self.id.len() != 32
                || !self
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || self.ordinal == 0
                || self.ordinal > self.proposed
                || self.proposed > MAX_FILES
            {
                return Err(invalid());
            }
            Ok(())
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RecoveryFileIdentity {
        volume: u64,
        file_id: [u8; 16],
        created: u64,
    }

    impl RecoveryFileIdentity {
        fn validate(&self) -> io::Result<()> {
            if self.file_id == [0; 16] || self.created == 0 || self.created > i64::MAX as u64 {
                return Err(invalid());
            }
            Ok(())
        }
    }

    fn validate_protected_dacl(sddl: &str) -> io::Result<()> {
        // Only a protected discretionary ACL, never an owner, group, audit
        // or unprotected ACL supplied by the recovery record.
        if !sddl.starts_with("D:P")
            || sddl.len() > MAX_RECOVERY_SECURITY_BYTES
            || sddl.matches("D:").count() != 1
            || sddl.contains('\0')
            || sddl.contains("O:")
            || sddl.contains("G:")
            || sddl.contains("S:")
            || sddl.contains("NO_ACCESS_CONTROL")
        {
            return Err(invalid());
        }
        Ok(())
    }

    const MAX_RECOVERY_SECURITY_BYTES: usize = 128 * 1024;

    fn decode_recovery_security(encoded: &str) -> io::Result<Vec<u8>> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if encoded.len() > MAX_RECOVERY_SECURITY_BYTES.div_ceil(3) * 4 {
            return Err(invalid());
        }
        let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
        // SECURITY_DESCRIPTOR_RELATIVE has a 20-byte header. Require
        // revision 1 and SE_SELF_RELATIVE. Only compare opaque bytes.
        if bytes.len() < 20
            || bytes.len() > MAX_RECOVERY_SECURITY_BYTES
            || bytes[0] != 1
            || bytes[3] & 0x80 == 0
        {
            return Err(invalid());
        }
        Ok(bytes)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RecoveryTimes {
        created: u64,
        accessed: u64,
        modified: u64,
    }

    impl RecoveryTimes {
        fn validate(&self) -> io::Result<()> {
            // Exclude the zero and all-ones SetFileTime sentinels and values
            // outside the signed Windows timestamp range.
            if [self.created, self.accessed, self.modified]
                .iter()
                .any(|&value| value == 0 || value > i64::MAX as u64)
            {
                return Err(invalid());
            }
            Ok(())
        }
    }

    fn is_false(value: &bool) -> bool {
        !*value
    }

    #[derive(Debug, PartialEq, Eq)]
    enum RecoveryState {
        OriginalIntact,
        ReplacementPresent,
        NeedsReview,
    }

    impl RecoveryRecord {
        fn new(project: &Path, proposal: &ProposedReplacement, before: &[u8]) -> io::Result<Self> {
            use base64::{engine::general_purpose::STANDARD, Engine};
            validate_path(&proposal.relative)?;
            if before.len() > MAX_FILE_BYTES
                || proposal.replacement.len() > MAX_FILE_BYTES
                || digest(before) != proposal.original_sha256
            {
                return Err(invalid());
            }
            Ok(Self {
                version: 1,
                project: project.to_str().ok_or_else(invalid)?.to_owned(),
                relative: proposal.relative.clone(),
                original_sha256: proposal.original_sha256,
                replacement_sha256: digest(&proposal.replacement),
                original_base64: STANDARD.encode(before),
                original_absent: false,
                replacement_absent: false,
                original_times: None,
                original_security: None,
                original_protected_dacl: None,
                created_identity: None,
                replacement_identity: None,
                replacement_directories: None,
                group: None,
                inverse_of: None,
            })
        }

        fn new_lifecycle(
            project: &Path,
            relative: &str,
            before: Option<&[u8]>,
            after: Option<&[u8]>,
        ) -> io::Result<Self> {
            use base64::{engine::general_purpose::STANDARD, Engine};
            if before.is_none() == after.is_none()
                || before.is_some_and(|bytes| bytes.len() > MAX_FILE_BYTES)
                || after.is_some_and(|bytes| bytes.len() > MAX_FILE_BYTES)
            {
                return Err(invalid());
            }
            let record = Self {
                version: 2,
                project: project.to_str().ok_or_else(invalid)?.to_owned(),
                relative: relative.to_owned(),
                original_sha256: before.map(digest).unwrap_or([0; 32]),
                replacement_sha256: after.map(digest).unwrap_or([0; 32]),
                original_base64: before
                    .map(|bytes| STANDARD.encode(bytes))
                    .unwrap_or_default(),
                original_absent: before.is_none(),
                replacement_absent: after.is_none(),
                original_times: None,
                original_security: None,
                original_protected_dacl: None,
                created_identity: None,
                replacement_identity: None,
                replacement_directories: None,
                group: None,
                inverse_of: None,
            };
            record.original_state()?;
            Ok(record)
        }

        #[cfg(windows)]
        fn new_timed_deletion(
            project: &Path,
            relative: &str,
            before: &[u8],
            times: RecoveryTimes,
        ) -> io::Result<Self> {
            let mut record = Self::new_lifecycle(project, relative, Some(before), None)?;
            record.version = 3;
            record.original_times = Some(times);
            record.original_state()?;
            Ok(record)
        }

        #[cfg(windows)]
        fn new_secured_deletion(
            project: &Path,
            relative: &str,
            before: &[u8],
            times: RecoveryTimes,
            security: &[u8],
        ) -> io::Result<Self> {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let mut record = Self::new_timed_deletion(project, relative, before, times)?;
            if security.len() > MAX_RECOVERY_SECURITY_BYTES {
                return Err(invalid());
            }
            record.version = 4;
            record.original_security = Some(STANDARD.encode(security));
            record.original_state()?;
            Ok(record)
        }

        #[cfg(windows)]
        fn new_protected_deletion(
            project: &Path,
            relative: &str,
            before: &[u8],
            times: RecoveryTimes,
            security: &[u8],
            dacl: Option<String>,
            directories: Vec<RecoveryFileIdentity>,
        ) -> io::Result<Self> {
            let mut record =
                Self::new_secured_deletion(project, relative, before, times, security)?;
            record.version = 9;
            record.original_protected_dacl = dacl;
            record.replacement_directories = Some(directories);
            record.original_state()?;
            Ok(record)
        }

        #[cfg(windows)]
        fn new_verified_creation(
            project: &Path,
            relative: &str,
            bytes: &[u8],
            identity: RecoveryFileIdentity,
            directories: Vec<RecoveryFileIdentity>,
        ) -> io::Result<Self> {
            let mut record = Self::new_lifecycle(project, relative, None, Some(bytes))?;
            record.version = 8;
            record.created_identity = Some(identity);
            record.replacement_directories = Some(directories);
            record.original_state()?;
            Ok(record)
        }

        #[cfg(windows)]
        fn new_verified_replacement(
            project: &Path,
            proposal: &ProposedReplacement,
            before: &[u8],
            identity: RecoveryFileIdentity,
            directories: Vec<RecoveryFileIdentity>,
        ) -> io::Result<Self> {
            let mut record = Self::new(project, proposal, before)?;
            record.version = 7;
            record.replacement_identity = Some(identity);
            record.replacement_directories = Some(directories);
            record.original_state()?;
            Ok(record)
        }

        fn original_state(&self) -> io::Result<Option<Vec<u8>>> {
            use base64::{engine::general_purpose::STANDARD, Engine};
            if !matches!(
                (self.version, self.original_absent, self.replacement_absent),
                (1, false, false)
                    | (2, true, false)
                    | (2, false, true)
                    | (3, false, true)
                    | (4, false, true)
                    | (5, false, true)
                    | (6, true, false)
                    | (7, false, false)
                    | (8, true, false)
                    | (9, false, true)
            ) || matches!(self.version, 3..=5 | 9) != self.original_times.is_some()
                || matches!(self.version, 4 | 5 | 9) != self.original_security.is_some()
                || (self.version == 5 && self.original_protected_dacl.is_none())
                || (!matches!(self.version, 5 | 9) && self.original_protected_dacl.is_some())
                || matches!(self.version, 6 | 8) != self.created_identity.is_some()
                || (self.version == 7) != self.replacement_identity.is_some()
                || matches!(self.version, 7..=9) != self.replacement_directories.is_some()
                || (self.replacement_absent && self.replacement_sha256 != [0; 32])
                || self.project.is_empty()
                || self.project.len() > 131072
                || self.original_base64.len() > MAX_FILE_BYTES.div_ceil(3) * 4
            {
                return Err(invalid());
            }
            if let Some(source) = &self.inverse_of {
                if !recovery_filename(source)
                    || self.group.is_some()
                    || (!matches!(self.version, 7..=9)
                        && !(self.version == 2 && self.original_absent))
                {
                    return Err(invalid());
                }
            }
            if let Some(group) = &self.group {
                group.validate()?;
                if !matches!(self.version, 7..=9) && !(self.version == 2 && self.original_absent) {
                    return Err(invalid());
                }
            }
            if let Some(identity) = self.created_identity {
                identity.validate()?;
            }
            if let Some(identity) = self.replacement_identity {
                identity.validate()?;
            }
            if let Some(directories) = &self.replacement_directories {
                if directories.len() != self.relative.split('/').count() || directories.len() > 256
                {
                    return Err(invalid());
                }
                for identity in directories {
                    identity.validate()?;
                }
            }
            if let Some(times) = self.original_times {
                times.validate()?;
            }
            if let Some(security) = &self.original_security {
                let bytes = decode_recovery_security(security)?;
                // A v9 record must carry the protected DACL if its
                // native descriptor says that inheritance is disabled.
                if self.version == 9
                    && (bytes[3] & 0x10 != 0) != self.original_protected_dacl.is_some()
                {
                    return Err(invalid());
                }
                if let Some(dacl) = &self.original_protected_dacl {
                    validate_protected_dacl(dacl)?;
                    if bytes[3] & 0x10 == 0 || bytes[2] & 0x04 == 0 || bytes[16..20] == [0; 4] {
                        return Err(invalid());
                    }
                }
            }
            validate_path(&self.relative)?;
            if self.original_absent {
                if !self.original_base64.is_empty() || self.original_sha256 != [0; 32] {
                    return Err(invalid());
                }
                return Ok(None);
            }
            let bytes = STANDARD
                .decode(&self.original_base64)
                .map_err(|_| invalid())?;
            if bytes.len() > MAX_FILE_BYTES || digest(&bytes) != self.original_sha256 {
                return Err(invalid());
            }
            Ok(Some(bytes))
        }

        fn original_bytes(&self) -> io::Result<Vec<u8>> {
            self.original_state()?.ok_or_else(invalid)
        }

        fn classify(&self, current: &[u8]) -> io::Result<RecoveryState> {
            self.classify_state(Some(current))
        }

        fn classify_state(&self, current: Option<&[u8]>) -> io::Result<RecoveryState> {
            self.original_state()?;
            if current.is_some_and(|bytes| bytes.len() > MAX_FILE_BYTES) {
                return Ok(RecoveryState::NeedsReview);
            }
            let hash = current.map(digest);
            if hash == (!self.original_absent).then_some(self.original_sha256) {
                Ok(RecoveryState::OriginalIntact)
            } else if hash == (!self.replacement_absent).then_some(self.replacement_sha256) {
                Ok(RecoveryState::ReplacementPresent)
            } else {
                // A partial write and a later user edit cannot be reliably
                // distinguished. Never restore automatically in this case.
                Ok(RecoveryState::NeedsReview)
            }
        }
    }

    fn recovery_filename(name: &str) -> bool {
        name.strip_prefix("loors-recovery-")
            .and_then(|n| n.strip_suffix(".bin"))
            .is_some_and(|nonce| {
                nonce.len() == 32
                    && nonce
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }

    // Startup exposes counts only, never decrypted bytes or project paths.
    // Incomplete inventory is explicit; it is not evidence of no records.
    #[derive(Debug, Default, serde::Serialize)]
    pub(crate) struct RecoveryInventory {
        pub(crate) valid: usize,
        pub(crate) unreadable: usize,
        pub(crate) unbound: usize,
        pub(crate) creation_without_identity: usize,
        pub(crate) stored_bytes: u64,
        pub(crate) capacity_reached: bool,
        pub(crate) incomplete: bool,
    }

    // Detailed listing is requested explicitly, not broadcast at startup.
    // The record ID is the validated journal filename, never a project path.
    #[derive(Debug, serde::Serialize)]
    pub(crate) struct RecoveryEntry {
        id: String,
        relative: Option<String>,
        status: &'static str,
        operation: Option<&'static str>,
        identity_bound: bool,
        has_original: bool,
        group: Option<RecoveryGroup>,
        inverse_of: Option<String>,
    }

    #[derive(Debug, Default, serde::Serialize)]
    pub(crate) struct RecoveryListing {
        inventory: RecoveryInventory,
        entries: Vec<RecoveryEntry>,
    }

    // Preflight is informational, never a capability or authorization.
    // The writer must repeat all checks against live handles.
    #[derive(Debug, PartialEq, Eq, serde::Serialize)]
    pub(crate) struct RecoveryBatchStep {
        pub(crate) id: String,
        pub(crate) relative: String,
        pub(crate) ordinal: usize,
        pub(crate) inverse: &'static str,
        pub(crate) status: &'static str,
        pub(crate) current_sha256: Option<String>,
        pub(crate) restored_sha256: Option<String>,
        inverse_record: Option<String>,
        // Bind review to all validated journal metadata, not just hashes
        // of the file endpoints displayed to the user.
        record_digest: String,
    }

    #[derive(Debug, PartialEq, Eq, serde::Serialize)]
    pub(crate) struct RecoveryBatchPlan {
        pub(crate) group_id: String,
        pub(crate) proposed: usize,
        pub(crate) status: &'static str,
        pub(crate) steps: Vec<RecoveryBatchStep>,
    }

    impl RecoveryBatchPlan {
        pub(super) fn fingerprint(&self) -> io::Result<String> {
            let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
            Ok(hex::encode(digest(&bytes)))
        }
    }

    #[derive(Debug, serde::Serialize)]
    pub(crate) struct RecoveryBatchResult {
        status: &'static str,
        steps: Vec<RecoveryBatchStep>,
    }

    #[cfg(windows)]
    mod journal {
        use super::*;
        use std::path::PathBuf;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        };

        pub(super) const MAX_JOURNAL_BYTES: usize = 16 * 1024 * 1024;
        pub(super) const MAX_RETAINED_RECORDS: usize = 1024;
        pub(super) const MAX_RETAINED_BYTES: u64 = 128 * 1024 * 1024;
        // Creation records contain no original bytes. Reserve a bounded
        // allowance for the final identity, path and directory chain.
        const CREATION_COMPLETION_BUDGET: u64 = 1024 * 1024;

        // A persistent lock file serializes cooperating Loors processes.
        // Never truncate it or follow a reparse point.
        pub(super) fn lock(directory: &Path) -> io::Result<std::fs::File> {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            let root = directory.canonicalize()?;
            let lock_path = root.join("recovery.lock");
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&lock_path)?;
            super::source::verify_handle(&lock, &lock_path, false)?;
            Ok(lock)
        }

        fn reserve(directory: &Path, additional: u64, slots: usize) -> io::Result<std::fs::File> {
            let root = directory.canonicalize()?;
            let lock = lock(&root)?;
            check_capacity(&root, additional, slots)?;
            Ok(lock)
        }

        fn check_capacity(root: &Path, additional: u64, slots: usize) -> io::Result<()> {
            let mut count = slots;
            let mut total = additional;
            for (index, entry) in std::fs::read_dir(root)?.enumerate() {
                if index >= 2048 {
                    return Err(io::Error::other("Recovery storage scan limit reached"));
                }
                let entry = entry?;
                let name = entry.file_name();
                if !name.to_str().is_some_and(recovery_filename) {
                    continue;
                }
                count += 1;
                // Corrupt or inaccessible records still consume the quota.
                let metadata = std::fs::symlink_metadata(entry.path())?;
                total = total.checked_add(metadata.len()).ok_or_else(invalid)?;
                if count > MAX_RETAINED_RECORDS || total > MAX_RETAINED_BYTES {
                    return Err(io::Error::other(
                        "Recovery storage full; review records before writing",
                    ));
                }
            }
            if count > MAX_RETAINED_RECORDS || total > MAX_RETAINED_BYTES {
                return Err(invalid());
            }
            Ok(())
        }

        // Hold one quota lock for the entire execution, rather than
        // reacquiring it inside every inverse operation. Charge before
        // writing each journal; unused capacity is released on drop.
        pub(super) struct BatchReservation {
            _lock: std::fs::File,
            directory: PathBuf,
            remaining_bytes: u64,
            remaining_slots: usize,
            pub(super) source_id: Option<String>,
        }

        impl BatchReservation {
            pub(super) fn begin(
                directory: &Path,
                lock: std::fs::File,
                bytes: u64,
                slots: usize,
            ) -> io::Result<Self> {
                let directory = directory.canonicalize()?;
                check_capacity(&directory, bytes, slots)?;
                Ok(Self {
                    _lock: lock,
                    directory,
                    remaining_bytes: bytes,
                    remaining_slots: slots,
                    source_id: None,
                })
            }

            fn charge(&mut self, directory: &Path, bytes: u64, slots: usize) -> io::Result<()> {
                if directory != self.directory
                    || bytes > self.remaining_bytes
                    || slots > self.remaining_slots
                {
                    return Err(io::Error::other("Batch recovery reservation exhausted"));
                }
                self.remaining_bytes -= bytes;
                self.remaining_slots -= slots;
                Ok(())
            }
        }

        fn transform(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
            if bytes.is_empty() || bytes.len() > MAX_JOURNAL_BYTES {
                return Err(invalid());
            }
            let mut input = bytes.to_vec();
            let input_blob = CRYPT_INTEGER_BLOB {
                cbData: input.len() as u32,
                pbData: input.as_mut_ptr(),
            };
            let mut output = CRYPT_INTEGER_BLOB {
                cbData: 0,
                pbData: null_mut(),
            };
            // No machine-wide flag: protection is scoped to the current
            // Windows user. No UI prompts and no plaintext fallback.
            let ok = unsafe {
                if protect {
                    CryptProtectData(
                        &input_blob,
                        null(),
                        null(),
                        null(),
                        null(),
                        CRYPTPROTECT_UI_FORBIDDEN,
                        &mut output,
                    )
                } else {
                    CryptUnprotectData(
                        &input_blob,
                        null_mut(),
                        null(),
                        null(),
                        null(),
                        CRYPTPROTECT_UI_FORBIDDEN,
                        &mut output,
                    )
                }
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if output.pbData.is_null()
                || output.cbData == 0
                || output.cbData as usize > MAX_JOURNAL_BYTES
            {
                if !output.pbData.is_null() {
                    unsafe {
                        LocalFree(output.pbData.cast());
                    }
                }
                return Err(invalid());
            }
            let result = unsafe {
                let bytes =
                    std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
                LocalFree(output.pbData.cast());
                bytes
            };
            Ok(result)
        }

        fn encode(record: &RecoveryRecord) -> io::Result<Vec<u8>> {
            record.original_state()?;
            let payload = serde_json::to_vec(record).map_err(|_| invalid())?;
            transform(&payload, true)
        }

        pub(super) fn persist(directory: &Path, record: &RecoveryRecord) -> io::Result<PathBuf> {
            let encrypted = encode(record)?;
            let _reservation = reserve(directory, encrypted.len() as u64, 1)?;
            persist_reserved(directory, &encrypted)
        }

        pub(super) fn persist_with_batch(
            directory: &Path,
            record: &RecoveryRecord,
            batch: Option<&mut BatchReservation>,
        ) -> io::Result<PathBuf> {
            if let Some(batch) = batch {
                let encrypted = encode(record)?;
                batch.charge(directory, encrypted.len() as u64, 1)?;
                persist_reserved(directory, &encrypted)
            } else {
                persist(directory, record)
            }
        }

        pub(super) struct CreationReservation {
            _lock: Option<std::fs::File>,
            pub(super) pending: PathBuf,
            directory: PathBuf,
            completion_started: bool,
        }

        impl CreationReservation {
            pub(super) fn begin(directory: &Path, record: &RecoveryRecord) -> io::Result<Self> {
                Self::begin_with_batch(directory, record, None)
            }

            pub(super) fn begin_with_batch(
                directory: &Path,
                record: &RecoveryRecord,
                batch: Option<&mut BatchReservation>,
            ) -> io::Result<Self> {
                if record.version != 2 || !record.original_absent {
                    return Err(invalid());
                }
                let directory = directory.canonicalize()?;
                let encrypted = encode(record)?;
                let budget = (encrypted.len() as u64)
                    .checked_add(CREATION_COMPLETION_BUDGET)
                    .ok_or_else(invalid)?;
                let lock = if let Some(batch) = batch {
                    batch.charge(&directory, budget, 2)?;
                    None
                } else {
                    Some(reserve(&directory, budget, 2)?)
                };
                let pending = persist_reserved(&directory, &encrypted)?;
                Ok(Self {
                    _lock: lock,
                    pending,
                    directory,
                    completion_started: false,
                })
            }

            // Single-use publication; retain the lock through cleanup.
            pub(super) fn complete(&mut self, record: &RecoveryRecord) -> io::Result<PathBuf> {
                if self.completion_started || record.version != 8 {
                    return Err(invalid());
                }
                self.completion_started = true;
                let encrypted = encode(record)?;
                if encrypted.len() as u64 > CREATION_COMPLETION_BUDGET {
                    return Err(invalid());
                }
                persist_reserved(&self.directory, &encrypted)
            }
        }

        fn persist_reserved(directory: &Path, encrypted: &[u8]) -> io::Result<PathBuf> {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            plain_directory(directory)?;
            let directory = directory.canonicalize()?;
            let _directory = super::source::open_checked(&directory, true)?;
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce)
                .map_err(|_| io::Error::other("Cannot generate recovery journal name"))?;
            let path = directory.join(format!("loors-recovery-{}.bin", hex::encode(nonce)));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .access_mode(0x80000000 | 0x40000000 | 0x00010000)
                .create_new(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            if let Err(error) =
                super::source::write_verified(&mut file, &path, encrypted, MAX_JOURNAL_BYTES)
            {
                // Publication failed before any project write was allowed.
                if super::source::remove_new_file(&file, &path).is_err() {
                    return Err(io::Error::other(
                        "Journal publication and cleanup failed; recovery review required",
                    ));
                }
                return Err(error);
            }
            Ok(path)
        }

        pub(super) fn decode(encrypted: &[u8]) -> io::Result<RecoveryRecord> {
            let payload = transform(encrypted, false)?;
            let record: RecoveryRecord = serde_json::from_slice(&payload).map_err(|_| invalid())?;
            record.original_state()?;
            Ok(record)
        }
    }

    #[cfg(windows)]
    mod source {
        use super::*;
        use std::fs::{File, OpenOptions};
        use std::io::{Read, Seek, SeekFrom};
        use std::os::windows::ffi::OsStringExt;
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use std::path::{Component, PathBuf, Prefix};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };

        fn final_path(file: &File) -> io::Result<PathBuf> {
            // Fixed bound covers the maximum supported Windows path.
            let mut buffer = vec![0u16; 32768];
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    0,
                )
            };
            if length == 0 {
                return Err(io::Error::last_os_error());
            }
            if length as usize >= buffer.len() {
                return Err(invalid());
            }
            Ok(PathBuf::from(std::ffi::OsString::from_wide(
                &buffer[..length as usize],
            )))
        }

        pub(super) fn open_checked(path: &Path, directory: bool) -> io::Result<File> {
            // Do not follow a reparse point at the final component; deny
            // concurrent write/delete opens while these handles are held.
            let file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(
                    FILE_FLAG_OPEN_REPARSE_POINT
                        | if directory {
                            FILE_FLAG_BACKUP_SEMANTICS
                        } else {
                            0
                        },
                )
                .open(path)?;
            verify_handle(&file, path, directory)?;
            Ok(file)
        }

        pub(super) fn verify_handle(file: &File, path: &Path, directory: bool) -> io::Result<()> {
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
                || (!directory && info.nNumberOfLinks != 1)
            {
                return Err(invalid());
            }
            // Compare the opened object, not a second path lookup. Exact
            // spelling is intentionally conservative on case-sensitive NTFS.
            if final_path(file)?.as_os_str() != path.as_os_str() {
                return Err(invalid());
            }
            Ok(())
        }

        // Use the same exclusive handle for writing, syncing and readback.
        pub(super) fn write_verified(
            file: &mut File,
            path: &Path,
            bytes: &[u8],
            limit: usize,
        ) -> io::Result<()> {
            if bytes.len() > limit {
                return Err(invalid());
            }
            verify_handle(file, path, false)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(bytes)?;
            file.set_len(bytes.len() as u64)?;
            file.sync_all()?;
            if file.metadata()?.len() != bytes.len() as u64 {
                return Err(io::Error::other("Written file length did not match"));
            }
            file.seek(SeekFrom::Start(0))?;
            let mut buffer = [0u8; 8192];
            for chunk in bytes.chunks(8192) {
                file.read_exact(&mut buffer[..chunk.len()])?;
                if &buffer[..chunk.len()] != chunk {
                    return Err(io::Error::other("Written file content did not match"));
                }
            }
            if file.read(&mut buffer[..1])? != 0 {
                return Err(invalid());
            }
            verify_handle(file, path, false)?;
            Ok(())
        }

        fn mark_deleted(file: &File) -> io::Result<()> {
            use windows_sys::Win32::Storage::FileSystem::{
                FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
            };
            let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            if unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileDispositionInfo,
                    (&mut disposition as *mut FILE_DISPOSITION_INFO).cast(),
                    std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn remove_new_file(file: &File, path: &Path) -> io::Result<()> {
            verify_handle(file, path, false)?;
            mark_deleted(file)
        }

        // Internal primitive only. The caller must obtain explicit approval
        // for this exact replacement. Never expose it as a sandbox operation.
        // In-place writes preserve the verified handle and prevent a
        // check/rename race, but are NOT crash-atomic. Keep disabled until
        // recovery review and the approval workflow are implemented.
        // recovery_directory must come from trusted application state, never
        // a sandbox request. It must exist outside the project.
        pub(in super::super) fn apply_approved_replacement(
            trusted_project: &Path,
            recovery_directory: &Path,
            original: &ApprovedSnapshot,
            proposal: &ProposedReplacement,
        ) -> io::Result<Option<PathBuf>> {
            apply_pinned_replacement(
                trusted_project,
                None,
                recovery_directory,
                original,
                proposal,
            )
        }

        pub(in super::super) fn apply_pinned_replacement(
            trusted_project: &Path,
            pinned_root: Option<&File>,
            recovery_directory: &Path,
            original: &ApprovedSnapshot,
            proposal: &ProposedReplacement,
        ) -> io::Result<Option<PathBuf>> {
            apply_bound_replacement(
                trusted_project,
                pinned_root,
                recovery_directory,
                original,
                proposal,
                None,
                None,
                None,
                None,
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn apply_bound_replacement(
            trusted_project: &Path,
            pinned_root: Option<&File>,
            recovery_directory: &Path,
            original: &ApprovedSnapshot,
            proposal: &ProposedReplacement,
            expected: Option<&RecoveryRecord>,
            group: Option<&RecoveryGroup>,
            batch: Option<&mut journal::BatchReservation>,
            approved: Option<&LifecycleBinding>,
        ) -> io::Result<Option<PathBuf>> {
            verify_originals(std::slice::from_ref(proposal), original)?;
            let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            {
                return Err(invalid());
            }
            let recovery = recovery_directory.canonicalize()?;
            if recovery.starts_with(&root)
                || root.starts_with(&recovery)
                || !matches!(recovery.components().next(),
                    Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            {
                return Err(invalid());
            }
            // Verify the journal directory before writing into it and
            // retain its handle without delete sharing for the transaction.
            let _recovery = open_checked(&recovery, true)?;
            let _root = open_checked(&root, true)?;
            if let Some(pinned) = pinned_root {
                verify_handle(pinned, &root, true)?;
                fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
                    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok((
                        info.dwVolumeSerialNumber,
                        info.nFileIndexHigh,
                        info.nFileIndexLow,
                    ))
                }
                if identity(pinned)? != identity(&_root)? {
                    return Err(invalid());
                }
            }
            let mut path = root.clone();
            let mut parents = Vec::new();
            let mut parts = proposal.relative.split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if parts.peek().is_some() {
                    parents.push(open_checked(&path, true)?);
                }
            }

            let directories = directory_identities(&_root, &parents)?;
            if approved.is_some_and(|binding| binding.directories != directories) {
                return Err(io::Error::other("Approved project directories changed"));
            }
            if let Some(record) = expected {
                if record.replacement_directories.as_deref() != Some(directories.as_slice()) {
                    return Err(io::Error::other(
                        "Recovery project directory identity changed",
                    ));
                }
            }

            // Do not truncate on open. Hold a single non-sharing handle
            // throughout verification, writing, syncing and any rollback.
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            verify_handle(&file, &path, false)?;
            let identity = recovery_file_identity(&file)?;
            if approved.is_some_and(|binding| binding.identity != Some(identity)) {
                return Err(io::Error::other("Approved project file identity changed"));
            }
            if let Some(record) = expected {
                if record.replacement_identity != Some(identity) {
                    return Err(io::Error::other("Recovery file identity changed"));
                }
            }
            if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
                return Err(invalid());
            }
            let mut before = Vec::new();
            (&mut file)
                .take((MAX_FILE_BYTES + 1) as u64)
                .read_to_end(&mut before)?;
            if before.len() > MAX_FILE_BYTES {
                return Err(invalid());
            }
            if digest(&before) != proposal.original_sha256 {
                return Err(io::Error::other(
                    "Original project file changed since approval",
                ));
            }
            // Revalidate the live handle just before mutating it.
            verify_handle(&file, &path, false)?;
            if before == proposal.replacement {
                return Ok(None);
            }

            // A recovery record is mandatory and must reach sync_all
            // before the original file can be mutated.
            let mut record = RecoveryRecord::new_verified_replacement(
                &root,
                proposal,
                &before,
                identity,
                directories,
            )?;
            record.group = group.cloned();
            record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
            let journal_path = journal::persist_with_batch(&recovery, &record, batch)?;
            verify_handle(&file, &path, false)?;

            if let Err(error) =
                write_verified(&mut file, &path, &proposal.replacement, MAX_FILE_BYTES)
            {
                if write_verified(&mut file, &path, &before, MAX_FILE_BYTES).is_err() {
                    return Err(io::Error::other("Project write and rollback could not be verified; manual recovery required"));
                }
                // Retain the journal even when the original bytes were restored.
                return Err(error);
            }
            Ok(Some(journal_path))
        }

        fn recovery_times(info: &BY_HANDLE_FILE_INFORMATION) -> io::Result<RecoveryTimes> {
            use windows_sys::Win32::Foundation::FILETIME;
            let convert =
                |time: FILETIME| ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64;
            let times = RecoveryTimes {
                created: convert(info.ftCreationTime),
                accessed: convert(info.ftLastAccessTime),
                modified: convert(info.ftLastWriteTime),
            };
            times.validate()?;
            Ok(times)
        }

        pub(super) fn restore_times(file: &File, times: RecoveryTimes) -> io::Result<()> {
            use windows_sys::Win32::Foundation::FILETIME;
            use windows_sys::Win32::Storage::FileSystem::SetFileTime;
            times.validate()?;
            let convert = |value: u64| FILETIME {
                dwLowDateTime: value as u32,
                dwHighDateTime: (value >> 32) as u32,
            };
            let (created, accessed, modified) = (
                convert(times.created),
                convert(times.accessed),
                convert(times.modified),
            );
            if unsafe { SetFileTime(file.as_raw_handle(), &created, &accessed, &modified) } == 0 {
                return Err(io::Error::last_os_error());
            }
            file.sync_all()?;
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if recovery_times(&info)? != times {
                return Err(io::Error::other(
                    "Restored file timestamps could not be verified",
                ));
            }
            Ok(())
        }

        // Query by handle, not by pathname. The ordinary access-control
        // descriptor includes owner, group, DACL, integrity label, resource
        // attributes and central access policy. Audit SACLs require a
        // separate privilege and are not backed up by this implementation.
        pub(super) fn recovery_security(file: &File) -> io::Result<Vec<u8>> {
            recovery_security_with_dacl(file, false).map(|(bytes, _)| bytes)
        }

        fn recovery_security_with_dacl(
            file: &File,
            capture_dacl: bool,
        ) -> io::Result<(Vec<u8>, Option<String>)> {
            use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
            use windows_sys::Win32::Security::{
                GetKernelObjectSecurity, IsValidSecurityDescriptor,
            };
            const QUERY: u32 = 0x01 | 0x02 | 0x04 | 0x10 | 0x20 | 0x40;
            let mut needed = 0u32;
            let result = unsafe {
                GetKernelObjectSecurity(
                    file.as_raw_handle(),
                    QUERY,
                    std::ptr::null_mut(),
                    0,
                    &mut needed,
                )
            };
            if result != 0 {
                return Err(invalid());
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                return Err(error);
            }
            if needed < 20 || needed as usize > MAX_RECOVERY_SECURITY_BYTES {
                return Err(invalid());
            }
            // Use an aligned, zeroed buffer for the native descriptor.
            let mut buffer = vec![0u32; (needed as usize).div_ceil(4)];
            let capacity = (buffer.len() * 4) as u32;
            if unsafe {
                GetKernelObjectSecurity(
                    file.as_raw_handle(),
                    QUERY,
                    buffer.as_mut_ptr().cast(),
                    capacity,
                    &mut needed,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if needed < 20 || needed > capacity {
                return Err(invalid());
            }
            // Validate only the aligned native output, never a descriptor
            // reconstructed from the encrypted journal.
            if unsafe { IsValidSecurityDescriptor(buffer.as_mut_ptr().cast()) } == 0 {
                return Err(invalid());
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), needed as usize)
            }
            .to_vec();
            if bytes[0] != 1 || bytes[3] & 0x80 == 0 {
                return Err(invalid());
            }
            let dacl = if capture_dacl && bytes[3] & 0x10 != 0 {
                if bytes[2] & 0x04 == 0 || bytes[16..20] == [0; 4] {
                    return Err(invalid());
                }
                // Convert only a live OS-generated descriptor in its
                // aligned buffer; never invoke this API on journal bytes.
                use windows_sys::Win32::Foundation::LocalFree;
                use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
                let mut raw = std::ptr::null_mut();
                let mut len = 0u32;
                if unsafe {
                    ConvertSecurityDescriptorToStringSecurityDescriptorW(
                        buffer.as_mut_ptr().cast(),
                        1,
                        0x04,
                        &mut raw,
                        &mut len,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                let result =
                    if raw.is_null() || len == 0 || len as usize > MAX_RECOVERY_SECURITY_BYTES {
                        Err(invalid())
                    } else {
                        let wide = unsafe { std::slice::from_raw_parts(raw, len as usize) };
                        // The reported length may include one or more terminators.
                        let wide = &wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())];
                        String::from_utf16(wide).map_err(|_| invalid())
                    };
                if !raw.is_null() {
                    unsafe {
                        LocalFree(raw.cast());
                    }
                }
                let value = result?;
                validate_protected_dacl(&value)?;
                Some(value)
            } else {
                None
            };
            Ok((bytes, dacl))
        }

        // Supply the protected DACL at CREATE_NEW, rather than rewriting the
        // access controls of an existing path. The native SDDL parser owns
        // the descriptor allocation; no raw journal bytes reach native code.
        pub(super) fn create_with_protected_dacl(path: &Path, sddl: &str) -> io::Result<File> {
            use std::os::windows::ffi::OsStrExt;
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
            use windows_sys::Win32::Security::{
                GetSecurityDescriptorLength, IsValidSecurityDescriptor, PSECURITY_DESCRIPTOR,
                SECURITY_ATTRIBUTES,
            };
            use windows_sys::Win32::Storage::FileSystem::{
                CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
            };
            validate_protected_dacl(sddl)?;
            let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
            let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if descriptor.is_null() {
                return Err(invalid());
            }
            // The parser, not the journal's string filter, is authoritative.
            // Only a self-relative, protected, non-null discretionary ACL
            // with no owner, primary group or system ACL may reach CreateFileW.
            let descriptor_valid = unsafe {
                if IsValidSecurityDescriptor(descriptor) == 0 {
                    false
                } else {
                    let len = GetSecurityDescriptorLength(descriptor) as usize;
                    if !(20..=MAX_RECOVERY_SECURITY_BYTES).contains(&len) {
                        false
                    } else {
                        let bytes = std::slice::from_raw_parts(descriptor.cast::<u8>(), len);
                        bytes[0] == 1
                            && bytes[3] & 0x90 == 0x90
                            && bytes[2] & 0x14 == 0x04
                            && bytes[4..16] == [0; 12]
                            && bytes[16..20] != [0; 4]
                    }
                }
            };
            if !descriptor_valid {
                unsafe {
                    LocalFree(descriptor.cast());
                }
                return Err(invalid());
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    0x80000000 | 0x40000000 | 0x00010000,
                    0,
                    &attributes,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            let result = if handle == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(unsafe { File::from_raw_handle(handle) })
            };
            unsafe {
                LocalFree(descriptor.cast());
            }
            result
        }

        pub(super) fn verify_recovery_security(file: &File, expected: &[u8]) -> io::Result<()> {
            // Byte equality is intentionally conservative. An equivalent
            // descriptor with a different layout may require manual recovery.
            if recovery_security(file)? != expected {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Restored file access controls differ; manual recovery required",
                ));
            }
            Ok(())
        }

        fn recovery_file_identity(file: &File) -> io::Result<RecoveryFileIdentity> {
            use windows_sys::Win32::Storage::FileSystem::{
                FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
            };
            let mut identity: FILE_ID_INFO = unsafe { std::mem::zeroed() };
            if unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileIdInfo,
                    (&mut identity as *mut FILE_ID_INFO).cast(),
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let identity = RecoveryFileIdentity {
                volume: identity.VolumeSerialNumber,
                file_id: identity.FileId.Identifier,
                created: ((info.ftCreationTime.dwHighDateTime as u64) << 32)
                    | info.ftCreationTime.dwLowDateTime as u64,
            };
            identity.validate()?;
            Ok(identity)
        }

        pub(super) fn directory_identities(
            root: &File,
            parents: &[File],
        ) -> io::Result<Vec<RecoveryFileIdentity>> {
            if parents.len() >= 256 {
                return Err(invalid());
            }
            std::iter::once(root)
                .chain(parents.iter())
                .map(recovery_file_identity)
                .collect()
        }

        // Pin every approved directory and compare the actual objects,
        // not just their path names. Keep the handles through confirmation.
        fn pin_recovery_directories(
            root: &Path,
            record: &RecoveryRecord,
        ) -> io::Result<(File, Vec<File>, PathBuf)> {
            let pinned = open_checked(root, true)?;
            let mut path = root.to_path_buf();
            let mut parents = Vec::new();
            let mut parts = record.relative.split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if parts.peek().is_some() {
                    parents.push(open_checked(&path, true)?);
                }
            }
            if record.replacement_directories.as_deref()
                != Some(directory_identities(&pinned, &parents)?.as_slice())
            {
                return Err(io::Error::other("Recovery directory identity changed"));
            }
            Ok((pinned, parents, path))
        }

        fn verify_creation_identity(file: &File, expected: RecoveryFileIdentity) -> io::Result<()> {
            if recovery_file_identity(file)? != expected {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "File identity changed; refusing to undo creation",
                ));
            }
            Ok(())
        }

        fn creation_identity_matches(path: &Path, record: &RecoveryRecord) -> bool {
            record.created_identity.is_some_and(|identity| {
                open_checked(path, false)
                    .and_then(|file| verify_creation_identity(&file, identity))
                    .is_ok()
            })
        }

        // Internal lifecycle writer. Never expose a filesystem path or
        // a caller-provided approval flag over IPC. The caller must present
        // the operation and full original/replacement content for approval.
        pub(in super::super) fn apply_lifecycle(
            trusted_project: &Path,
            pinned_root: &File,
            recovery_directory: &Path,
            original: &LifecycleSnapshot,
            change: &LifecycleChange,
        ) -> io::Result<PathBuf> {
            apply_grouped_lifecycle(
                trusted_project,
                pinned_root,
                recovery_directory,
                original,
                change,
                None,
            )
        }

        pub(in super::super) fn apply_grouped_lifecycle(
            trusted_project: &Path,
            pinned_root: &File,
            recovery_directory: &Path,
            original: &LifecycleSnapshot,
            change: &LifecycleChange,
            group: Option<&RecoveryGroup>,
        ) -> io::Result<PathBuf> {
            apply_lifecycle_with_metadata(
                trusted_project,
                pinned_root,
                recovery_directory,
                original,
                change,
                None,
                None,
                None,
                None,
                None,
                group,
                None,
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn apply_lifecycle_with_metadata(
            trusted_project: &Path,
            pinned_root: &File,
            recovery_directory: &Path,
            original: &LifecycleSnapshot,
            change: &LifecycleChange,
            times: Option<RecoveryTimes>,
            security: Option<&[u8]>,
            protected_dacl: Option<&str>,
            expected_identity: Option<RecoveryFileIdentity>,
            expected_directories: Option<&[RecoveryFileIdentity]>,
            group: Option<&RecoveryGroup>,
            batch: Option<&mut journal::BatchReservation>,
        ) -> io::Result<PathBuf> {
            use windows_sys::Win32::Storage::FileSystem::{
                FileStreamInfo, GetFileInformationByHandleEx,
            };
            if let Some(times) = times {
                times.validate()?;
                if !matches!(change, LifecycleChange::Create { .. }) {
                    return Err(invalid());
                }
            }
            if security.is_some()
                && (times.is_none() || !matches!(change, LifecycleChange::Create { .. }))
            {
                return Err(invalid());
            }
            if let Some(dacl) = protected_dacl {
                if security.is_none() {
                    return Err(invalid());
                }
                validate_protected_dacl(dacl)?;
            }
            if let Some(identity) = expected_identity {
                identity.validate()?;
                if !matches!(change, LifecycleChange::Delete { .. }) {
                    return Err(invalid());
                }
            }
            original.validate()?;
            let relative = match change {
                LifecycleChange::Create { relative, .. }
                | LifecycleChange::Replace { relative, .. }
                | LifecycleChange::Delete { relative, .. } => relative,
            };
            validate_path(relative)?;
            let before = original
                .entries
                .iter()
                .find(|(name, _)| name == relative)
                .ok_or_else(invalid)?
                .1
                .as_deref();
            let binding = original.bindings.get(relative).ok_or_else(invalid)?;
            if binding.identity.is_some() != before.is_some() {
                return Err(invalid());
            }
            if let LifecycleChange::Replace {
                original_sha256,
                bytes,
                ..
            } = change
            {
                let before = before.ok_or_else(invalid)?;
                let snapshot = ApprovedSnapshot {
                    files: vec![(relative.clone(), before.to_vec())],
                };
                let replacement = ProposedReplacement {
                    relative: relative.clone(),
                    original_sha256: *original_sha256,
                    replacement: bytes.clone(),
                };
                return apply_bound_replacement(
                    trusted_project,
                    Some(pinned_root),
                    recovery_directory,
                    &snapshot,
                    &replacement,
                    None,
                    group,
                    batch,
                    Some(binding),
                )?
                .ok_or_else(invalid);
            }

            let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            let recovery = recovery_directory.canonicalize()?;
            let local = |path: &Path| {
                matches!(path.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            };
            if !local(&root)
                || !local(&recovery)
                || root.starts_with(&recovery)
                || recovery.starts_with(&root)
            {
                return Err(invalid());
            }
            let _recovery = open_checked(&recovery, true)?;
            let _root = open_checked(&root, true)?;
            verify_handle(pinned_root, &root, true)?;
            let identity = |file: &File| -> io::Result<(u32, u32, u32)> {
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok((
                    info.dwVolumeSerialNumber,
                    info.nFileIndexHigh,
                    info.nFileIndexLow,
                ))
            };
            if identity(pinned_root)? != identity(&_root)? {
                return Err(invalid());
            }
            let mut path = root.clone();
            let mut parents = Vec::new();
            let mut parts = relative.split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if parts.peek().is_some() {
                    parents.push(open_checked(&path, true)?);
                }
            }

            let directories = directory_identities(&_root, &parents)?;
            if binding.directories != directories {
                return Err(io::Error::other("Approved project directories changed"));
            }
            if let Some(expected) = expected_directories {
                if expected != directories.as_slice() {
                    return Err(io::Error::other("Recovery directory identity changed"));
                }
            }

            match change {
                LifecycleChange::Create { bytes, .. } => {
                    if before.is_some() || bytes.len() > MAX_FILE_BYTES {
                        return Err(invalid());
                    }
                    match std::fs::symlink_metadata(&path) {
                        Err(error) if error.raw_os_error() == Some(2) => (),
                        Err(error) => return Err(error),
                        Ok(_) => {
                            return Err(io::Error::new(
                                io::ErrorKind::AlreadyExists,
                                "Creation destination already exists",
                            ))
                        }
                    }
                    // Journal before creating the final name. If another
                    // process wins CREATE_NEW, leave its file untouched.
                    let mut record =
                        RecoveryRecord::new_lifecycle(&root, relative, None, Some(bytes))?;
                    record.group = group.cloned();
                    record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
                    let mut reservation =
                        journal::CreationReservation::begin_with_batch(&recovery, &record, batch)?;
                    let pending_path = reservation.pending.clone();
                    let mut file = if let Some(dacl) = protected_dacl {
                        create_with_protected_dacl(&path, dacl)?
                    } else {
                        OpenOptions::new()
                            .write(true)
                            .access_mode(0x80000000 | 0x40000000 | 0x00010000)
                            .share_mode(0)
                            .create_new(true)
                            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                            .open(&path)?
                    };
                    let result = (|| -> io::Result<PathBuf> {
                        verify_handle(&file, &path, false)?;
                        // Never write recovered plaintext into an object
                        // whose inherited access controls differ. The newly
                        // created empty object is removed by handle on error.
                        if let Some(expected) = security {
                            verify_recovery_security(&file, expected)?;
                        }
                        write_verified(&mut file, &path, bytes, MAX_FILE_BYTES)?;
                        // Apply timestamps last, after all content verification reads.
                        if let Some(times) = times {
                            restore_times(&file, times)?;
                        }
                        if let Some(expected) = security {
                            verify_recovery_security(&file, expected)?;
                        }
                        // A pending record cannot authorize deletion. Publish
                        // the identity-bound record while the exact file is
                        // still open exclusively, only after successful write.
                        let mut completed = RecoveryRecord::new_verified_creation(
                            &root,
                            relative,
                            bytes,
                            recovery_file_identity(&file)?,
                            directories.clone(),
                        )?;
                        completed.group = group.cloned();
                        completed.inverse_of = record.inverse_of.clone();
                        reservation.complete(&completed)
                    })();
                    let journal_path = match result {
                        Ok(path) => path,
                        Err(error) => {
                            // Only delete the newly created object, by handle.
                            // A failed cleanup leaves an encrypted journal.
                            if remove_new_file(&file, &path).is_err() {
                                return Err(io::Error::other(
                                    "Creation and cleanup failed; manual review required",
                                ));
                            }
                            return Err(error);
                        }
                    };
                    // Retire only this verified, superseded pending record.
                    // A cleanup failure is harmless: it remains non-actionable.
                    if let Some(id) = pending_path.file_name().and_then(|name| name.to_str()) {
                        if let Ok((_, _directory, pending, stored)) =
                            open_recovery_record(&recovery, id, true)
                        {
                            if stored.version == 2
                                && stored.original_absent
                                && stored.project == record.project
                                && stored.relative == record.relative
                                && stored.replacement_sha256 == record.replacement_sha256
                                && stored.group == record.group
                                && stored.inverse_of == record.inverse_of
                            {
                                let _ = mark_deleted(&pending);
                            }
                        }
                    }
                    drop(file);
                    drop(reservation);
                    Ok(journal_path)
                }
                LifecycleChange::Delete {
                    original_sha256, ..
                } => {
                    let before = before.ok_or_else(invalid)?;
                    if digest(before) != *original_sha256 {
                        return Err(invalid());
                    }
                    let mut file = OpenOptions::new()
                        .access_mode(0x80000000 | 0x00010000)
                        .share_mode(0)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(&path)?;
                    verify_handle(&file, &path, false)?;
                    if recovery_file_identity(&file).ok() != binding.identity {
                        return Err(io::Error::other("Approved project file identity changed"));
                    }
                    if let Some(identity) = expected_identity {
                        verify_creation_identity(&file, identity)?;
                    }
                    // Content-only recovery cannot restore alternate data
                    // streams or special file attributes. Reject these
                    // instead of silently deleting unbacked-up data.
                    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if info.dwFileAttributes & !(0x20 | 0x80) != 0 {
                        return Err(invalid());
                    }
                    // FILE_STREAM_INFO: NextEntryOffset, StreamNameLength,
                    // two LARGE_INTEGERs, followed by a UTF-16 stream name.
                    // Accept exactly the unnamed data stream. A failed
                    // query, unsupported filesystem or larger list is denied.
                    let mut streams = [0u64; 8192];
                    if unsafe {
                        GetFileInformationByHandleEx(
                            file.as_raw_handle(),
                            FileStreamInfo,
                            streams.as_mut_ptr().cast(),
                            std::mem::size_of_val(&streams) as u32,
                        )
                    } == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    let raw = unsafe {
                        std::slice::from_raw_parts(
                            streams.as_ptr().cast::<u8>(),
                            std::mem::size_of_val(&streams),
                        )
                    };
                    let next = u32::from_le_bytes(raw[..4].try_into().unwrap());
                    let name_len = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
                    let default_name: Vec<u8> = "::$DATA"
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect();
                    if next != 0
                        || name_len != default_name.len()
                        || raw[24..24 + default_name.len()] != default_name
                    {
                        return Err(invalid());
                    }
                    if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
                        return Err(invalid());
                    }
                    let mut current = Vec::new();
                    (&mut file)
                        .take((MAX_FILE_BYTES + 1) as u64)
                        .read_to_end(&mut current)?;
                    if current != before {
                        return Err(io::Error::other("Original file changed since approval"));
                    }
                    let (security, protected_dacl) = recovery_security_with_dacl(&file, true)?;
                    let mut record = RecoveryRecord::new_protected_deletion(
                        &root,
                        relative,
                        &current,
                        recovery_times(&info)?,
                        &security,
                        protected_dacl,
                        directories,
                    )?;
                    record.group = group.cloned();
                    record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
                    let journal_path = journal::persist_with_batch(&recovery, &record, batch)?;
                    verify_handle(&file, &path, false)?;
                    verify_recovery_security(&file, &security)?;
                    if let Some(identity) = expected_identity {
                        verify_creation_identity(&file, identity)?;
                    }
                    mark_deleted(&file)?;
                    drop(file);
                    Ok(journal_path)
                }
                LifecycleChange::Replace { .. } => Err(invalid()),
            }
        }

        pub(in super::super) fn recovery_listing(directory: &Path) -> io::Result<RecoveryListing> {
            const MAX_ENTRIES: usize = 2048;
            const MAX_SCAN_BYTES: u64 = 128 * 1024 * 1024;
            let root = match directory.canonicalize() {
                Ok(root) => root,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // A dangling junction is not the same as a missing folder.
                    return match std::fs::symlink_metadata(directory) {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            Ok(RecoveryListing::default())
                        }
                        _ => Err(invalid()),
                    };
                }
                Err(error) => return Err(error),
            };
            plain_directory(directory)?;
            if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            {
                return Err(invalid());
            }
            let _root = open_checked(&root, true)?;
            let mut inventory = RecoveryInventory::default();
            let mut entries = Vec::new();
            let mut remaining = MAX_SCAN_BYTES;
            for (index, entry) in std::fs::read_dir(&root)?.enumerate() {
                if index >= MAX_ENTRIES {
                    inventory.incomplete = true;
                    break;
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        inventory.incomplete = true;
                        continue;
                    }
                };
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if !recovery_filename(name) {
                    continue;
                }
                match std::fs::symlink_metadata(entry.path()) {
                    Ok(metadata) => {
                        inventory.stored_bytes =
                            inventory.stored_bytes.saturating_add(metadata.len())
                    }
                    Err(_) => inventory.incomplete = true,
                }
                let result = (|| -> io::Result<RecoveryRecord> {
                    // Reparse points, hard links and conflicting opens are
                    // rejected by the same handle checks as project files.
                    let file = open_checked(&root.join(name), false)?;
                    let length = file.metadata()?.len();
                    if length == 0 || length > journal::MAX_JOURNAL_BYTES as u64 {
                        return Err(invalid());
                    }
                    if length > remaining {
                        inventory.incomplete = true;
                        return Err(invalid());
                    }
                    // Charge the budget before reading or decrypting.
                    remaining -= length;
                    let mut encrypted = Vec::new();
                    file.take(length + 1).read_to_end(&mut encrypted)?;
                    if encrypted.len() as u64 != length {
                        return Err(invalid());
                    }
                    journal::decode(&encrypted)
                })();
                match result {
                    Ok(record) => {
                        inventory.valid += 1;
                        let identity_bound = record.replacement_directories.is_some();
                        if !identity_bound {
                            inventory.unbound += 1;
                        }
                        if record.original_absent && record.created_identity.is_none() {
                            inventory.creation_without_identity += 1;
                        }
                        let operation = if record.original_absent {
                            "create"
                        } else if record.replacement_absent {
                            "delete"
                        } else {
                            "replace"
                        };
                        entries.push(RecoveryEntry {
                            id: name.to_owned(),
                            relative: Some(record.relative),
                            status: "unverified",
                            operation: Some(operation),
                            identity_bound,
                            has_original: !record.original_absent,
                            group: record.group,
                            inverse_of: record.inverse_of,
                        });
                    }
                    Err(_) => {
                        inventory.unreadable += 1;
                        entries.push(RecoveryEntry {
                            id: name.to_owned(),
                            relative: None,
                            status: "unreadable",
                            operation: None,
                            identity_bound: false,
                            has_original: false,
                            group: None,
                            inverse_of: None,
                        });
                    }
                }
                if remaining == 0 {
                    inventory.incomplete = true;
                    break;
                }
            }
            inventory.capacity_reached = entries.len() >= journal::MAX_RETAINED_RECORDS
                || inventory.stored_bytes >= journal::MAX_RETAINED_BYTES;
            entries.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(RecoveryListing { inventory, entries })
        }

        // Open a bounded journal by validated ID and keep its handle alive
        // throughout the operation. Do not follow paths from its payload.
        fn open_recovery_record(
            directory: &Path,
            id: &str,
            for_delete: bool,
        ) -> io::Result<(PathBuf, File, File, RecoveryRecord)> {
            if !recovery_filename(id) {
                return Err(invalid());
            }
            plain_directory(directory)?;
            let recovery = directory.canonicalize()?;
            if !matches!(recovery.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            {
                return Err(invalid());
            }
            let directory_handle = open_checked(&recovery, true)?;
            let path = recovery.join(id);
            let mut file = if for_delete {
                // GENERIC_READ | DELETE; no concurrent opens. Deletion is
                // requested only after explicit native confirmation.
                let file = OpenOptions::new()
                    .access_mode(0x80000000 | 0x00010000)
                    .share_mode(0)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)?;
                verify_handle(&file, &path, false)?;
                file
            } else {
                open_checked(&path, false)?
            };
            let length = file.metadata()?.len();
            if length == 0 || length > journal::MAX_JOURNAL_BYTES as u64 {
                return Err(invalid());
            }
            let mut encrypted = Vec::new();
            (&mut file).take(length + 1).read_to_end(&mut encrypted)?;
            if encrypted.len() as u64 != length {
                return Err(invalid());
            }
            let record = journal::decode(&encrypted)?;
            Ok((recovery, directory_handle, file, record))
        }

        // Only a complete, unambiguous group is eligible for a full
        // reversal. Gaps may mean rejected proposals, discarded journals
        // or failed writes. Never silently treat them as completed work.
        pub(in super::super) fn preflight_recovery_batch(
            directory: &Path,
            group_id: &str,
            selected_project: &Path,
        ) -> io::Result<RecoveryBatchPlan> {
            if group_id.len() != 32
                || !group_id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !selected_project.is_absolute()
            {
                return Err(invalid());
            }
            let root =
                super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            plain_directory(directory)?;
            let recovery = directory.canonicalize()?;
            if root.starts_with(&recovery) || recovery.starts_with(&root) {
                return Err(invalid());
            }
            let _project = open_checked(&root, true)?;
            let _recovery = open_checked(&recovery, true)?;
            // Serialize against cooperating journal writers during discovery.
            // No project files are created, modified or deleted.
            let _lock = journal::lock(&recovery)?;
            preflight_locked(&recovery, group_id, &root)
        }

        fn preflight_locked(
            recovery: &Path,
            group_id: &str,
            root: &Path,
        ) -> io::Result<RecoveryBatchPlan> {
            let mut plan = RecoveryBatchPlan {
                group_id: group_id.to_owned(),
                proposed: 0,
                status: "unavailable",
                steps: Vec::new(),
            };
            let listing = recovery_listing(recovery)?;
            if listing.inventory.incomplete || listing.inventory.unreadable != 0 {
                plan.status = "incomplete_inventory";
                return Ok(plan);
            }
            let mut inverses: std::collections::HashMap<String, Vec<String>> =
                std::collections::HashMap::new();
            for entry in &listing.entries {
                if let Some(source) = &entry.inverse_of {
                    inverses
                        .entry(source.clone())
                        .or_default()
                        .push(entry.id.clone());
                }
            }
            let mut entries: Vec<_> = listing
                .entries
                .into_iter()
                .filter(|entry| {
                    entry
                        .group
                        .as_ref()
                        .is_some_and(|group| group.id == group_id)
                })
                .collect();
            if entries.is_empty() {
                return Ok(plan);
            }
            plan.proposed = entries[0].group.as_ref().ok_or_else(invalid)?.proposed;
            entries.sort_by_key(|entry| {
                std::cmp::Reverse(entry.group.as_ref().map_or(0, |group| group.ordinal))
            });
            let mut ordinals = std::collections::HashSet::new();
            let mut paths = std::collections::HashSet::new();
            let mut journal_handles = Vec::new();
            let mut directory_handles = Vec::new();
            let mut blocked = false;
            for entry in entries {
                let (_, directory_handle, journal_handle, record) =
                    open_recovery_record(recovery, &entry.id, false)?;
                let group = record.group.as_ref().ok_or_else(invalid)?;
                if entry.group.as_ref() != Some(group)
                    || group.id != group_id
                    || group.proposed != plan.proposed
                    || !ordinals.insert(group.ordinal)
                    || !paths.insert(path_key(&record.relative))
                {
                    plan.status = "ambiguous_group";
                    plan.steps.clear();
                    return Ok(plan);
                }
                // Refuse to inspect any recorded project other than the
                // one explicitly selected by the user.
                if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
                    plan.status = "project_mismatch";
                    plan.steps.clear();
                    return Ok(plan);
                }
                let inverse = if record.original_absent {
                    "delete"
                } else if record.replacement_absent {
                    "create"
                } else {
                    "replace"
                };
                let mut status = match pin_recovery_directories(root, &record) {
                    Ok((pinned, parents, _)) => {
                        directory_handles.push(pinned);
                        directory_handles.extend(parents);
                        inspect_recovery(recovery, &entry.id, root)?
                    }
                    Err(_) => "needs_review",
                };
                let mut inverse_record = None;
                if let Some(ids) = inverses.get(&entry.id) {
                    // Duplicate, provisional or inconsistent inverse
                    // records are ambiguous; never replay their source.
                    if ids.len() == 1
                        && status == "original_intact"
                        && verify_completed_inverse(recovery, root, &entry.id, &record, &ids[0])?
                    {
                        status = "already_restored";
                        inverse_record = Some(ids[0].clone());
                        let (_, directory, journal, _) =
                            open_recovery_record(recovery, &ids[0], false)?;
                        journal_handles.push((directory, journal));
                    } else {
                        status = "needs_review";
                    }
                }
                if !matches!(status, "replacement_present" | "already_restored") {
                    blocked = true;
                }
                let record_digest =
                    hex::encode(digest(&serde_json::to_vec(&record).map_err(|_| invalid())?));
                plan.steps.push(RecoveryBatchStep {
                    id: entry.id,
                    relative: record.relative,
                    ordinal: group.ordinal,
                    inverse,
                    status,
                    current_sha256: (!record.replacement_absent)
                        .then(|| hex::encode(record.replacement_sha256)),
                    restored_sha256: (!record.original_absent)
                        .then(|| hex::encode(record.original_sha256)),
                    inverse_record,
                    record_digest,
                });
                journal_handles.push((directory_handle, journal_handle));
            }
            plan.status = if ordinals.len() != plan.proposed {
                "incomplete_group"
            } else if blocked {
                "needs_review"
            } else if plan
                .steps
                .iter()
                .all(|step| step.status == "already_restored")
            {
                "already_restored"
            } else {
                "ready_for_recheck"
            };
            Ok(plan)
        }

        // Require a uniquely linked inverse with reversed endpoints,
        // identical project/directory bindings and a verified live result.
        // This establishes a safe skip, not proof of who performed a write.
        fn verify_completed_inverse(
            recovery: &Path,
            root: &Path,
            source_id: &str,
            source: &RecoveryRecord,
            inverse_id: &str,
        ) -> io::Result<bool> {
            let (_, _directory, _journal, inverse) =
                open_recovery_record(recovery, inverse_id, false)?;
            if inverse.inverse_of.as_deref() != Some(source_id)
                || inverse.group.is_some()
                || !matches!((source.version, inverse.version), (7, 7) | (8, 9) | (9, 8))
                || source.project != inverse.project
                || source.relative != inverse.relative
                || source.replacement_directories != inverse.replacement_directories
                || source.original_absent != inverse.replacement_absent
                || source.replacement_absent != inverse.original_absent
                || source.original_sha256 != inverse.replacement_sha256
                || source.replacement_sha256 != inverse.original_sha256
                || (source.version == 7
                    && source.replacement_identity != inverse.replacement_identity)
            {
                return Ok(false);
            }
            if inspect_recovery(recovery, inverse_id, root)? != "replacement_present" {
                return Ok(false);
            }
            if source.version == 9 {
                let (_pinned, _parents, path) = pin_recovery_directories(root, source)?;
                let file = open_checked(&path, false)?;
                if recovery_file_identity(&file).ok() != inverse.created_identity {
                    return Ok(false);
                }
                let security = source
                    .original_security
                    .as_deref()
                    .ok_or_else(invalid)
                    .and_then(decode_recovery_security)?;
                if recovery_security(&file)? != security {
                    return Ok(false);
                }
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                let actual = recovery_times(&info)?;
                let expected = source.original_times.ok_or_else(invalid)?;
                if actual.created != expected.created || actual.modified != expected.modified {
                    return Ok(false);
                }
            }
            Ok(true)
        }

        // Trusted internal entry point only. Approval covers the exact
        // ordered plan and its endpoint hashes. No atomicity is promised.
        pub(in super::super) fn execute_recovery_batch(
            directory: &Path,
            group_id: &str,
            selected_project: &Path,
            expected_fingerprint: Option<&str>,
            confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
        ) -> io::Result<RecoveryBatchResult> {
            let plan = preflight_recovery_batch(directory, group_id, selected_project)?;
            if let Some(expected) = expected_fingerprint {
                if plan.fingerprint()? != expected {
                    return Ok(RecoveryBatchResult {
                        status: "plan_changed",
                        steps: plan.steps,
                    });
                }
            }
            if plan.status != "ready_for_recheck" {
                return Ok(RecoveryBatchResult {
                    status: plan.status,
                    steps: plan.steps,
                });
            }
            if !confirm(&plan) {
                return Ok(RecoveryBatchResult {
                    status: "cancelled",
                    steps: plan.steps,
                });
            }
            let root =
                super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            plain_directory(directory)?;
            let recovery = directory.canonicalize()?;
            if root.starts_with(&recovery) || recovery.starts_with(&root) {
                return Err(invalid());
            }
            let _project = open_checked(&root, true)?;
            let _recovery = open_checked(&recovery, true)?;
            let lock = journal::lock(&recovery)?;
            let checked = preflight_locked(&recovery, group_id, &root)?;
            if checked != plan {
                return Ok(RecoveryBatchResult {
                    status: "plan_changed",
                    steps: checked.steps,
                });
            }
            // Pin all source journals and parent chains before mutation.
            // Reserve a conservative upper allowance based on live sizes;
            // the actual encrypted bytes are charged by the writer.
            let mut journals = Vec::new();
            let mut directories = Vec::new();
            let mut bytes = 0u64;
            let mut slots = 0usize;
            for step in &plan.steps {
                let (_, directory_handle, journal_handle, record) =
                    open_recovery_record(&recovery, &step.id, false)?;
                let group = record.group.as_ref().ok_or_else(invalid)?;
                let inverse = if record.original_absent {
                    "delete"
                } else if record.replacement_absent {
                    "create"
                } else {
                    "replace"
                };
                if group.id != group_id
                    || group.ordinal != step.ordinal
                    || group.proposed != plan.proposed
                    || record.relative != step.relative
                    || inverse != step.inverse
                    || root.as_os_str() != std::ffi::OsStr::new(&record.project)
                    || (!record.replacement_absent).then(|| hex::encode(record.replacement_sha256))
                        != step.current_sha256
                    || (!record.original_absent).then(|| hex::encode(record.original_sha256))
                        != step.restored_sha256
                    || hex::encode(digest(&serde_json::to_vec(&record).map_err(|_| invalid())?))
                        != step.record_digest
                {
                    return Err(invalid());
                }
                let (pinned, parents, path) = pin_recovery_directories(&root, &record)?;
                directories.push(pinned);
                directories.extend(parents);
                if step.status == "already_restored" {
                    let inverse_id = step.inverse_record.as_deref().ok_or_else(invalid)?;
                    let (_, inverse_dir, inverse_file, _) =
                        open_recovery_record(&recovery, inverse_id, false)?;
                    if !verify_completed_inverse(&recovery, &root, &step.id, &record, inverse_id)? {
                        return Ok(RecoveryBatchResult {
                            status: "plan_changed",
                            steps: Vec::new(),
                        });
                    }
                    journals.push((inverse_dir, inverse_file));
                    journals.push((directory_handle, journal_handle));
                    continue;
                }
                let allowance = if inverse == "create" {
                    slots += 2;
                    2 * 1024 * 1024
                } else {
                    slots += 1;
                    let file = open_checked(&path, false)?;
                    let length = file.metadata()?.len();
                    if length > MAX_FILE_BYTES as u64 {
                        return Err(invalid());
                    }
                    let overhead = 512 * 1024
                        + (record.project.len() as u64) * 6
                        + if inverse == "delete" { 1024 * 1024 } else { 0 };
                    (length.div_ceil(3) * 4 + overhead).min(journal::MAX_JOURNAL_BYTES as u64)
                };
                bytes = bytes.checked_add(allowance).ok_or_else(invalid)?;
                journals.push((directory_handle, journal_handle));
            }
            let mut reservation =
                match journal::BatchReservation::begin(&recovery, lock, bytes, slots) {
                    Ok(reservation) => reservation,
                    Err(_) => {
                        return Ok(RecoveryBatchResult {
                            status: "capacity_unavailable",
                            steps: plan.steps,
                        })
                    }
                };
            // Check every member again immediately before the first write.
            // Each individual writer repeats its own exclusive-handle
            // verification. Later concurrent edits may still stop a batch.
            if preflight_locked(&recovery, group_id, &root)? != plan {
                return Ok(RecoveryBatchResult {
                    status: "plan_changed",
                    steps: plan.steps,
                });
            }
            let mut steps = plan.steps;
            let mut stopped = false;
            let mut restored = 0usize;
            for step in &mut steps {
                if step.status == "already_restored" {
                    restored += 1;
                    continue;
                }
                if stopped {
                    step.status = "not_attempted";
                    continue;
                }
                reservation.source_id = Some(step.id.clone());
                let expected_path = root.join(&step.relative);
                let result = restore_any_reserved(
                    &recovery,
                    &step.id,
                    &root,
                    |path, operation, before, after| {
                        path == expected_path
                            && operation == step.inverse
                            && before.map(|bytes| hex::encode(digest(bytes))) == step.current_sha256
                            && after.map(|bytes| hex::encode(digest(bytes))) == step.restored_sha256
                    },
                    Some(&mut reservation),
                );
                step.status = match result {
                    Ok("restored") => {
                        restored += 1;
                        "restored"
                    }
                    Ok(status) => {
                        stopped = true;
                        status
                    }
                    Err(_) => {
                        stopped = true;
                        "unverified_failure"
                    }
                };
            }
            // Never attempt an automatic compensating write: that could
            // overwrite edits made after an earlier inverse completed.
            Ok(RecoveryBatchResult {
                status: if !stopped {
                    "restored"
                } else if restored == 0 {
                    "stopped"
                } else {
                    "partial"
                },
                steps,
            })
        }

        // Inspect only a single journal and only the explicitly selected
        // project. Never resolve a project path supplied by a journal.
        pub(in super::super) fn inspect_recovery(
            directory: &Path,
            id: &str,
            selected_project: &Path,
        ) -> io::Result<&'static str> {
            if !selected_project.is_absolute() {
                return Err(invalid());
            }
            let (recovery, _directory, _journal, record) =
                open_recovery_record(directory, id, false)?;
            let root =
                super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            // Exact matching is conservative; a moved project or different
            // spelling requires review rather than guessing its location.
            if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
                return Ok("project_mismatch");
            }
            if root.starts_with(&recovery) || recovery.starts_with(&root) {
                return Err(invalid());
            }
            let snapshot = match read_lifecycle_root(
                &root,
                &[record.relative.as_str()],
                record.original_absent || record.replacement_absent,
            ) {
                Ok(snapshot) => snapshot,
                Err(_) => return Ok("unavailable"),
            };
            let current = snapshot.entries.first().ok_or_else(invalid)?;
            let binding = snapshot
                .bindings
                .get(&record.relative)
                .ok_or_else(invalid)?;
            if let Some(directories) = &record.replacement_directories {
                if binding.directories != *directories {
                    return Ok("needs_review");
                }
                if record.version == 7 && binding.identity != record.replacement_identity {
                    return Ok("needs_review");
                }
            }
            match record.classify_state(current.1.as_deref())? {
                RecoveryState::OriginalIntact => Ok("original_intact"),
                RecoveryState::ReplacementPresent if record.replacement_directories.is_none() => {
                    Ok("needs_review")
                }
                RecoveryState::ReplacementPresent
                    if record.original_absent && binding.identity != record.created_identity =>
                {
                    Ok("needs_review")
                }
                RecoveryState::ReplacementPresent => Ok("replacement_present"),
                RecoveryState::NeedsReview => Ok("needs_review"),
            }
        }

        // Only undo a known completed replacement. Unknown current content
        // might be a later user edit; never overwrite it via this operation.
        pub(in super::super) fn restore_recovery(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path) -> bool,
        ) -> io::Result<&'static str> {
            restore_replacement_with_review(
                directory,
                id,
                selected_project,
                |path, _, _, _| confirm(path),
                None,
            )
        }

        // Dispatch from the authenticated record, never a renderer-supplied
        // operation. Pin the journal throughout dispatch and confirmation.
        pub(in super::super) fn restore_any_recovery(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        ) -> io::Result<&'static str> {
            restore_any_reserved(directory, id, selected_project, confirm, None)
        }

        fn restore_any_reserved(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
            batch: Option<&mut journal::BatchReservation>,
        ) -> io::Result<&'static str> {
            let (_directory_path, _directory, _journal, record) =
                open_recovery_record(directory, id, false)?;
            if record.original_absent || record.replacement_absent {
                restore_lifecycle_reserved(directory, id, selected_project, confirm, batch)
            } else {
                restore_replacement_with_review(directory, id, selected_project, confirm, batch)
            }
        }

        fn restore_replacement_with_review(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
            batch: Option<&mut journal::BatchReservation>,
        ) -> io::Result<&'static str> {
            if !selected_project.is_absolute() {
                return Err(invalid());
            }
            let (recovery, _directory, _journal, record) =
                open_recovery_record(directory, id, false)?;
            let root =
                super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
                return Ok("project_mismatch");
            }
            if root.starts_with(&recovery) || recovery.starts_with(&root) {
                return Err(invalid());
            }
            if record.version == 1 {
                return Ok("needs_review");
            }
            if record.version != 7 {
                return Ok("unavailable");
            }
            let (pinned, _parents, path) = match pin_recovery_directories(&root, &record) {
                Ok(handles) => handles,
                Err(_) => return Ok("needs_review"),
            };
            if open_checked(&path, false)
                .and_then(|file| recovery_file_identity(&file))
                .ok()
                != record.replacement_identity
            {
                return Ok("needs_review");
            }
            let snapshot = match read_verified_root(&root, &[record.relative.as_str()]) {
                Ok(snapshot) => snapshot,
                Err(_) => return Ok("unavailable"),
            };
            let current = &snapshot.files.first().ok_or_else(invalid)?.1;
            match record.classify(current)? {
                RecoveryState::OriginalIntact => return Ok("original_intact"),
                RecoveryState::NeedsReview => return Ok("needs_review"),
                RecoveryState::ReplacementPresent => (),
            }
            let proposal = ProposedReplacement {
                relative: record.relative.clone(),
                original_sha256: record.replacement_sha256,
                replacement: record.original_bytes()?,
            };
            if !confirm(&path, "replace", Some(current), Some(&proposal.replacement)) {
                return Ok("cancelled");
            }
            // Reuse the exclusive-handle writer. It rechecks the exact
            // pre-confirmation hash and persists a new encrypted undo record
            // before mutation, including for interrupted recovery writes.
            apply_bound_replacement(
                &root,
                Some(&pinned),
                &recovery,
                &snapshot,
                &proposal,
                Some(&record),
                None,
                batch,
                None,
            )?;
            Ok("restored")
        }

        // Lifecycle recovery is deliberately separate from the legacy IPC
        // restore path. A trusted reviewer must approve the exact inverse
        // operation, including the bytes to create or remove.
        pub(in super::super) fn restore_lifecycle_recovery(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        ) -> io::Result<&'static str> {
            restore_lifecycle_reserved(directory, id, selected_project, confirm, None)
        }

        fn restore_lifecycle_reserved(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
            batch: Option<&mut journal::BatchReservation>,
        ) -> io::Result<&'static str> {
            if !selected_project.is_absolute() {
                return Err(invalid());
            }
            let (recovery, _directory, _journal, record) =
                open_recovery_record(directory, id, false)?;
            if !matches!(record.version, 2..=6 | 8 | 9) {
                return Ok("unavailable");
            }
            let root =
                super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
                return Ok("project_mismatch");
            }
            if root.starts_with(&recovery) || recovery.starts_with(&root) {
                return Err(invalid());
            }
            // Legacy journals lack a verified directory chain. Keep them
            // available for inspection/export, never automatic mutation.
            if record.replacement_directories.is_none() {
                return Ok("needs_review");
            }
            let (pinned_root, parents, path) = match pin_recovery_directories(&root, &record) {
                Ok(handles) => handles,
                Err(_) => return Ok("needs_review"),
            };
            let snapshot = match read_lifecycle_root(&root, &[record.relative.as_str()], true) {
                Ok(snapshot) => snapshot,
                Err(_) => return Ok("unavailable"),
            };
            let current = snapshot.state(&record.relative).ok_or_else(invalid)?;
            match record.classify_state(current)? {
                RecoveryState::OriginalIntact => return Ok("original_intact"),
                RecoveryState::NeedsReview => return Ok("needs_review"),
                RecoveryState::ReplacementPresent => (),
            }
            // Legacy or interrupted creation records lack proof of object
            // identity. Never authorize a destructive inverse from them.
            if record.original_absent && !creation_identity_matches(&path, &record) {
                return Ok("needs_review");
            }
            let original = record.original_state()?;
            let operation = if record.original_absent {
                "delete"
            } else {
                "create"
            };
            if !confirm(&path, operation, current, original.as_deref()) {
                return Ok("cancelled");
            }
            let change = if record.original_absent {
                LifecycleChange::Delete {
                    relative: record.relative.clone(),
                    original_sha256: record.replacement_sha256,
                }
            } else {
                LifecycleChange::Create {
                    relative: record.relative.clone(),
                    bytes: original.ok_or_else(invalid)?,
                }
            };
            // The same writer used for forward operations rechecks the
            // approved snapshot under exclusive handles (or CREATE_NEW),
            // rejects unsupported metadata on deletion, and persists the
            // inverse journal before mutation. Keep the original journal too.
            let security = record
                .original_security
                .as_deref()
                .map(decode_recovery_security)
                .transpose()?;
            apply_lifecycle_with_metadata(
                &root,
                &pinned_root,
                &recovery,
                &snapshot,
                &change,
                record.original_times,
                security.as_deref(),
                record.original_protected_dacl.as_deref(),
                record.created_identity,
                record.replacement_directories.as_deref(),
                None,
                batch,
            )?;
            drop(parents);
            Ok("restored")
        }

        // Delete only the verified journal object, never a project file.
        // The live project file remains open without write/delete sharing
        // until deletion is marked on the original journal handle.
        pub(in super::super) fn discard_recovery(
            directory: &Path,
            id: &str,
            selected_project: &Path,
            confirm: impl FnOnce(&Path) -> bool,
        ) -> io::Result<&'static str> {
            if !selected_project.is_absolute() {
                return Err(invalid());
            }
            // All discard operations share the same nonblocking journal
            // lock as writers and batch execution. Acquire it before the
            // exclusive journal handle to avoid inverted lock ordering.
            plain_directory(directory)?;
            let recovery_root = directory.canonicalize()?;
            let _recovery_root = open_checked(&recovery_root, true)?;
            let _lock = journal::lock(&recovery_root)?;
            let (recovery, _directory, journal_file, record) =
                open_recovery_record(&recovery_root, id, true)?;
            // A legacy or pending creation contains no original bytes and
            // cannot authorize mutation. It can be explicitly discarded.
            let unbound_creation =
                record.original_absent && record.replacement_directories.is_none();
            if !unbound_creation && !matches!(record.version, 1 | 7 | 8 | 9) {
                return Ok("unavailable");
            }
            let root =
                super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
                return Ok("project_mismatch");
            }
            if root.starts_with(&recovery) || recovery.starts_with(&root) {
                return Err(invalid());
            }
            let _root = open_checked(&root, true)?;
            if unbound_creation {
                // The shared journal lock is already held. No project
                // file is opened or changed.
                if !confirm(&root.join(&record.relative)) {
                    return Ok("cancelled");
                }
                verify_handle(&journal_file, &recovery.join(id), false)?;
                mark_deleted(&journal_file)?;
                drop(journal_file);
                return Ok("discarded");
            }
            let mut path = root.clone();
            let mut parents = Vec::new();
            let mut parts = record.relative.split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if parts.peek().is_some() {
                    parents.push(open_checked(&path, true)?);
                }
            }
            if record.replacement_directories.is_some()
                && record.replacement_directories.as_deref()
                    != Some(directory_identities(&_root, &parents)?.as_slice())
            {
                return Ok("needs_review");
            }
            // Only a missing final component is absence. A dangling
            // reparse point or an inaccessible path must not qualify.
            let absent = || -> io::Result<bool> {
                match std::fs::symlink_metadata(&path) {
                    Err(error) if error.raw_os_error() == Some(2) => Ok(true),
                    Err(error) => Err(error),
                    Ok(_) => Ok(false),
                }
            };
            let mut target = match open_checked(&path, false) {
                Ok(file) => Some(file),
                Err(error)
                    if record.version == 8 && error.raw_os_error() == Some(2) && absent()? =>
                {
                    None
                }
                Err(_) => return Ok("unavailable"),
            };
            let read_current = |file: &mut File| -> io::Result<Vec<u8>> {
                file.seek(SeekFrom::Start(0))?;
                let mut bytes = Vec::new();
                file.take((MAX_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                if bytes.len() > MAX_FILE_BYTES {
                    return Err(invalid());
                }
                Ok(bytes)
            };
            let check_target = |file: &File| -> io::Result<bool> {
                if let Some(identity) = record.replacement_identity.or(record.created_identity) {
                    if recovery_file_identity(file)? != identity {
                        return Ok(false);
                    }
                }
                if record.version == 9 {
                    // A deletion journal may hold the only copy of the
                    // original. Require matching access controls and stable
                    // timestamps as well as restored content. Last-access
                    // time can legitimately change when reading the file.
                    let security = record
                        .original_security
                        .as_deref()
                        .ok_or_else(invalid)
                        .and_then(decode_recovery_security)?;
                    if recovery_security(file)? != security {
                        return Ok(false);
                    }
                    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let actual = recovery_times(&info)?;
                    let saved = record.original_times.ok_or_else(invalid)?;
                    if actual.created != saved.created || actual.modified != saved.modified {
                        return Ok(false);
                    }
                }
                Ok(true)
            };
            let current = if let Some(file) = target.as_mut() {
                if !check_target(file)? {
                    return Ok("needs_review");
                }
                Some(read_current(file)?)
            } else {
                None
            };
            let state = record.classify_state(current.as_deref())?;
            if state == RecoveryState::NeedsReview
                || (record.version == 9 && state != RecoveryState::OriginalIntact)
            {
                return Ok("needs_review");
            }
            if !confirm(&path) {
                return Ok("cancelled");
            }
            if let Some(file) = target.as_mut() {
                verify_handle(file, &path, false)?;
                if Some(read_current(file)?) != current || !check_target(file)? {
                    return Ok("needs_review");
                }
            } else if !absent()? {
                // There is no file to pin, so never delete a project object
                // here. An intervening creation keeps the journal instead.
                return Ok("needs_review");
            }
            verify_handle(&journal_file, &recovery.join(id), false)?;
            mark_deleted(&journal_file)?;
            drop(journal_file);
            Ok("discarded")
        }

        // Export the original bytes into a NEW, inertly named file in a
        // directory explicitly selected by the user. Do not open the project,
        // alter its files, or delete the recovery record.
        pub(in super::super) fn export_recovery(
            directory: &Path,
            id: &str,
            selected_destination: &Path,
            confirm: impl FnOnce(&Path) -> bool,
        ) -> io::Result<&'static str> {
            if !selected_destination.is_absolute() {
                return Err(invalid());
            }
            let (recovery, _directory, _journal, record) =
                open_recovery_record(directory, id, false)?;
            plain_directory(selected_destination)?;
            let destination = selected_destination.canonicalize()?;
            if !matches!(destination.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
                || destination.starts_with(&recovery)
                || destination.starts_with(Path::new(&record.project))
            {
                return Err(invalid());
            }
            let _destination = open_checked(&destination, true)?;
            let Some(bytes) = record.original_state()? else {
                return Ok("unavailable");
            };
            // No extension or path from the backed-up file is used. Even
            // executable backups are exported with a non-executable suffix.
            let nonce = id
                .strip_prefix("loors-recovery-")
                .and_then(|n| n.strip_suffix(".bin"))
                .ok_or_else(invalid)?;
            let target = destination.join(format!("loors-recovered-{nonce}.bin"));
            if !confirm(&target) {
                return Ok("cancelled");
            }
            verify_handle(&_destination, &destination, true)?;
            // CREATE_NEW is atomic with respect to existence. No overwrite,
            // even if another process creates the name during confirmation.
            let mut file = OpenOptions::new()
                .write(true)
                .access_mode(0x80000000 | 0x40000000 | 0x00010000)
                .share_mode(0)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&target)?;
            if let Err(error) = write_verified(&mut file, &target, &bytes, MAX_FILE_BYTES) {
                if remove_new_file(&file, &target).is_err() {
                    return Err(io::Error::other(
                        "Export and cleanup failed; inspect destination and retained journal",
                    ));
                }
                return Err(error);
            }
            Ok("exported")
        }

        pub(in super::super) fn read_approved(
            trusted_project: &Path,
            names: &[&str],
        ) -> io::Result<ApprovedSnapshot> {
            // Bound allocations before constructing the manifest.
            if names.len() > MAX_FILES {
                return Err(invalid());
            }
            // Validate every name and collision before touching the filesystem.
            let manifest: Vec<_> = names
                .iter()
                .map(|&relative| ApprovedFile {
                    relative,
                    bytes: &[],
                })
                .collect();
            validate(&manifest)?;
            let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
            super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
            read_verified_root(&root, names)
        }

        // Private sandbox roots do not pass project authorization; this
        // entry point accepts only a previously recorded trusted root.
        pub(in super::super) fn read_verified_root(
            root: &Path,
            names: &[&str],
        ) -> io::Result<ApprovedSnapshot> {
            let snapshot = read_lifecycle_root(root, names, false)?;
            let files = snapshot
                .entries
                .into_iter()
                .map(|(name, bytes)| bytes.map(|bytes| (name, bytes)).ok_or_else(invalid))
                .collect::<io::Result<Vec<_>>>()?;
            Ok(ApprovedSnapshot { files })
        }

        // Only a missing final component is a valid absent state. All
        // ancestors must exist and remain verified; directory deletion,
        // access errors, aliasing and reparse points fail closed.
        pub(in super::super) fn read_lifecycle_root(
            root: &Path,
            names: &[&str],
            allow_absent: bool,
        ) -> io::Result<LifecycleSnapshot> {
            if names.len() > MAX_FILES {
                return Err(invalid());
            }
            let manifest: Vec<_> = names
                .iter()
                .map(|&relative| ApprovedFile {
                    relative,
                    bytes: &[],
                })
                .collect();
            validate(&manifest)?;
            // Require a verbatim DOS drive path; reject UNC/device prefixes.
            // A drive letter alone is not proof of a local physical volume.
            if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            {
                return Err(invalid());
            }
            // Keep each directory in the path open without delete sharing
            // while reading. The trusted root must not be a mutable alias.
            let _root_handle = open_checked(root, true)?;
            let mut entries = Vec::with_capacity(names.len());
            let mut bindings = HashMap::with_capacity(names.len());
            let mut remaining = MAX_TOTAL_BYTES;
            for &relative in names {
                let mut path = root.to_path_buf();
                let mut parents = Vec::new();
                let mut parts = relative.split('/').peekable();
                while let Some(part) = parts.next() {
                    path.push(part);
                    if parts.peek().is_some() {
                        parents.push(open_checked(&path, true)?);
                    }
                }
                let directories = directory_identities(&_root_handle, &parents)?;
                let file = match open_checked(&path, false) {
                    Ok(file) => file,
                    Err(error) if allow_absent && error.raw_os_error() == Some(2) => {
                        // ERROR_FILE_NOT_FOUND is distinct from PATH_NOT_FOUND.
                        // A second non-following metadata lookup must agree.
                        match std::fs::symlink_metadata(&path) {
                            Err(check) if check.raw_os_error() == Some(2) => (),
                            Err(check) => return Err(check),
                            Ok(_) => return Err(invalid()),
                        }
                        entries.push((relative.to_owned(), None));
                        bindings.insert(
                            relative.to_owned(),
                            LifecycleBinding {
                                directories,
                                identity: None,
                            },
                        );
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let identity = recovery_file_identity(&file)?;
                let cap = remaining.min(MAX_FILE_BYTES);
                if file.metadata()?.len() > cap as u64 {
                    return Err(invalid());
                }
                let mut bytes = Vec::new();
                file.take((cap + 1) as u64).read_to_end(&mut bytes)?;
                if bytes.len() > cap {
                    return Err(invalid());
                }
                remaining -= bytes.len();
                entries.push((relative.to_owned(), Some(bytes)));
                bindings.insert(
                    relative.to_owned(),
                    LifecycleBinding {
                        directories,
                        identity: Some(identity),
                    },
                );
                // Keep ancestor handles alive until the read is complete.
                drop(parents);
            }
            Ok(LifecycleSnapshot { entries, bindings })
        }
    }

    #[cfg(all(windows, test))]
    pub(super) use source::{apply_approved_replacement, apply_lifecycle, read_approved};
    #[cfg(windows)]
    pub(super) use source::{
        apply_grouped_lifecycle, apply_pinned_replacement, read_lifecycle_root, read_verified_root,
    };

    #[cfg(windows)]
    pub(crate) fn list_recovery(directory: &Path) -> RecoveryListing {
        source::recovery_listing(directory).unwrap_or_else(|_| RecoveryListing {
            inventory: RecoveryInventory {
                incomplete: true,
                ..RecoveryInventory::default()
            },
            entries: Vec::new(),
        })
    }

    #[cfg(windows)]
    pub(crate) fn scan_recovery(directory: &Path) -> RecoveryInventory {
        list_recovery(directory).inventory
    }

    #[cfg(windows)]
    pub(crate) fn inspect(directory: &Path, id: &str, project: &Path) -> io::Result<&'static str> {
        source::inspect_recovery(directory, id, project)
    }

    #[cfg(windows)]
    pub(crate) fn valid_id(id: &str) -> bool {
        recovery_filename(id)
    }

    #[cfg(windows)]
    pub(super) fn verify_native_handle(
        file: &std::fs::File,
        path: &Path,
        directory: bool,
    ) -> io::Result<()> {
        source::verify_handle(file, path, directory)
    }

    #[cfg(windows)]
    pub(super) fn open_native_directory(path: &Path) -> io::Result<std::fs::File> {
        plain_directory(path)?;
        source::open_checked(path, true)
    }

    // Native read-only operations use the same manifest and handle checks
    // as the AppContainer broker. No script is interpreted or executed.
    #[cfg(windows)]
    fn readonly_root(project: &Path) -> io::Result<std::path::PathBuf> {
        use std::path::{Component, Prefix};
        let root = super::authorize_workspace(project).map_err(|_| invalid())?;
        super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
        if !matches!(root.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        Ok(root)
    }

    #[cfg(windows)]
    fn readonly_relative(requested: &Path, allow_root: bool) -> io::Result<String> {
        use std::path::Component;
        let mut parts = Vec::new();
        for part in requested.components() {
            match part {
                Component::CurDir => (),
                Component::Normal(name) => parts.push(name.to_str().ok_or_else(invalid)?),
                _ => return Err(invalid()),
            }
        }
        let relative = parts.join("/");
        if relative.is_empty() && allow_root {
            return Ok(relative);
        }
        validate_path(&relative)?;
        Ok(relative)
    }

    #[cfg(windows)]
    pub(super) fn readonly_text(
        project: &Path,
        requested: &Path,
        limit: u64,
    ) -> io::Result<String> {
        use std::io::Read;
        let root = readonly_root(project)?;
        let relative = readonly_relative(requested, false)?;
        let mut handles = vec![open_native_directory(&root)?];
        let mut target = root.clone();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            target.push(part);
            if parts.peek().is_some() {
                handles.push(source::open_checked(&target, true)?);
            }
        }
        let file = source::open_checked(&target, false)?;
        let limit = limit.min(MAX_FILE_BYTES as u64);
        if file.metadata()?.len() > limit {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit || bytes.contains(&0) {
            return Err(invalid());
        }
        String::from_utf8(bytes).map_err(|_| invalid())
    }

    #[cfg(windows)]
    pub(super) fn readonly_list(
        project: &Path,
        requested: &Path,
        recursive: bool,
        limit: usize,
    ) -> io::Result<(Vec<String>, bool)> {
        let root = readonly_root(project)?;
        let relative = readonly_relative(requested, true)?;
        let mut handles = vec![open_native_directory(&root)?];
        let mut directory = root.clone();
        if !relative.is_empty() {
            for part in relative.split('/') {
                directory.push(part);
                handles.push(source::open_checked(&directory, true)?);
            }
        }
        #[allow(clippy::too_many_arguments)]
        fn walk(
            directory: &Path,
            prefix: &str,
            relative: &str,
            recursive: bool,
            depth: usize,
            limit: usize,
            scanned: &mut usize,
            names: &mut Vec<String>,
            partial: &mut bool,
        ) -> io::Result<()> {
            let pinned = source::open_checked(directory, true)?;
            for entry in std::fs::read_dir(directory)? {
                if *scanned >= 8192 || names.len() >= limit {
                    *partial = true;
                    break;
                }
                *scanned += 1;
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        *partial = true;
                        continue;
                    }
                };
                let filename = entry.file_name();
                let Some(name) = filename.to_str() else {
                    *partial = true;
                    continue;
                };
                let full = if relative.is_empty() {
                    name.to_owned()
                } else {
                    format!("{relative}/{name}")
                };
                if validate_path(&full).is_err() {
                    continue;
                }
                let display = if prefix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{prefix}/{name}")
                };
                let target = directory.join(name);
                let kind = match entry.file_type() {
                    Ok(kind) => kind,
                    Err(_) => {
                        *partial = true;
                        continue;
                    }
                };
                if kind.is_symlink() {
                    continue;
                }
                if kind.is_dir() {
                    let Ok(_child) = source::open_checked(&target, true) else {
                        *partial = true;
                        continue;
                    };
                    if recursive {
                        if super::super::IGNORED_DIRS
                            .iter()
                            .any(|ignored| name.eq_ignore_ascii_case(ignored))
                        {
                            continue;
                        }
                        if depth >= 8 {
                            *partial = true;
                            continue;
                        }
                        if walk(
                            &target,
                            &display,
                            &full,
                            recursive,
                            depth + 1,
                            limit,
                            scanned,
                            names,
                            partial,
                        )
                        .is_err()
                        {
                            *partial = true;
                        }
                    } else {
                        names.push(format!("{display}/"));
                    }
                } else if kind.is_file() {
                    // Verify the exact opened path and reject hard links.
                    if source::open_checked(&target, false).is_ok() {
                        names.push(display);
                    } else {
                        *partial = true;
                    }
                }
            }
            source::verify_handle(&pinned, directory, true)?;
            Ok(())
        }
        let mut names = Vec::new();
        let mut scanned = 0;
        let mut partial = false;
        walk(
            &directory,
            "",
            &relative,
            recursive,
            0,
            limit.min(1500),
            &mut scanned,
            &mut names,
            &mut partial,
        )?;
        names.sort();
        Ok((names, partial))
    }

    // Only the fixed application recovery directory is created. Keep the
    // verified ancestors open until journaling and the file write finish.
    #[cfg(windows)]
    pub(super) fn prepare_recovery_directory(
        base: &Path,
        project: &Path,
    ) -> io::Result<(std::path::PathBuf, Vec<std::fs::File>)> {
        use std::path::{Component, Prefix};
        let base = base.canonicalize()?;
        if !matches!(base.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        let desired = base.join("loors").join("appcontainer-recovery");
        if base.starts_with(project)
            || desired.starts_with(project)
            || project.starts_with(&desired)
        {
            return Err(invalid());
        }
        let mut handles = vec![open_native_directory(&base)?];
        let mut path = base;
        for component in ["loors", "appcontainer-recovery"] {
            path.push(component);
            if path.starts_with(project) {
                return Err(invalid());
            }
            match std::fs::create_dir(&path) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            handles.push(open_native_directory(&path)?);
        }
        Ok((path, handles))
    }

    #[cfg(windows)]
    pub(crate) fn restore(
        directory: &Path,
        id: &str,
        project: &Path,
        confirm: impl FnOnce(&Path) -> bool,
    ) -> io::Result<&'static str> {
        source::restore_recovery(directory, id, project, confirm)
    }

    #[cfg(windows)]
    #[allow(dead_code)]
    pub(crate) fn preflight_batch(
        directory: &Path,
        group_id: &str,
        project: &Path,
    ) -> io::Result<RecoveryBatchPlan> {
        source::preflight_recovery_batch(directory, group_id, project)
    }

    #[cfg(windows)]
    #[allow(dead_code)]
    pub(crate) fn execute_batch(
        directory: &Path,
        group_id: &str,
        project: &Path,
        confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
    ) -> io::Result<RecoveryBatchResult> {
        source::execute_recovery_batch(directory, group_id, project, None, confirm)
    }

    #[cfg(windows)]
    pub(crate) fn execute_reviewed_batch(
        directory: &Path,
        group_id: &str,
        project: &Path,
        expected_fingerprint: &str,
        confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
    ) -> io::Result<RecoveryBatchResult> {
        source::execute_recovery_batch(
            directory,
            group_id,
            project,
            Some(expected_fingerprint),
            confirm,
        )
    }

    #[cfg(windows)]
    pub(crate) fn restore_any(
        directory: &Path,
        id: &str,
        project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> io::Result<&'static str> {
        source::restore_any_recovery(directory, id, project, confirm)
    }

    #[cfg(windows)]
    #[allow(dead_code)]
    pub(crate) fn restore_lifecycle(
        directory: &Path,
        id: &str,
        project: &Path,
        confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> io::Result<&'static str> {
        source::restore_lifecycle_recovery(directory, id, project, confirm)
    }

    #[cfg(windows)]
    pub(crate) fn discard(
        directory: &Path,
        id: &str,
        project: &Path,
        confirm: impl FnOnce(&Path) -> bool,
    ) -> io::Result<&'static str> {
        source::discard_recovery(directory, id, project, confirm)
    }

    #[cfg(windows)]
    pub(crate) fn export(
        directory: &Path,
        id: &str,
        destination: &Path,
        confirm: impl FnOnce(&Path) -> bool,
    ) -> io::Result<&'static str> {
        source::export_recovery(directory, id, destination, confirm)
    }

    // The root must be a fresh, private, OS-provisioned directory owned by
    // this launch, before any sandbox child starts. Do not use this routine
    // on a live or attacker-writable directory.
    pub(super) fn stage(root: &Path, files: &[ApprovedFile<'_>]) -> io::Result<()> {
        validate(files)?;
        plain_directory(root)?;
        if std::fs::read_dir(root)?.next().is_some() {
            return Err(invalid());
        }
        for file in files {
            let mut components = file.relative.split('/').peekable();
            let mut target = root.to_path_buf();
            while let Some(component) = components.next() {
                target.push(component);
                if components.peek().is_some() {
                    match std::fs::create_dir(&target) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                        Err(error) => return Err(error),
                    }
                    plain_directory(&target)?;
                } else {
                    // Never overwrite or follow a pre-existing target.
                    let mut output = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&target)?;
                    output.write_all(file.bytes)?;
                }
            }
        }
        Ok(())
    }

    // Prepare parent directories in the PRIVATE workspace only. A path
    // approved as absent must remain absent at launch; never create a
    // placeholder file that changes its lifecycle semantics.
    pub(super) fn stage_lifecycle(root: &Path, snapshot: &LifecycleSnapshot) -> io::Result<()> {
        snapshot.validate()?;
        let present: Vec<_> = snapshot
            .entries
            .iter()
            .filter_map(|(relative, bytes)| {
                bytes.as_ref().map(|bytes| ApprovedFile { relative, bytes })
            })
            .collect();
        stage(root, &present)?;
        for (relative, state) in &snapshot.entries {
            if state.is_some() {
                continue;
            }
            let mut path = root.to_path_buf();
            let mut parts = relative.split('/').peekable();
            while let Some(part) = parts.next() {
                path.push(part);
                if parts.peek().is_some() {
                    match std::fs::create_dir(&path) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                        Err(error) => return Err(error),
                    }
                    plain_directory(&path)?;
                } else {
                    match std::fs::symlink_metadata(&path) {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                        Err(error) => return Err(error),
                        Ok(_) => return Err(invalid()),
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // Native snapshots may pin files and directories without delete
        // sharing. Windows then refuses the substitution outright, which is a
        // stronger guarantee than detecting it afterwards.
        #[cfg(windows)]
        fn substitution_blocked(result: io::Result<()>) -> bool {
            match result {
                Ok(()) => false,
                Err(error) if error.raw_os_error() == Some(32) => true,
                Err(error) => panic!("unexpected substitution failure: {error}"),
            }
        }

        #[test]
        fn lifecycle_distinguishes_empty_creation_deletion_and_replacement() {
            let original = LifecycleSnapshot {
                bindings: HashMap::new(),
                entries: vec![
                    ("a.txt".into(), None),
                    ("b.txt".into(), Some(Vec::new())),
                    ("c.txt".into(), Some(b"old".to_vec())),
                    ("d.txt".into(), None),
                ],
            };
            let after = LifecycleSnapshot {
                bindings: HashMap::new(),
                entries: vec![
                    ("a.txt".into(), Some(Vec::new())),
                    ("b.txt".into(), None),
                    ("c.txt".into(), Some(b"new".to_vec())),
                    ("d.txt".into(), None),
                ],
            };
            let encoded = after.encode().unwrap();
            let decoded = LifecycleSnapshot::decode(&encoded).unwrap();
            assert_eq!(
                original.changes(decoded).unwrap(),
                vec![
                    LifecycleChange::Create {
                        relative: "a.txt".into(),
                        bytes: Vec::new()
                    },
                    LifecycleChange::Delete {
                        relative: "b.txt".into(),
                        original_sha256: digest(b"")
                    },
                    LifecycleChange::Replace {
                        relative: "c.txt".into(),
                        original_sha256: digest(b"old"),
                        bytes: b"new".to_vec()
                    },
                ]
            );
            for len in 0..encoded.len() {
                assert!(LifecycleSnapshot::decode(&encoded[..len]).is_err());
            }
        }

        #[test]
        fn lifecycle_rejects_missing_unapproved_and_case_aliased_paths() {
            let original = LifecycleSnapshot {
                bindings: HashMap::new(),
                entries: vec![
                    ("src/a.txt".into(), Some(b"old".to_vec())),
                    ("src/b.txt".into(), None),
                ],
            };
            for entries in [
                vec![("src/b.txt".into(), None)],
                vec![("src/a.txt".into(), None), ("src/new.txt".into(), None)],
                vec![("src/A.txt".into(), None), ("src/b.txt".into(), None)],
                vec![
                    ("src/a.txt".into(), None),
                    ("src/A.txt".into(), Some(Vec::new())),
                ],
            ] {
                assert!(original
                    .changes(LifecycleSnapshot {
                        entries,
                        bindings: HashMap::new()
                    })
                    .is_err());
            }
            // Construct a wire reply with an absent entry carrying data.
            let present = encode_wire(&[]).unwrap();
            let absent = encode_wire(&[ApprovedFile {
                relative: "a.txt",
                bytes: b"not absent",
            }])
            .unwrap();
            let mut malformed = b"LOL1".to_vec();
            malformed.extend_from_slice(&(present.len() as u32).to_le_bytes());
            malformed.extend_from_slice(&present);
            malformed.extend_from_slice(&absent);
            assert!(LifecycleSnapshot::decode(&malformed).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_authorization_precedes_source_reads_and_supports_absent_names() {
            use std::sync::atomic::{AtomicBool, Ordering};
            let root = tempfile::tempdir().unwrap();
            let cancelled = AtomicBool::new(false);
            let names = vec!["a.txt".to_owned(), "future.txt".to_owned()];
            std::fs::write(root.path().join("a.txt"), b"original").unwrap();
            let denied =
                prepare_authorized_lifecycle(root.path(), &names, &cancelled, |_, _| false)
                    .expect_err("denied");
            assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
            let unsafe_names = vec!["../secret.txt".to_owned()];
            assert!(prepare_authorized_lifecycle(
                root.path(),
                &unsafe_names,
                &cancelled,
                |_, _| panic!("unsafe name must not reach approval")
            )
            .is_err());
            let (project, pinned, snapshot) =
                prepare_authorized_lifecycle(root.path(), &names, &cancelled, |path, selected| {
                    assert_eq!(path, root.path().canonicalize().unwrap());
                    assert_eq!(selected, names.as_slice());
                    true
                })
                .unwrap();
            assert_eq!(
                snapshot.entries,
                vec![
                    ("a.txt".into(), Some(b"original".to_vec())),
                    ("future.txt".into(), None),
                ]
            );
            verify_native_handle(&pinned, &project, true).unwrap();
            drop(pinned);
            let error = prepare_authorized_lifecycle(root.path(), &names, &cancelled, |_, _| {
                cancelled.store(true, Ordering::Release);
                true
            })
            .expect_err("cancelled");
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            assert!(!root.path().join("future.txt").exists());
        }

        #[cfg(windows)]
        #[test]
        fn native_lifecycle_snapshot_requires_verified_existing_parents() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().canonicalize().unwrap();
            std::fs::create_dir(root.join("src")).unwrap();
            std::fs::create_dir(root.join("src/directory.txt")).unwrap();
            std::fs::write(root.join("src/empty.txt"), b"").unwrap();
            let snapshot =
                read_lifecycle_root(&root, &["src/missing.txt", "src/empty.txt"], true).unwrap();
            assert_eq!(
                snapshot.entries,
                vec![
                    ("src/missing.txt".into(), None),
                    ("src/empty.txt".into(), Some(Vec::new())),
                ]
            );
            assert!(read_lifecycle_root(&root, &["src/missing.txt"], false).is_err());
            assert!(read_lifecycle_root(&root, &["absent-parent/a.txt"], true).is_err());
            assert!(read_lifecycle_root(&root, &["src/directory.txt"], true).is_err());
            std::fs::hard_link(root.join("src/empty.txt"), root.join("src/alias.txt")).unwrap();
            assert!(read_lifecycle_root(&root, &["src/alias.txt"], true).is_err());
        }

        #[cfg(windows)]
        #[test]
        #[ignore = "requires Windows symlink creation privileges"]
        fn native_lifecycle_snapshot_does_not_treat_dangling_links_as_absent() {
            use std::os::windows::fs::symlink_file;
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().canonicalize().unwrap();
            symlink_file(root.join("missing.txt"), root.join("link.txt")).unwrap();
            assert!(read_lifecycle_root(&root, &["link.txt"], true).is_err());
        }

        #[test]
        fn lifecycle_staging_preserves_absence_without_placeholder_files() {
            let root = tempfile::tempdir().unwrap();
            let snapshot = LifecycleSnapshot {
                bindings: HashMap::new(),
                entries: vec![
                    ("src/empty.txt".into(), Some(Vec::new())),
                    ("new/future.txt".into(), None),
                ],
            };
            stage_lifecycle(root.path(), &snapshot).unwrap();
            assert!(root.path().join("src/empty.txt").is_file());
            assert!(root.path().join("new").is_dir());
            assert!(!root.path().join("new/future.txt").exists());
            assert!(stage_lifecycle(root.path(), &snapshot).is_err());
        }

        #[test]
        fn returned_proposals_are_bound_to_exact_original_names_and_bytes() {
            let original = [
                ApprovedFile {
                    relative: "src/a.txt",
                    bytes: b"original",
                },
                ApprovedFile {
                    relative: "src/b.bin",
                    bytes: b"\0\xff",
                },
            ];
            let replacement = [ApprovedFile {
                relative: "src/a.txt",
                bytes: b"changed",
            }];
            let proposals =
                proposals_from_wire(&original, &encode_wire(&replacement).unwrap()).unwrap();
            assert_eq!(proposals.len(), 1);
            assert_eq!(proposals[0].relative, "src/a.txt");
            assert_eq!(proposals[0].original_sha256, digest(b"original"));
            assert_eq!(proposals[0].replacement, b"changed");
            assert!(proposals_from_wire(&original, &encode_wire(&[]).unwrap())
                .unwrap()
                .is_empty());
            for file in [
                ApprovedFile {
                    relative: "src/new.txt",
                    bytes: b"new",
                },
                ApprovedFile {
                    relative: "src/A.txt",
                    bytes: b"changed",
                },
                ApprovedFile {
                    relative: "src/a.txt",
                    bytes: b"original",
                },
            ] {
                assert!(proposals_from_wire(&original, &encode_wire(&[file]).unwrap()).is_err());
            }
        }

        #[test]
        fn wire_manifest_roundtrips_binary_and_empty_files() {
            let input = [
                ApprovedFile {
                    relative: "src/data.bin",
                    bytes: b"\0\xff\r\n",
                },
                ApprovedFile {
                    relative: "src/empty.txt",
                    bytes: b"",
                },
            ];
            let wire = encode_wire(&input).unwrap();
            let decoded = decode_wire(&wire).unwrap();
            let files = decoded.files();
            assert_eq!(files.len(), input.len());
            for (actual, expected) in files.iter().zip(input.iter()) {
                assert_eq!(actual.relative, expected.relative);
                assert_eq!(actual.bytes, expected.bytes);
            }
            assert!(decode_wire(&encode_wire(&[]).unwrap())
                .unwrap()
                .files()
                .is_empty());
        }

        #[test]
        fn wire_manifest_rejects_truncation_tampering_and_trailing_data() {
            let valid = encode_wire(&[ApprovedFile {
                relative: "a.txt",
                bytes: b"original",
            }])
            .unwrap();
            for len in 0..valid.len() {
                assert!(decode_wire(&valid[..len]).is_err(), "accepted prefix {len}");
            }
            let mut corrupted = valid.clone();
            *corrupted.last_mut().unwrap() ^= 1;
            assert!(decode_wire(&corrupted).is_err());
            let mut trailing = valid.clone();
            trailing.push(0);
            assert!(decode_wire(&trailing).is_err());
            let mut oversized = valid.clone();
            oversized[4..8].copy_from_slice(&((MAX_FILE_BYTES + 1) as u32).to_le_bytes());
            assert!(decode_wire(&oversized).is_err());
            let mut count = valid.clone();
            count[..2].copy_from_slice(&((MAX_FILES + 1) as u16).to_le_bytes());
            assert!(decode_wire(&count).is_err());
        }

        #[test]
        fn wire_manifest_revalidates_paths_and_collisions_after_decoding() {
            // Assemble malformed manifests independently of the encoder,
            // which already rejects them.
            fn unchecked(paths: &[&str]) -> Vec<u8> {
                let mut wire = (paths.len() as u16).to_le_bytes().to_vec();
                for path in paths {
                    wire.extend_from_slice(&(path.len() as u16).to_le_bytes());
                    wire.extend_from_slice(&1u32.to_le_bytes());
                    wire.extend_from_slice(&digest(b"x"));
                    wire.extend_from_slice(path.as_bytes());
                    wire.push(b'x');
                }
                wire
            }
            for paths in [
                &["../x"][..],
                &["C:/x"][..],
                &[".env"][..],
                &["src/A.rs", "SRC/a.rs"][..],
                &["src", "src/a.rs"][..],
            ] {
                assert!(decode_wire(&unchecked(paths)).is_err());
            }
        }

        #[test]
        fn rejects_unsafe_or_ambiguous_windows_paths() {
            for path in [
                "",
                "/src/a",
                "../a",
                "src/../a",
                "C:/a",
                "a:b",
                "src\\a",
                "src//a",
                "a.",
                "a ",
                "NUL.txt",
                "COM1.rs",
                "LPT9",
                ".git/config",
                ".env.production",
                "secrets/token",
                "id_rsa",
                "cert.PEM",
                "NUL .txt",
                "src/中.rs",
                ".ssh/config",
                "a~1.txt",
            ] {
                assert!(validate_path(path).is_err(), "{path}");
            }
            assert_eq!(validate_path("src/Main.rs").unwrap(), "src/main.rs");
            assert_eq!(
                validate_path("src/Éléments utiles.rs").unwrap(),
                "src/éléments utiles.rs"
            );
            assert!(validate_path(".gitignore").is_ok());
            assert!(validate_path("src/.editorconfig").is_ok());
            let accented = ["src/É.rs", "src/é.rs"].map(|relative| ApprovedFile {
                relative,
                bytes: b"x",
            });
            assert!(validate(&accented).is_err());
            for paths in [
                ["src/A.rs", "SRC/a.rs"],
                ["src/A.rs", "SRC/b.rs"],
                ["src", "src/a.rs"],
            ] {
                let files = paths.map(|relative| ApprovedFile {
                    relative,
                    bytes: b"x",
                });
                assert!(validate(&files).is_err());
            }
        }

        #[test]
        fn validates_limits_before_creating_files() {
            let dir = tempfile::tempdir().unwrap();
            let oversized = vec![0; MAX_FILE_BYTES + 1];
            let files = [
                ApprovedFile {
                    relative: "valid.rs",
                    bytes: b"safe",
                },
                ApprovedFile {
                    relative: "large.bin",
                    bytes: &oversized,
                },
            ];
            assert!(stage(dir.path(), &files).is_err());
            assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
            let maximum = vec![0; MAX_FILE_BYTES];
            let names = ["a", "b", "c", "d", "e"];
            let files = names.map(|relative| ApprovedFile {
                relative,
                bytes: &maximum,
            });
            assert!(validate(&files).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn snapshot_authorization_precedes_source_reads_and_respects_cancellation() {
            use std::sync::atomic::{AtomicBool, Ordering};
            let root = tempfile::tempdir().unwrap();
            let cancelled = AtomicBool::new(false);
            let missing = vec!["missing.txt".to_owned()];
            let error =
                prepare_authorized_snapshot(root.path(), &missing, &cancelled, |_, _| false)
                    .err()
                    .expect("denied");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            let invalid = vec!["../secret.txt".to_owned()];
            assert!(
                prepare_authorized_snapshot(root.path(), &invalid, &cancelled, |_, _| {
                    panic!("unsafe path must not reach approval")
                })
                .is_err()
            );
            let names = vec!["a.txt".to_owned()];
            std::fs::write(root.path().join("a.txt"), b"approved data").unwrap();
            let snapshot =
                prepare_authorized_snapshot(root.path(), &names, &cancelled, |project, files| {
                    assert_eq!(project, root.path().canonicalize().unwrap());
                    assert_eq!(files, names.as_slice());
                    true
                })
                .unwrap();
            assert_eq!(snapshot.files()[0].bytes, b"approved data");
            let error = prepare_authorized_snapshot(root.path(), &names, &cancelled, |_, _| {
                cancelled.store(true, Ordering::Release);
                true
            })
            .err()
            .expect("cancelled");
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            assert!(
                prepare_authorized_snapshot(root.path(), &names, &cancelled, |_, _| {
                    panic!("pre-cancelled operation must not request approval")
                })
                .is_err()
            );
        }

        #[cfg(windows)]
        #[test]
        fn native_readonly_tools_never_follow_links_or_secret_paths() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            std::fs::create_dir_all(root.join("output")).unwrap();
            std::fs::write(root.join("output/published.log"), b"published").unwrap();
            std::fs::write(root.join(".env"), b"secret").unwrap();
            let outside = outer.path().join("external.txt");
            std::fs::write(&outside, b"external").unwrap();
            std::fs::hard_link(&outside, root.join("alias.txt")).unwrap();
            assert_eq!(
                readonly_text(&root, Path::new("output/published.log"), 1024).unwrap(),
                "published"
            );
            assert!(readonly_text(&root, Path::new("output/published.log"), 2).is_err());
            for path in [".env", "alias.txt", "../external.txt", "output/../.env"] {
                assert!(
                    readonly_text(&root, Path::new(path), 1024).is_err(),
                    "{path}"
                );
            }
            let (names, _) = readonly_list(&root, Path::new("."), true, 250).unwrap();
            assert_eq!(names, vec!["output/published.log".to_owned()]);
            assert!(readonly_list(&root, Path::new(".."), true, 250).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn approved_source_rejects_hard_links_and_missing_files() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            std::fs::create_dir(&root).unwrap();
            std::fs::create_dir(root.join("src")).unwrap();
            std::fs::write(root.join("src/main.rs"), b"approved").unwrap();
            let snapshot = read_approved(&root, &["src/main.rs"]).unwrap();
            let files = snapshot.files();
            assert_eq!(files[0].bytes, b"approved");
            assert!(read_approved(&root, &["src/missing.rs"]).is_err());
            let outside = outer.path().join("outside.txt");
            std::fs::write(&outside, b"external").unwrap();
            std::fs::hard_link(&outside, root.join("alias.txt")).unwrap();
            assert!(read_approved(&root, &["alias.txt"]).is_err());
            assert!(read_approved(&root, &["src/../alias.txt"]).is_err());
        }

        #[cfg(windows)]
        #[test]
        #[ignore = "requires permission to create Windows symbolic links"]
        fn approved_source_rejects_reparse_points() {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            let outside = outer.path().join("external");
            std::fs::create_dir(&root).unwrap();
            std::fs::create_dir(&outside).unwrap();
            std::fs::write(outside.join("input.txt"), b"external").unwrap();
            symlink_file(outside.join("input.txt"), root.join("alias.txt")).unwrap();
            symlink_dir(&outside, root.join("linked")).unwrap();
            assert!(read_approved(&root, &["alias.txt"]).is_err());
            assert!(read_approved(&root, &["linked/input.txt"]).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn verified_writer_truncates_and_refuses_wrong_path_or_oversized_input() {
            use std::os::windows::fs::OpenOptionsExt;
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().canonicalize().unwrap();
            let target = root.join("a.txt");
            std::fs::write(&target, b"original-long").unwrap();
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&target)
                .unwrap();
            assert!(
                source::write_verified(&mut file, &root.join("other.txt"), b"bad", 10).is_err()
            );
            assert!(source::write_verified(&mut file, &target, b"too long", 3).is_err());
            assert_eq!(file.metadata().unwrap().len(), 13);
            source::write_verified(&mut file, &target, b"new", 10).unwrap();
            assert_eq!(file.metadata().unwrap().len(), 3);
            source::write_verified(&mut file, &target, b"", 10).unwrap();
            drop(file);
            assert_eq!(std::fs::read(&target).unwrap(), b"");
        }

        #[cfg(windows)]
        #[test]
        fn replacement_rechecks_live_content_and_preserves_unapproved_files() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            std::fs::create_dir(&root).unwrap();
            let path = root.join("a.txt");
            let other = root.join("b.txt");
            std::fs::write(&path, b"original-long").unwrap();
            std::fs::write(&other, b"unapproved").unwrap();
            let before = read_approved(&root, &["a.txt"]).unwrap();
            let after = ApprovedSnapshot {
                files: vec![("a.txt".into(), b"new".to_vec())],
            };
            let mut changes = propose(&before, after).unwrap();
            let proposal = changes.pop().unwrap();
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&recovery).unwrap();

            std::fs::write(&path, b"user edit").unwrap();
            assert!(apply_approved_replacement(&root, &recovery, &before, &proposal).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"user edit");
            std::fs::write(&path, b"original-long").unwrap();
            let journal_path = apply_approved_replacement(&root, &recovery, &before, &proposal)
                .unwrap()
                .unwrap();
            let record = journal::decode(&std::fs::read(journal_path).unwrap()).unwrap();
            assert_eq!(record.original_bytes().unwrap(), b"original-long");
            assert_eq!(
                record.classify(b"new").unwrap(),
                RecoveryState::ReplacementPresent
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"new");
            assert_eq!(std::fs::read(&other).unwrap(), b"unapproved");
            assert!(apply_approved_replacement(&root, &recovery, &before, &proposal).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn replacement_refuses_existing_handles_and_hard_links() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            std::fs::create_dir(&root).unwrap();
            let path = root.join("a.txt");
            std::fs::write(&path, b"old").unwrap();
            let before = read_approved(&root, &["a.txt"]).unwrap();
            let after = ApprovedSnapshot {
                files: vec![("a.txt".into(), b"new".to_vec())],
            };
            let changes = propose(&before, after).unwrap();
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&recovery).unwrap();
            let held = std::fs::File::open(&path).unwrap();
            assert!(apply_approved_replacement(&root, &recovery, &before, &changes[0]).is_err());
            drop(held);
            let alias = outer.path().join("alias.txt");
            std::fs::hard_link(&path, &alias).unwrap();
            assert!(apply_approved_replacement(&root, &recovery, &before, &changes[0]).is_err());
            assert_eq!(std::fs::read(&alias).unwrap(), b"old");
        }

        #[test]
        fn recovery_names_are_exact_and_cannot_escape_directory() {
            assert!(recovery_filename(
                "loors-recovery-0123456789abcdef0123456789abcdef.bin"
            ));
            for name in [
                "loors-recovery-abc.bin",
                "../loors-recovery-0123456789abcdef0123456789abcdef.bin",
                "loors-recovery-0123456789abcdef0123456789abcdef.bin:stream",
                "loors-recovery-0123456789abcdef0123456789abcdeF.bin",
                "loors-recovery-0123456789abcdef0123456789abcdef.bin.bak",
            ] {
                assert!(!recovery_filename(name), "{name}");
            }
        }

        #[cfg(windows)]
        #[test]
        fn inventory_is_read_only_and_distinguishes_invalid_records() {
            let outer = tempfile::tempdir().unwrap();
            let recovery = outer.path().join("recovery");
            assert!(!scan_recovery(&recovery).incomplete);
            assert!(!recovery.exists());
            std::fs::create_dir(&recovery).unwrap();
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            // Project need not exist: startup never opens it.
            let record =
                RecoveryRecord::new(&outer.path().join("missing-project"), &proposal, b"old")
                    .unwrap();
            let valid = journal::persist(&recovery, &record).unwrap();
            let invalid = recovery.join("loors-recovery-00000000000000000000000000000000.bin");
            std::fs::write(&invalid, b"not encrypted").unwrap();
            std::fs::write(recovery.join("other.txt"), b"ignored").unwrap();
            let result = scan_recovery(&recovery);
            assert_eq!(result.valid, 1);
            assert_eq!(result.unreadable, 1);
            assert!(!result.incomplete);
            assert!(valid.exists() && invalid.exists());
            let listing = list_recovery(&recovery);
            assert_eq!(listing.entries.len(), 2);
            assert!(listing
                .entries
                .iter()
                .any(|entry| entry.relative.as_deref() == Some("a.txt")
                    && entry.status == "unverified"));
            assert!(listing
                .entries
                .iter()
                .any(|entry| entry.relative.is_none() && entry.status == "unreadable"));
            let json = serde_json::to_string(&listing).unwrap();
            assert!(!json.contains("original_base64"));
            assert!(!json.contains("missing-project"));
        }

        #[cfg(windows)]
        #[test]
        fn inspect_recovery_checks_only_selected_project_and_never_writes() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let other = outer.path().join("other");
            let recovery = outer.path().join("recovery");
            for path in [&project, &other, &recovery] {
                std::fs::create_dir(path).unwrap();
            }
            let target = project.join("a.txt");
            std::fs::write(&target, b"old").unwrap();
            std::fs::write(other.join("a.txt"), b"new").unwrap();
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let record =
                RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
            let path = journal::persist(&recovery, &record).unwrap();
            let id = path.file_name().unwrap().to_str().unwrap();
            assert_eq!(inspect(&recovery, id, &other).unwrap(), "project_mismatch");
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "original_intact");
            std::fs::write(&target, b"new").unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
            assert_eq!(
                restore(&recovery, id, &project, |_| panic!(
                    "legacy identity missing"
                ))
                .unwrap(),
                "needs_review"
            );
            std::fs::write(&target, b"user edit").unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
            assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
            std::fs::remove_file(&target).unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "unavailable");
            assert!(inspect(&recovery, "../outside.bin", &project).is_err());
            assert!(path.exists());
        }

        #[cfg(windows)]
        #[test]
        fn restore_requires_confirmation_and_preserves_later_edits() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let target = project.join("a.txt");
            std::fs::write(&target, b"old").unwrap();
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let snapshot = read_approved(&project, &["a.txt"]).unwrap();
            let path = apply_approved_replacement(&project, &recovery, &snapshot, &proposal)
                .unwrap()
                .unwrap();
            let id = path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                restore(&recovery, id, &project, |_| false).unwrap(),
                "cancelled"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
            // Simulate an edit during the confirmation dialog.
            assert!(restore(&recovery, id, &project, |_| {
                std::fs::write(&target, b"user edit").unwrap();
                true
            })
            .is_err());
            assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
            assert_eq!(
                restore(&recovery, id, &project, |_| panic!(
                    "must not confirm conflict"
                ))
                .unwrap(),
                "needs_review"
            );
            std::fs::write(&target, b"new").unwrap();
            assert_eq!(
                restore(&recovery, id, &project, |_| true).unwrap(),
                "restored"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
            assert!(path.exists());
            assert_eq!(scan_recovery(&recovery).valid, 2);
            assert_eq!(
                restore(&recovery, id, &project, |_| panic!("already restored")).unwrap(),
                "original_intact"
            );
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_writer_rejects_same_content_file_substitution_and_parent_replacement() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            std::fs::create_dir(root.join("src")).unwrap();
            std::fs::write(root.join("a.txt"), b"same").unwrap();
            std::fs::write(root.join("b.txt"), b"same").unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let snapshot =
                read_lifecycle_root(&root, &["a.txt", "b.txt", "src/new.txt"], true).unwrap();
            let mut blocked = false;
            for name in ["a.txt", "b.txt"] {
                if substitution_blocked(std::fs::rename(
                    root.join(name),
                    root.join(format!("{name}.previous")),
                )) {
                    blocked = true;
                    continue;
                }
                std::fs::write(root.join(name), b"same").unwrap();
            }
            if !substitution_blocked(std::fs::rename(root.join("src"), root.join("src.previous"))) {
                std::fs::create_dir(root.join("src")).unwrap();
            } else {
                blocked = true;
            }
            if blocked {
                // The pinned snapshot made substitution impossible.
                assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"same");
                assert!(list_recovery(&recovery).entries.is_empty());
                return;
            }
            for change in [
                LifecycleChange::Replace {
                    relative: "a.txt".into(),
                    original_sha256: digest(b"same"),
                    bytes: b"new".to_vec(),
                },
                LifecycleChange::Delete {
                    relative: "b.txt".into(),
                    original_sha256: digest(b"same"),
                },
                LifecycleChange::Create {
                    relative: "src/new.txt".into(),
                    bytes: b"new".to_vec(),
                },
            ] {
                assert!(apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).is_err());
            }
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"same");
            assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"same");
            assert!(!root.join("src/new.txt").exists());
            assert!(list_recovery(&recovery).entries.is_empty());
            // The broker cannot transmit native host bindings.
            let decoded = LifecycleSnapshot::decode(&snapshot.encode().unwrap()).unwrap();
            assert!(decoded.bindings.is_empty());
        }

        #[cfg(windows)]
        #[test]
        fn batch_execution_stops_after_first_failed_inverse() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let names = ["a.txt", "b.txt", "c.txt"];
            for name in names {
                std::fs::write(root.join(name), b"old").unwrap();
            }
            let pinned = open_native_directory(&root).unwrap();
            let snapshot = read_lifecycle_root(&root, &names, true).unwrap();
            let mut group = RecoveryGroup {
                id: "0123456789abcdef0123456789abcdef".into(),
                ordinal: 1,
                proposed: 3,
            };
            let mut originals = Vec::new();
            for (index, name) in names.iter().enumerate() {
                group.ordinal = index + 1;
                originals.push(
                    apply_grouped_lifecycle(
                        &root,
                        &pinned,
                        &recovery,
                        &snapshot,
                        &LifecycleChange::Replace {
                            relative: (*name).into(),
                            original_sha256: digest(b"old"),
                            bytes: b"new".to_vec(),
                        },
                        Some(&group),
                    )
                    .unwrap(),
                );
            }
            // Read sharing permits preflight but prevents the writer from
            // acquiring its required non-sharing handle on the second step.
            let held = std::fs::File::open(root.join("b.txt")).unwrap();
            assert_eq!(
                preflight_batch(&recovery, &group.id, &root).unwrap().status,
                "ready_for_recheck"
            );
            let result = execute_batch(&recovery, &group.id, &root, |_| true).unwrap();
            drop(held);
            assert_eq!(result.status, "partial");
            assert_eq!(
                result
                    .steps
                    .iter()
                    .map(|step| step.status)
                    .collect::<Vec<_>>(),
                vec!["restored", "unverified_failure", "not_attempted"]
            );
            assert_eq!(std::fs::read(root.join("c.txt")).unwrap(), b"old");
            assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"new");
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"new");
            assert!(originals.iter().all(|path| path.exists()));
            assert_eq!(list_recovery(&recovery).entries.len(), 4);
            let plan = preflight_batch(&recovery, &group.id, &root).unwrap();
            assert_eq!(plan.status, "ready_for_recheck");
            assert_eq!(plan.steps[0].status, "already_restored");
            let resumed = execute_batch(&recovery, &group.id, &root, |_| true).unwrap();
            assert_eq!(resumed.status, "restored");
            assert_eq!(resumed.steps[0].status, "already_restored");
            assert!(names
                .iter()
                .all(|name| std::fs::read(root.join(name)).unwrap() == b"old"));
            assert_eq!(list_recovery(&recovery).entries.len(), 6);
            assert_eq!(
                preflight_batch(&recovery, &group.id, &root).unwrap().status,
                "already_restored"
            );
            // A later edit invalidates the previously completed step.
            std::fs::write(root.join("c.txt"), b"user").unwrap();
            assert_eq!(
                preflight_batch(&recovery, &group.id, &root).unwrap().status,
                "needs_review"
            );
        }

        #[cfg(windows)]
        #[test]
        fn batch_execution_rechecks_approval_and_retains_source_records() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let a = root.join("a.txt");
            let b = root.join("b.txt");
            std::fs::write(&a, b"old").unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let snapshot = read_lifecycle_root(&root, &["a.txt", "b.txt"], true).unwrap();
            let mut group = RecoveryGroup {
                id: "0123456789abcdef0123456789abcdef".into(),
                ordinal: 1,
                proposed: 2,
            };
            let first = apply_grouped_lifecycle(
                &root,
                &pinned,
                &recovery,
                &snapshot,
                &LifecycleChange::Replace {
                    relative: "a.txt".into(),
                    original_sha256: digest(b"old"),
                    bytes: b"new".to_vec(),
                },
                Some(&group),
            )
            .unwrap();
            group.ordinal = 2;
            let second = apply_grouped_lifecycle(
                &root,
                &pinned,
                &recovery,
                &snapshot,
                &LifecycleChange::Create {
                    relative: "b.txt".into(),
                    bytes: b"created".to_vec(),
                },
                Some(&group),
            )
            .unwrap();
            let reviewed = preflight_batch(&recovery, &group.id, &root)
                .unwrap()
                .fingerprint()
                .unwrap();
            assert_eq!(
                execute_reviewed_batch(&recovery, &group.id, &root, &"0".repeat(64), |_| panic!(
                    "Stale plan must not request approval"
                ))
                .unwrap()
                .status,
                "plan_changed"
            );
            assert_eq!(
                execute_reviewed_batch(&recovery, &group.id, &root, &reviewed, |_| false)
                    .unwrap()
                    .status,
                "cancelled"
            );
            assert_eq!(
                execute_batch(&recovery, &group.id, &root, |_| false)
                    .unwrap()
                    .status,
                "cancelled"
            );
            assert_eq!(
                execute_batch(&recovery, &group.id, &root, |_| {
                    std::fs::write(&a, b"user edit").unwrap();
                    true
                })
                .unwrap()
                .status,
                "plan_changed"
            );
            assert_eq!(std::fs::read(&b).unwrap(), b"created");
            std::fs::write(&a, b"new").unwrap();
            let result = execute_batch(&recovery, &group.id, &root, |plan| {
                assert_eq!(plan.steps[0].inverse, "delete");
                assert_eq!(plan.steps[1].inverse, "replace");
                true
            })
            .unwrap();
            assert_eq!(result.status, "restored");
            assert!(result.steps.iter().all(|step| step.status == "restored"));
            assert_eq!(std::fs::read(&a).unwrap(), b"old");
            assert!(!b.exists());
            assert!(first.exists() && second.exists());
            assert_eq!(list_recovery(&recovery).entries.len(), 4);
            assert_eq!(
                preflight_batch(&recovery, &group.id, &root).unwrap().status,
                "already_restored"
            );
        }

        #[cfg(windows)]
        #[test]
        fn batch_preflight_is_read_only_and_refuses_conflicts_or_missing_records() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let a = root.join("a.txt");
            let b = root.join("b.txt");
            let pinned = open_native_directory(&root).unwrap();
            let snapshot = read_lifecycle_root(&root, &["a.txt", "b.txt"], true).unwrap();
            let mut group = RecoveryGroup {
                id: "0123456789abcdef0123456789abcdef".into(),
                ordinal: 1,
                proposed: 2,
            };
            let first = apply_grouped_lifecycle(
                &root,
                &pinned,
                &recovery,
                &snapshot,
                &LifecycleChange::Create {
                    relative: "a.txt".into(),
                    bytes: b"a".to_vec(),
                },
                Some(&group),
            )
            .unwrap();
            let partial = preflight_batch(&recovery, &group.id, &root).unwrap();
            assert_eq!(partial.status, "incomplete_group");
            group.ordinal = 2;
            let second = apply_grouped_lifecycle(
                &root,
                &pinned,
                &recovery,
                &snapshot,
                &LifecycleChange::Create {
                    relative: "b.txt".into(),
                    bytes: b"b".to_vec(),
                },
                Some(&group),
            )
            .unwrap();
            let plan = preflight_batch(&recovery, &group.id, &root).unwrap();
            assert_eq!(plan.status, "ready_for_recheck");
            assert_eq!(
                plan.steps
                    .iter()
                    .map(|step| step.ordinal)
                    .collect::<Vec<_>>(),
                vec![2, 1]
            );
            assert_eq!(plan.steps[0].inverse, "delete");
            std::fs::write(&b, b"user edit").unwrap();
            let conflict = preflight_batch(&recovery, &group.id, &root).unwrap();
            assert_eq!(conflict.status, "needs_review");
            assert_eq!(std::fs::read(&a).unwrap(), b"a");
            assert_eq!(std::fs::read(&b).unwrap(), b"user edit");
            assert!(first.exists() && second.exists());
            let corrupt = recovery.join("loors-recovery-ffffffffffffffffffffffffffffffff.bin");
            std::fs::write(&corrupt, b"corrupt").unwrap();
            assert_eq!(
                preflight_batch(&recovery, &group.id, &root).unwrap().status,
                "incomplete_inventory"
            );
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_group_is_persisted_before_each_mutation() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            std::fs::write(root.join("replace.txt"), b"old").unwrap();
            std::fs::write(root.join("delete.txt"), b"old").unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let snapshot =
                read_lifecycle_root(&root, &["replace.txt", "delete.txt", "create.txt"], true)
                    .unwrap();
            let changes = [
                LifecycleChange::Replace {
                    relative: "replace.txt".into(),
                    original_sha256: digest(b"old"),
                    bytes: b"new".to_vec(),
                },
                LifecycleChange::Delete {
                    relative: "delete.txt".into(),
                    original_sha256: digest(b"old"),
                },
                LifecycleChange::Create {
                    relative: "create.txt".into(),
                    bytes: b"new".to_vec(),
                },
            ];
            let mut group = RecoveryGroup {
                id: "0123456789abcdef0123456789abcdef".into(),
                ordinal: 1,
                proposed: 3,
            };
            for (index, change) in changes.iter().enumerate() {
                group.ordinal = index + 1;
                let path = apply_grouped_lifecycle(
                    &root,
                    &pinned,
                    &recovery,
                    &snapshot,
                    change,
                    Some(&group),
                )
                .unwrap();
                let record = journal::decode(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(record.group.as_ref(), Some(&group));
            }
            let listing = list_recovery(&recovery);
            assert_eq!(listing.entries.len(), 3);
            assert!(listing
                .entries
                .iter()
                .all(|entry| entry.group.as_ref().is_some_and(|g| g.id == group.id)));
            let mut record =
                RecoveryRecord::new_lifecycle(&root, "other.txt", None, Some(b"x")).unwrap();
            group.ordinal = 4;
            record.group = Some(group);
            assert!(record.original_state().is_err());
        }

        #[cfg(windows)]
        #[test]
        fn unified_recovery_dispatch_uses_authenticated_operation() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            std::fs::write(root.join("replace.txt"), b"old").unwrap();
            std::fs::write(root.join("delete.txt"), b"removed").unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let snapshot =
                read_lifecycle_root(&root, &["replace.txt", "delete.txt", "create.txt"], true)
                    .unwrap();
            let changes = [
                (
                    LifecycleChange::Replace {
                        relative: "replace.txt".into(),
                        original_sha256: digest(b"old"),
                        bytes: b"new".to_vec(),
                    },
                    "replace",
                    Some(&b"new"[..]),
                    Some(&b"old"[..]),
                ),
                (
                    LifecycleChange::Delete {
                        relative: "delete.txt".into(),
                        original_sha256: digest(b"removed"),
                    },
                    "create",
                    None,
                    Some(&b"removed"[..]),
                ),
                (
                    LifecycleChange::Create {
                        relative: "create.txt".into(),
                        bytes: b"added".to_vec(),
                    },
                    "delete",
                    Some(&b"added"[..]),
                    None,
                ),
            ];
            for (change, expected, before, after) in changes {
                let journal =
                    apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
                let id = journal.file_name().unwrap().to_str().unwrap();
                assert_eq!(
                    restore_any(
                        &recovery,
                        id,
                        &root,
                        |_, operation, actual_before, actual_after| {
                            assert_eq!(operation, expected);
                            assert_eq!(actual_before, before);
                            assert_eq!(actual_after, after);
                            false
                        }
                    )
                    .unwrap(),
                    "cancelled"
                );
                assert_eq!(
                    restore_any(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                    "restored"
                );
            }
            assert_eq!(std::fs::read(root.join("replace.txt")).unwrap(), b"old");
            assert_eq!(std::fs::read(root.join("delete.txt")).unwrap(), b"removed");
            assert!(!root.join("create.txt").exists());
        }

        #[cfg(windows)]
        #[test]
        fn replacement_recovery_rejects_recreated_file_and_project_directory() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            let moved_project = outer.path().join("moved-project");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let target = project.join("a.txt");
            let moved = project.join("moved.txt");
            std::fs::write(&target, b"old").unwrap();
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let snapshot = read_approved(&project, &["a.txt"]).unwrap();
            let path = apply_approved_replacement(&project, &recovery, &snapshot, &proposal)
                .unwrap()
                .unwrap();
            let record = journal::decode(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(record.version, 7);
            assert_eq!(record.replacement_directories.as_ref().unwrap().len(), 1);
            let id = path.file_name().unwrap().to_str().unwrap();
            let blocked = std::cell::Cell::new(false);
            let restored = restore(&recovery, id, &project, |_| {
                if substitution_blocked(std::fs::rename(&target, &moved)) {
                    blocked.set(true);
                    return false;
                }
                std::fs::write(&target, b"new").unwrap();
                true
            });
            if blocked.get() {
                // Substitute after the confirmation released its handles.
                assert_eq!(restored.unwrap(), "cancelled");
                std::fs::rename(&target, &moved).unwrap();
                std::fs::write(&target, b"new").unwrap();
            } else {
                assert!(restored.is_err());
            }
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
            std::fs::remove_file(&target).unwrap();
            std::fs::rename(&moved, &target).unwrap();
            assert_eq!(
                inspect(&recovery, id, &project).unwrap(),
                "replacement_present"
            );
            std::fs::rename(&project, &moved_project).unwrap();
            std::fs::create_dir(&project).unwrap();
            std::fs::rename(moved_project.join("a.txt"), &target).unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
            assert_eq!(
                restore(&recovery, id, &project, |_| panic!("wrong project")).unwrap(),
                "needs_review"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
            assert!(path.exists());
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_restore_deleted_file_never_overwrites_a_new_file() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("a.txt");
            std::fs::write(&target, b"old").unwrap();
            let original = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Delete {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &original, &change).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                restore(&recovery, id, &root, |_| panic!("legacy restore")).unwrap(),
                "unavailable"
            );
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |path, op, before, after| {
                    assert_eq!(path, target.as_path());
                    assert_eq!(op, "create");
                    assert_eq!(before, None);
                    assert_eq!(after, Some(&b"old"[..]));
                    false
                })
                .unwrap(),
                "cancelled"
            );
            assert!(!target.exists());
            assert!(restore_lifecycle(&recovery, id, &root, |_, _, _, _| {
                std::fs::write(&target, b"user file").unwrap();
                true
            })
            .is_err());
            assert_eq!(std::fs::read(&target).unwrap(), b"user file");
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("conflict")).unwrap(),
                "needs_review"
            );
            std::fs::remove_file(&target).unwrap();
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                "restored"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
            assert!(journal_path.exists());
            assert_eq!(scan_recovery(&recovery).valid, 2);
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!(
                    "already restored"
                ))
                .unwrap(),
                "original_intact"
            );
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_recovery_rejects_recreated_parent_even_with_original_file() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let parent = root.join("src");
            let moved = root.join("moved");
            std::fs::create_dir(&parent).unwrap();
            std::fs::write(parent.join("deleted.txt"), b"old").unwrap();
            let snapshot =
                read_lifecycle_root(&root, &["src/deleted.txt", "src/created.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let delete = LifecycleChange::Delete {
                relative: "src/deleted.txt".into(),
                original_sha256: digest(b"old"),
            };
            let create = LifecycleChange::Create {
                relative: "src/created.txt".into(),
                bytes: b"new".to_vec(),
            };
            let deletion = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &delete).unwrap();
            let creation = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &create).unwrap();
            drop(pinned);
            let deletion_id = deletion.file_name().unwrap().to_str().unwrap();
            let creation_id = creation.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                inspect(&recovery, deletion_id, &root).unwrap(),
                "replacement_present"
            );
            assert_eq!(
                inspect(&recovery, creation_id, &root).unwrap(),
                "replacement_present"
            );
            std::fs::rename(&parent, &moved).unwrap();
            std::fs::create_dir(&parent).unwrap();
            std::fs::rename(moved.join("created.txt"), parent.join("created.txt")).unwrap();
            for id in [deletion_id, creation_id] {
                assert_eq!(inspect(&recovery, id, &root).unwrap(), "needs_review");
                assert_eq!(
                    restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("wrong parent"))
                        .unwrap(),
                    "needs_review"
                );
            }
            assert!(!parent.join("deleted.txt").exists());
            assert_eq!(std::fs::read(parent.join("created.txt")).unwrap(), b"new");
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_deletion_restores_native_timestamps() {
            use std::os::windows::fs::MetadataExt;
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("a.txt");
            std::fs::write(&target, b"old").unwrap();
            // Whole-day values also avoid subsecond filesystem rounding.
            let times = RecoveryTimes {
                created: 132537600000000000,
                accessed: 132538464000000000,
                modified: 132539328000000000,
            };
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&target)
                .unwrap();
            source::restore_times(&file, times).unwrap();
            drop(file);
            let original = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Delete {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &original, &change).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            let record = journal::decode(&std::fs::read(&journal_path).unwrap()).unwrap();
            assert_eq!(record.version, 9);
            let saved_security =
                decode_recovery_security(record.original_security.as_deref().unwrap()).unwrap();
            let saved = record.original_times.unwrap();
            assert_eq!(saved.created, times.created);
            assert_eq!(saved.modified, times.modified);
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                "restored"
            );
            let metadata = std::fs::metadata(&target).unwrap();
            assert_eq!(metadata.creation_time(), saved.created);
            assert_eq!(metadata.last_write_time(), saved.modified);
            assert_eq!(metadata.last_access_time(), saved.accessed);
            let restored = std::fs::File::open(&target).unwrap();
            assert_eq!(
                source::recovery_security(&restored).unwrap(),
                saved_security
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
        }

        #[test]
        fn protected_dacl_records_reject_unprotected_or_unrelated_security() {
            assert!(validate_protected_dacl("D:P(A;;FA;;;OW)").is_ok());
            for invalid in [
                "D:(A;;FA;;;OW)",
                "D:PNO_ACCESS_CONTROL",
                "O:SYD:P(A;;FA;;;OW)",
                "D:P(A;;FA;;;OW)D:(A;;FA;;;WD)",
                "D:P(A;;FA;;;OW)S:(AU;SA;FA;;;WD)",
                "D:P\0(A;;FA;;;OW)",
            ] {
                assert!(validate_protected_dacl(invalid).is_err());
            }
        }

        #[cfg(windows)]
        #[test]
        fn protected_deletion_record_requires_matching_dacl_metadata() {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().canonicalize().unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let times = RecoveryTimes {
                created: 132537600000000000,
                accessed: 132538464000000000,
                modified: 132539328000000000,
            };
            let mut record =
                RecoveryRecord::new_timed_deletion(&root, "a.txt", b"secret", times).unwrap();
            record.version = 9;
            record.replacement_directories =
                Some(source::directory_identities(&pinned, &[]).unwrap());
            let mut descriptor = vec![0u8; 20];
            descriptor[0] = 1;
            descriptor[3] = 0x90; // Self-relative and protected.
            record.original_security = Some(STANDARD.encode(&descriptor));
            assert!(record.original_state().is_err());
            // A protected NULL DACL is never accepted for recreation.
            record.original_protected_dacl = Some("D:P(A;;FA;;;OW)".into());
            assert!(record.original_state().is_err());
        }

        #[cfg(windows)]
        #[test]
        fn native_dacl_validation_rejects_non_dacl_sections_before_creation() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().canonicalize().unwrap();
            let target = root.join("private.txt");
            for sddl in [
                "D:P(A;;FA;;;OW)D:(A;;FA;;;WD)",
                "D:PNO_ACCESS_CONTROL",
                "D:P(A;;FA;;;OW)S:(AU;SA;FA;;;WD)",
            ] {
                assert!(source::create_with_protected_dacl(&target, sddl).is_err());
                assert!(!target.exists());
            }
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_recreates_protected_dacl_before_content() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("custom.txt");
            let mut file =
                source::create_with_protected_dacl(&target, "D:P(A;;FA;;;OW)(A;;FA;;;SY)").unwrap();
            use std::io::Write;
            file.write_all(b"private").unwrap();
            file.sync_all().unwrap();
            let expected = source::recovery_security(&file).unwrap();
            drop(file);
            let original = read_lifecycle_root(&root, &["custom.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Delete {
                relative: "custom.txt".into(),
                original_sha256: digest(b"private"),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &original, &change).unwrap();
            let record = journal::decode(&std::fs::read(&journal_path).unwrap()).unwrap();
            assert_eq!(record.version, 9);
            assert!(record
                .original_protected_dacl
                .as_deref()
                .unwrap()
                .starts_with("D:P"));
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                "restored"
            );
            let restored = std::fs::File::open(&target).unwrap();
            assert_eq!(source::recovery_security(&restored).unwrap(), expected);
            assert_eq!(std::fs::read(&target).unwrap(), b"private");
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_recovery_rejects_mismatched_security_before_writing() {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("a.txt");
            let times = RecoveryTimes {
                created: 132537600000000000,
                accessed: 132538464000000000,
                modified: 132539328000000000,
            };
            // Structurally bounded but intentionally different opaque bytes.
            // These bytes are never supplied to a native security API.
            let mut security = vec![0u8; 20];
            security[0] = 1;
            security[3] = 0x80;
            let mut record =
                RecoveryRecord::new_timed_deletion(&root, "a.txt", b"secret", times).unwrap();
            record.version = 9;
            record.original_security = Some(STANDARD.encode(&security));
            let pinned = open_native_directory(&root).unwrap();
            record.replacement_directories =
                Some(source::directory_identities(&pinned, &[]).unwrap());
            let journal_path = journal::persist(&recovery, &record).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert!(restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).is_err());
            assert!(!target.exists());
            assert!(journal_path.exists());
            assert_eq!(
                inspect(&recovery, id, &root).unwrap(),
                "replacement_present"
            );
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_undo_empty_creation_preserves_edits_and_records_inverse() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("empty.txt");
            let snapshot = read_lifecycle_root(&root, &["empty.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Create {
                relative: "empty.txt".into(),
                bytes: Vec::new(),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            let record = journal::decode(&std::fs::read(&journal_path).unwrap()).unwrap();
            assert_eq!(record.version, 8);
            assert!(record.created_identity.is_some());
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |path, op, before, after| {
                    assert_eq!(path, target.as_path());
                    assert_eq!(op, "delete");
                    assert_eq!(before, Some(&b""[..]));
                    assert_eq!(after, None);
                    false
                })
                .unwrap(),
                "cancelled"
            );
            assert!(target.is_file());
            assert!(restore_lifecycle(&recovery, id, &root, |_, _, _, _| {
                std::fs::write(&target, b"user edit").unwrap();
                true
            })
            .is_err());
            assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("conflict")).unwrap(),
                "needs_review"
            );
            std::fs::write(&target, b"").unwrap();
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                "restored"
            );
            assert!(!target.exists());
            assert_eq!(scan_recovery(&recovery).valid, 2);
            assert!(journal_path.exists());
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!(
                    "already restored"
                ))
                .unwrap(),
                "original_intact"
            );
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_undo_rejects_identical_content_from_a_different_file() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("a.txt");
            let moved = root.join("moved.txt");
            let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Create {
                relative: "a.txt".into(),
                bytes: b"same".to_vec(),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            // Release the test's own pinned handles; only restore may hold any.
            drop((pinned, snapshot));
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                inspect(&recovery, id, &root).unwrap(),
                "replacement_present"
            );
            // Keep the original file alive so the filesystem cannot reuse its ID.
            let blocked = std::cell::Cell::new(false);
            let restored = restore_lifecycle(&recovery, id, &root, |_, _, _, _| {
                if substitution_blocked(std::fs::rename(&target, &moved)) {
                    blocked.set(true);
                    return false;
                }
                std::fs::write(&target, b"same").unwrap();
                true
            });
            if blocked.get() {
                assert_eq!(restored.unwrap(), "cancelled");
                std::fs::rename(&target, &moved).unwrap();
                std::fs::write(&target, b"same").unwrap();
            } else {
                assert!(restored.is_err());
            }
            assert_eq!(std::fs::read(&target).unwrap(), b"same");
            assert_eq!(inspect(&recovery, id, &root).unwrap(), "needs_review");
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| panic!("wrong object"))
                    .unwrap(),
                "needs_review"
            );
            assert_eq!(std::fs::read(&moved).unwrap(), b"same");
            let pending =
                RecoveryRecord::new_lifecycle(&root, "a.txt", None, Some(b"same")).unwrap();
            let pending_path = journal::persist(&recovery, &pending).unwrap();
            let pending_id = pending_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                restore_lifecycle(&recovery, pending_id, &root, |_, _, _, _| panic!(
                    "unverified creation"
                ))
                .unwrap(),
                "needs_review"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"same");
        }

        #[cfg(windows)]
        #[test]
        fn discard_preserves_conflicts_and_requires_confirmation() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let target = project.join("a.txt");
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let record =
                RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
            let path = journal::persist(&recovery, &record).unwrap();
            let id = path.file_name().unwrap().to_str().unwrap();
            std::fs::write(&target, b"user edit").unwrap();
            assert_eq!(
                discard(&recovery, id, &project, |_| panic!("conflict")).unwrap(),
                "needs_review"
            );
            std::fs::write(&target, b"new").unwrap();
            assert_eq!(
                discard(&recovery, id, &project, |_| false).unwrap(),
                "cancelled"
            );
            assert!(path.exists());
            assert_eq!(
                discard(&recovery, id, &project, |_| {
                    assert!(std::fs::write(&target, b"racing edit").is_err());
                    true
                })
                .unwrap(),
                "discarded"
            );
            assert!(!path.exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_discard_preserves_deleted_backup_until_restored() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("a.txt");
            std::fs::write(&target, b"old").unwrap();
            let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Delete {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                discard(&recovery, id, &root, |_| panic!("only backup")).unwrap(),
                "unavailable"
            );
            assert!(journal_path.exists());
            assert_eq!(
                restore_lifecycle(&recovery, id, &root, |_, _, _, _| true).unwrap(),
                "restored"
            );
            assert_eq!(
                discard(&recovery, id, &root, |_| false).unwrap(),
                "cancelled"
            );
            assert!(journal_path.exists());
            assert_eq!(
                discard(&recovery, id, &root, |_| true).unwrap(),
                "discarded"
            );
            assert!(!journal_path.exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"old");
        }

        #[cfg(windows)]
        #[test]
        fn discard_cannot_remove_a_record_during_batch_reservation() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let path = apply_lifecycle(
                &root,
                &pinned,
                &recovery,
                &snapshot,
                &LifecycleChange::Create {
                    relative: "a.txt".into(),
                    bytes: b"new".to_vec(),
                },
            )
            .unwrap();
            let id = path.file_name().unwrap().to_str().unwrap();
            let lock = journal::lock(&recovery).unwrap();
            assert!(discard(&recovery, id, &root, |_| panic!("active reservation")).is_err());
            assert!(path.exists());
            drop(lock);
            assert_eq!(
                discard(&recovery, id, &root, |_| true).unwrap(),
                "discarded"
            );
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"new");
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_discard_never_deletes_project_files() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let target = root.join("a.txt");
            let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Create {
                relative: "a.txt".into(),
                bytes: b"new".to_vec(),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                discard(&recovery, id, &root, |_| false).unwrap(),
                "cancelled"
            );
            assert_eq!(
                discard(&recovery, id, &root, |_| true).unwrap(),
                "discarded"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
            let snapshot = read_lifecycle_root(&root, &["b.txt"], true).unwrap();
            let change = LifecycleChange::Create {
                relative: "b.txt".into(),
                bytes: b"new".to_vec(),
            };
            let journal_path =
                apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            let target = root.join("b.txt");
            std::fs::remove_file(&target).unwrap();
            assert_eq!(
                discard(&recovery, id, &root, |_| {
                    std::fs::write(&target, b"user").unwrap();
                    true
                })
                .unwrap(),
                "needs_review"
            );
            assert!(journal_path.exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"user");
            std::fs::remove_file(&target).unwrap();
            assert_eq!(
                discard(&recovery, id, &root, |_| true).unwrap(),
                "discarded"
            );
            assert!(!target.exists());
        }

        #[cfg(windows)]
        #[test]
        fn batch_quota_reserves_every_required_slot_without_eviction() {
            let recovery = tempfile::tempdir().unwrap();
            let existing = journal::MAX_RETAINED_RECORDS - 1;
            for index in 0..existing {
                std::fs::write(
                    recovery
                        .path()
                        .join(format!("loors-recovery-{index:032x}.bin")),
                    b"x",
                )
                .unwrap();
            }
            let lock = journal::lock(recovery.path()).unwrap();
            assert!(journal::BatchReservation::begin(recovery.path(), lock, 4096, 2).is_err());
            let lock = journal::lock(recovery.path()).unwrap();
            let reservation =
                journal::BatchReservation::begin(recovery.path(), lock, 4096, 1).unwrap();
            assert!(journal::lock(recovery.path()).is_err());
            drop(reservation);
            assert!(journal::lock(recovery.path()).is_ok());
            assert_eq!(scan_recovery(recovery.path()).unreadable, existing);
        }

        #[cfg(windows)]
        #[test]
        fn creation_completion_is_single_use_and_retains_reservation() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let pending =
                RecoveryRecord::new_lifecycle(&root, "a.txt", None, Some(b"new")).unwrap();
            let mut reservation = journal::CreationReservation::begin(&recovery, &pending).unwrap();
            let identity = RecoveryFileIdentity {
                volume: 1,
                file_id: [1; 16],
                created: 1,
            };
            let completed = RecoveryRecord::new_verified_creation(
                &root,
                "a.txt",
                b"new",
                identity,
                vec![identity],
            )
            .unwrap();
            let path = reservation.complete(&completed).unwrap();
            assert!(path.exists());
            assert!(journal::lock(&recovery).is_err());
            assert!(reservation.complete(&completed).is_err());
            drop(reservation);
            assert!(journal::lock(&recovery).is_ok());
            assert_eq!(list_recovery(&recovery).entries.len(), 2);
        }

        #[cfg(windows)]
        #[test]
        fn creation_quota_reserves_both_records_before_mutation() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let existing = journal::MAX_RETAINED_RECORDS - 1;
            for index in 0..existing {
                std::fs::write(
                    recovery.join(format!("loors-recovery-{index:032x}.bin")),
                    b"x",
                )
                .unwrap();
            }
            let snapshot = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let change = LifecycleChange::Create {
                relative: "a.txt".into(),
                bytes: b"new".to_vec(),
            };
            assert!(apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).is_err());
            assert!(!root.join("a.txt").exists());
            assert_eq!(scan_recovery(&recovery).unreadable, existing);
            std::fs::remove_file(recovery.join(format!("loors-recovery-{:032x}.bin", 0))).unwrap();
            let completed = apply_lifecycle(&root, &pinned, &recovery, &snapshot, &change).unwrap();
            assert!(completed.exists());
            let inventory = scan_recovery(&recovery);
            assert_eq!(inventory.valid, 1);
            assert_eq!(inventory.creation_without_identity, 0);
            assert_eq!(inventory.unreadable, existing - 1);
            assert!(inventory.stored_bytes > (existing - 1) as u64);
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"new");
        }

        #[cfg(windows)]
        #[test]
        fn unbound_creation_cleanup_requires_confirmation_and_preserves_live_files() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let record = RecoveryRecord::new_lifecycle(&root, "a.txt", None, Some(b"new")).unwrap();
            let reservation = journal::CreationReservation::begin(&recovery, &record).unwrap();
            let pending = reservation.pending.clone();
            let id = pending.file_name().unwrap().to_str().unwrap();
            std::fs::write(root.join("a.txt"), b"user").unwrap();
            assert!(discard(&recovery, id, &root, |_| panic!("active reservation")).is_err());
            drop(reservation);
            let listing = list_recovery(&recovery);
            assert_eq!(listing.inventory.creation_without_identity, 1);
            assert_eq!(listing.inventory.unbound, 1);
            assert_eq!(listing.entries[0].operation, Some("create"));
            assert!(!listing.entries[0].has_original);
            assert_eq!(
                discard(&recovery, id, &root, |_| false).unwrap(),
                "cancelled"
            );
            assert!(pending.exists());
            assert_eq!(
                discard(&recovery, id, &root, |_| true).unwrap(),
                "discarded"
            );
            assert!(!pending.exists());
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"user");
        }

        #[cfg(windows)]
        #[test]
        fn recovery_quota_never_evicts_existing_records() {
            let recovery = tempfile::tempdir().unwrap();
            for index in 0..journal::MAX_RETAINED_RECORDS {
                std::fs::write(
                    recovery
                        .path()
                        .join(format!("loors-recovery-{index:032x}.bin")),
                    b"x",
                )
                .unwrap();
            }
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let record = RecoveryRecord::new(Path::new("project"), &proposal, b"old").unwrap();
            assert!(journal::persist(recovery.path(), &record).is_err());
            assert_eq!(
                std::fs::read_dir(recovery.path()).unwrap().count(),
                journal::MAX_RETAINED_RECORDS + 1
            );
        }

        #[cfg(windows)]
        #[test]
        fn export_preserves_conflicts_and_never_overwrites() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            let destination = outer.path().join("export");
            for path in [&project, &recovery, &destination] {
                std::fs::create_dir(path).unwrap();
            }
            let current = project.join("a.txt");
            std::fs::write(&current, b"user edit or partial write").unwrap();
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let record =
                RecoveryRecord::new(&project.canonicalize().unwrap(), &proposal, b"old").unwrap();
            let journal_path = journal::persist(&recovery, &record).unwrap();
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert!(export(&recovery, id, &project, |_| panic!("project refused")).is_err());
            assert!(export(&recovery, id, &recovery, |_| panic!(
                "journal directory refused"
            ))
            .is_err());
            assert_eq!(
                export(&recovery, id, &destination, |_| false).unwrap(),
                "cancelled"
            );
            assert!(std::fs::read_dir(&destination).unwrap().next().is_none());
            assert_eq!(
                export(&recovery, id, &destination, |_| true).unwrap(),
                "exported"
            );
            let saved = std::fs::read_dir(&destination)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            assert_eq!(std::fs::read(&saved).unwrap(), b"old");
            std::fs::write(&saved, b"keep existing").unwrap();
            assert!(export(&recovery, id, &destination, |_| true).is_err());
            assert_eq!(std::fs::read(&saved).unwrap(), b"keep existing");
            assert_eq!(
                std::fs::read(&current).unwrap(),
                b"user edit or partial write"
            );
            assert!(journal_path.exists());
        }

        #[cfg(windows)]
        #[test]
        fn inventory_bounds_directory_enumeration() {
            let recovery = tempfile::tempdir().unwrap();
            // One more entry than recovery_listing's enumeration bound.
            for index in 0..2049 {
                std::fs::write(recovery.path().join(format!("unrelated-{index}")), b"x").unwrap();
            }
            let result = scan_recovery(recovery.path());
            assert!(result.incomplete);
            assert_eq!(result.valid, 0);
        }

        #[test]
        fn lifecycle_recovery_distinguishes_empty_files_and_absence() {
            let creation =
                RecoveryRecord::new_lifecycle(Path::new("project"), "empty.txt", None, Some(b""))
                    .unwrap();
            assert!(creation.original_state().unwrap().is_none());
            assert!(creation.original_bytes().is_err());
            assert_eq!(
                creation.classify_state(None).unwrap(),
                RecoveryState::OriginalIntact
            );
            assert_eq!(
                creation.classify_state(Some(b"")).unwrap(),
                RecoveryState::ReplacementPresent
            );
            assert_eq!(
                creation.classify_state(Some(b"user edit")).unwrap(),
                RecoveryState::NeedsReview
            );

            let deletion =
                RecoveryRecord::new_lifecycle(Path::new("project"), "empty.txt", Some(b""), None)
                    .unwrap();
            assert_eq!(deletion.original_state().unwrap(), Some(Vec::new()));
            assert_eq!(
                deletion.classify_state(Some(b"")).unwrap(),
                RecoveryState::OriginalIntact
            );
            assert_eq!(
                deletion.classify_state(None).unwrap(),
                RecoveryState::ReplacementPresent
            );
            assert_eq!(
                deletion.classify_state(Some(b"user edit")).unwrap(),
                RecoveryState::NeedsReview
            );
            assert!(
                RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", None, None).is_err()
            );
            assert!(RecoveryRecord::new_lifecycle(
                Path::new("project"),
                "a.txt",
                Some(b"a"),
                Some(b"b")
            )
            .is_err());
            assert!(RecoveryRecord::new_lifecycle(
                Path::new("project"),
                "../outside",
                None,
                Some(b"x")
            )
            .is_err());
        }

        #[test]
        fn recovery_record_versions_reject_inconsistent_absent_states_and_keep_legacy_shape() {
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"old"),
                replacement: b"new".to_vec(),
            };
            let legacy = RecoveryRecord::new(Path::new("project"), &proposal, b"old").unwrap();
            let json = serde_json::to_value(&legacy).unwrap();
            assert!(json.get("original_absent").is_none());
            assert!(json.get("replacement_absent").is_none());
            assert!(json.get("original_times").is_none());
            assert!(json.get("original_security").is_none());
            assert!(json.get("original_protected_dacl").is_none());
            assert!(json.get("created_identity").is_none());
            assert!(json.get("replacement_identity").is_none());
            assert!(json.get("replacement_directories").is_none());
            assert!(json.get("group").is_none());
            let decoded: RecoveryRecord = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(decoded.original_bytes().unwrap(), b"old");
            assert_eq!(
                decoded.classify_state(None).unwrap(),
                RecoveryState::NeedsReview
            );
            let mut malformed = json;
            malformed["original_absent"] = serde_json::json!(true);
            let record: RecoveryRecord = serde_json::from_value(malformed).unwrap();
            assert!(record.original_state().is_err());

            let mut creation =
                RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", None, Some(b"new"))
                    .unwrap();
            creation.original_sha256 = digest(b"");
            assert!(creation.original_state().is_err());
            let mut deletion =
                RecoveryRecord::new_lifecycle(Path::new("project"), "a.txt", Some(b"old"), None)
                    .unwrap();
            deletion.replacement_sha256 = digest(b"");
            assert!(deletion.original_state().is_err());
            deletion.replacement_sha256 = [0; 32];
            deletion.version = 3;
            assert!(deletion.original_state().is_err());
            let times = RecoveryTimes {
                created: 1,
                accessed: 2,
                modified: 3,
            };
            deletion.original_times = Some(times);
            assert_eq!(deletion.original_state().unwrap().unwrap(), b"old");
            let decoded: RecoveryRecord =
                serde_json::from_slice(&serde_json::to_vec(&deletion).unwrap()).unwrap();
            assert_eq!(decoded.original_times, Some(times));
            deletion.version = 2;
            assert!(deletion.original_state().is_err());
            deletion.version = 3;
            deletion.original_times = Some(RecoveryTimes {
                modified: u64::MAX,
                ..times
            });
            assert!(deletion.original_state().is_err());
        }

        #[cfg(windows)]
        #[test]
        fn encrypted_lifecycle_journals_support_inspection_but_not_legacy_restore() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let project = project.canonicalize().unwrap();
            let recovery = recovery.canonicalize().unwrap();
            let record =
                RecoveryRecord::new_lifecycle(&project, "a.txt", Some(b"original"), None).unwrap();
            let journal_path = journal::persist(&recovery, &record).unwrap();
            let encrypted = std::fs::read(&journal_path).unwrap();
            let decoded = journal::decode(&encrypted).unwrap();
            assert_eq!(decoded.original_bytes().unwrap(), b"original");
            let id = journal_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
            assert_eq!(
                restore_lifecycle(&recovery, id, &project, |_, _, _, _| panic!(
                    "unbound legacy deletion"
                ))
                .unwrap(),
                "needs_review"
            );
            assert_eq!(
                restore(&recovery, id, &project, |_| panic!(
                    "lifecycle restore not enabled"
                ))
                .unwrap(),
                "unavailable"
            );
            std::fs::write(project.join("a.txt"), b"user edit").unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "needs_review");
            std::fs::write(project.join("a.txt"), b"original").unwrap();
            assert_eq!(inspect(&recovery, id, &project).unwrap(), "original_intact");
            assert_eq!(std::fs::read(project.join("a.txt")).unwrap(), b"original");
        }

        #[test]
        fn recovery_does_not_confuse_later_edits_with_completed_writes() {
            let proposal = ProposedReplacement {
                relative: "a.txt".into(),
                original_sha256: digest(b"before"),
                replacement: b"after".to_vec(),
            };
            let mut record =
                RecoveryRecord::new(Path::new("trusted-project"), &proposal, b"before").unwrap();
            assert_eq!(
                record.classify(b"before").unwrap(),
                RecoveryState::OriginalIntact
            );
            assert_eq!(
                record.classify(b"after").unwrap(),
                RecoveryState::ReplacementPresent
            );
            assert_eq!(
                record.classify(b"partial-or-user-edit").unwrap(),
                RecoveryState::NeedsReview
            );
            record.original_sha256 = [0; 32];
            assert!(record.original_bytes().is_err());
        }

        #[cfg(windows)]
        #[test]
        fn lifecycle_writer_never_overwrites_new_destinations_or_deletes_changed_files() {
            let outer = tempfile::tempdir().unwrap();
            let project = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&project).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = project.canonicalize().unwrap();
            let recovery = recovery.canonicalize().unwrap();
            std::fs::write(root.join("delete.txt"), b"original").unwrap();
            let original = read_lifecycle_root(&root, &["create.txt", "delete.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let create = LifecycleChange::Create {
                relative: "create.txt".into(),
                bytes: Vec::new(),
            };
            let delete = LifecycleChange::Delete {
                relative: "delete.txt".into(),
                original_sha256: digest(b"original"),
            };
            std::fs::write(root.join("create.txt"), b"new user file").unwrap();
            assert!(apply_lifecycle(&root, &pinned, &recovery, &original, &create).is_err());
            assert_eq!(
                std::fs::read(root.join("create.txt")).unwrap(),
                b"new user file"
            );
            std::fs::write(root.join("delete.txt"), b"user edit").unwrap();
            assert!(apply_lifecycle(&root, &pinned, &recovery, &original, &delete).is_err());
            assert_eq!(
                std::fs::read(root.join("delete.txt")).unwrap(),
                b"user edit"
            );
            std::fs::remove_file(root.join("create.txt")).unwrap();
            std::fs::write(root.join("delete.txt"), b"original").unwrap();
            // An inaccessible journal directory prevents either mutation.
            let missing = outer.path().join("missing");
            assert!(apply_lifecycle(&root, &pinned, &missing, &original, &create).is_err());
            assert!(apply_lifecycle(&root, &pinned, &missing, &original, &delete).is_err());
            assert!(!root.join("create.txt").exists());
            assert_eq!(std::fs::read(root.join("delete.txt")).unwrap(), b"original");
            let created = apply_lifecycle(&root, &pinned, &recovery, &original, &create).unwrap();
            assert!(created.is_file());
            assert_eq!(std::fs::read(root.join("create.txt")).unwrap(), b"");
            let deleted = apply_lifecycle(&root, &pinned, &recovery, &original, &delete).unwrap();
            assert!(deleted.is_file());
            assert!(!root.join("delete.txt").exists());
            assert_eq!(
                inspect(
                    &recovery,
                    deleted.file_name().unwrap().to_str().unwrap(),
                    &root
                )
                .unwrap(),
                "replacement_present"
            );
        }

        #[cfg(windows)]
        #[test]
        #[ignore = "requires an NTFS volume supporting alternate data streams"]
        fn lifecycle_delete_refuses_unbacked_alternate_streams() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            let recovery = outer.path().join("recovery");
            std::fs::create_dir(&root).unwrap();
            std::fs::create_dir(&recovery).unwrap();
            let root = root.canonicalize().unwrap();
            std::fs::write(root.join("a.txt"), b"main").unwrap();
            std::fs::write(root.join("a.txt:extra"), b"extra").unwrap();
            let original = read_lifecycle_root(&root, &["a.txt"], true).unwrap();
            let pinned = open_native_directory(&root).unwrap();
            let delete = LifecycleChange::Delete {
                relative: "a.txt".into(),
                original_sha256: digest(b"main"),
            };
            assert!(apply_lifecycle(&root, &pinned, &recovery, &original, &delete).is_err());
            assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"main");
            assert_eq!(std::fs::read(root.join("a.txt:extra")).unwrap(), b"extra");
        }

        #[cfg(windows)]
        #[test]
        fn journal_failure_prevents_project_write() {
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            std::fs::create_dir(&root).unwrap();
            let path = root.join("a.txt");
            std::fs::write(&path, b"old").unwrap();
            let before = read_approved(&root, &["a.txt"]).unwrap();
            let after = ApprovedSnapshot {
                files: vec![("a.txt".into(), b"new".to_vec())],
            };
            let changes = propose(&before, after).unwrap();
            assert!(apply_approved_replacement(
                &root,
                &outer.path().join("missing"),
                &before,
                &changes[0]
            )
            .is_err());
            assert!(apply_approved_replacement(&root, &root, &before, &changes[0]).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
        }

        #[test]
        fn proposals_only_include_changed_approved_files() {
            let before = ApprovedSnapshot {
                files: vec![
                    ("src/a.rs".into(), b"old".to_vec()),
                    ("src/b.rs".into(), b"unchanged".to_vec()),
                ],
            };
            let after = ApprovedSnapshot {
                files: vec![
                    ("src/a.rs".into(), b"new".to_vec()),
                    ("src/b.rs".into(), b"unchanged".to_vec()),
                ],
            };
            let proposed = propose(&before, after).unwrap();
            assert_eq!(proposed.len(), 1);
            assert_eq!(proposed[0].relative, "src/a.rs");
            assert_eq!(proposed[0].replacement, b"new");
            assert!(verify_originals(&proposed, &before).is_ok());
            let conflict = ApprovedSnapshot {
                files: vec![("src/a.rs".into(), b"user edit".to_vec())],
            };
            assert!(verify_originals(&proposed, &conflict).is_err());
            let missing = ApprovedSnapshot { files: vec![] };
            assert!(verify_originals(&proposed, &missing).is_err());
        }

        #[test]
        fn proposals_reject_new_missing_or_reordered_files() {
            let before = ApprovedSnapshot {
                files: vec![("a.rs".into(), b"old".to_vec())],
            };
            for files in [
                vec![],
                vec![("b.rs".into(), b"new".to_vec())],
                vec![
                    ("a.rs".into(), b"new".to_vec()),
                    ("b.rs".into(), b"x".to_vec()),
                ],
            ] {
                assert!(propose(&before, ApprovedSnapshot { files }).is_err());
            }
        }

        #[test]
        fn stages_only_approved_bytes_and_never_reuses_directory() {
            let dir = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let original = outside.path().join("main.rs");
            std::fs::write(&original, b"original").unwrap();
            let files = [ApprovedFile {
                relative: "src/main.rs",
                bytes: b"approved",
            }];
            stage(dir.path(), &files).unwrap();
            assert_eq!(
                std::fs::read(dir.path().join("src/main.rs")).unwrap(),
                b"approved"
            );
            assert_eq!(std::fs::read(&original).unwrap(), b"original");
            assert!(stage(dir.path(), &files).is_err());
        }
    }
}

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
mod windows_appcontainer {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
    };
    use windows_sys::Win32::Security::{
        EqualSid, FreeSid, GetTokenInformation, TokenAppContainerSid, TokenIsAppContainer, PSID,
        SECURITY_CAPABILITIES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{
        DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcessToken,
        UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    };

    // This Userenv export returns a COM-allocated path. Bind it explicitly
    // because its generated module location varies across Windows SDK bindings.
    #[link(name = "userenv")]
    extern "system" {
        fn GetAppContainerFolderPath(sid: *const u16, path: *mut *mut u16) -> i32;
    }

    // The exclusive lease belongs to the broker process, not the sandbox.
    // Only an explicitly persisted idle marker authorizes retrying deletion.
    // Missing, corrupt or uncertain markers are deliberately retained.
    mod profile_lease {
        use super::*;
        use std::fs::{File, OpenOptions};
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::os::windows::fs::OpenOptionsExt;
        use std::path::{Component, Path, PathBuf, Prefix};
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
            FILE_FLAG_OPEN_REPARSE_POINT,
        };

        const MAX_ENTRIES: usize = 256;

        fn nonce_valid(nonce: &str) -> bool {
            nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }

        fn name_from_marker(name: &str) -> Option<String> {
            let nonce = name.strip_prefix("profile-")?.strip_suffix(".lease")?;
            nonce_valid(nonce).then(|| format!("Loors.Sandbox.{nonce}"))
        }

        fn directory(create: bool) -> io::Result<Option<PathBuf>> {
            let base = dirs::data_local_dir()
                .ok_or_else(|| io::Error::other("Local application data unavailable"))?;
            let base = base.canonicalize()?;
            if !matches!(base.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
            {
                return Err(io::Error::other(
                    "Unsupported AppContainer registry location",
                ));
            }
            let mut path = base;
            for component in ["loors", "appcontainer-profiles"] {
                path.push(component);
                if create {
                    match std::fs::create_dir(&path) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                        Err(error) => return Err(error),
                    }
                }
                match std::fs::symlink_metadata(&path) {
                    Err(error) if !create && error.kind() == io::ErrorKind::NotFound => {
                        return Ok(None)
                    }
                    Err(error) => return Err(error),
                    Ok(_) => (),
                }
                super::super::broker_workspace::open_native_directory(&path)?;
            }
            Ok(Some(path))
        }

        fn open_marker(path: &Path, create: bool) -> io::Result<File> {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .access_mode(0x80000000 | 0x40000000 | 0x00010000)
                .share_mode(0)
                .create_new(create)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            super::super::broker_workspace::verify_native_handle(&file, path, false)?;
            Ok(file)
        }

        fn remove_marker(file: &File) -> io::Result<()> {
            let mut info = FILE_DISPOSITION_INFO { DeleteFile: true };
            if unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileDispositionInfo,
                    (&mut info as *mut FILE_DISPOSITION_INFO).cast(),
                    std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) struct Lease {
            file: File,
            _directory: File,
            name: String,
        }

        impl Lease {
            pub(super) fn create(nonce: &str) -> io::Result<Self> {
                if !nonce_valid(nonce) {
                    return Err(io::Error::other("Invalid profile identity"));
                }
                let directory = directory(true)?
                    .ok_or_else(|| io::Error::other("Profile registry unavailable"))?;
                let directory_handle =
                    super::super::broker_workspace::open_native_directory(&directory)?;
                let file = open_marker(&directory.join(format!("profile-{nonce}.lease")), true)?;
                let mut lease = Self {
                    file,
                    _directory: directory_handle,
                    name: format!("Loors.Sandbox.{nonce}"),
                };
                lease.mark(false)?;
                Ok(lease)
            }

            pub(super) fn mark(&mut self, idle: bool) -> io::Result<()> {
                // Invalidate the previous state before writing the new one.
                // Any interrupted marker update must fail closed.
                self.file.set_len(0)?;
                self.file.sync_all()?;
                self.file.seek(SeekFrom::Start(0))?;
                let state = if idle { "idle" } else { "uncertain" };
                self.file
                    .write_all(format!("loors-profile-v1:{state}:{}", self.name).as_bytes())?;
                self.file.sync_all()
            }

            pub(super) fn remove(&self) -> io::Result<()> {
                remove_marker(&self.file)
            }
        }

        pub(super) fn cleanup() -> io::Result<usize> {
            let Some(directory) = directory(false)? else {
                return Ok(0);
            };
            let _directory = super::super::broker_workspace::open_native_directory(&directory)?;
            cleanup_directory(&directory)
        }

        fn cleanup_directory(directory: &Path) -> io::Result<usize> {
            cleanup_directory_with(directory, |name| {
                let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
                let hr = unsafe { DeleteAppContainerProfile(wide.as_ptr()) };
                hr >= 0 || hr as u32 == 0x80070490
            })
        }

        fn cleanup_directory_with(
            directory: &Path,
            mut delete: impl FnMut(&str) -> bool,
        ) -> io::Result<usize> {
            let mut removed = 0usize;
            for entry in std::fs::read_dir(directory)?.take(MAX_ENTRIES) {
                let Ok(entry) = entry else {
                    continue;
                };
                let filename = entry.file_name();
                let Some(name) = filename.to_str().and_then(name_from_marker) else {
                    continue;
                };
                // Active brokers hold the marker exclusively. Never wait for
                // them, and do not infer safety from a PID or timestamp.
                let Ok(mut file) = open_marker(&entry.path(), false) else {
                    continue;
                };
                let mut bytes = Vec::new();
                if (&mut file).take(128).read_to_end(&mut bytes).is_err()
                    || bytes != format!("loors-profile-v1:idle:{name}").as_bytes()
                {
                    continue;
                }
                if delete(&name) && remove_marker(&file).is_ok() {
                    removed += 1;
                }
            }
            Ok(removed)
        }

        #[cfg(test)]
        mod tests {
            use super::*;

            #[test]
            fn marker_identity_is_exact() {
                assert_eq!(
                    name_from_marker("profile-0123456789abcdef0123456789abcdef.lease").as_deref(),
                    Some("Loors.Sandbox.0123456789abcdef0123456789abcdef")
                );
                for name in [
                    "profile-../other.lease",
                    "profile-abc.lease",
                    "profile-0123456789abcdef0123456789abcdeF.lease",
                    "profile-0123456789abcdef0123456789abcdef.lease:stream",
                ] {
                    assert!(name_from_marker(name).is_none());
                }
            }

            #[test]
            fn cleanup_retains_active_corrupt_and_uncertain_markers() {
                let tmp = tempfile::tempdir().unwrap();
                let root = tmp.path().canonicalize().unwrap();
                let nonce = "0123456789abcdef0123456789abcdef";
                let path = root.join(format!("profile-{nonce}.lease"));
                let mut lease = Lease {
                    file: open_marker(&path, true).unwrap(),
                    _directory: super::super::super::broker_workspace::open_native_directory(&root)
                        .unwrap(),
                    name: format!("Loors.Sandbox.{nonce}"),
                };
                lease.mark(true).unwrap();
                assert_eq!(cleanup_directory(&root).unwrap(), 0);
                lease.mark(false).unwrap();
                drop(lease);
                assert_eq!(cleanup_directory(&root).unwrap(), 0);
                std::fs::write(&path, b"corrupt").unwrap();
                assert_eq!(cleanup_directory(&root).unwrap(), 0);
                assert!(path.exists());
            }

            #[test]
            fn cleanup_retries_only_verified_idle_marker() {
                let tmp = tempfile::tempdir().unwrap();
                let root = tmp.path().canonicalize().unwrap();
                let nonce = "fedcba9876543210fedcba9876543210";
                let path = root.join(format!("profile-{nonce}.lease"));
                let mut lease = Lease {
                    file: open_marker(&path, true).unwrap(),
                    _directory: super::super::super::broker_workspace::open_native_directory(&root)
                        .unwrap(),
                    name: format!("Loors.Sandbox.{nonce}"),
                };
                lease.mark(true).unwrap();
                drop(lease);
                std::fs::write(root.join("other.lease"), b"loors-profile-v1:idle:unrelated")
                    .unwrap();
                assert_eq!(cleanup_directory_with(&root, |_| false).unwrap(), 0);
                assert!(path.exists());
                let mut calls = Vec::new();
                assert_eq!(
                    cleanup_directory_with(&root, |name| {
                        calls.push(name.to_owned());
                        true
                    })
                    .unwrap(),
                    1
                );
                assert_eq!(calls, vec![format!("Loors.Sandbox.{nonce}")]);
                assert!(!path.exists());
                assert!(root.join("other.lease").exists());
            }
        }
    }

    pub(super) fn cleanup_idle_profiles() -> io::Result<usize> {
        profile_lease::cleanup()
    }

    pub(super) struct Profile {
        name: Vec<u16>,
        sid: PSID,
        cleanup_safe: bool,
        lease: profile_lease::Lease,
    }

    fn read_native_wide(ptr: *const u16) -> io::Result<std::ffi::OsString> {
        use std::os::windows::ffi::OsStringExt;
        if ptr.is_null() {
            return Err(io::Error::other("Missing native string"));
        }
        // Windows owns this NUL-terminated allocation until the caller frees it.
        let mut len = 0;
        while len < 32767 && unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        if len == 32767 {
            return Err(io::Error::other("Oversized native string"));
        }
        Ok(std::ffi::OsString::from_wide(unsafe {
            std::slice::from_raw_parts(ptr, len)
        }))
    }

    impl Profile {
        pub(super) fn create() -> io::Result<Self> {
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce)
                .map_err(|_| io::Error::other("Cannot generate AppContainer identity"))?;
            let nonce = hex::encode(nonce);
            let name: Vec<u16> = format!("Loors.Sandbox.{nonce}")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            // The marker starts uncertain, including through profile creation.
            let mut lease = profile_lease::Lease::create(&nonce)?;
            let display: Vec<u16> = "Loors isolated process"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let mut sid: PSID = null_mut();
            // No network or other optional capabilities are granted.
            let hr = unsafe {
                CreateAppContainerProfile(
                    name.as_ptr(),
                    display.as_ptr(),
                    display.as_ptr(),
                    null(),
                    0,
                    &mut sid,
                )
            };
            if hr < 0 {
                // No ownership of a pre-existing profile is assumed.
                let _ = lease.remove();
                return Err(io::Error::other(format!(
                    "AppContainer profile creation failed (HRESULT {hr:#x})"
                )));
            }
            if sid.is_null() {
                if unsafe { DeleteAppContainerProfile(name.as_ptr()) } >= 0 {
                    let _ = lease.remove();
                }
                return Err(io::Error::other("AppContainer profile returned no SID"));
            }
            if let Err(error) = lease.mark(true) {
                unsafe {
                    FreeSid(sid);
                }
                if unsafe { DeleteAppContainerProfile(name.as_ptr()) } >= 0 {
                    let _ = lease.remove();
                }
                return Err(error);
            }
            Ok(Self {
                name,
                sid,
                cleanup_safe: true,
                lease,
            })
        }

        // Use the OS-provisioned AppContainer data directory and inherited
        // access control instead of granting access to the real project.
        fn private_workspace(&self) -> io::Result<std::path::PathBuf> {
            use std::os::windows::ffi::OsStrExt;
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Foundation::LocalFree;
            use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
            use windows_sys::Win32::System::Com::CoTaskMemFree;
            let mut sid_text = null_mut();
            if unsafe { ConvertSidToStringSidW(self.sid, &mut sid_text) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let sid = read_native_wide(sid_text);
            unsafe {
                LocalFree(sid_text.cast());
            }
            let sid: Vec<u16> = sid?.encode_wide().chain(Some(0)).collect();
            let mut raw_path = null_mut();
            let hr = unsafe { GetAppContainerFolderPath(sid.as_ptr(), &mut raw_path) };
            if hr < 0 || raw_path.is_null() {
                if !raw_path.is_null() {
                    unsafe {
                        CoTaskMemFree(raw_path.cast());
                    }
                }
                return Err(io::Error::other(
                    "Cannot locate AppContainer data directory",
                ));
            }
            let path = read_native_wide(raw_path);
            unsafe {
                CoTaskMemFree(raw_path.cast());
            }
            let path = std::path::PathBuf::from(path?);
            let meta = std::fs::symlink_metadata(&path)?;
            if !path.is_absolute() || !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("Invalid AppContainer data directory"));
            }
            // Fresh directory, no reuse, no ACL changes to external files.
            let workspace = path.join("loors-workspace");
            std::fs::create_dir(&workspace)?;
            Ok(workspace)
        }

        fn attributes<'a>(
            &'a self,
            stdio: &'a ChildStdio,
            job: &'a super::WindowsJob,
        ) -> io::Result<Attributes<'a>> {
            Attributes::new(Some(self), stdio, job)
        }
    }

    impl Drop for Profile {
        fn drop(&mut self) {
            // The eventual launcher must terminate and reap all contained
            // processes before dropping the profile.
            unsafe {
                FreeSid(self.sid);
                if !self.cleanup_safe {
                    eprintln!("Loors: AppContainer profile retained because process termination was not verified");
                } else {
                    // Persist verified inactivity before attempting deletion.
                    // If deletion fails, startup can retry while holding the lease.
                    let _ = self.lease.mark(true);
                    let hr = DeleteAppContainerProfile(self.name.as_ptr());
                    if hr >= 0 || hr as u32 == 0x80070490 {
                        let _ = self.lease.remove();
                    } else {
                        eprintln!("Loors: AppContainer profile cleanup failed");
                    }
                }
            }
        }
    }

    pub(super) struct Attributes<'a> {
        // Aligned allocation and boxed capabilities remain stable for the
        // entire lifetime of the native attribute list.
        storage: Vec<usize>,
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
        _capabilities: Option<Box<SECURITY_CAPABILITIES>>,
        _profile: Option<&'a Profile>,
        _stdio: &'a ChildStdio,
        _job: &'a super::WindowsJob,
        handles: Box<[HANDLE; 3]>,
        jobs: Box<[HANDLE; 1]>,
    }

    impl<'a> Attributes<'a> {
        fn new(
            profile: Option<&'a Profile>,
            stdio: &'a ChildStdio,
            job: &'a super::WindowsJob,
        ) -> io::Result<Self> {
            let count = if profile.is_some() { 3 } else { 2 };
            let mut bytes = 0usize;
            unsafe {
                InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
            }
            if bytes == 0 || bytes > 64 * 1024 {
                return Err(io::Error::other(
                    "Invalid AppContainer attribute allocation size",
                ));
            }
            let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
            let list: LPPROC_THREAD_ATTRIBUTE_LIST = storage.as_mut_ptr().cast();
            if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut bytes) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let capabilities = profile.map(|profile| {
                Box::new(SECURITY_CAPABILITIES {
                    AppContainerSid: profile.sid,
                    Capabilities: null_mut(),
                    CapabilityCount: 0,
                    Reserved: 0,
                })
            });
            let attributes = Self {
                storage,
                list,
                _capabilities: capabilities,
                _profile: profile,
                _stdio: stdio,
                _job: job,
                handles: Box::new(stdio.handles()),
                jobs: Box::new([job.0.as_raw_handle()]),
            };
            if let Some(capabilities) = &attributes._capabilities {
                let ok = unsafe {
                    UpdateProcThreadAttribute(
                        attributes.list,
                        0,
                        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                        (&**capabilities as *const SECURITY_CAPABILITIES).cast(),
                        std::mem::size_of::<SECURITY_CAPABILITIES>(),
                        null_mut(),
                        null(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    attributes.list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    attributes.handles.as_ptr().cast(),
                    std::mem::size_of::<[HANDLE; 3]>(),
                    null_mut(),
                    null(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            // ProcThreadAttributeValue(13, FALSE, TRUE, FALSE) from the SDK:
            // JOB_LIST associates the process with the job during creation.
            // No fallback to a post-creation assignment on older systems.
            const PROC_THREAD_ATTRIBUTE_JOB_LIST: usize = 0x0002_000d;
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    attributes.list,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST,
                    attributes.jobs.as_ptr().cast(),
                    std::mem::size_of::<[HANDLE; 1]>(),
                    null_mut(),
                    null(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(attributes)
        }

        pub(super) fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            self.list
        }
    }

    impl Drop for Attributes<'_> {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.list);
            }
        }
    }

    // Call on a suspended child before permitting the primary thread to run.
    fn verify_appcontainer_token(process: &OwnedHandle, profile: &Profile) -> io::Result<()> {
        let mut raw: HANDLE = null_mut();
        if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if raw.is_null() {
            return Err(io::Error::other("Missing process token"));
        }
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut enabled = 0u32;
        let mut returned = 0u32;
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenIsAppContainer,
                (&mut enabled as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
                &mut returned,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if enabled != 1 || returned != std::mem::size_of::<u32>() as u32 {
            return Err(io::Error::other(
                "Process is not running under an AppContainer token",
            ));
        }
        let mut bytes = 0u32;
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenAppContainerSid,
                null_mut(),
                0,
                &mut bytes,
            );
        }
        if bytes < std::mem::size_of::<TOKEN_APPCONTAINER_INFORMATION>() as u32 || bytes > 65536 {
            return Err(io::Error::other("Invalid AppContainer SID buffer size"));
        }
        let mut storage = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenAppContainerSid,
                storage.as_mut_ptr().cast(),
                bytes,
                &mut returned,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let info = unsafe { &*storage.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
        if info.TokenAppContainer.is_null()
            || unsafe { EqualSid(info.TokenAppContainer, profile.sid) } == 0
        {
            return Err(io::Error::other("Unexpected AppContainer identity"));
        }
        Ok(())
    }

    // All pipe ends start non-inheritable. Mark the three child ends only
    // at the launch boundary, never while preparing the pipes.
    fn pipe_pair() -> io::Result<(OwnedHandle, OwnedHandle)> {
        use windows_sys::Win32::System::Pipes::CreatePipe;
        let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
        if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedHandle::from_raw_handle(read) };
        let write = unsafe { OwnedHandle::from_raw_handle(write) };
        Ok((read, write))
    }

    struct ChildStdio {
        stdin: OwnedHandle,
        stdout: OwnedHandle,
        stderr: OwnedHandle,
    }

    impl ChildStdio {
        fn create() -> io::Result<(Self, CapturedStdio)> {
            let (stdin, stdin_writer) = pipe_pair()?;
            // No input: the child observes EOF immediately.
            drop(stdin_writer);
            Self::with_stdin(stdin)
        }

        fn with_stdin(stdin: OwnedHandle) -> io::Result<(Self, CapturedStdio)> {
            let (stdout_reader, stdout) = pipe_pair()?;
            let (stderr_reader, stderr) = pipe_pair()?;
            Ok((
                Self {
                    stdin,
                    stdout,
                    stderr,
                },
                CapturedStdio {
                    stdout: OutputPipe::new(stdout_reader),
                    stderr: OutputPipe::new(stderr_reader),
                },
            ))
        }

        fn handles(&self) -> [HANDLE; 3] {
            [
                self.stdin.as_raw_handle(),
                self.stdout.as_raw_handle(),
                self.stderr.as_raw_handle(),
            ]
        }

        // Consume the child ends so they are closed even when marking or
        // CreateProcessW fails. Callers cannot retain an inheritable pipe.
        fn with_inheritance<T>(self, launch: impl FnOnce(&Self) -> io::Result<T>) -> io::Result<T> {
            use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
            // Serializes only this backend, not Rust std, WebView or other
            // libraries. A dedicated launcher is still required before
            // enabling this backend in a multithreaded production process.
            static LAUNCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = LAUNCH_LOCK
                .lock()
                .map_err(|_| io::Error::other("AppContainer launch lock poisoned"))?;
            let child = self;
            let result = (|| {
                for handle in child.handles() {
                    if unsafe {
                        SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
                    } == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                }
                launch(&child)
            })();
            // Close every child end before releasing the launch lock, on
            // both success and ordinary error. Parent ends stay private.
            drop(child);
            result
        }
    }

    const CAPTURE_LIMIT: usize = 64 * 1024;

    struct OutputPipe {
        reader: std::fs::File,
        bytes: Vec<u8>,
        truncated: bool,
        closed: bool,
    }

    impl OutputPipe {
        fn new(handle: OwnedHandle) -> Self {
            Self {
                reader: std::fs::File::from(handle),
                bytes: Vec::new(),
                truncated: false,
                closed: false,
            }
        }

        // Only read bytes already available. One consumer owns each pipe,
        // so a hostile child cannot block us by withholding further output.
        fn drain_chunk(&mut self) -> io::Result<bool> {
            self.drain_with_limit(CAPTURE_LIMIT)
        }

        fn drain_with_limit(&mut self, limit: usize) -> io::Result<bool> {
            use std::io::Read;
            use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA};
            use windows_sys::Win32::System::Pipes::PeekNamedPipe;
            if self.closed {
                return Ok(false);
            }
            let mut available = 0u32;
            if unsafe {
                PeekNamedPipe(
                    self.reader.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                let error = io::Error::last_os_error();
                if matches!(error.raw_os_error(), Some(code) if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_NO_DATA as i32)
                {
                    self.closed = true;
                    return Ok(false);
                }
                return Err(error);
            }
            if available == 0 {
                return Ok(false);
            }
            let mut buffer = [0u8; 8192];
            let count = (available as usize).min(buffer.len());
            let count = self.reader.read(&mut buffer[..count])?;
            if count == 0 {
                self.closed = true;
                return Ok(false);
            }
            let keep = count.min(limit.saturating_sub(self.bytes.len()));
            self.bytes.extend_from_slice(&buffer[..keep]);
            self.truncated |= keep < count;
            Ok(true)
        }
    }

    struct CapturedStdio {
        stdout: OutputPipe,
        stderr: OutputPipe,
    }

    pub(super) struct CapturedOutput {
        pub(super) exit_code: u32,
        pub(super) stdout: Vec<u8>,
        pub(super) stderr: Vec<u8>,
        pub(super) stdout_truncated: bool,
        pub(super) stderr_truncated: bool,
    }

    // The supervisor is trusted desktop code, not an AppContainer. It
    // receives only fixed diagnostic arguments and the allowlisted environment.
    const FIXED_BROKER_COMMAND_LINE: &str =
        r#"loors --appcontainer-broker "{\"version\":1,\"operation\":\"self_test\"}""#;

    fn broker_environment() -> io::Result<Vec<u16>> {
        broker_environment_from(|key| std::env::var_os(key))
    }

    fn broker_environment_from(
        mut get: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> io::Result<Vec<u16>> {
        use std::os::windows::ffi::OsStrExt;
        // Windows environment blocks require case-insensitive sorted names.
        let mut block = Vec::new();
        for key in [
            "APPDATA",
            "LOCALAPPDATA",
            "LOORS_WINDOWS_JOB_CPU_PERCENT",
            "LOORS_WINDOWS_JOB_MEMORY_MIB",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "WINDIR",
        ] {
            if let Some(value) = get(key) {
                let value: Vec<u16> = value.encode_wide().collect();
                if value.contains(&0) {
                    return Err(io::Error::other("Invalid broker environment"));
                }
                block.extend(key.encode_utf16());
                block.push(b'=' as u16);
                block.extend(value);
                block.push(0);
                if block.len() >= 32767 {
                    return Err(io::Error::other("Oversized broker environment"));
                }
            }
        }
        if block.is_empty() {
            block.push(0);
        }
        block.push(0);
        Ok(block)
    }

    // The diagnostic's transport never makes a desktop handle inheritable.
    // The broker connects after startup, before executing the fixed test.
    fn diagnostic_pipe_name(nonce: &str) -> io::Result<Vec<u16>> {
        if nonce.len() != 32
            || !nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(io::Error::other("Invalid diagnostic pipe identity"));
        }
        Ok(format!(r"\\.\pipe\loors-diagnostic-{nonce}")
            .encode_utf16()
            .chain(Some(0))
            .collect())
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetNamedPipeClientProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
        fn GetNamedPipeServerProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
    }

    // Fixed-size binary request: magic, protocol version, operation, reserved.
    // No serialized paths, command lines or caller-supplied executable names.
    const REQUEST_BYTES: usize = 8;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum BrokerOperation {
        SelfTest,
        StagedReadTest,
        TransferReadTest,
        VerifySnapshot,
        ExecuteSnapshot,
        ExecuteAndPropose,
        ExecuteLifecycle,
    }

    impl BrokerOperation {
        fn frame(self) -> [u8; REQUEST_BYTES] {
            [
                b'L',
                b'O',
                b'O',
                b'R',
                1,
                match self {
                    Self::SelfTest => 1,
                    Self::StagedReadTest => 2,
                    Self::TransferReadTest => 3,
                    Self::VerifySnapshot => 4,
                    Self::ExecuteSnapshot => 5,
                    Self::ExecuteAndPropose => 6,
                    Self::ExecuteLifecycle => 7,
                },
                0,
                0,
            ]
        }

        fn parse(frame: [u8; REQUEST_BYTES]) -> io::Result<Self> {
            match frame {
                [b'L', b'O', b'O', b'R', 1, 1, 0, 0] => Ok(Self::SelfTest),
                [b'L', b'O', b'O', b'R', 1, 2, 0, 0] => Ok(Self::StagedReadTest),
                [b'L', b'O', b'O', b'R', 1, 3, 0, 0] => Ok(Self::TransferReadTest),
                [b'L', b'O', b'O', b'R', 1, 4, 0, 0] => Ok(Self::VerifySnapshot),
                [b'L', b'O', b'O', b'R', 1, 5, 0, 0] => Ok(Self::ExecuteSnapshot),
                [b'L', b'O', b'O', b'R', 1, 6, 0, 0] => Ok(Self::ExecuteAndPropose),
                [b'L', b'O', b'O', b'R', 1, 7, 0, 0] => Ok(Self::ExecuteLifecycle),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Unknown broker request",
                )),
            }
        }

        fn requires_manifest(self) -> bool {
            matches!(
                self,
                Self::TransferReadTest
                    | Self::VerifySnapshot
                    | Self::ExecuteSnapshot
                    | Self::ExecuteAndPropose
                    | Self::ExecuteLifecycle
            )
        }

        fn requires_script(self) -> bool {
            matches!(
                self,
                Self::ExecuteSnapshot | Self::ExecuteAndPropose | Self::ExecuteLifecycle
            )
        }

        fn run(self) -> io::Result<()> {
            match self {
                Self::SelfTest => super::windows_appcontainer_self_test(),
                Self::StagedReadTest => staged_read_test(),
                Self::TransferReadTest
                | Self::VerifySnapshot
                | Self::ExecuteSnapshot
                | Self::ExecuteAndPropose
                | Self::ExecuteLifecycle => Err(io::Error::other("Missing transferred manifest")),
            }
        }
    }

    fn staged_read_test() -> io::Result<()> {
        // The entire manifest is trusted, fixed data; no real user file is
        // read by the broker or made accessible to the isolated process.
        let files = [super::broker_workspace::ApprovedFile {
            relative: "fixture.txt",
            bytes: b"loors-staged-read-v1",
        }];
        staged_read_files(&files)
    }

    fn staged_read_files(files: &[super::broker_workspace::ApprovedFile<'_>]) -> io::Result<()> {
        let executable = native_powershell()?
            .parent()
            .and_then(|path| path.parent())
            .and_then(|path| path.parent())
            .ok_or_else(|| io::Error::other("Missing system directory"))?
            .join("cmd.exe");
        let child = ContainedProcess::launch_with_staged_files(
            &executable,
            "cmd.exe /d /c type fixture.txt",
            files,
        )?;
        let output = child.capture(std::time::Duration::from_secs(15))?;
        if output.exit_code != 0
            || output.stdout_truncated
            || output.stderr_truncated
            || output.stdout != b"loors-staged-read-v1"
            || !output.stderr.is_empty()
        {
            return Err(io::Error::other("Staged read diagnostic failed"));
        }
        Ok(())
    }

    // Broker-side verification only: no project content is executed.
    fn verify_staged_snapshot(
        snapshot: &super::broker_workspace::ApprovedSnapshot,
    ) -> io::Result<()> {
        let files = snapshot.files();
        if files.is_empty() {
            return Err(io::Error::other("Empty approved snapshot"));
        }
        let profile = Profile::create()?;
        let root = profile.private_workspace()?;
        super::broker_workspace::stage(&root, &files)?;
        let names: Vec<_> = files.iter().map(|file| file.relative).collect();
        let reread = super::broker_workspace::read_verified_root(&root.canonicalize()?, &names)?;
        let actual = reread.files();
        if actual.len() != files.len()
            || actual
                .iter()
                .zip(&files)
                .any(|(a, b)| a.relative != b.relative || a.bytes != b.bytes)
        {
            return Err(io::Error::other("Private workspace verification failed"));
        }
        Ok(())
    }

    const MAX_SCRIPT_BYTES: usize = 8192;
    const MAX_EXEC_REPLY: usize = 20 + 2 * CAPTURE_LIMIT;
    const MAX_PROPOSAL_REPLY: usize = MAX_EXEC_REPLY + 4 + super::broker_workspace::MAX_WIRE_BYTES;
    const MAX_LIFECYCLE_REPLY: usize =
        MAX_EXEC_REPLY + 4 + super::broker_workspace::MAX_LIFECYCLE_BYTES;

    pub(super) fn isolated_script_line(script: &str) -> io::Result<String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if script.trim().is_empty() || script.len() > MAX_SCRIPT_BYTES || script.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid isolated script",
            ));
        }
        let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        Ok(format!(
            "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
            STANDARD.encode(bytes)
        ))
    }

    fn execute_snapshot(
        snapshot: &super::broker_workspace::ApprovedSnapshot,
        script: &str,
    ) -> io::Result<CapturedOutput> {
        let files = snapshot.files();
        if files.is_empty() {
            return Err(io::Error::other("Empty execution snapshot"));
        }
        let line = isolated_script_line(script)?;
        // Never run the script in the trusted broker or a host shell.
        // ContainedProcess verifies the AppContainer token and job membership
        // before resuming the child and supplies an empty environment.
        ContainedProcess::launch_with_staged_files(&native_powershell()?, &line, &files)?
            .capture(std::time::Duration::from_secs(15))
    }

    fn encode_execution_reply(output: &CapturedOutput) -> io::Result<Vec<u8>> {
        if output.stdout.len() > CAPTURE_LIMIT || output.stderr.len() > CAPTURE_LIMIT {
            return Err(io::Error::other("Execution reply exceeds capture limit"));
        }
        let flags = u8::from(output.stdout_truncated) | (u8::from(output.stderr_truncated) << 1);
        let mut reply = vec![b'L', b'O', b'R', b'X', 1, flags, 0, 0];
        reply.extend_from_slice(&output.exit_code.to_le_bytes());
        reply.extend_from_slice(&(output.stdout.len() as u32).to_le_bytes());
        reply.extend_from_slice(&(output.stderr.len() as u32).to_le_bytes());
        reply.extend_from_slice(&output.stdout);
        reply.extend_from_slice(&output.stderr);
        Ok(reply)
    }

    fn execute_and_propose(
        snapshot: &super::broker_workspace::ApprovedSnapshot,
        script: &str,
    ) -> io::Result<Vec<u8>> {
        let files = snapshot.files();
        if files.is_empty() {
            return Err(io::Error::other("Empty execution snapshot"));
        }
        let line = isolated_script_line(script)?;
        let (output, proposals) =
            ContainedProcess::launch_with_staged_files(&native_powershell()?, &line, &files)?
                .capture_with_proposals(std::time::Duration::from_secs(15), snapshot)?;
        let changed: Vec<_> = proposals
            .iter()
            .map(|p| super::broker_workspace::ApprovedFile {
                relative: &p.relative,
                bytes: &p.replacement,
            })
            .collect();
        let wire = super::broker_workspace::encode_wire(&changed)?;
        let mut reply = encode_execution_reply(&output)?;
        reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
        reply.extend_from_slice(&wire);
        Ok(reply)
    }

    fn execute_lifecycle(
        snapshot: &super::broker_workspace::LifecycleSnapshot,
        script: &str,
    ) -> io::Result<Vec<u8>> {
        if snapshot.paths().is_empty() {
            return Err(io::Error::other("Empty lifecycle snapshot"));
        }
        let line = isolated_script_line(script)?;
        let (output, after) =
            ContainedProcess::launch_with_lifecycle(&native_powershell()?, &line, snapshot)?
                .capture_lifecycle_snapshot(std::time::Duration::from_secs(15), snapshot)?;
        let wire = after.encode()?;
        let mut reply = encode_execution_reply(&output)?;
        reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
        reply.extend_from_slice(&wire);
        Ok(reply)
    }

    enum BrokerReply {
        Lifecycle(
            super::AppContainerCommandResult,
            Vec<super::broker_workspace::LifecycleChange>,
        ),
        Diagnostic(bool),
        Execution(super::AppContainerCommandResult),
        Proposals(
            super::AppContainerCommandResult,
            Vec<super::broker_workspace::ProposedReplacement>,
        ),
    }

    // Proposal and lifecycle replies share one bounded execution frame
    // followed by exactly one length-prefixed manifest. Validate the
    // envelope once, before interpreting either manifest format.
    fn decode_change_envelope(
        reply: &[u8],
        max_manifest: usize,
    ) -> io::Result<(super::AppContainerCommandResult, &[u8])> {
        let invalid =
            || io::Error::new(io::ErrorKind::InvalidData, "Invalid broker change response");
        let maximum = MAX_EXEC_REPLY
            .checked_add(4)
            .and_then(|n| n.checked_add(max_manifest))
            .ok_or_else(invalid)?;
        if reply.len() < 24 || reply.len() > maximum {
            return Err(invalid());
        }
        let out = u32::from_le_bytes(reply[12..16].try_into().map_err(|_| invalid())?) as usize;
        let err = u32::from_le_bytes(reply[16..20].try_into().map_err(|_| invalid())?) as usize;
        if out > CAPTURE_LIMIT || err > CAPTURE_LIMIT {
            return Err(invalid());
        }
        let end = 20 + out + err;
        if reply.len() < end + 4 {
            return Err(invalid());
        }
        let BrokerReply::Execution(output) =
            decode_broker_reply(BrokerOperation::ExecuteSnapshot, &reply[..end])?
        else {
            return Err(invalid());
        };
        if output.exit_code != 0 {
            return Err(invalid());
        }
        let length =
            u32::from_le_bytes(reply[end..end + 4].try_into().map_err(|_| invalid())?) as usize;
        if length == 0 || length > max_manifest || reply.len() - end - 4 != length {
            return Err(invalid());
        }
        Ok((output, &reply[end + 4..]))
    }

    fn decode_supervised_reply(
        operation: BrokerOperation,
        reply: &[u8],
        original: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
    ) -> io::Result<BrokerReply> {
        if operation != BrokerOperation::ExecuteAndPropose
            || reply == b"{\"version\":1,\"ok\":false}\n"
        {
            return decode_broker_reply(operation, reply);
        }
        let (output, manifest) =
            decode_change_envelope(reply, super::broker_workspace::MAX_WIRE_BYTES)?;
        let original = original.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Missing original manifest")
        })?;
        let proposals = super::broker_workspace::proposals_from_wire(original, manifest)?;
        Ok(BrokerReply::Proposals(output, proposals))
    }

    fn decode_lifecycle_reply(
        original: &super::broker_workspace::LifecycleSnapshot,
        reply: &[u8],
    ) -> io::Result<BrokerReply> {
        if reply == b"{\"version\":1,\"ok\":false}\n" {
            return Ok(BrokerReply::Diagnostic(false));
        }
        let (output, manifest) =
            decode_change_envelope(reply, super::broker_workspace::MAX_LIFECYCLE_BYTES)?;
        let after = super::broker_workspace::LifecycleSnapshot::decode(manifest)?;
        Ok(BrokerReply::Lifecycle(output, original.changes(after)?))
    }

    fn validate_broker_exit(code: u32, reply: Option<BrokerReply>) -> io::Result<BrokerReply> {
        match (code, reply) {
            (0, Some(reply @ BrokerReply::Diagnostic(true)))
            | (0, Some(reply @ BrokerReply::Execution(_)))
            | (0, Some(reply @ BrokerReply::Proposals(_, _)))
            | (0, Some(reply @ BrokerReply::Lifecycle(_, _))) => Ok(reply),
            (1, Some(BrokerReply::Diagnostic(false))) => {
                Err(io::Error::other("AppContainer broker operation failed"))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Broker exit status does not match reply",
            )),
        }
    }

    fn decode_broker_reply(operation: BrokerOperation, reply: &[u8]) -> io::Result<BrokerReply> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid broker response");
        if reply == b"{\"version\":1,\"ok\":false}\n" {
            return Ok(BrokerReply::Diagnostic(false));
        }
        if operation != BrokerOperation::ExecuteSnapshot {
            return if reply == b"{\"version\":1,\"ok\":true}\n" {
                Ok(BrokerReply::Diagnostic(true))
            } else {
                Err(invalid())
            };
        }
        if reply.len() < 20
            || reply.len() > MAX_EXEC_REPLY
            || &reply[..5] != b"LORX\x01"
            || reply[5] & !3 != 0
            || reply[6..8] != [0, 0]
        {
            return Err(invalid());
        }
        let code = u32::from_le_bytes(reply[8..12].try_into().map_err(|_| invalid())?);
        let out = u32::from_le_bytes(reply[12..16].try_into().map_err(|_| invalid())?) as usize;
        let err = u32::from_le_bytes(reply[16..20].try_into().map_err(|_| invalid())?) as usize;
        if out > CAPTURE_LIMIT || err > CAPTURE_LIMIT || 20 + out + err != reply.len() {
            return Err(invalid());
        }
        Ok(BrokerReply::Execution(super::AppContainerCommandResult {
            exit_code: code,
            stdout: reply[20..20 + out].to_vec(),
            stderr: reply[20 + out..].to_vec(),
            stdout_truncated: reply[5] & 1 != 0,
            stderr_truncated: reply[5] & 2 != 0,
        }))
    }

    pub(super) fn run_pipe_diagnostic(nonce: &str, parent_pid: u32) -> i32 {
        use std::io::{Read, Write};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
        let Ok(name) = diagnostic_pipe_name(nonce) else {
            return 2;
        };
        if parent_pid == 0 {
            return 2;
        }
        // GENERIC_READ | GENERIC_WRITE, SECURITY_SQOS_PRESENT |
        // SECURITY_IDENTIFICATION: the server cannot impersonate this client.
        let raw = unsafe {
            CreateFileW(
                name.as_ptr(),
                0xc0000000,
                0,
                null(),
                OPEN_EXISTING,
                0x00110000,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return 1;
        }
        let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut server_pid = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server_pid) } == 0
            || server_pid != parent_pid
        {
            return 1;
        }
        let mut pipe = std::fs::File::from(pipe);
        let mut request = [0u8; REQUEST_BYTES];
        if pipe.read_exact(&mut request).is_err() {
            return 2;
        }
        let Ok(operation) = BrokerOperation::parse(request) else {
            return 2;
        };
        let result: io::Result<Vec<u8>> = if operation == BrokerOperation::ExecuteLifecycle {
            (|| {
                let mut length = [0u8; 4];
                pipe.read_exact(&mut length)?;
                let length = u32::from_le_bytes(length) as usize;
                if length > super::broker_workspace::MAX_LIFECYCLE_BYTES {
                    return Err(io::Error::other("Oversized lifecycle manifest"));
                }
                let mut manifest = vec![0u8; length];
                pipe.read_exact(&mut manifest)?;
                let snapshot = super::broker_workspace::LifecycleSnapshot::decode(&manifest)?;
                let mut size = [0u8; 4];
                pipe.read_exact(&mut size)?;
                let size = u32::from_le_bytes(size) as usize;
                if size == 0 || size > MAX_SCRIPT_BYTES {
                    return Err(io::Error::other("Invalid script length"));
                }
                let mut script = vec![0u8; size];
                pipe.read_exact(&mut script)?;
                let script = std::str::from_utf8(&script)
                    .map_err(|_| io::Error::other("Invalid script encoding"))?;
                execute_lifecycle(&snapshot, script)
            })()
        } else if operation.requires_manifest() {
            let mut length = [0u8; 4];
            if pipe.read_exact(&mut length).is_err() {
                return 2;
            }
            let length = u32::from_le_bytes(length) as usize;
            if length > super::broker_workspace::MAX_WIRE_BYTES {
                return 2;
            }
            let mut manifest = vec![0u8; length];
            if pipe.read_exact(&mut manifest).is_err() {
                return 2;
            }
            super::broker_workspace::decode_wire(&manifest).and_then(|snapshot| {
                if operation.requires_script() {
                    let mut size = [0u8; 4];
                    pipe.read_exact(&mut size)?;
                    let size = u32::from_le_bytes(size) as usize;
                    if size == 0 || size > MAX_SCRIPT_BYTES {
                        return Err(io::Error::other("Invalid execution script length"));
                    }
                    let mut script = vec![0u8; size];
                    pipe.read_exact(&mut script)?;
                    let script = std::str::from_utf8(&script)
                        .map_err(|_| io::Error::other("Invalid execution script encoding"))?;
                    return if operation == BrokerOperation::ExecuteAndPropose {
                        execute_and_propose(&snapshot, script)
                    } else {
                        execute_snapshot(&snapshot, script)
                            .and_then(|output| encode_execution_reply(&output))
                    };
                }
                if operation == BrokerOperation::VerifySnapshot {
                    return verify_staged_snapshot(&snapshot)
                        .map(|_| b"{\"version\":1,\"ok\":true}\n".to_vec());
                }
                // The original transport test remains fixture-only.
                let files = snapshot.files();
                if files.len() != 1
                    || files[0].relative != "fixture.txt"
                    || files[0].bytes != b"loors-staged-read-v1"
                {
                    return Err(io::Error::other("Unexpected transfer test fixture"));
                }
                staged_read_files(&files).map(|_| b"{\"version\":1,\"ok\":true}\n".to_vec())
            })
        } else {
            operation
                .run()
                .map(|_| b"{\"version\":1,\"ok\":true}\n".to_vec())
        };
        let (status, response) = match result {
            Ok(response) => (0, response),
            Err(_) => (1, b"{\"version\":1,\"ok\":false}\n".to_vec()),
        };
        // Length-prefix all responses, including diagnostics; binary stdout
        // and stderr may contain newlines, NULs or arbitrary byte values.
        if pipe
            .write_all(&(response.len() as u32).to_le_bytes())
            .and_then(|_| pipe.write_all(&response))
            .is_err()
        {
            return 1;
        }
        // Keep the connection alive until the supervisor has verified our PID
        // and consumed the frame. The supervisor's job enforces its deadline.
        let mut ack = [0u8; 1];
        if pipe.read_exact(&mut ack).is_err() || ack != [0x06] {
            return 1;
        }
        status
    }

    fn launch_pipe_broker(
        nonce: &str,
    ) -> io::Result<(super::WindowsJob, OwnedHandle, OwnedHandle)> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
        };
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Pipes::{
            CreateNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_TYPE_BYTE,
        };
        use windows_sys::Win32::System::Threading::{
            CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            STARTUPINFOEXW,
        };
        let name = diagnostic_pipe_name(nonce)?;
        let raw = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                65536,
                0,
                null(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
        let executable = std::env::current_exe()?;
        let directory = executable
            .parent()
            .ok_or_else(|| io::Error::other("Missing executable directory"))?;
        if !executable.is_absolute() || !executable.is_file() || !directory.is_dir() {
            return Err(io::Error::other("Invalid broker executable"));
        }
        let app: Vec<u16> = executable
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let cwd: Vec<u16> = directory.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut line: Vec<u16> = format!(
            "loors --appcontainer-broker-pipe {nonce} {}",
            std::process::id()
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        let environment = broker_environment()?;
        let job = super::WindowsJob::new_broker_supervisor()?;
        // No handle-list attribute at all. The only process attribute is
        // JOB_LIST; bInheritHandles is false for the bootstrap.
        struct JobAttribute {
            _storage: Vec<usize>,
            list: LPPROC_THREAD_ATTRIBUTE_LIST,
        }
        impl Drop for JobAttribute {
            fn drop(&mut self) {
                unsafe {
                    DeleteProcThreadAttributeList(self.list);
                }
            }
        }
        let mut bytes = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        }
        if bytes == 0 || bytes > 64 * 1024 {
            return Err(io::Error::other("Invalid broker attribute size"));
        }
        let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let attrs = JobAttribute {
            _storage: storage,
            list,
        };
        let jobs = [job.0.as_raw_handle()];
        if unsafe {
            UpdateProcThreadAttribute(
                attrs.list,
                0,
                0x0002_000d,
                jobs.as_ptr().cast(),
                std::mem::size_of_val(&jobs),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attrs.list;
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            CreateProcessW(
                app.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED
                    | CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
        let mut member = 0;
        if unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) }
            == 0
            || member == 0
            || unsafe { ResumeThread(thread.as_raw_handle()) } != 1
        {
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
            return Err(io::Error::other("Unverified diagnostic broker launch"));
        }
        Ok((job, process, pipe))
    }

    fn launch_job_process(
        executable: &std::path::Path,
        directory: &std::path::Path,
        command: Vec<u16>,
        environment: Vec<u16>,
        job: super::WindowsJob,
    ) -> io::Result<(super::WindowsJob, OwnedHandle, CapturedStdio)> {
        let (stdio, capture) = ChildStdio::create()?;
        launch_job_process_with_stdio(
            executable,
            directory,
            command,
            environment,
            job,
            stdio,
            capture,
        )
    }

    fn launch_job_process_with_stdio(
        executable: &std::path::Path,
        directory: &std::path::Path,
        mut command: Vec<u16>,
        environment: Vec<u16>,
        job: super::WindowsJob,
        child_stdio: ChildStdio,
        capture: CapturedStdio,
    ) -> io::Result<(super::WindowsJob, OwnedHandle, CapturedStdio)> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::{
            CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        };
        if !executable.is_absolute()
            || !executable.is_file()
            || !directory.is_absolute()
            || !directory.is_dir()
            || command.len() > 32767
            || command.last() != Some(&0)
            || command[..command.len().saturating_sub(1)].contains(&0)
        {
            return Err(io::Error::other("Invalid native job launch"));
        }
        fn wide(value: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
            let mut result: Vec<u16> = value.encode_wide().collect();
            if result.contains(&0) || result.len() >= 32767 {
                return Err(io::Error::other("Invalid broker launch string"));
            }
            result.push(0);
            Ok(result)
        }
        let app = wide(executable.as_os_str())?;
        let cwd = wide(directory.as_os_str())?;
        let (process, thread) = child_stdio.with_inheritance(|stdio| {
            let attrs = Attributes::new(None, stdio, &job)?;
            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attrs.as_ptr();
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = stdio.stdin.as_raw_handle();
            startup.StartupInfo.hStdOutput = stdio.stdout.as_raw_handle();
            startup.StartupInfo.hStdError = stdio.stderr.as_raw_handle();
            let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                CreateProcessW(
                    app.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_SUSPENDED
                        | CREATE_NO_WINDOW
                        | CREATE_UNICODE_ENVIRONMENT
                        | EXTENDED_STARTUPINFO_PRESENT,
                    environment.as_ptr().cast(),
                    cwd.as_ptr(),
                    &startup.StartupInfo,
                    &mut info,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(unsafe {
                (
                    OwnedHandle::from_raw_handle(info.hProcess),
                    OwnedHandle::from_raw_handle(info.hThread),
                )
            })
        })?;
        let mut member = 0;
        let verified =
            unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) };
        if verified == 0 || member == 0 {
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
            return Err(io::Error::other("Process missing verified job membership"));
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
            return Err(io::Error::other(
                "Unexpected native process suspension state",
            ));
        }
        Ok((job, process, capture))
    }

    pub(super) async fn supervise_fixed_broker(
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<()> {
        supervise_broker_operation(BrokerOperation::SelfTest, None, None, cancelled)
            .await
            .map(|_| ())
    }

    #[allow(dead_code)]
    pub(super) async fn supervise_staged_read(
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<()> {
        supervise_broker_operation(BrokerOperation::StagedReadTest, None, None, cancelled)
            .await
            .map(|_| ())
    }

    #[allow(dead_code)]
    pub(super) async fn supervise_transfer_read(
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<()> {
        let files = [super::broker_workspace::ApprovedFile {
            relative: "fixture.txt",
            bytes: b"loors-staged-read-v1",
        }];
        supervise_broker_operation(
            BrokerOperation::TransferReadTest,
            Some(&files),
            None,
            cancelled,
        )
        .await
        .map(|_| ())
    }

    pub(super) async fn supervise_approved_snapshot(
        snapshot: &super::broker_workspace::ApprovedSnapshot,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<()> {
        let files = snapshot.files();
        supervise_broker_operation(
            BrokerOperation::VerifySnapshot,
            Some(&files),
            None,
            cancelled,
        )
        .await
        .map(|_| ())
    }

    pub(super) async fn supervise_snapshot_execution(
        snapshot: &super::broker_workspace::ApprovedSnapshot,
        script: &str,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<super::AppContainerCommandResult> {
        let files = snapshot.files();
        match supervise_broker_operation(
            BrokerOperation::ExecuteSnapshot,
            Some(&files),
            Some(script),
            cancelled,
        )
        .await?
        {
            BrokerReply::Execution(output) => Ok(output),
            _ => Err(io::Error::other("Missing isolated execution result")),
        }
    }

    pub(super) async fn supervise_snapshot_proposals(
        snapshot: &super::broker_workspace::ApprovedSnapshot,
        script: &str,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<(
        super::AppContainerCommandResult,
        Vec<super::broker_workspace::ProposedReplacement>,
    )> {
        let files = snapshot.files();
        match supervise_broker_operation(
            BrokerOperation::ExecuteAndPropose,
            Some(&files),
            Some(script),
            cancelled,
        )
        .await?
        {
            BrokerReply::Proposals(output, proposals) => Ok((output, proposals)),
            _ => Err(io::Error::other("Missing isolated proposals")),
        }
    }

    fn broker_request(
        operation: BrokerOperation,
        files: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
    ) -> io::Result<Vec<u8>> {
        broker_request_with_script(operation, files, None)
    }

    fn broker_request_with_script(
        operation: BrokerOperation,
        files: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
        script: Option<&str>,
    ) -> io::Result<Vec<u8>> {
        if operation == BrokerOperation::ExecuteLifecycle {
            return Err(io::Error::other(
                "Lifecycle requires its own manifest format",
            ));
        }
        if operation.requires_script() != script.is_some() {
            return Err(io::Error::other("Script does not match broker operation"));
        }
        if let Some(script) = script {
            isolated_script_line(script)?;
        }
        if operation.requires_manifest() != files.is_some() {
            return Err(io::Error::other("Broker manifest does not match operation"));
        }
        let mut request = operation.frame().to_vec();
        if let Some(files) = files {
            if files.is_empty() {
                return Err(io::Error::other("Empty broker manifest"));
            }
            let manifest = super::broker_workspace::encode_wire(files)?;
            request.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
            request.extend_from_slice(&manifest);
        }
        if let Some(script) = script {
            request.extend_from_slice(&(script.len() as u32).to_le_bytes());
            request.extend_from_slice(script.as_bytes());
        }
        Ok(request)
    }

    fn lifecycle_request(
        snapshot: &super::broker_workspace::LifecycleSnapshot,
        script: &str,
    ) -> io::Result<Vec<u8>> {
        isolated_script_line(script)?;
        if snapshot.paths().is_empty() {
            return Err(io::Error::other("Empty lifecycle manifest"));
        }
        let manifest = snapshot.encode()?;
        let mut request = BrokerOperation::ExecuteLifecycle.frame().to_vec();
        request.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
        request.extend_from_slice(&manifest);
        request.extend_from_slice(&(script.len() as u32).to_le_bytes());
        request.extend_from_slice(script.as_bytes());
        Ok(request)
    }

    pub(super) async fn supervise_lifecycle(
        snapshot: &super::broker_workspace::LifecycleSnapshot,
        script: &str,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<(
        super::AppContainerCommandResult,
        Vec<super::broker_workspace::LifecycleChange>,
    )> {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer broker cancelled",
            ));
        }
        let request = lifecycle_request(snapshot, script)?;
        match supervise_broker_request(request, MAX_LIFECYCLE_REPLY, cancelled, |reply| {
            decode_lifecycle_reply(snapshot, reply)
        })
        .await?
        {
            BrokerReply::Lifecycle(output, changes) => Ok((output, changes)),
            _ => Err(io::Error::other("Missing lifecycle result")),
        }
    }

    async fn supervise_broker_operation(
        operation: BrokerOperation,
        files: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
        script: Option<&str>,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> io::Result<BrokerReply> {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer broker cancelled",
            ));
        }
        let max_response = match operation {
            BrokerOperation::ExecuteSnapshot => MAX_EXEC_REPLY,
            BrokerOperation::ExecuteAndPropose => MAX_PROPOSAL_REPLY,
            _ => 256,
        };
        let request = broker_request_with_script(operation, files, script)?;
        supervise_broker_request(request, max_response, cancelled, |reply| {
            decode_supervised_reply(operation, reply, files)
        })
        .await
    }

    async fn supervise_broker_request(
        request: Vec<u8>,
        max_response: usize,
        cancelled: &std::sync::atomic::AtomicBool,
        decode: impl Fn(&[u8]) -> io::Result<BrokerReply>,
    ) -> io::Result<BrokerReply> {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING};
        use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, PeekNamedPipe};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessId};
        let start = Instant::now();
        if cancelled.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer broker cancelled",
            ));
        }
        // The request is already validated and serialized.
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("Cannot generate diagnostic pipe identity"))?;
        let (job, process, pipe) = launch_pipe_broker(&hex::encode(nonce))?;
        let expected_pid = unsafe { GetProcessId(process.as_raw_handle()) };
        if expected_pid == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut request_offset = 0usize;
        let mut connected = false;
        let mut acknowledged = false;
        let mut response = Vec::new();
        let mut decoded = None;
        // Both the pipe and job are non-inheritable. The broker owns its
        // independent client connection, not a handle inherited at launch.
        let result = loop {
            if cancelled.load(Ordering::Acquire) {
                break Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "AppContainer broker cancelled",
                ));
            }
            if start.elapsed() >= Duration::from_secs(30) {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AppContainer broker timed out",
                ));
            }
            if !connected {
                let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    match error.raw_os_error() {
                        Some(code) if code == ERROR_PIPE_LISTENING as i32 => {
                            if process_has_exited(&process, 0) {
                                break Err(io::Error::other("Broker exited before connecting"));
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                            continue;
                        }
                        Some(code) if code == ERROR_PIPE_CONNECTED as i32 => (),
                        _ => break Err(error),
                    }
                }
                let mut peer = 0;
                if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut peer) } == 0
                    || peer != expected_pid
                {
                    break Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Unverified diagnostic pipe peer",
                    ));
                }
                connected = true;
            }
            if request_offset < request.len() {
                let end = (request_offset + 16384).min(request.len());
                let mut written = 0u32;
                if unsafe {
                    WriteFile(
                        pipe.as_raw_handle(),
                        request[request_offset..end].as_ptr(),
                        (end - request_offset) as u32,
                        &mut written,
                        null_mut(),
                    )
                } == 0
                    || written as usize > end - request_offset
                {
                    break Err(io::Error::other("Broker request write failed"));
                }
                request_offset += written as usize;
                if process_has_exited(&process, 0) {
                    break Err(io::Error::other("Broker exited during request transfer"));
                }
                if written == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                } else {
                    tokio::task::yield_now().await;
                }
                continue;
            }
            let mut receiving_progress = false;
            if !acknowledged {
                let mut available = 0u32;
                if unsafe {
                    PeekNamedPipe(
                        pipe.as_raw_handle(),
                        null_mut(),
                        0,
                        null_mut(),
                        &mut available,
                        null_mut(),
                    )
                } == 0
                {
                    break Err(io::Error::last_os_error());
                }
                if available as usize > (max_response + 4).saturating_sub(response.len()) {
                    break Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Oversized broker frame",
                    ));
                }
                if available != 0 {
                    let mut buffer = [0u8; 8192];
                    let wanted = available.min(buffer.len() as u32);
                    let mut read = 0u32;
                    if unsafe {
                        ReadFile(
                            pipe.as_raw_handle(),
                            buffer.as_mut_ptr(),
                            wanted,
                            &mut read,
                            null_mut(),
                        )
                    } == 0
                    {
                        break Err(io::Error::last_os_error());
                    }
                    if read == 0 || read > wanted {
                        break Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Invalid broker pipe read",
                        ));
                    }
                    response.extend_from_slice(&buffer[..read as usize]);
                    receiving_progress = true;
                }
                let complete = if response.len() >= 4 {
                    let length = u32::from_le_bytes(response[..4].try_into().unwrap()) as usize;
                    if length == 0 || length > max_response || response.len() > length + 4 {
                        break Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Invalid broker frame length",
                        ));
                    }
                    response.len() == length + 4
                } else {
                    false
                };
                if complete {
                    decoded = match decode(&response[4..]) {
                        Ok(reply) => Some(reply),
                        Err(error) => break Err(error),
                    };
                    let mut written = 0u32;
                    if unsafe {
                        WriteFile(
                            pipe.as_raw_handle(),
                            [0x06u8].as_ptr(),
                            1,
                            &mut written,
                            null_mut(),
                        )
                    } == 0
                        || written != 1
                    {
                        break Err(io::Error::other("Diagnostic acknowledgement failed"));
                    }
                    acknowledged = true;
                }
            }
            if process_has_exited(&process, 0) {
                if !acknowledged {
                    break Err(io::Error::other("Broker exited without verified response"));
                }
                let mut code = 0u32;
                if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                    break Err(io::Error::last_os_error());
                }
                break validate_broker_exit(code, decoded.take());
            }
            if receiving_progress {
                tokio::task::yield_now().await;
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        // A successful primary exit is not proof that its descendants
        // are gone. Keep the outer job open while querying termination.
        // On cancellation of this future, kill-on-close remains the fallback.
        drop(pipe);
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            TerminateJobObject(job.0.as_raw_handle(), 1);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let drained = loop {
            match job_is_empty(&job) {
                Ok(true) if process_has_exited(&process, 0) => break true,
                Ok(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(25)).await
                }
                _ => break false,
            }
        };
        drop(job);
        if cancelled.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer broker cancelled",
            ));
        }
        if !drained {
            return Err(io::Error::other(
                "AppContainer broker job termination could not be verified",
            ));
        }
        result
    }

    // Only the shell_command builder (which explicitly clears the inherited
    // environment) may use this adapter. Generic Command does not expose
    // whether env_clear or raw_arg was used, so do not generalize it.
    fn shell_launch_spec(
        command: &tokio::process::Command,
    ) -> io::Result<(std::path::PathBuf, Vec<u16>, Vec<u16>)> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use std::os::windows::ffi::OsStrExt;
        let spec = command.as_std();
        let args: Vec<_> = spec.get_args().collect();
        if spec.get_program() != std::ffi::OsStr::new("powershell")
            || args.len() != 4
            || args[0] != std::ffi::OsStr::new("-NoProfile")
            || args[1] != std::ffi::OsStr::new("-NonInteractive")
            || args[2] != std::ffi::OsStr::new("-Command")
        {
            return Err(io::Error::other("Unexpected host shell specification"));
        }
        let directory = spec
            .get_current_dir()
            .ok_or_else(|| io::Error::other("Missing shell workspace"))?
            .to_path_buf();
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(io::Error::other("Invalid shell workspace"));
        }
        let script: Vec<u16> = args[3].encode_wide().collect();
        if script.contains(&0) || script.len() > 12000 {
            return Err(io::Error::other("Invalid or oversized shell script"));
        }
        // EncodedCommand preserves quotes and newlines without introducing
        // command-line argument ambiguity. It is encoding, not encryption.
        let bytes: Vec<u8> = script.into_iter().flat_map(u16::to_le_bytes).collect();
        let line: Vec<u16> = format!(
            "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
            STANDARD.encode(bytes)
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        if line.len() > 32767 {
            return Err(io::Error::other(
                "Encoded shell command exceeds Windows command-line limit",
            ));
        }

        Ok((directory, line, explicit_environment(spec)?))
    }

    fn explicit_environment(spec: &std::process::Command) -> io::Result<Vec<u16>> {
        use std::os::windows::ffi::OsStrExt;
        let mut entries: Vec<_> = spec
            .get_envs()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect();
        entries.sort_by_key(|(key, _)| key.to_string_lossy().to_ascii_uppercase());
        let mut environment = Vec::new();
        for (key, value) in entries {
            let key: Vec<u16> = key.encode_wide().collect();
            let value: Vec<u16> = value.encode_wide().collect();
            if key.is_empty()
                || key.contains(&0)
                || key.contains(&(b'=' as u16))
                || value.contains(&0)
            {
                return Err(io::Error::other("Invalid shell environment"));
            }
            environment.extend(key);
            environment.push(b'=' as u16);
            environment.extend(value);
            environment.push(0);
            if environment.len() >= 32767 {
                return Err(io::Error::other("Oversized shell environment"));
            }
        }
        if environment.is_empty() {
            environment.push(0);
        }
        environment.push(0);
        Ok(environment)
    }

    fn native_powershell() -> io::Result<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
        }
        let mut buffer = vec![0u16; 32768];
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 || length as usize >= buffer.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]))
                .join(r"WindowsPowerShell\v1.0\powershell.exe"),
        )
    }

    // Encode an ordinary executable's argv according to Windows CRT
    // quoting, not shell grammar. Always quote, including empty arguments.
    fn append_quoted_arg(line: &mut Vec<u16>, arg: &std::ffi::OsStr) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        const SLASH: u16 = b'\\' as u16;
        const QUOTE: u16 = b'"' as u16;
        line.push(QUOTE);
        let mut slashes = 0usize;
        for ch in arg.encode_wide() {
            if ch == 0 {
                return Err(io::Error::other("NUL in native tool argument"));
            }
            if ch == SLASH {
                slashes += 1;
            } else {
                let count = if ch == QUOTE {
                    slashes * 2 + 1
                } else {
                    slashes
                };
                line.extend(std::iter::repeat_n(SLASH, count));
                line.push(ch);
                slashes = 0;
            }
            if line.len() + slashes > 32765 {
                return Err(io::Error::other("Native tool argument too long"));
            }
        }
        line.extend(std::iter::repeat_n(SLASH, slashes * 2));
        line.push(QUOTE);
        if line.len() > 32766 {
            return Err(io::Error::other("Native tool command too long"));
        }
        Ok(())
    }

    fn known_tool_spec(
        command: &tokio::process::Command,
    ) -> io::Result<(std::path::PathBuf, std::path::PathBuf, Vec<u16>, Vec<u16>)> {
        let spec = command.as_std();
        let executable = match spec.get_program().to_str() {
            Some("psql") => "psql.exe",
            Some("python") => "python.exe",
            Some("docker") => "docker.exe",
            Some("git") => "git.exe",
            Some("llvm-objdump") => "llvm-objdump.exe",
            Some("objdump") => "objdump.exe",
            Some("dumpbin") => "dumpbin.exe",
            _ => return Err(io::Error::other("Unsupported native tool")),
        };
        // Search only explicit absolute PATH entries; never the current
        // project, relative PATH entries, or executable script extensions.
        let path = spec
            .get_envs()
            .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .and_then(|(_, value)| value)
            .ok_or_else(|| io::Error::other("Tool PATH unavailable"))?;
        let executable = std::env::split_paths(path)
            .filter(|path| path.is_absolute())
            .map(|path| path.join(executable))
            .find(|path| path.is_file())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Native tool executable not found on absolute PATH",
                )
            })?;
        let directory = match spec.get_current_dir() {
            Some(path) => path.to_path_buf(),
            None => std::env::current_dir()?,
        };
        let mut line = Vec::new();
        append_quoted_arg(&mut line, executable.as_os_str())?;
        for arg in spec.get_args() {
            line.push(b' ' as u16);
            append_quoted_arg(&mut line, arg)?;
        }
        line.push(0);
        Ok((executable, directory, line, explicit_environment(spec)?))
    }

    pub(super) async fn known_tool_output(
        command: &tokio::process::Command,
        seconds: u64,
        input: Option<&[u8]>,
    ) -> io::Result<std::process::Output> {
        let (executable, directory, line, environment) = known_tool_spec(command)?;
        native_input_output(
            &executable,
            &directory,
            line,
            environment,
            seconds,
            1_048_576,
            input,
        )
        .await
    }

    // Child reads a blocking byte pipe. The parent writes with PIPE_NOWAIT
    // in small chunks, so no outstanding overlapped write can be lost when
    // signalling EOF, and cancellation needs no blocked writer thread.
    fn input_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
        use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
        };
        use windows_sys::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_NOWAIT,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        };
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("Cannot generate stdin pipe identity"))?;
        let name = format!(r"\\.\pipe\loors-stdin-{}", hex::encode(nonce));
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                65536,
                0,
                null(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let reader = unsafe { OwnedHandle::from_raw_handle(raw) };
        // GENERIC_WRITE, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION.
        // The child's server handle must not be able to impersonate us.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0x40000000,
                0,
                null(),
                OPEN_EXISTING,
                0x00110000,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let writer = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mode = PIPE_NOWAIT;
        if unsafe { SetNamedPipeHandleState(writer.as_raw_handle(), &mode, null(), null()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // The client is already connected. ConnectNamedPipe therefore
        // returns ERROR_PIPE_CONNECTED rather than waiting for a peer.
        if unsafe { ConnectNamedPipe(reader.as_raw_handle(), null_mut()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                return Err(error);
            }
        }
        Ok((reader, writer))
    }

    async fn native_input_output(
        executable: &std::path::Path,
        directory: &std::path::Path,
        line: Vec<u16>,
        environment: Vec<u16>,
        seconds: u64,
        limit: usize,
        input: Option<&[u8]>,
    ) -> io::Result<std::process::Output> {
        if input.is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Command input exceeds 4 MiB",
            ));
        }
        let (stdio, capture, writer) = if input.is_some() {
            let (reader, writer) = input_pipe()?;
            let (stdio, capture) = ChildStdio::with_stdin(reader)?;
            (stdio, capture, Some(writer))
        } else {
            let (stdio, capture) = ChildStdio::create()?;
            (stdio, capture, None)
        };
        let (job, process, capture) = launch_job_process_with_stdio(
            executable,
            directory,
            line,
            environment,
            super::WindowsJob::new()?,
            stdio,
            capture,
        )?;
        let send = async move {
            if let (Some(writer), Some(bytes)) = (writer, input) {
                use windows_sys::Win32::Storage::FileSystem::WriteFile;
                let mut offset = 0usize;
                while offset < bytes.len() {
                    let end = (offset + 8192).min(bytes.len());
                    let mut written = 0u32;
                    let ok = unsafe {
                        WriteFile(
                            writer.as_raw_handle(),
                            bytes[offset..end].as_ptr(),
                            (end - offset) as u32,
                            &mut written,
                            null_mut(),
                        )
                    };
                    if ok == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if written as usize > end - offset {
                        return Err(io::Error::other("Invalid stdin write count"));
                    }
                    offset += written as usize;
                    if written == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    } else {
                        tokio::task::yield_now().await;
                    }
                }
                // Every byte has been accepted by the kernel pipe buffer.
                // Closing the writer signals EOF without a blocking flush.
                drop(writer);
            }
            Ok::<(), io::Error>(())
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
            tokio::try_join!(collect_job_output(process, capture, seconds, limit), send)
        })
        .await;
        // The job remains owned during both I/O operations and is killed on
        // every return, timeout or dropped future.
        drop(job);
        let (output, ()) =
            result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Command timed out"))??;
        Ok(output)
    }

    pub(super) async fn host_shell_output(
        command: &tokio::process::Command,
        seconds: u64,
        limit: usize,
    ) -> io::Result<std::process::Output> {
        host_shell_output_with_input(command, seconds, limit, None).await
    }

    pub(super) async fn host_shell_output_with_input(
        command: &tokio::process::Command,
        seconds: u64,
        limit: usize,
        input: Option<&[u8]>,
    ) -> io::Result<std::process::Output> {
        let (directory, line, environment) = shell_launch_spec(command)?;
        native_input_output(
            &native_powershell()?,
            &directory,
            line,
            environment,
            seconds,
            limit,
            input,
        )
        .await
    }

    async fn collect_job_output(
        process: OwnedHandle,
        mut capture: CapturedStdio,
        seconds: u64,
        limit: usize,
    ) -> io::Result<std::process::Output> {
        use std::os::windows::process::ExitStatusExt;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        let start = Instant::now();
        let limit = limit.clamp(1, 1_048_576);
        let result = loop {
            if start.elapsed() >= Duration::from_secs(seconds) {
                break Err(io::Error::new(io::ErrorKind::TimedOut, "Command timed out"));
            }
            if let Err(error) = capture
                .stdout
                .drain_with_limit(limit)
                .and_then(|_| capture.stderr.drain_with_limit(limit))
            {
                break Err(error);
            }
            if process_has_exited(&process, 0) && capture.stdout.closed && capture.stderr.closed {
                let mut code = 0u32;
                if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                    break Err(io::Error::last_os_error());
                }
                let output = |pipe: OutputPipe| {
                    let mut text = String::from_utf8_lossy(&pipe.bytes).into_owned();
                    if pipe.truncated {
                        text.push_str("\n... [truncado]");
                    }
                    text.into_bytes()
                };
                break Ok(std::process::Output {
                    status: std::process::ExitStatus::from_raw(code),
                    stdout: output(capture.stdout),
                    stderr: output(capture.stderr),
                });
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        result
    }

    // Streaming shell uses the same atomic creation path as bounded
    // commands. The job handle is owned by this object until cancellation.
    pub(crate) struct NativeBackgroundShell {
        _job: super::WindowsJob,
        process: OwnedHandle,
        capture: CapturedStdio,
    }

    impl NativeBackgroundShell {
        pub(crate) fn start(command: &tokio::process::Command) -> io::Result<Self> {
            let (directory, line, environment) = shell_launch_spec(command)?;
            let (job, process, capture) = launch_job_process(
                &native_powershell()?,
                &directory,
                line,
                environment,
                super::WindowsJob::new()?,
            )?;
            Ok(Self {
                _job: job,
                process,
                capture,
            })
        }

        pub(crate) fn id(&self) -> u32 {
            unsafe {
                windows_sys::Win32::System::Threading::GetProcessId(self.process.as_raw_handle())
            }
        }

        #[cfg(test)]
        pub(crate) fn contains_process(&self, process: HANDLE) -> bool {
            let mut member = 0;
            (unsafe {
                windows_sys::Win32::System::JobObjects::IsProcessInJob(
                    process,
                    self._job.0.as_raw_handle(),
                    &mut member,
                )
            }) != 0
                && member != 0
        }

        pub(crate) fn poll(&mut self) -> io::Result<(Vec<u8>, Vec<u8>, Option<i32>)> {
            use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
            use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
            // Each poll consumes at most one chunk from each stream. The
            // caller owns the bounded line ring, not an accumulating buffer.
            self.capture.stdout.drain_chunk()?;
            self.capture.stderr.drain_chunk()?;
            let stdout = std::mem::take(&mut self.capture.stdout.bytes);
            let stderr = std::mem::take(&mut self.capture.stderr.bytes);
            let status = match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
                WAIT_TIMEOUT => None,
                WAIT_OBJECT_0 => {
                    let mut code = 0u32;
                    if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Some(code as i32)
                }
                _ => return Err(io::Error::last_os_error()),
            };
            // Keep draining buffered data after primary exit, but do not
            // wait for descendants to close inherited output pipes.
            let status = if stdout.is_empty() && stderr.is_empty() {
                status
            } else {
                None
            };
            Ok((stdout, stderr, status))
        }
    }

    // No inherited environment or project access. This backend remains
    // deliberately disconnected from agent commands. Other concurrent
    // launch paths must not inherit these temporary child pipe ends.
    pub(super) struct ContainedProcess {
        job: Option<super::WindowsJob>,
        process: OwnedHandle,
        // Drop the pinned directory before Profile removes its workspace.
        pinned_workspace: Option<std::fs::File>,
        _profile: Profile,
        workspace: Option<std::path::PathBuf>,
        stdio: CapturedStdio,
    }

    impl ContainedProcess {
        pub(super) fn launch(
            executable: &std::path::Path,
            command_line: &str,
            directory: &std::path::Path,
        ) -> io::Result<Self> {
            Self::launch_with_profile(
                Profile::create()?,
                executable,
                command_line,
                directory,
                None,
            )
        }

        pub(super) fn launch_in_private_workspace(
            executable: &std::path::Path,
            command_line: &str,
        ) -> io::Result<Self> {
            Self::launch_with_staged_files(executable, command_line, &[])
        }

        // No real project ACL changes. Failure to stage any approved input
        // aborts the launch and lets Profile clean up the private directory.
        pub(super) fn launch_with_staged_files(
            executable: &std::path::Path,
            command_line: &str,
            files: &[super::broker_workspace::ApprovedFile<'_>],
        ) -> io::Result<Self> {
            let profile = Profile::create()?;
            let workspace = profile.private_workspace()?;
            super::broker_workspace::stage(&workspace, files)?;
            // Record the resolved root before untrusted code can run.
            let verified_root = workspace.canonicalize()?;
            Self::launch_with_profile(
                profile,
                executable,
                command_line,
                &workspace,
                Some(verified_root),
            )
        }

        // Lifecycle-aware native execution remains internal until the
        // new operation has its own supervisor and recovery workflow.
        pub(super) fn launch_with_lifecycle(
            executable: &std::path::Path,
            command_line: &str,
            snapshot: &super::broker_workspace::LifecycleSnapshot,
        ) -> io::Result<Self> {
            let profile = Profile::create()?;
            let workspace = profile.private_workspace()?;
            super::broker_workspace::stage_lifecycle(&workspace, snapshot)?;
            let verified_root = workspace.canonicalize()?;
            Self::launch_with_profile(
                profile,
                executable,
                command_line,
                &workspace,
                Some(verified_root),
            )
        }

        pub(super) fn workspace(&self) -> Option<&std::path::Path> {
            self.workspace.as_deref()
        }

        fn launch_with_profile(
            mut profile: Profile,
            executable: &std::path::Path,
            command_line: &str,
            directory: &std::path::Path,
            workspace: Option<std::path::PathBuf>,
        ) -> io::Result<Self> {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::JobObjects::IsProcessInJob;
            use windows_sys::Win32::System::Threading::{
                CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
                CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
                STARTF_USESTDHANDLES, STARTUPINFOEXW,
            };
            fn wide(value: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
                let mut result: Vec<u16> = value.encode_wide().collect();
                if result.contains(&0) || result.len() >= 32767 {
                    return Err(io::Error::other("Invalid process launch string"));
                }
                result.push(0);
                Ok(result)
            }
            if !executable.is_absolute()
                || !directory.is_absolute()
                || !executable.is_file()
                || !directory.is_dir()
            {
                return Err(io::Error::other(
                    "Expected absolute executable and working directory",
                ));
            }
            let app = wide(executable.as_os_str())?;
            let cwd = wide(directory.as_os_str())?;
            let mut line = wide(std::ffi::OsStr::new(command_line))?;
            let pinned_workspace = workspace
                .as_deref()
                .map(super::broker_workspace::open_native_directory)
                .transpose()?;
            let job = super::WindowsJob::new()?;
            let (child_stdio, stdio) = ChildStdio::create()?;
            // Persist uncertainty BEFORE creation. Even with atomic job
            // membership, a crash is not proof that termination has finished.
            profile.lease.mark(false)?;
            profile.cleanup_safe = false;
            let launch = child_stdio.with_inheritance(|child_stdio| {
                let attrs = profile.attributes(child_stdio, &job)?;
                let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
                startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
                startup.lpAttributeList = attrs.as_ptr();
                startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                startup.StartupInfo.hStdInput = child_stdio.stdin.as_raw_handle();
                startup.StartupInfo.hStdOutput = child_stdio.stdout.as_raw_handle();
                startup.StartupInfo.hStdError = child_stdio.stderr.as_raw_handle();
                let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
                // An explicit empty Unicode environment prevents inheriting secrets.
                let environment = [0u16; 2];
                let ok = unsafe {
                    CreateProcessW(
                        app.as_ptr(),
                        line.as_mut_ptr(),
                        null(),
                        null(),
                        1,
                        CREATE_SUSPENDED
                            | CREATE_NO_WINDOW
                            | CREATE_UNICODE_ENVIRONMENT
                            | EXTENDED_STARTUPINFO_PRESENT,
                        environment.as_ptr().cast(),
                        cwd.as_ptr(),
                        &startup.StartupInfo,
                        &mut info,
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
                let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
                Ok((process, thread))
            });
            let (process, thread) = match launch {
                Ok(handles) => handles,
                Err(error) => {
                    // with_inheritance can only return Err before a
                    // successful CreateProcessW; no child was created.
                    profile.cleanup_safe = true;
                    return Err(error);
                }
            };
            let prepared = verify_appcontainer_token(&process, &profile).and_then(|_| {
                let mut member = 0;
                if unsafe {
                    IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member)
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if member == 0 {
                    return Err(io::Error::other(
                        "AppContainer process missing required job membership",
                    ));
                }
                Ok(())
            });
            if let Err(error) = prepared {
                // Never resume an unverified child. Explicit termination is
                // also required if the membership query itself failed.
                unsafe {
                    TerminateProcess(process.as_raw_handle(), 1);
                }
                let exited = process_has_exited(&process, 5000);
                let drained = terminate_and_drain_job(&job);
                profile.cleanup_safe = exited && drained;
                return Err(error);
            }
            if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
                // A failed resume can leave the entire job in an uncertain state.
                profile.cleanup_safe = terminate_and_drain_job(&job);
                return Err(io::Error::other(
                    "Unexpected AppContainer thread suspension state",
                ));
            }
            Ok(Self {
                job: Some(job),
                process,
                pinned_workspace,
                _profile: profile,
                workspace,
                stdio,
            })
        }

        // Drain both streams fairly, even after their individual caps are
        // reached. Always enforce a deadline; never wait for pipe EOF from
        // descendants that may keep a writer open.
        pub(super) fn capture(
            mut self,
            timeout: std::time::Duration,
        ) -> io::Result<CapturedOutput> {
            self.capture_inner(timeout)
        }

        // Export only after every process in the job is confirmed dead.
        // Keep the profile alive until the verified reads are complete.
        pub(super) fn capture_with_proposals(
            mut self,
            timeout: std::time::Duration,
            original: &super::broker_workspace::ApprovedSnapshot,
        ) -> io::Result<(
            CapturedOutput,
            Vec<super::broker_workspace::ProposedReplacement>,
        )> {
            let output = self.capture_inner(timeout)?;
            if output.exit_code != 0 || !self._profile.cleanup_safe || self.job.is_some() {
                return Err(io::Error::other(
                    "Cannot export unsuccessful AppContainer execution",
                ));
            }
            let root = self
                .workspace
                .as_deref()
                .ok_or_else(|| io::Error::other("Missing private workspace"))?;
            let pinned = self
                .pinned_workspace
                .as_ref()
                .ok_or_else(|| io::Error::other("Missing pinned private workspace"))?;
            super::broker_workspace::verify_native_handle(pinned, root, true)?;
            let approved = original.files();
            let names: Vec<_> = approved.iter().map(|file| file.relative).collect();
            let modified = super::broker_workspace::read_verified_root(root, &names)?;
            let proposals = super::broker_workspace::propose(original, modified)?;
            Ok((output, proposals))
        }

        pub(super) fn capture_lifecycle_changes(
            self,
            timeout: std::time::Duration,
            original: &super::broker_workspace::LifecycleSnapshot,
        ) -> io::Result<(
            CapturedOutput,
            Vec<super::broker_workspace::LifecycleChange>,
        )> {
            let (output, modified) = self.capture_lifecycle_snapshot(timeout, original)?;
            Ok((output, original.changes(modified)?))
        }

        fn capture_lifecycle_snapshot(
            mut self,
            timeout: std::time::Duration,
            original: &super::broker_workspace::LifecycleSnapshot,
        ) -> io::Result<(CapturedOutput, super::broker_workspace::LifecycleSnapshot)> {
            let output = self.capture_inner(timeout)?;
            if output.exit_code != 0 || !self._profile.cleanup_safe || self.job.is_some() {
                return Err(io::Error::other(
                    "Cannot export unsuccessful lifecycle execution",
                ));
            }
            let root = self
                .workspace
                .as_deref()
                .ok_or_else(|| io::Error::other("Missing private workspace"))?;
            let pinned = self
                .pinned_workspace
                .as_ref()
                .ok_or_else(|| io::Error::other("Missing pinned private workspace"))?;
            super::broker_workspace::verify_native_handle(pinned, root, true)?;
            let modified =
                super::broker_workspace::read_lifecycle_root(root, &original.paths(), true)?;
            Ok((output, modified))
        }

        fn capture_inner(&mut self, timeout: std::time::Duration) -> io::Result<CapturedOutput> {
            use std::time::{Duration, Instant};
            let started = Instant::now();
            let exit_code = loop {
                let stdout = self.stdio.stdout.drain_chunk()?;
                let stderr = self.stdio.stderr.drain_chunk()?;
                if let Some(code) = self.wait(0)? {
                    break code;
                }
                if started.elapsed() >= timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "AppContainer process timed out",
                    ));
                }
                if !stdout && !stderr {
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            // No descendant may indefinitely keep producing output after
            // the primary process exits.
            if let Some(job) = self.job.take() {
                self._profile.cleanup_safe = terminate_and_drain_job(&job);
                drop(job);
                if !self._profile.cleanup_safe {
                    return Err(io::Error::other(
                        "AppContainer job termination could not be verified",
                    ));
                }
            }
            let drain_started = Instant::now();
            loop {
                let stdout = self.stdio.stdout.drain_chunk()?;
                let stderr = self.stdio.stderr.drain_chunk()?;
                if !stdout && !stderr {
                    break;
                }
                if drain_started.elapsed() >= Duration::from_secs(1) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "AppContainer output drain timed out",
                    ));
                }
            }
            Ok(CapturedOutput {
                exit_code,
                stdout: std::mem::take(&mut self.stdio.stdout.bytes),
                stderr: std::mem::take(&mut self.stdio.stderr.bytes),
                stdout_truncated: self.stdio.stdout.truncated,
                stderr_truncated: self.stdio.stderr.truncated,
            })
        }

        pub(super) fn wait(&self, milliseconds: u32) -> io::Result<Option<u32>> {
            use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
            use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
            match unsafe { WaitForSingleObject(self.process.as_raw_handle(), milliseconds) } {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(Some(code))
                    }
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    fn process_has_exited(process: &OwnedHandle, timeout_ms: u32) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        (unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) }) == WAIT_OBJECT_0
    }

    fn job_is_empty(job: &super::WindowsJob) -> io::Result<bool> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            QueryInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses == 0)
    }

    // Waiting for the primary process alone is insufficient: descendants
    // can still hold profile resources after their parent has exited.
    fn terminate_and_drain_job(job: &super::WindowsJob) -> bool {
        use std::time::{Duration, Instant};
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // Even if termination reports an error, an already empty job is safe.
        unsafe {
            TerminateJobObject(job.0.as_raw_handle(), 1);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match job_is_empty(job) {
                Ok(true) => return true,
                Ok(false) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                _ => return false,
            }
        }
    }

    impl Drop for ContainedProcess {
        fn drop(&mut self) {
            // Confirm every assigned process has exited before deleting its
            // profile. Kill-on-close remains a fallback if querying fails.
            if let Some(job) = self.job.take() {
                self._profile.cleanup_safe = terminate_and_drain_job(&job);
                drop(job);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn native_lifecycle_execution_exports_only_explicitly_selected_paths() {
            use super::super::broker_workspace::{read_lifecycle_root, LifecycleChange};
            let project = tempfile::tempdir().unwrap();
            let root = project.path().canonicalize().unwrap();
            std::fs::write(root.join("remove.txt"), b"keep original").unwrap();
            std::fs::write(root.join("replace.txt"), b"old").unwrap();
            let original =
                read_lifecycle_root(&root, &["remove.txt", "replace.txt", "create.txt"], true)
                    .unwrap();
            let cmd = native_powershell()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("cmd.exe");
            let child = ContainedProcess::launch_with_lifecycle(&cmd,
                "cmd.exe /d /c del remove.txt && echo updated>replace.txt && type nul>create.txt && echo ignored>unapproved.txt",
                &original).unwrap();
            let (output, changes) = child
                .capture_lifecycle_changes(std::time::Duration::from_secs(15), &original)
                .unwrap();
            assert_eq!(output.exit_code, 0);
            assert_eq!(changes.len(), 3);
            assert!(
                matches!(&changes[0], LifecycleChange::Delete { relative, .. } if relative == "remove.txt")
            );
            assert!(
                matches!(&changes[1], LifecycleChange::Replace { relative, bytes, .. } if relative == "replace.txt" && bytes == b"updated\r\n")
            );
            assert!(
                matches!(&changes[2], LifecycleChange::Create { relative, bytes } if relative == "create.txt" && bytes.is_empty())
            );
            assert_eq!(
                std::fs::read(root.join("remove.txt")).unwrap(),
                b"keep original"
            );
            assert_eq!(std::fs::read(root.join("replace.txt")).unwrap(), b"old");
            assert!(!root.join("create.txt").exists());
            assert!(!root.join("unapproved.txt").exists());
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn contained_process_runs_with_verified_token_and_job() {
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch(&cmd, "cmd.exe /d /c exit 37", &system)
                .expect("launch AppContainer");
            assert_eq!(child.wait(15000).unwrap(), Some(37));
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn private_workspace_can_be_written_without_touching_original_project() {
            let outside = tempfile::tempdir().unwrap();
            let original = outside.path().join("result.txt");
            std::fs::write(&original, "original").unwrap();
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch_in_private_workspace(
                &cmd,
                "cmd.exe /d /c echo isolated>result.txt",
            )
            .expect("launch private workspace");
            assert_eq!(child.wait(15000).unwrap(), Some(0));
            let result = child.workspace().unwrap().join("result.txt");
            assert_eq!(std::fs::read_to_string(result).unwrap().trim(), "isolated");
            assert_eq!(std::fs::read_to_string(original).unwrap(), "original");
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn contained_process_reads_only_staged_input_and_changes_private_copy() {
            let original = tempfile::tempdir().unwrap();
            let source = original.path().join("input.txt");
            std::fs::write(&source, b"approved-input").unwrap();
            let bytes = std::fs::read(&source).unwrap();
            let files = [super::super::broker_workspace::ApprovedFile {
                relative: "src/input.txt",
                bytes: &bytes,
            }];
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch_with_staged_files(
                &cmd,
                r#"cmd.exe /d /c "type src\input.txt&&echo changed>src\input.txt""#,
                &files,
            )
            .unwrap();
            let output = child.capture(std::time::Duration::from_secs(15)).unwrap();
            assert_eq!(output.exit_code, 0);
            assert_eq!(output.stdout, b"approved-input");
            assert_eq!(std::fs::read(source).unwrap(), b"approved-input");
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn exports_replacements_without_touching_original_project() {
            use super::super::broker_workspace::{read_approved, verify_originals};
            let outer = tempfile::tempdir().unwrap();
            let root = outer.path().join("project");
            std::fs::create_dir(&root).unwrap();
            let source = root.join("input.txt");
            std::fs::write(&source, b"before").unwrap();
            let original = read_approved(&root, &["input.txt"]).unwrap();
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch_with_staged_files(
                &cmd,
                r#"cmd.exe /d /c "echo after>input.txt&echo ignored>new.txt""#,
                &original.files(),
            )
            .unwrap();
            let (output, proposals) = child
                .capture_with_proposals(std::time::Duration::from_secs(15), &original)
                .unwrap();
            assert_eq!(output.exit_code, 0);
            assert_eq!(proposals.len(), 1);
            assert_eq!(proposals[0].relative, "input.txt");
            assert_eq!(
                String::from_utf8_lossy(&proposals[0].replacement).trim(),
                "after"
            );
            assert_eq!(std::fs::read(&source).unwrap(), b"before");
            assert!(!root.join("new.txt").exists());
            assert!(
                verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap())
                    .is_ok()
            );
            std::fs::write(&source, b"user edit").unwrap();
            assert!(
                verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap())
                    .is_err()
            );
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn job_is_empty_after_termination() {
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch(&cmd, "cmd.exe /d /c exit 0", &system)
                .expect("launch AppContainer");
            assert_eq!(child.wait(15000).unwrap(), Some(0));
            assert!(terminate_and_drain_job(child.job.as_ref().unwrap()));
        }

        #[test]
        fn only_child_pipe_ends_are_inheritable_during_launch() {
            use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
            fn inheritable(handle: HANDLE) -> bool {
                let mut flags = 0;
                assert_ne!(unsafe { GetHandleInformation(handle, &mut flags) }, 0);
                flags & HANDLE_FLAG_INHERIT != 0
            }
            let (child, mut capture) = ChildStdio::create().unwrap();
            let parents = [
                capture.stdout.reader.as_raw_handle(),
                capture.stderr.reader.as_raw_handle(),
            ];
            assert!(child
                .handles()
                .into_iter()
                .all(|handle| !inheritable(handle)));
            assert!(parents.into_iter().all(|handle| !inheritable(handle)));
            child
                .with_inheritance(|child| {
                    assert!(child.handles().into_iter().all(inheritable));
                    assert!(parents.into_iter().all(|handle| !inheritable(handle)));
                    Ok(())
                })
                .unwrap();
            assert!(!capture.stdout.drain_chunk().unwrap());
            assert!(!capture.stderr.drain_chunk().unwrap());
            assert!(capture.stdout.closed && capture.stderr.closed);
        }

        #[test]
        fn launch_failure_closes_both_child_output_handles() {
            let (child, mut capture) = ChildStdio::create().unwrap();
            let failure =
                child.with_inheritance::<()>(|_| Err(io::Error::other("simulated launch failure")));
            assert!(failure.is_err());
            assert!(!capture.stdout.drain_chunk().unwrap());
            assert!(!capture.stderr.drain_chunk().unwrap());
            assert!(capture.stdout.closed && capture.stderr.closed);
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn captures_separate_output_and_exit_status() {
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch(
                &cmd,
                r#"cmd.exe /d /c "echo stdout-marker&echo stderr-marker 1>&2&exit 19""#,
                &system,
            )
            .unwrap();
            let output = child.capture(std::time::Duration::from_secs(15)).unwrap();
            assert_eq!(output.exit_code, 19);
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                "stdout-marker"
            );
            assert_eq!(
                String::from_utf8_lossy(&output.stderr).trim(),
                "stderr-marker"
            );
            assert!(!output.stdout_truncated && !output.stderr_truncated);
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn capture_drains_output_after_limit() {
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
                    .join("System32");
            let cmd = system.join("cmd.exe");
            let child = ContainedProcess::launch(
                &cmd,
                r#"cmd.exe /d /c "for /l %i in (1,1,10000) do @echo 01234567890123456789""#,
                &system,
            )
            .unwrap();
            let output = child.capture(std::time::Duration::from_secs(30)).unwrap();
            assert_eq!(output.exit_code, 0);
            assert_eq!(output.stdout.len(), CAPTURE_LIMIT);
            assert!(output.stdout_truncated);
        }

        #[tokio::test]
        async fn generic_windows_launcher_refuses_unmigrated_programs() {
            let mut command = tokio::process::Command::new("not-a-supported-loors-tool");
            let error = super::super::bounded_output(&mut command, 1)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        }

        #[test]
        fn native_tool_argv_preserves_quotes_and_trailing_backslashes() {
            use windows_sys::Win32::Foundation::LocalFree;
            #[link(name = "shell32")]
            extern "system" {
                fn CommandLineToArgvW(command: *const u16, count: *mut i32) -> *mut *mut u16;
            }
            let values = ["tool.exe", "", "a b", "a\"b", "C:\\a b\\", "a\\\"b", "ñ"];
            let mut line = Vec::new();
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    line.push(b' ' as u16);
                }
                append_quoted_arg(&mut line, std::ffi::OsStr::new(value)).unwrap();
            }
            line.push(0);
            let mut count = 0;
            let raw = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
            assert!(!raw.is_null());
            let actual: Vec<_> = (0..count as usize)
                .map(|index| read_native_wide(unsafe { *raw.add(index) }).unwrap())
                .collect();
            unsafe {
                LocalFree(raw.cast());
            }
            assert_eq!(
                actual,
                values
                    .iter()
                    .map(|value| std::ffi::OsString::from(*value))
                    .collect::<Vec<_>>()
            );
        }

        #[tokio::test]
        #[ignore = "requires Windows PowerShell and native job-list support"]
        async fn native_input_is_delivered_and_eof_is_observed() {
            let root = tempfile::tempdir().unwrap();
            let mut command = tokio::process::Command::new("powershell");
            command.args(["-NoProfile", "-NonInteractive", "-Command",
                "$s=[Console]::OpenStandardInput(); $m=New-Object IO.MemoryStream; $s.CopyTo($m); [Console]::Write($m.Length)"])
                .current_dir(root.path());
            super::super::restrict_shell_environment(&mut command);
            let (directory, line, environment) = shell_launch_spec(&command).unwrap();
            let bytes = vec![b'x'; 256 * 1024];
            let out = native_input_output(
                &native_powershell().unwrap(),
                &directory,
                line,
                environment,
                15,
                1024,
                Some(&bytes),
            )
            .await
            .unwrap();
            assert!(out.status.success());
            assert_eq!(out.stdout, b"262144");
        }

        #[tokio::test]
        #[ignore = "requires Windows PowerShell and native job-list support"]
        async fn native_input_cannot_block_timeout_when_child_does_not_read() {
            let root = tempfile::tempdir().unwrap();
            let mut command = tokio::process::Command::new("powershell");
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 60",
                ])
                .current_dir(root.path());
            super::super::restrict_shell_environment(&mut command);
            let (directory, line, environment) = shell_launch_spec(&command).unwrap();
            let bytes = vec![0u8; 4 * 1024 * 1024];
            let error = native_input_output(
                &native_powershell().unwrap(),
                &directory,
                line,
                environment,
                1,
                1024,
                Some(&bytes),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }

        #[test]
        fn native_shell_preserves_script_and_explicit_environment() {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let root = tempfile::tempdir().unwrap();
            let script = "Write-Output 'a \"quote\"';\nWrite-Output 'ñ'";
            let mut command = tokio::process::Command::new("powershell");
            command
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .current_dir(root.path())
                .env_clear()
                .env("PATH", "test-path")
                .env("ASAN_OPTIONS", "test-options");
            let (directory, line, environment) = shell_launch_spec(&command).unwrap();
            assert_eq!(directory, root.path());
            let text = String::from_utf16(&line[..line.len() - 1]).unwrap();
            let encoded = text.split_whitespace().last().unwrap();
            let bytes = STANDARD.decode(encoded).unwrap();
            let decoded = String::from_utf16(
                &bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert_eq!(decoded, script);
            assert_eq!(
                String::from_utf16(&environment).unwrap(),
                "ASAN_OPTIONS=test-options\0PATH=test-path\0\0"
            );
            let mut wrong = tokio::process::Command::new("cmd.exe");
            wrong.current_dir(root.path());
            assert!(shell_launch_spec(&wrong).is_err());
        }

        #[tokio::test]
        #[ignore = "requires Windows PowerShell and native job-list support"]
        async fn native_host_shell_preserves_output_exit_status_and_bounds() {
            let root = tempfile::tempdir().unwrap();
            let mut command = tokio::process::Command::new("powershell");
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "[Console]::Write('0123456789'); [Console]::Error.Write('stderr'); exit 17",
                ])
                .current_dir(root.path());
            super::super::restrict_shell_environment(&mut command);
            let output = host_shell_output(&command, 15, 5).await.unwrap();
            assert_eq!(output.status.code(), Some(17));
            assert_eq!(output.stdout, b"01234\n... [truncado]");
            assert_eq!(output.stderr, b"stder\n... [truncado]");
        }

        #[tokio::test]
        #[ignore = "requires Windows PowerShell and native job-list support"]
        async fn native_host_shell_times_out() {
            let root = tempfile::tempdir().unwrap();
            let mut command = tokio::process::Command::new("powershell");
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 60",
                ])
                .current_dir(root.path());
            super::super::restrict_shell_environment(&mut command);
            let start = std::time::Instant::now();
            let error = host_shell_output(&command, 1, 1024).await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
        }

        #[test]
        fn lifecycle_reply_requires_complete_authorized_path_set_and_success() {
            use super::super::broker_workspace::{read_lifecycle_root, LifecycleChange};
            let before = tempfile::tempdir().unwrap();
            let after = tempfile::tempdir().unwrap();
            let before_root = before.path().canonicalize().unwrap();
            let after_root = after.path().canonicalize().unwrap();
            std::fs::write(before_root.join("delete.txt"), b"before").unwrap();
            std::fs::write(after_root.join("create.txt"), b"").unwrap();
            let original =
                read_lifecycle_root(&before_root, &["delete.txt", "create.txt"], true).unwrap();
            let modified =
                read_lifecycle_root(&after_root, &["delete.txt", "create.txt"], true).unwrap();
            let request = lifecycle_request(&original, "exit 0").unwrap();
            assert_eq!(&request[..8], &BrokerOperation::ExecuteLifecycle.frame());
            assert!(broker_request_with_script(
                BrokerOperation::ExecuteLifecycle,
                None,
                Some("exit 0")
            )
            .is_err());
            assert!(lifecycle_request(&original, "").is_err());
            let output = CapturedOutput {
                exit_code: 0,
                stdout: b"done".to_vec(),
                stderr: Vec::new(),
                stdout_truncated: false,
                stderr_truncated: false,
            };
            let make_reply = |wire: Vec<u8>| {
                let mut reply = encode_execution_reply(&output).unwrap();
                reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
                reply.extend_from_slice(&wire);
                reply
            };
            let valid = make_reply(modified.encode().unwrap());
            match decode_lifecycle_reply(&original, &valid).unwrap() {
                BrokerReply::Lifecycle(result, changes) => {
                    assert_eq!(result.stdout, b"done");
                    assert_eq!(changes.len(), 2);
                    assert!(
                        matches!(&changes[0], LifecycleChange::Delete { relative, .. } if relative == "delete.txt")
                    );
                    assert!(
                        matches!(&changes[1], LifecycleChange::Create { relative, bytes } if relative == "create.txt" && bytes.is_empty())
                    );
                }
                _ => panic!("missing lifecycle changes"),
            }
            for len in 0..valid.len() {
                assert!(decode_lifecycle_reply(&original, &valid[..len]).is_err());
            }
            for names in [&["create.txt"][..], &["delete.txt", "new.txt"][..]] {
                let invalid = read_lifecycle_root(&after_root, names, true).unwrap();
                assert!(
                    decode_lifecycle_reply(&original, &make_reply(invalid.encode().unwrap()))
                        .is_err()
                );
            }
            let mut failed = valid.clone();
            failed[8..12].copy_from_slice(&7u32.to_le_bytes());
            assert!(decode_lifecycle_reply(&original, &failed).is_err());
            let mut trailing = valid;
            trailing.push(0);
            assert!(decode_lifecycle_reply(&original, &trailing).is_err());
        }

        #[test]
        fn proposal_response_requires_success_and_rejects_unapproved_files() {
            let original = [super::super::broker_workspace::ApprovedFile {
                relative: "a.txt",
                bytes: b"before",
            }];
            let output = CapturedOutput {
                exit_code: 0,
                stdout: b"done".to_vec(),
                stderr: Vec::new(),
                stdout_truncated: false,
                stderr_truncated: false,
            };
            let make_reply = |path: &str| {
                let wire = super::super::broker_workspace::encode_wire(&[
                    super::super::broker_workspace::ApprovedFile {
                        relative: path,
                        bytes: b"after",
                    },
                ])
                .unwrap();
                let mut reply = encode_execution_reply(&output).unwrap();
                reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
                reply.extend_from_slice(&wire);
                reply
            };
            let valid = make_reply("a.txt");
            match decode_supervised_reply(
                BrokerOperation::ExecuteAndPropose,
                &valid,
                Some(&original),
            )
            .unwrap()
            {
                BrokerReply::Proposals(result, proposals) => {
                    assert_eq!(result.stdout, b"done");
                    assert_eq!(proposals.len(), 1);
                    assert_eq!(proposals[0].replacement, b"after");
                }
                _ => panic!("missing replacement proposals"),
            }
            assert!(
                decode_supervised_reply(BrokerOperation::ExecuteAndPropose, &valid, None).is_err()
            );
            assert!(decode_supervised_reply(
                BrokerOperation::ExecuteAndPropose,
                &make_reply("new.txt"),
                Some(&original)
            )
            .is_err());
            for len in 0..valid.len() {
                assert!(decode_supervised_reply(
                    BrokerOperation::ExecuteAndPropose,
                    &valid[..len],
                    Some(&original)
                )
                .is_err());
            }
            let mut failed = valid.clone();
            failed[8..12].copy_from_slice(&7u32.to_le_bytes());
            assert!(decode_supervised_reply(
                BrokerOperation::ExecuteAndPropose,
                &failed,
                Some(&original)
            )
            .is_err());
            let mut trailing = valid;
            trailing.push(0);
            assert!(decode_supervised_reply(
                BrokerOperation::ExecuteAndPropose,
                &trailing,
                Some(&original)
            )
            .is_err());
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer and PowerShell support"]
        fn isolated_proposal_execution_never_applies_changes_to_project() {
            let root = tempfile::tempdir().unwrap();
            let original_path = root.path().join("input.txt");
            std::fs::write(&original_path, b"before").unwrap();
            let snapshot =
                super::super::broker_workspace::read_approved(root.path(), &["input.txt"]).unwrap();
            let reply = execute_and_propose(&snapshot,
                "[IO.File]::WriteAllText('input.txt','after'); [IO.File]::WriteAllText('new.txt','new'); exit 0").unwrap();
            match decode_supervised_reply(
                BrokerOperation::ExecuteAndPropose,
                &reply,
                Some(&snapshot.files()),
            )
            .unwrap()
            {
                BrokerReply::Proposals(_, proposals) => {
                    assert_eq!(proposals.len(), 1);
                    assert_eq!(proposals[0].relative, "input.txt");
                    assert_eq!(proposals[0].replacement, b"after");
                }
                _ => panic!("missing proposals"),
            }
            assert_eq!(std::fs::read(original_path).unwrap(), b"before");
            assert!(!root.path().join("new.txt").exists());
        }

        #[test]
        fn execution_request_requires_script_and_manifest_and_preserves_exact_bytes() {
            let files = [super::super::broker_workspace::ApprovedFile {
                relative: "src/a.txt",
                bytes: b"original",
            }];
            let script = "Write-Output 'ñ';\nexit 7";
            let request = broker_request_with_script(
                BrokerOperation::ExecuteSnapshot,
                Some(&files),
                Some(script),
            )
            .unwrap();
            let manifest_len = u32::from_le_bytes(request[8..12].try_into().unwrap()) as usize;
            let offset = 12 + manifest_len;
            let script_len =
                u32::from_le_bytes(request[offset..offset + 4].try_into().unwrap()) as usize;
            assert_eq!(script_len, script.len());
            assert_eq!(&request[offset + 4..], script.as_bytes());
            assert!(broker_request_with_script(
                BrokerOperation::ExecuteSnapshot,
                None,
                Some(script)
            )
            .is_err());
            assert!(broker_request_with_script(
                BrokerOperation::ExecuteSnapshot,
                Some(&files),
                None
            )
            .is_err());
            assert!(broker_request_with_script(
                BrokerOperation::VerifySnapshot,
                Some(&files),
                Some(script)
            )
            .is_err());
            for bad in ["", " ", "echo\0x"] {
                assert!(isolated_script_line(bad).is_err());
            }
            assert!(isolated_script_line(&"x".repeat(MAX_SCRIPT_BYTES + 1)).is_err());
        }

        #[test]
        fn change_envelope_requires_exact_nonempty_manifest_and_successful_exit() {
            let output = CapturedOutput {
                exit_code: 0,
                stdout: b"out".to_vec(),
                stderr: b"err".to_vec(),
                stdout_truncated: false,
                stderr_truncated: false,
            };
            let mut reply = encode_execution_reply(&output).unwrap();
            let offset = reply.len();
            reply.extend_from_slice(&3u32.to_le_bytes());
            reply.extend_from_slice(b"abc");
            assert_eq!(decode_change_envelope(&reply, 3).unwrap().1, b"abc");
            assert!(decode_change_envelope(&reply, 2).is_err());
            for n in 0..reply.len() {
                assert!(decode_change_envelope(&reply[..n], 3).is_err());
            }
            let mut trailing = reply.clone();
            trailing.push(0);
            assert!(decode_change_envelope(&trailing, 4).is_err());
            let mut failed = reply.clone();
            failed[8..12].copy_from_slice(&1u32.to_le_bytes());
            assert!(decode_change_envelope(&failed, 3).is_err());
            reply.truncate(offset);
            reply.extend_from_slice(&0u32.to_le_bytes());
            assert!(decode_change_envelope(&reply, 3).is_err());
        }

        #[test]
        fn empty_outer_job_is_verified_before_release() {
            let job = super::super::WindowsJob::new_broker_supervisor().unwrap();
            assert!(job_is_empty(&job).unwrap());
            assert!(terminate_and_drain_job(&job));
        }

        #[test]
        fn execution_reply_preserves_binary_streams_and_rejects_malformed_frames() {
            let output = CapturedOutput {
                exit_code: 7,
                stdout: b"\0\xff\n".to_vec(),
                stderr: b"error\n".to_vec(),
                stdout_truncated: true,
                stderr_truncated: false,
            };
            let encoded = encode_execution_reply(&output).unwrap();
            match decode_broker_reply(BrokerOperation::ExecuteSnapshot, &encoded).unwrap() {
                BrokerReply::Execution(result) => {
                    assert_eq!(result.exit_code, 7);
                    assert_eq!(result.stdout, output.stdout);
                    assert_eq!(result.stderr, output.stderr);
                    assert!(result.stdout_truncated && !result.stderr_truncated);
                }
                _ => panic!("missing execution result"),
            }
            for len in 0..encoded.len() {
                assert!(
                    decode_broker_reply(BrokerOperation::ExecuteSnapshot, &encoded[..len]).is_err()
                );
            }
            let mut trailing = encoded.clone();
            trailing.push(0);
            assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &trailing).is_err());
            let mut flags = encoded.clone();
            flags[5] = 4;
            assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &flags).is_err());
            let mut oversized = encoded.clone();
            oversized[12..16].copy_from_slice(&((CAPTURE_LIMIT + 1) as u32).to_le_bytes());
            assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &oversized).is_err());
            assert!(decode_broker_reply(BrokerOperation::VerifySnapshot, &encoded).is_err());
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer and PowerShell support"]
        fn isolated_execution_reads_and_changes_only_private_snapshot() {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("input.txt");
            std::fs::write(&path, b"original").unwrap();
            let snapshot =
                super::super::broker_workspace::read_approved(root.path(), &["input.txt"]).unwrap();
            let output = execute_snapshot(&snapshot,
                "$x = [IO.File]::ReadAllText('input.txt'); [Console]::Write($x); [IO.File]::WriteAllText('input.txt','changed'); exit 7")
                .unwrap();
            assert_eq!(output.exit_code, 7);
            assert_eq!(output.stdout, b"original");
            assert_eq!(std::fs::read(path).unwrap(), b"original");
        }

        #[test]
        fn snapshot_request_requires_valid_nonempty_manifest_and_no_other_payload() {
            let files = [super::super::broker_workspace::ApprovedFile {
                relative: "src/a.txt",
                bytes: b"test\0bytes",
            }];
            let request = broker_request(BrokerOperation::VerifySnapshot, Some(&files)).unwrap();
            assert_eq!(
                &request[..REQUEST_BYTES],
                &BrokerOperation::VerifySnapshot.frame()
            );
            let manifest_len = u32::from_le_bytes(request[8..12].try_into().unwrap()) as usize;
            assert_eq!(manifest_len, request.len() - 12);
            let decoded = super::super::broker_workspace::decode_wire(&request[12..]).unwrap();
            assert_eq!(decoded.files()[0].relative, "src/a.txt");
            assert_eq!(decoded.files()[0].bytes, b"test\0bytes");
            assert!(broker_request(BrokerOperation::VerifySnapshot, None).is_err());
            assert!(broker_request(BrokerOperation::VerifySnapshot, Some(&[])).is_err());
            assert!(broker_request(BrokerOperation::SelfTest, Some(&files)).is_err());
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn verified_snapshot_staging_preserves_binary_data() {
            let input = [
                super::super::broker_workspace::ApprovedFile {
                    relative: "src/a.bin",
                    bytes: b"\0\xff",
                },
                super::super::broker_workspace::ApprovedFile {
                    relative: "src/b.txt",
                    bytes: b"",
                },
            ];
            let wire = super::super::broker_workspace::encode_wire(&input).unwrap();
            let snapshot = super::super::broker_workspace::decode_wire(&wire).unwrap();
            verify_staged_snapshot(&snapshot).unwrap();
        }

        #[test]
        fn broker_success_requires_matching_status_and_exact_frame() {
            let decode = |bytes: &[u8]| decode_broker_reply(BrokerOperation::SelfTest, bytes);
            let good = b"{\"version\":1,\"ok\":true}\n";
            let failed = b"{\"version\":1,\"ok\":false}\n";
            assert!(validate_broker_exit(0, Some(decode(good).unwrap())).is_ok());
            assert!(
                matches!(validate_broker_exit(1, Some(decode(failed).unwrap())),
                Err(ref error) if error.kind() == io::ErrorKind::Other)
            );
            for (code, bytes) in [
                (1, good.as_slice()),
                (0, failed.as_slice()),
                (2, good.as_slice()),
            ] {
                assert!(
                    matches!(validate_broker_exit(code, Some(decode(bytes).unwrap())),
                    Err(ref error) if error.kind() == io::ErrorKind::InvalidData)
                );
            }
            assert!(matches!(validate_broker_exit(0, None),
                Err(ref error) if error.kind() == io::ErrorKind::InvalidData));
            for bytes in [
                b"".as_slice(),
                b"{\"version\":2,\"ok\":true}\n".as_slice(),
                b"{\"version\":1,\"ok\":true}\nextra".as_slice(),
            ] {
                assert!(
                    matches!(decode(bytes), Err(ref error) if error.kind() == io::ErrorKind::InvalidData)
                );
            }
        }

        #[test]
        fn typed_broker_frames_reject_unknown_version_operation_and_flags() {
            for op in [
                BrokerOperation::SelfTest,
                BrokerOperation::StagedReadTest,
                BrokerOperation::TransferReadTest,
                BrokerOperation::VerifySnapshot,
                BrokerOperation::ExecuteSnapshot,
                BrokerOperation::ExecuteAndPropose,
                BrokerOperation::ExecuteLifecycle,
            ] {
                assert_eq!(BrokerOperation::parse(op.frame()).unwrap(), op);
            }
            let valid = BrokerOperation::SelfTest.frame();
            for index in 0..REQUEST_BYTES {
                let mut invalid = valid;
                invalid[index] = 255;
                assert!(BrokerOperation::parse(invalid).is_err());
            }
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn staged_read_fixture_is_visible_only_inside_private_workspace() {
            staged_read_test().unwrap();
        }

        #[test]
        fn diagnostic_pipe_name_accepts_only_fixed_local_namespace_and_hex_nonce() {
            let nonce = "0123456789abcdef0123456789abcdef";
            let name = diagnostic_pipe_name(nonce).unwrap();
            assert_eq!(
                String::from_utf16(&name[..name.len() - 1]).unwrap(),
                format!(r"\\.\pipe\loors-diagnostic-{nonce}")
            );
            for bad in [
                "",
                "remote",
                "../test",
                "0123456789abcdef0123456789abcdeF",
                "0123456789abcdef0123456789abcdef\\",
                "0123456789abcdef0123456789abcdef\0",
            ] {
                assert!(diagnostic_pipe_name(bad).is_err());
            }
        }

        #[test]
        fn broker_environment_is_sorted_and_only_requests_allowed_names() {
            let mut keys = Vec::new();
            let block = broker_environment_from(|key| {
                keys.push(key.to_owned());
                match key {
                    "APPDATA" => Some("C:\\Users\\Test\\AppData\\Roaming".into()),
                    "LOORS_WINDOWS_JOB_CPU_PERCENT" => Some("50".into()),
                    "SystemRoot" => Some("C:\\Windows".into()),
                    _ => None,
                }
            })
            .unwrap();
            assert!(keys
                .windows(2)
                .all(|pair| pair[0].to_ascii_lowercase() < pair[1].to_ascii_lowercase()));
            assert!(!keys
                .iter()
                .any(|key| key == "OPENAI_API_KEY" || key == "PATH"));
            let expected: Vec<u16> = "APPDATA=C:\\Users\\Test\\AppData\\Roaming\0LOORS_WINDOWS_JOB_CPU_PERCENT=50\0SystemRoot=C:\\Windows\0\0"
                .encode_utf16().collect();
            assert_eq!(block, expected);
            assert_eq!(broker_environment_from(|_| None).unwrap(), vec![0, 0]);
        }

        #[test]
        fn fixed_broker_command_line_parses_as_single_json_argument() {
            use windows_sys::Win32::Foundation::LocalFree;
            #[link(name = "shell32")]
            extern "system" {
                fn CommandLineToArgvW(command: *const u16, count: *mut i32) -> *mut *mut u16;
            }
            let command: Vec<u16> = FIXED_BROKER_COMMAND_LINE
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let mut count = 0;
            let raw = unsafe { CommandLineToArgvW(command.as_ptr(), &mut count) };
            assert!(!raw.is_null());
            let args = (|| -> io::Result<Vec<std::ffi::OsString>> {
                if count != 3 {
                    return Err(io::Error::other("Unexpected broker argument count"));
                }
                (0..count as usize)
                    .map(|index| read_native_wide(unsafe { *raw.add(index) }))
                    .collect()
            })();
            unsafe {
                LocalFree(raw.cast());
            }
            let args = args.unwrap();
            assert_eq!(args[1], std::ffi::OsStr::new("--appcontainer-broker"));
            assert_eq!(
                args[2],
                std::ffi::OsStr::new(r#"{"version":1,"operation":"self_test"}"#)
            );
        }

        // Exercise the actual native creation path without ever resuming the
        // primary thread. Closing the job must terminate the suspended child.
        #[test]
        #[ignore = "requires Windows 10+ with AppContainer and job-list support"]
        fn job_membership_exists_before_resume_and_closing_job_kills_child() {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::JobObjects::IsProcessInJob;
            use windows_sys::Win32::System::Threading::{
                CreateProcessW, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
                CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
                STARTF_USESTDHANDLES, STARTUPINFOEXW,
            };
            let mut profile = Profile::create().unwrap();
            let workspace = profile.private_workspace().unwrap();
            let job = super::super::WindowsJob::new().unwrap();
            let (stdio, _capture) = ChildStdio::create().unwrap();
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
            let app: Vec<u16> = system
                .join("cmd.exe")
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            let cwd: Vec<u16> = workspace.as_os_str().encode_wide().chain(Some(0)).collect();
            let mut command: Vec<u16> = "cmd.exe /d /c exit 0"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let environment = [0u16; 2];
            profile.lease.mark(false).unwrap();
            profile.cleanup_safe = false;
            let (process, _thread) = stdio
                .with_inheritance(|stdio| {
                    let attrs = profile.attributes(stdio, &job)?;
                    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
                    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
                    startup.lpAttributeList = attrs.as_ptr();
                    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                    startup.StartupInfo.hStdInput = stdio.stdin.as_raw_handle();
                    startup.StartupInfo.hStdOutput = stdio.stdout.as_raw_handle();
                    startup.StartupInfo.hStdError = stdio.stderr.as_raw_handle();
                    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
                    if unsafe {
                        CreateProcessW(
                            app.as_ptr(),
                            command.as_mut_ptr(),
                            null(),
                            null(),
                            1,
                            CREATE_SUSPENDED
                                | CREATE_NO_WINDOW
                                | CREATE_UNICODE_ENVIRONMENT
                                | EXTENDED_STARTUPINFO_PRESENT,
                            environment.as_ptr().cast(),
                            cwd.as_ptr(),
                            &startup.StartupInfo,
                            &mut info,
                        )
                    } == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(unsafe {
                        (
                            OwnedHandle::from_raw_handle(info.hProcess),
                            OwnedHandle::from_raw_handle(info.hThread),
                        )
                    })
                })
                .unwrap();
            let mut member = 0;
            let verified = unsafe {
                IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member)
            } != 0
                && member != 0;
            let was_suspended = !process_has_exited(&process, 0);
            drop(job);
            let killed_by_job = process_has_exited(&process, 5000);
            if !killed_by_job {
                // Even a regression in the test must not leave a suspended process.
                unsafe {
                    TerminateProcess(process.as_raw_handle(), 1);
                }
            }
            profile.cleanup_safe = process_has_exited(&process, 5000);
            assert!(verified && was_suspended && killed_by_job);
        }

        #[test]
        #[ignore = "requires a Windows user profile with AppContainer support"]
        fn profile_and_security_attributes_can_be_created() {
            let profile = Profile::create().expect("create isolated profile");
            let (stdio, _capture) = ChildStdio::create().expect("create pipes");
            stdio
                .with_inheritance(|stdio| {
                    let job = super::super::WindowsJob::new()?;
                    let attrs = profile.attributes(stdio, &job)?;
                    assert!(!attrs.as_ptr().is_null());
                    Ok(())
                })
                .expect("initialize security capabilities");
            drop(profile);
        }
    }
}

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
pub(crate) mod pending_review {
    use super::{
        broker_workspace::{LifecycleChange, RecoveryGroup},
        PendingAppContainerChanges, PendingAppContainerLifecycle, ReviewEntry,
    };
    use std::{
        collections::HashMap,
        io,
        path::Path,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        },
        time::{Duration, Instant},
    };

    const MAX_BATCHES: usize = 4;
    const TTL: Duration = Duration::from_secs(600);
    const MAX_TEXT_BYTES: usize = 65536;

    #[derive(serde::Serialize)]
    pub(crate) struct ReviewItem {
        pub(crate) id: String,
        pub(crate) relative: String,
    }

    #[derive(serde::Serialize)]
    pub(crate) struct ReviewContent {
        pub(crate) relative: String,
        pub(crate) before: Option<String>,
        pub(crate) after: Option<String>,
        pub(crate) before_bytes: usize,
        pub(crate) after_bytes: usize,
        pub(crate) before_sha256: String,
        pub(crate) after_sha256: String,
        pub(crate) operation: &'static str,
        pub(crate) before_absent: bool,
        pub(crate) after_absent: bool,
        pub(crate) reviewable: bool,
    }

    #[derive(Debug, serde::Serialize)]
    pub(crate) struct ReviewDecision {
        relative: String,
        status: &'static str,
    }

    pub(crate) struct ReviewReceipt {
        pub(crate) project: std::path::PathBuf,
        pub(crate) decisions: Vec<ReviewDecision>,
    }

    enum Pending {
        Replacement(PendingAppContainerChanges),
        Lifecycle(PendingAppContainerLifecycle),
    }

    impl Pending {
        fn project(&self) -> &Path {
            match self {
                Self::Replacement(p) => &p.project,
                Self::Lifecycle(p) => &p.project,
            }
        }

        fn changed_paths(&self) -> Vec<&str> {
            match self {
                Self::Replacement(p) => p.changed_paths(),
                Self::Lifecycle(p) => p.changed_paths(),
            }
        }

        fn review(&self, relative: &str) -> Option<ReviewEntry<'_>> {
            match self {
                Self::Replacement(p) => p
                    .review(relative)
                    .map(|(before, after)| ("replace", Some(before), Some(after))),
                Self::Lifecycle(p) => p.review(relative),
            }
        }

        fn remove(&mut self, relative: &str) {
            match self {
                Self::Replacement(p) => p.proposals.retain(|p| p.relative != relative),
                Self::Lifecycle(p) => p.changes.retain(|change| match change {
                    LifecycleChange::Create { relative: name, .. }
                    | LifecycleChange::Replace { relative: name, .. }
                    | LifecycleChange::Delete { relative: name, .. } => name != relative,
                }),
            }
        }

        fn apply(
            &mut self,
            relative: &str,
            cancelled: &AtomicBool,
            group: &RecoveryGroup,
            approve: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        ) -> io::Result<std::path::PathBuf> {
            match self {
                Self::Replacement(p) => p.apply_one(relative, cancelled, |path, before, after| {
                    approve(path, "replace", Some(before), Some(after))
                }),
                Self::Lifecycle(p) => {
                    p.apply_one_grouped(relative, cancelled, Some(group), approve)
                }
            }
        }
    }

    struct Batch {
        pending: Option<Pending>,
        group_id: String,
        proposed: usize,
        project: std::path::PathBuf,
        tickets: HashMap<String, String>,
        decisions: Vec<ReviewDecision>,
    }

    impl Batch {
        fn finish(&mut self, relative: String, status: &'static str) {
            self.decisions.push(ReviewDecision { relative, status });
            // Completed reviews retain only a small receipt, never file
            // contents or handles that would keep the project locked.
            if self.tickets.is_empty() {
                self.pending.take();
            }
        }
    }

    struct Entry {
        expires: Instant,
        cancelled: AtomicBool,
        batch: Mutex<Batch>,
    }

    #[derive(Default)]
    pub(crate) struct Registry {
        sessions: Mutex<HashMap<String, Arc<Entry>>>,
    }

    fn unavailable() -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "Pending review unavailable")
    }

    fn busy() -> io::Error {
        io::Error::other("Pending review is busy")
    }

    fn valid_session(session: &str) -> bool {
        !session.is_empty()
            && session.len() <= 128
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }

    fn valid_ticket(id: &str) -> bool {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn ticket() -> io::Result<String> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Review identity unavailable"))?;
        Ok(hex::encode(bytes))
    }

    fn safe_text(bytes: &[u8]) -> Option<String> {
        if bytes.len() > MAX_TEXT_BYTES {
            return None;
        }
        let text = std::str::from_utf8(bytes).ok()?;
        // Never render terminal escapes, bidi controls or invisible format
        // controls as ordinary text in a security confirmation.
        if text.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
        }) {
            return None;
        }
        Some(text.to_owned())
    }

    fn review_content(
        relative: &str,
        operation: &'static str,
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> ReviewContent {
        use sha2::{Digest, Sha256};
        let before_text = before.and_then(safe_text);
        let after_text = after.and_then(safe_text);
        let shape = matches!(
            (operation, before.is_some(), after.is_some()),
            ("create", false, true) | ("delete", true, false) | ("replace", true, true)
        );
        let reviewable = shape
            && (before.is_none() || before_text.is_some())
            && (after.is_none() || after_text.is_some());
        ReviewContent {
            relative: relative.to_owned(),
            before: before_text,
            after: after_text,
            before_bytes: before.map_or(0, |bytes| bytes.len()),
            after_bytes: after.map_or(0, |bytes| bytes.len()),
            before_sha256: before
                .map(|bytes| hex::encode(Sha256::digest(bytes)))
                .unwrap_or_default(),
            after_sha256: after
                .map(|bytes| hex::encode(Sha256::digest(bytes)))
                .unwrap_or_default(),
            operation,
            before_absent: before.is_none(),
            after_absent: after.is_none(),
            reviewable,
        }
    }

    impl Registry {
        fn prune(sessions: &mut HashMap<String, Arc<Entry>>) {
            sessions.retain(|_, entry| {
                if Instant::now() >= entry.expires {
                    entry.cancelled.store(true, Ordering::Release);
                }
                // A cancelled or expired in-flight confirmation still
                // occupies capacity until its worker releases the batch.
                // Otherwise repeated expiry could bypass the memory bound.
                match entry.batch.try_lock() {
                    Ok(batch) => {
                        !entry.cancelled.load(Ordering::Acquire)
                            && (!batch.tickets.is_empty() || !batch.decisions.is_empty())
                    }
                    Err(std::sync::TryLockError::WouldBlock) => true,
                    Err(std::sync::TryLockError::Poisoned(_)) => false,
                }
            });
        }

        pub(crate) fn register(
            &self,
            session: &str,
            pending: PendingAppContainerChanges,
        ) -> io::Result<Vec<ReviewItem>> {
            self.register_pending(session, Pending::Replacement(pending))
        }

        pub(crate) fn register_lifecycle(
            &self,
            session: &str,
            pending: PendingAppContainerLifecycle,
        ) -> io::Result<Vec<ReviewItem>> {
            self.register_pending(session, Pending::Lifecycle(pending))
        }

        fn register_pending(&self, session: &str, pending: Pending) -> io::Result<Vec<ReviewItem>> {
            if !valid_session(session) {
                return Err(unavailable());
            }
            let mut sessions = self.sessions.lock().map_err(|_| busy())?;
            Self::prune(&mut sessions);
            if sessions.contains_key(session) || sessions.len() >= MAX_BATCHES {
                return Err(io::Error::other("Pending review capacity reached"));
            }
            let mut items = Vec::new();
            let mut tickets = HashMap::new();
            for relative in pending.changed_paths() {
                let id = ticket()?;
                if tickets.insert(id.clone(), relative.to_owned()).is_some() {
                    return Err(io::Error::other("Review identity collision"));
                }
                items.push(ReviewItem {
                    id,
                    relative: relative.to_owned(),
                });
            }
            if !items.is_empty() {
                sessions.insert(
                    session.to_owned(),
                    Arc::new(Entry {
                        expires: Instant::now() + TTL,
                        cancelled: AtomicBool::new(false),
                        batch: Mutex::new(Batch {
                            group_id: ticket()?,
                            proposed: items.len(),
                            project: pending.project().to_path_buf(),
                            pending: Some(pending),
                            tickets,
                            decisions: Vec::new(),
                        }),
                    }),
                );
            }
            Ok(items)
        }

        fn entry(&self, session: &str) -> io::Result<Arc<Entry>> {
            if !valid_session(session) {
                return Err(unavailable());
            }
            let mut sessions = self.sessions.lock().map_err(|_| busy())?;
            Self::prune(&mut sessions);
            sessions.get(session).cloned().ok_or_else(unavailable)
        }

        pub(crate) fn list(&self, session: &str) -> io::Result<Vec<ReviewItem>> {
            let entry = self.entry(session)?;
            let batch = entry.batch.try_lock().map_err(|_| busy())?;
            Self::ensure_live(&entry)?;
            let mut items: Vec<_> = batch
                .tickets
                .iter()
                .map(|(id, relative)| ReviewItem {
                    id: id.clone(),
                    relative: relative.clone(),
                })
                .collect();
            items.sort_by(|a, b| a.relative.cmp(&b.relative));
            Ok(items)
        }

        fn ensure_live(entry: &Entry) -> io::Result<()> {
            if entry.cancelled.load(Ordering::Acquire) || Instant::now() >= entry.expires {
                return Err(unavailable());
            }
            Ok(())
        }

        pub(crate) fn review(&self, session: &str, id: &str) -> io::Result<ReviewContent> {
            if !valid_ticket(id) {
                return Err(unavailable());
            }
            let entry = self.entry(session)?;
            let batch = entry.batch.try_lock().map_err(|_| busy())?;
            Self::ensure_live(&entry)?;
            let relative = batch.tickets.get(id).ok_or_else(unavailable)?;
            let (operation, before, after) = batch
                .pending
                .as_ref()
                .and_then(|pending| pending.review(relative))
                .ok_or_else(unavailable)?;
            Ok(review_content(relative, operation, before, after))
        }

        pub(crate) fn reject(&self, session: &str, id: &str) -> io::Result<()> {
            if !valid_ticket(id) {
                return Err(unavailable());
            }
            let entry = self.entry(session)?;
            let mut batch = entry.batch.try_lock().map_err(|_| busy())?;
            Self::ensure_live(&entry)?;
            let relative = batch.tickets.remove(id).ok_or_else(unavailable)?;
            if let Some(pending) = batch.pending.as_mut() {
                pending.remove(&relative);
            }
            batch.finish(relative, "rejected");
            drop(batch);
            self.prune_empty();
            Ok(())
        }

        pub(crate) fn apply(
            &self,
            session: &str,
            id: &str,
            approve: impl FnOnce(&Path, &[u8], &[u8]) -> bool,
        ) -> io::Result<()> {
            self.apply_lifecycle(session, id, |path, operation, before, after| {
                match (operation, before, after) {
                    ("replace", Some(before), Some(after)) => approve(path, before, after),
                    _ => false,
                }
            })
        }

        pub(crate) fn apply_lifecycle(
            &self,
            session: &str,
            id: &str,
            approve: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
        ) -> io::Result<()> {
            if !valid_ticket(id) {
                return Err(unavailable());
            }
            let entry = self.entry(session)?;
            // No global registry lock is held during the confirmation or
            // write. Other requests for this same batch fail as busy.
            let mut batch = entry.batch.try_lock().map_err(|_| busy())?;
            Self::ensure_live(&entry)?;
            let relative = batch.tickets.get(id).ok_or_else(unavailable)?.clone();
            let (operation, before, after) = batch
                .pending
                .as_ref()
                .and_then(|pending| pending.review(&relative))
                .ok_or_else(unavailable)?;
            if !review_content(&relative, operation, before, after).reviewable {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Full text review unavailable",
                ));
            }
            // Consume the ticket even when confirmation is denied or a
            // conflict is discovered. A retry requires a fresh proposal.
            batch.tickets.remove(id);
            let group = RecoveryGroup {
                id: batch.group_id.clone(),
                ordinal: batch.decisions.len() + 1,
                proposed: batch.proposed,
            };
            let pending = batch.pending.as_mut().ok_or_else(unavailable)?;
            let result = pending.apply(
                &relative,
                &entry.cancelled,
                &group,
                |path, operation, before, after| {
                    Self::ensure_live(&entry).is_ok()
                        && approve(path, operation, before, after)
                        && Self::ensure_live(&entry).is_ok()
                },
            );
            pending.remove(&relative);
            let status = match &result {
                Ok(_) => "applied",
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => "not_approved",
                Err(error) if error.kind() == io::ErrorKind::Interrupted => "cancelled",
                Err(_) => "unverified_failure",
            };
            batch.finish(relative, status);
            drop(batch);
            self.prune_empty();
            result.map(|_| ())
        }

        // Consume a completed receipt once, at the beginning of a new
        // turn. Pending tickets or an in-flight write block continuation.
        pub(crate) fn take_receipt(&self, session: &str) -> io::Result<Option<ReviewReceipt>> {
            if !valid_session(session) {
                return Err(unavailable());
            }
            let mut sessions = self.sessions.lock().map_err(|_| busy())?;
            Self::prune(&mut sessions);
            let Some(entry) = sessions.get(session).cloned() else {
                return Ok(None);
            };
            let mut batch = entry.batch.try_lock().map_err(|_| busy())?;
            Self::ensure_live(&entry)?;
            if !batch.tickets.is_empty() {
                return Err(io::Error::other("Pending isolated changes require review"));
            }
            let receipt = ReviewReceipt {
                project: batch.project.clone(),
                decisions: std::mem::take(&mut batch.decisions),
            };
            drop(batch);
            sessions.remove(session);
            Ok(Some(receipt))
        }

        fn prune_empty(&self) {
            if let Ok(mut sessions) = self.sessions.lock() {
                Self::prune(&mut sessions);
            }
        }

        pub(crate) fn clear_session(&self, session: &str) {
            if let Ok(mut sessions) = self.sessions.lock() {
                if let Some(entry) = sessions.get(session) {
                    entry.cancelled.store(true, Ordering::Release);
                }
                Self::prune(&mut sessions);
            }
        }

        pub(crate) fn clear_all(&self) {
            if let Ok(mut sessions) = self.sessions.lock() {
                for entry in sessions.values() {
                    entry.cancelled.store(true, Ordering::Release);
                }
                Self::prune(&mut sessions);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn review_text_rejects_binary_and_invisible_control_sequences() {
            assert_eq!(
                safe_text(b"hello\r\nworld\t").as_deref(),
                Some("hello\r\nworld\t")
            );
            for bytes in [
                b"\xff".as_slice(),
                b"\x1b[31m".as_slice(),
                b"a\0b".as_slice(),
                "a\u{202e}b".as_bytes(),
                "a\u{200b}b".as_bytes(),
            ] {
                assert!(safe_text(bytes).is_none());
            }
            assert!(safe_text(&vec![b'a'; MAX_TEXT_BYTES + 1]).is_none());
            assert!(!review_content("a.bin", "replace", Some(b"\xff"), Some(b"new")).reviewable);
            assert!(review_content("a.txt", "replace", Some(b"old"), Some(b"new")).reviewable);
        }

        #[test]
        fn lifecycle_review_distinguishes_empty_and_absent() {
            let creation = review_content("a.txt", "create", None, Some(b""));
            assert!(creation.reviewable && creation.before_absent && !creation.after_absent);
            assert_eq!(creation.before, None);
            assert_eq!(creation.after.as_deref(), Some(""));
            assert!(creation.before_sha256.is_empty());
            assert_eq!(creation.after_sha256.len(), 64);
            let deletion = review_content("a.txt", "delete", Some(b""), None);
            assert!(deletion.reviewable && deletion.after_absent && !deletion.before_absent);
            assert!(!review_content("a.txt", "replace", None, Some(b"")).reviewable);
            assert!(!review_content("a.txt", "create", None, Some(b"\xff")).reviewable);
        }

        fn pending(project: &Path) -> PendingAppContainerChanges {
            use super::super::{broker_workspace, AppContainerCommandResult};
            let project = project.canonicalize().unwrap();
            std::fs::write(project.join("a.txt"), b"before").unwrap();
            std::fs::write(project.join("b.txt"), b"other").unwrap();
            let original = broker_workspace::read_approved(&project, &["a.txt", "b.txt"]).unwrap();
            let wire = broker_workspace::encode_wire(&[
                broker_workspace::ApprovedFile {
                    relative: "a.txt",
                    bytes: b"after",
                },
                broker_workspace::ApprovedFile {
                    relative: "b.txt",
                    bytes: b"changed",
                },
            ])
            .unwrap();
            let proposals =
                broker_workspace::proposals_from_wire(&original.files(), &wire).unwrap();
            let pinned_root = broker_workspace::open_native_directory(&project).unwrap();
            PendingAppContainerChanges {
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
            }
        }

        #[test]
        fn lifecycle_registry_uses_one_session_gate_for_all_operations() {
            use super::super::{broker_workspace, AppContainerCommandResult};
            let root = tempfile::tempdir().unwrap();
            let project = root.path().canonicalize().unwrap();
            std::fs::write(project.join("delete.txt"), b"old").unwrap();
            let original = broker_workspace::read_lifecycle_root(
                &project,
                &["create.txt", "delete.txt"],
                true,
            )
            .unwrap();
            let pinned_root = broker_workspace::open_native_directory(&project).unwrap();
            let changes = vec![
                LifecycleChange::Create {
                    relative: "create.txt".into(),
                    bytes: Vec::new(),
                },
                LifecycleChange::Delete {
                    relative: "delete.txt".into(),
                    original_sha256: {
                        use sha2::{Digest, Sha256};
                        Sha256::digest(b"old").into()
                    },
                },
            ];
            let pending = PendingAppContainerLifecycle {
                output: AppContainerCommandResult {
                    exit_code: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    stdout_truncated: false,
                    stderr_truncated: false,
                },
                project: project.clone(),
                pinned_root,
                original,
                changes,
            };
            let registry = Registry::default();
            let items = registry.register_lifecycle("session-a", pending).unwrap();
            let create = items.iter().find(|i| i.relative == "create.txt").unwrap();
            let delete = items.iter().find(|i| i.relative == "delete.txt").unwrap();
            assert!(registry.review("session-b", &create.id).is_err());
            assert!(registry.take_receipt("session-a").is_err());
            let review = registry.review("session-a", &create.id).unwrap();
            assert!(review.reviewable && review.before_absent && !review.after_absent);
            assert!(registry
                .apply_lifecycle("session-a", &create.id, |_, op, before, after| {
                    assert_eq!(op, "create");
                    assert_eq!(before, None);
                    assert_eq!(after, Some(&b""[..]));
                    false
                })
                .is_err());
            assert!(registry.review("session-a", &create.id).is_err());
            registry.reject("session-a", &delete.id).unwrap();
            assert_eq!(
                registry
                    .take_receipt("session-a")
                    .unwrap()
                    .unwrap()
                    .decisions
                    .len(),
                2
            );
            assert!(!project.join("create.txt").exists());
            assert_eq!(std::fs::read(project.join("delete.txt")).unwrap(), b"old");
        }

        #[test]
        fn registry_rejects_cross_session_replay_and_consumes_denied_ticket() {
            let root = tempfile::tempdir().unwrap();
            let registry = Registry::default();
            let items = registry
                .register("session-a", pending(root.path()))
                .unwrap();
            assert_eq!(items.len(), 2);
            let id = &items[0].id;
            assert!(registry.review("session-b", id).is_err());
            assert!(registry.reject("session-b", id).is_err());
            assert!(registry
                .apply("session-b", id, |_, _, _| panic!("wrong session"))
                .is_err());
            let review = registry.review("session-a", id).unwrap();
            assert!(review.reviewable);
            assert_eq!(review.before.as_deref(), Some("before"));
            assert_eq!(review.after.as_deref(), Some("after"));
            // Explicit rejection consumes the ticket and leaves other
            // independently reviewable changes intact.
            registry.reject("session-a", id).unwrap();
            assert!(registry.review("session-a", id).is_err());
            assert_eq!(registry.list("session-a").unwrap().len(), 1);
            assert_eq!(std::fs::read(root.path().join("a.txt")).unwrap(), b"before");
            registry.clear_session("session-a");
            assert!(registry.review("session-a", &items[1].id).is_err());
            assert_eq!(std::fs::read(root.path().join("b.txt")).unwrap(), b"other");
        }

        #[test]
        fn completed_receipt_is_single_use_and_releases_project_snapshot() {
            let root = tempfile::tempdir().unwrap();
            let registry = Registry::default();
            let items = registry
                .register("session-a", pending(root.path()))
                .unwrap();
            assert!(registry.take_receipt("session-a").is_err());
            assert!(registry.take_receipt("session-b").unwrap().is_none());
            for item in &items {
                registry.reject("session-a", &item.id).unwrap();
            }
            assert!(registry.list("session-a").unwrap().is_empty());
            {
                let entry = registry.entry("session-a").unwrap();
                assert!(entry.batch.lock().unwrap().pending.is_none());
            }
            let receipt = registry.take_receipt("session-a").unwrap().unwrap();
            assert_eq!(receipt.project, root.path().canonicalize().unwrap());
            assert_eq!(receipt.decisions.len(), 2);
            assert!(receipt.decisions.iter().all(|d| d.status == "rejected"));
            assert!(registry.take_receipt("session-a").unwrap().is_none());
            assert_eq!(std::fs::read(root.path().join("a.txt")).unwrap(), b"before");
        }

        #[test]
        fn expiry_and_cancellation_keep_busy_batch_reserved_until_release() {
            let root = tempfile::tempdir().unwrap();
            let registry = Registry::default();
            let items = registry
                .register("session-a", pending(root.path()))
                .unwrap();
            {
                let mut sessions = registry.sessions.lock().unwrap();
                Arc::get_mut(sessions.get_mut("session-a").unwrap())
                    .unwrap()
                    .expires = Instant::now() - Duration::from_secs(1);
            }
            assert!(registry.review("session-a", &items[0].id).is_err());
            let _ = registry
                .register("session-a", pending(root.path()))
                .unwrap();
            let entry = registry.entry("session-a").unwrap();
            let worker = entry.batch.lock().unwrap();
            registry.clear_session("session-a");
            assert!(entry.cancelled.load(Ordering::Acquire));
            assert!(registry.sessions.lock().unwrap().contains_key("session-a"));
            drop(worker);
            registry.prune_empty();
            assert!(!registry.sessions.lock().unwrap().contains_key("session-a"));
        }

        #[test]
        fn opaque_ticket_and_session_validation() {
            let id = ticket().unwrap();
            assert!(valid_ticket(&id));
            assert!(!valid_ticket("../a.txt"));
            assert!(valid_session("session-123"));
            assert!(!valid_session("../session"));
            assert!(Registry::default().review("session-123", &id).is_err());
        }
    }
}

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
