//! What the standard sandbox lets a command do, and what it hides.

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
        !joined.contains(".ssh ") && !joined.contains(".config") && !joined.contains("keyrings")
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
