//! How isolated commands must be, and which workspaces they may touch.

use serde_json::json;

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

pub(in crate::tools) fn check_workspace_containment(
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
pub(in crate::tools) fn workspace_policy_uses_component_containment() {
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
pub(in crate::tools) fn shell_mode_allowed(mode: &str, required: bool) -> bool {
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

pub(in crate::tools) fn shell_preference_path() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("loors").join("shell.json"))
}

/// What the interface shows about how commands are isolated here.
pub(crate) fn shell_isolation_status() -> serde_json::Value {
    serde_json::json!({
        "mode": load_shell_isolation(),
        "platform": std::env::consts::OS,
        "overridden": shell_isolation_overridden(),
        "isolatedToolsRequired": isolated_tools_required(),
    })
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
pub(in crate::tools) fn required_isolation_rejects_host_shell() {
    assert!(!shell_mode_allowed("host", true));
    assert!(!shell_mode_allowed("windows", true));
    assert!(shell_mode_allowed("linux-cgroup", true));
    assert!(shell_mode_allowed("macos", true));
    assert!(shell_mode_allowed("host", false));
}

// Automatically choose the supported platform's isolation mechanism.
// Windows Job Objects provide resource/process containment, not filesystem or
// network isolation; the restrictive policy must still reject that backend.
pub(in crate::tools) fn automatic_shell_mode(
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
