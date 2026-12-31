//! How a tool call ended, and its result.

use super::commands;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// Status of a tool after it has run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// The tool ran successfully.
    Success,
    /// The tool hit an error (parameters, file not found, etc.).
    Failed,
    /// The tool was denied by the permission policy.
    Denied,
    /// The tool was cancelled explicitly.
    Cancelled,
    /// The tool exceeded its time limit.
    Timeout,
}

/// Typed result of a tool.
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub status: ToolStatus,
    pub output: String,
    pub error: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

impl ToolStatus {
    pub fn record_status(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "error",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
        }
    }
}

impl ToolResult {
    pub fn success(output: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Success,
            output: output.into(),
            error: None,
            exit_code: None,
            duration_ms: 0,
        }
    }

    pub(super) fn failure(status: ToolStatus, message: impl Into<String>) -> Self {
        Self {
            status,
            output: String::new(),
            error: Some(message.into()),
            exit_code: None,
            duration_ms: 0,
        }
    }

    pub fn failed(error: impl Into<String>) -> Self {
        Self::failure(ToolStatus::Failed, error)
    }
    pub fn denied(reason: impl Into<String>) -> Self {
        Self::failure(ToolStatus::Denied, reason)
    }
    pub fn cancelled(reason: impl Into<String>) -> Self {
        Self::failure(ToolStatus::Cancelled, reason)
    }
    pub fn timeout(reason: impl Into<String>) -> Self {
        Self::failure(ToolStatus::Timeout, reason)
    }

    pub fn command(exit_code: Option<i32>, output: String) -> Self {
        let mut result = Self::success(output);
        result.exit_code = exit_code;
        if exit_code != Some(0) {
            result.status = ToolStatus::Failed;
            result.error = Some("Command did not exit successfully".into());
        }
        result
    }

    pub fn from_io_error(context: &str, error: std::io::Error) -> Self {
        let message = format!("{context}: {error}");
        if error.kind() == std::io::ErrorKind::TimedOut {
            Self::timeout(message)
        } else {
            Self::failed(message)
        }
    }

    pub fn with_output(mut self, output: String) -> Self {
        self.output = output;
        self
    }

    pub fn elapsed(mut self, start: Instant) -> Self {
        self.duration_ms = start.elapsed().as_millis() as u64;
        self
    }

    pub fn into_message(self) -> String {
        if self.output.is_empty() {
            self.error.unwrap_or_default()
        } else {
            self.output
        }
    }

    pub fn into_model_message(self) -> String {
        let status = self.status.record_status();
        let body = self.into_message();
        format!("[Tool status: {status}]\n{body}")
    }
}

pub(super) const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    "__pycache__",
];

pub(crate) fn workspace_root(workspace: &str) -> Result<PathBuf, String> {
    let root = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().map_err(|e| format!("Could not get the current directory: {e}"))?
    } else {
        PathBuf::from(workspace)
    };
    if commands::isolated_tools_required() {
        commands::authorize_workspace(&root)
    } else {
        Ok(root)
    }
}

/// How the refusal of a path starts. A tool that gets it was denied; it did not fail.
pub(super) const PATH_REJECTED: &str = "Path rejected:";

pub(crate) fn resolve_safe_path(workspace: &str, rel: &str) -> Result<PathBuf, String> {
    let base = workspace_root(workspace)?;
    let rel_path = Path::new(rel);
    if rel_path.has_root() || matches!(rel_path.components().next(), Some(Component::Prefix(_))) {
        return Err("Only relative paths inside the workspace are allowed.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(format!(
                "{PATH_REJECTED} leaving the workspace with '..' is not allowed."
            ));
        }
    }
    let root = base.canonicalize().map_err(|err| err.to_string())?;
    let mut resolved = root.clone();
    for component in rel_path.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        resolved.push(part);
        match fs::symlink_metadata(&resolved) {
            Ok(_) => {
                resolved = resolved.canonicalize().map_err(|err| err.to_string())?;
                if !resolved.starts_with(&root) {
                    return Err(format!(
                        "{PATH_REJECTED} the destination is outside the workspace."
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(resolved)
}

pub(super) const MAX_EDIT_BYTES: usize = 2 * 1024 * 1024;
// Serialize native file mutations made by this Loors process. External writers
// do not participate; this is not a cross-process locking guarantee.
pub(super) static WORKSPACE_MUTATIONS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn read_editable_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_EDIT_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Not a regular file or exceeds edit limit",
        ));
    }
    let mut content = String::new();
    fs::File::open(path)?
        .take(MAX_EDIT_BYTES as u64 + 1)
        .read_to_string(&mut content)?;
    if content.len() > MAX_EDIT_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "File exceeds edit limit",
        ));
    }
    Ok(content)
}

pub(super) fn atomic_write_workspace_file(path: &Path, content: &str) -> std::io::Result<()> {
    atomic_write_workspace_file_checked(path, content, None)
}

pub(super) fn atomic_write_workspace_file_checked(
    path: &Path,
    content: &str,
    expected: Option<&str>,
) -> std::io::Result<()> {
    use std::io::Write;
    if content.len() > MAX_EDIT_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Content exceeds 2 MiB limit",
        ));
    }
    let permissions = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Not a regular file",
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Missing parent"))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    if let Some(permissions) = permissions {
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            // Do not copy setuid, setgid or sticky bits to replacement files.
            fs::Permissions::from_mode(permissions.mode() & 0o777)
        };
        temp.as_file().set_permissions(permissions)?;
    }
    temp.as_file().sync_all()?;
    if let Some(expected) = expected {
        // Detect changes made since edit_file read the original. There is
        // still a small race with writers outside Loors before persist.
        if read_editable_file(path)? != expected {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "File changed during edit; read it again before retrying",
            ));
        }
    }
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Puts `content` in a file that still says `expected`.
pub(crate) fn replace_file_text(path: &Path, content: &str, expected: &str) -> std::io::Result<()> {
    atomic_write_workspace_file_checked(path, content, Some(expected))
}

#[cfg(test)]
#[test]
pub(super) fn checked_atomic_edit_rejects_stale_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "newer external content").unwrap();
    assert!(atomic_write_workspace_file_checked(&path, "replacement", Some("stale")).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "newer external content");
    atomic_write_workspace_file_checked(&path, "replacement", Some("newer external content"))
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
}

pub fn capture_file_state(
    workspace: &str,
    rel_path: &str,
) -> Result<(PathBuf, Option<String>), String> {
    if commands::isolated_tools_required() {
        return Err("Direct snapshots disabled in isolated tools mode".into());
    }
    let abs = resolve_safe_path(workspace, rel_path)?;
    let existing = match fs::metadata(&abs) {
        Ok(m) if m.is_file() && m.len() <= 2 * 1024 * 1024 => {
            Some(read_editable_file(&abs).map_err(|e| e.to_string())?)
        }
        Ok(_) => return Err("Cannot snapshot non-regular or oversized file".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    Ok((abs, existing))
}

// An absent file has a distinct fingerprint from an empty file.
pub(crate) fn file_state_fingerprint(content: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    match content {
        Some(text) => format!("sha256:{}", hex::encode(Sha256::digest(text.as_bytes()))),
        None => "missing".into(),
    }
}

pub(crate) fn restore_file_state(
    workspace: &str,
    rel: &str,
    expected: &str,
    previous: Option<&str>,
) -> Result<(), String> {
    use std::io::Write;
    if commands::isolated_tools_required() {
        return Err("Direct restoration disabled in isolated mode".into());
    }
    let _guard = WORKSPACE_MUTATIONS
        .lock()
        .map_err(|_| "File mutation lock poisoned")?;
    let (path, current) = capture_file_state(workspace, rel)?;
    if file_state_fingerprint(current.as_deref()) != expected {
        return Err("Cannot undo: the file changed after this operation".into());
    }
    match (current.as_deref(), previous) {
        (Some(current), Some(previous)) => {
            atomic_write_workspace_file_checked(&path, previous, Some(current))
                .map_err(|e| e.to_string())
        }
        (None, Some(previous)) => {
            if previous.len() > MAX_EDIT_BYTES {
                return Err("Snapshot exceeds size limit".into());
            }
            let parent = path.parent().ok_or("Missing file parent")?;
            // No parent creation and no overwriting a newly created file.
            let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
            temp.write_all(previous.as_bytes())
                .map_err(|e| e.to_string())?;
            temp.as_file().sync_all().map_err(|e| e.to_string())?;
            temp.persist_noclobber(&path)
                .map_err(|e| e.error.to_string())?;
            Ok(())
        }
        (Some(current), None) => {
            if read_editable_file(&path).map_err(|e| e.to_string())? != current {
                return Err("Cannot undo: file changed during restoration".into());
            }
            fs::remove_file(&path).map_err(|e| e.to_string())
        }
        (None, None) => Err("No file change to undo".into()),
    }
}

#[cfg(test)]
#[test]
pub(super) fn restore_file_state_rejects_newer_content_and_recreated_files() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "newer").unwrap();
    assert!(restore_file_state(
        workspace,
        "file.txt",
        &file_state_fingerprint(Some("old edit")),
        Some("original")
    )
    .is_err());
    assert!(restore_file_state(workspace, "file.txt", "missing", Some("original")).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "newer");
    restore_file_state(
        workspace,
        "file.txt",
        &file_state_fingerprint(Some("newer")),
        Some("original"),
    )
    .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
}
