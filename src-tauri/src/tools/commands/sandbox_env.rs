//! What a sandboxed command can see: variables, home folder and paths.

use tokio::process::Command;

/// Variables every Windows process expects, none of them secret. Without `SystemDrive` and
/// `ProgramData` Windows itself writes to a folder called `%SystemDrive%` in the project, and
/// without the program folders compilers are not found.
pub(crate) const WINDOWS_ENV: &[&str] = &[
    "SystemDrive",
    "ProgramData",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "OS",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];

// Host shell commands should not inherit provider tokens or application secrets.
// This reduces accidental disclosure; it is not filesystem or network isolation.
pub(in super::super) fn restrict_shell_environment(cmd: &mut Command) {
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
    ]
    .iter()
    .chain(WINDOWS_ENV)
    {
        if let Some(value) = crate::host_env::var_os(key) {
            cmd.env(key, value);
        }
    }
    // Piped Python otherwise uses the ANSI code page on Windows.
    cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
}

// Experimental Seatbelt profile. sandbox-exec is deprecated by Apple;
// do not use it as a fallback or claim full App Sandbox support.
#[cfg(target_os = "macos")]
pub(super) fn macos_shell_command(root: &std::path::Path, script: &str) -> Result<Command, String> {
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
    let mut cmd = crate::host_env::host(Command::new(binary));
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
    use super::super::bounded_output_tools::bounded_output;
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

// The "sandbox" mode confines writes, not reads: commands can read the whole
// system and HOME (toolchains, git and ssh configuration) and use the network,
// but may only modify the project, temporary files and these per-user
// toolchain and package-cache directories (relative to HOME).
#[cfg(any(test, target_os = "linux"))]
pub(super) const SANDBOX_HOME_WRITABLE: &[&str] = &[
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
pub(super) const SANDBOX_HOME_HIDDEN_DIRS: &[&str] = &[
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
pub(super) const SANDBOX_HOME_HIDDEN_FILES: &[&str] = &[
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
pub(super) fn sandbox_path(home: &str, host_path: Option<&str>, macos: bool) -> String {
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
pub(super) fn linux_standard_bwrap_args_with_hidden(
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
pub(super) fn linux_standard_bwrap_args(
    root: &str,
    home: &str,
    ssh_auth_sock: Option<&str>,
) -> Vec<String> {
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
pub(super) const MACOS_STANDARD_PROFILE: &str = r#"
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
pub(super) const SANDBOX_TOOLCHAIN_ENV: &[&str] = &[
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
pub(super) fn macos_standard_shell_command(
    root: &std::path::Path,
    script: &str,
) -> Result<Command, String> {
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
    let mut cmd = crate::host_env::host(Command::new(binary));
    cmd.env_clear()
        .env(
            "PATH",
            sandbox_path(
                home_text,
                crate::host_env::var("PATH").ok().as_deref(),
                true,
            ),
        )
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env(
            "LANG",
            crate::host_env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into()),
        );
    for key in SANDBOX_TOOLCHAIN_ENV {
        if let Some(value) = crate::host_env::var_os(key) {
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
