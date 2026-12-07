pub mod bg_tasks;
mod catalog;
mod dispatch;
mod files;
#[cfg(any(target_os = "linux", windows))]
#[allow(unused_imports)] // Public to the rest of the crate for secure workspace reads.
pub(crate) use files::{isolated_list_paths, isolated_read_text_with_limit};
#[cfg(target_os = "linux")]
pub(crate) use files::{isolated_mutate_text, undo_isolated_mutation};
mod web;
pub use catalog::tool_definitions;
#[allow(unused_imports)] // Public settings API is consumed by the desktop feature.
pub use web::{
    load_web_fetch_settings, save_web_fetch_settings, WebFetchSettings, DEFAULT_FETCH_USER_AGENT,
};
mod binary;
mod browser;
pub mod commands;
pub mod docs;
pub(crate) mod pdf_pages;
pub(crate) mod report;
pub(crate) mod research;
pub mod scheduler;
pub(crate) mod spreadsheet;
pub(crate) mod templates;

pub use bg_tasks::{get_bg_task_status, kill_bg_task, start_bg_task};
#[cfg(feature = "desktop")]
pub use browser::BrowserInteractResponse;
pub use browser::{
    browser_interact, set_browser_frame_listener, set_browser_screencast_listener,
    shutdown_browser, BrowserInteractRequest,
};
pub use scheduler::{cancel_scheduled_task, list_scheduled_tasks, schedule_task};

use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::process::Command;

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

    fn failure(status: ToolStatus, message: impl Into<String>) -> Self {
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

#[cfg(test)]
mod typed_result_tests;

const IGNORED_DIRS: &[&str] = &[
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

pub(crate) fn resolve_safe_path(workspace: &str, rel: &str) -> Result<PathBuf, String> {
    let base = workspace_root(workspace)?;
    let rel_path = Path::new(rel);
    if rel_path.has_root() || matches!(rel_path.components().next(), Some(Component::Prefix(_))) {
        return Err("Only relative paths inside the workspace are allowed.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(
                "Path rejected: leaving the workspace with '..' is not allowed.".to_string(),
            );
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
                    return Err("Path rejected: the destination is outside the workspace.".into());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(resolved)
}

const MAX_EDIT_BYTES: usize = 2 * 1024 * 1024;
// Serialize native file mutations made by this Loors process. External writers
// do not participate; this is not a cross-process locking guarantee.
static WORKSPACE_MUTATIONS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_editable_file(path: &Path) -> std::io::Result<String> {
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

fn atomic_write_workspace_file(path: &Path, content: &str) -> std::io::Result<()> {
    atomic_write_workspace_file_checked(path, content, None)
}

fn atomic_write_workspace_file_checked(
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

#[cfg(test)]
#[test]
fn checked_atomic_edit_rejects_stale_content() {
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
fn restore_file_state_rejects_newer_content_and_recreated_files() {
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

pub fn compute_compact_diff(
    old: Option<&str>,
    new: Option<&str>,
    rel_path: &str,
) -> (String, usize, usize) {
    let old_lines: Vec<&str> = old.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = new.map(|s| s.lines().collect()).unwrap_or_default();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix + prefix < old_lines.len()
        && suffix + prefix < new_lines.len()
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid_end = old_lines.len().saturating_sub(suffix);
    let new_mid_end = new_lines.len().saturating_sub(suffix);
    let removed = old_mid_end.saturating_sub(prefix);
    let added = new_mid_end.saturating_sub(prefix);

    let ctx_start = prefix.saturating_sub(2);
    let ctx_old_end = (old_mid_end + 2).min(old_lines.len());
    let ctx_new_end = (new_mid_end + 2).min(new_lines.len());

    let mut diff = format!("--- a/{rel_path}\n+++ b/{rel_path}\n");
    for l in &old_lines[ctx_start..prefix] {
        diff.push_str(&format!("  {l}\n"));
    }
    for l in old_lines[prefix..old_mid_end].iter().take(40) {
        diff.push_str(&format!("- {l}\n"));
    }
    if removed > 40 {
        diff.push_str(&format!("- ... (+{} lines removed)\n", removed - 40));
    }
    for l in new_lines[prefix..new_mid_end].iter().take(40) {
        diff.push_str(&format!("+ {l}\n"));
    }
    if added > 40 {
        diff.push_str(&format!("+ ... (+{} lines added)\n", added - 40));
    }
    for l in &new_lines[new_mid_end..ctx_new_end] {
        if ctx_old_end > old_mid_end || !l.is_empty() {
            diff.push_str(&format!("  {l}\n"));
        }
    }

    if diff.len() > 4000 {
        let end = diff.floor_char_boundary(4000);
        diff = format!("{}\n... [diff truncado]", &diff[..end]);
    }

    (diff.trim_end().to_string(), added, removed)
}

pub async fn execute_tool_cancellable(
    workspace: &str,
    name: &str,
    args: &Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> String {
    execute_tool_result_cancellable(workspace, name, args, cancel)
        .await
        .into_message()
}

fn validate_tool_input(name: &str, args: &Value) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 256
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("Invalid tool name".into());
    }
    if !args.is_object() {
        return Err("Tool arguments must be a JSON object".into());
    }
    let mut pending = vec![(args, 0usize)];
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if depth > 32 || nodes > 16384 {
            return Err("Tool argument complexity exceeds limit".into());
        }
        match value {
            Value::String(s) => bytes = bytes.saturating_add(s.len()),
            Value::Object(map) => {
                if map.len() > 16384usize.saturating_sub(pending.len()) {
                    return Err("Too many tool arguments".into());
                }
                for (key, child) in map {
                    bytes = bytes.saturating_add(key.len());
                    pending.push((child, depth + 1));
                }
            }
            Value::Array(items) => {
                if items.len() > 16384usize.saturating_sub(pending.len()) {
                    return Err("Too many tool arguments".into());
                }
                pending.extend(items.iter().map(|child| (child, depth + 1)));
            }
            _ => {}
        }
        if bytes > 1024 * 1024 {
            return Err("Tool argument size exceeds limit".into());
        }
    }
    Ok(())
}

pub(crate) fn isolated_dispatch_allowed(name: &str) -> bool {
    // Windows host Job Objects are not a filesystem sandbox. Its broker is
    // exposed separately by the desktop agent and never by generic dispatch.
    (cfg!(any(target_os = "linux", target_os = "macos"))
        && matches!(name, "run_cmd" | "debug_crash" | "differential_test"))
        || (cfg!(target_os = "linux")
            && matches!(
                name,
                "read_file"
                    | "write_file"
                    | "list_files"
                    | "find_files"
                    | "grep_search"
                    | "edit_file"
                    | "delete_file"
            ))
        || (cfg!(windows)
            && matches!(
                name,
                "read_file" | "list_files" | "find_files" | "grep_search"
            ))
}

fn enforce_isolated_dispatch(name: &str) -> Result<(), String> {
    if commands::isolated_tools_required() && !isolated_dispatch_allowed(name) {
        return Err("Tool disabled by isolated tools policy".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn isolated_dispatch_rejects_alternative_host_tools() {
    for name in [
        "sql_query",
        "docker_exec",
        "browser_action",
        "binary_inspect",
        "git_diff",
        "git_log",
        "fetch_url",
        "web_search",
        "unknown",
    ] {
        assert!(!isolated_dispatch_allowed(name));
    }
    assert_eq!(
        isolated_dispatch_allowed("run_cmd"),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    assert!(!isolated_dispatch_allowed("run_isolated_cmd"));
    assert_eq!(
        isolated_dispatch_allowed("debug_crash"),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    assert_eq!(
        isolated_dispatch_allowed("differential_test"),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    assert_eq!(
        isolated_dispatch_allowed("read_file"),
        cfg!(any(target_os = "linux", windows))
    );
    for name in ["list_files", "find_files", "grep_search"] {
        assert_eq!(
            isolated_dispatch_allowed(name),
            cfg!(any(target_os = "linux", windows))
        );
    }
    assert_eq!(
        isolated_dispatch_allowed("write_file"),
        cfg!(target_os = "linux")
    );
    assert_eq!(
        isolated_dispatch_allowed("edit_file"),
        cfg!(target_os = "linux")
    );
    assert_eq!(
        isolated_dispatch_allowed("delete_file"),
        cfg!(target_os = "linux")
    );
}

pub(crate) async fn execute_tool_result_cancellable(
    workspace: &str,
    name: &str,
    args: &Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> ToolResult {
    let start = Instant::now();
    if let Err(error) = enforce_isolated_dispatch(name) {
        return ToolResult::denied(format!("Error: {error}")).elapsed(start);
    }
    if commands::isolated_tools_required() {
        if let Err(error) = workspace_root(workspace) {
            return ToolResult::denied(format!("Error: {error}")).elapsed(start);
        }
    }
    if let Err(error) = validate_tool_input(name, args) {
        return ToolResult::failed(format!("Error: {error}")).elapsed(start);
    }
    let execute = dispatch::execute_tool_typed(workspace, name, args);
    let result = if let Some(flag) = cancel {
        if flag.load(Ordering::SeqCst) {
            return ToolResult::cancelled(format!("Tool '{name}' cancelled by the user."))
                .elapsed(start);
        }
        tokio::select! {
            biased;
            res = execute => res,
            _ = async {
                while !flag.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(90)).await;
                }
            } => ToolResult::cancelled(format!("Tool '{name}' cancelled; check the state before retrying.")),
        }
    } else {
        execute.await
    };
    result.elapsed(start)
}

fn typed_read(result: Result<String, String>) -> ToolResult {
    match result {
        Ok(output) => ToolResult::success(output),
        Err(error) if error.starts_with("Path rejected:") => ToolResult::denied(error),
        Err(error) => ToolResult::failed(error),
    }
}

fn typed_json_result(output: String, success_key: &str) -> ToolResult {
    let success = serde_json::from_str::<Value>(&output)
        .ok()
        .is_some_and(|value| {
            if success_key == "ok" {
                value.get("ok").and_then(Value::as_bool) == Some(true)
            } else {
                value
                    .get(success_key)
                    .and_then(Value::as_str)
                    .is_some_and(|path| !path.is_empty())
            }
        });
    if success {
        ToolResult::success(output)
    } else {
        ToolResult::failed(output)
    }
}

pub async fn execute_tool(workspace: &str, name: &str, args: &Value) -> String {
    execute_tool_result_cancellable(workspace, name, args, None)
        .await
        .into_message()
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>, depth: usize, limit: usize) {
    if depth > 8 || out.len() >= limit {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= limit {
            break;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if IGNORED_DIRS.iter().any(|d| *d == name) {
                continue;
            }
            walk_files(root, &path, out, depth + 1, limit);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

pub(crate) fn apply_fuzzy_edit(
    content: &str,
    old_text: &str,
    new_text: &str,
) -> Option<(String, usize)> {
    if let Some(pos) = content.find(old_text) {
        let line_idx = content[..pos].matches('\n').count();
        return Some((content.replacen(old_text, new_text, 1), line_idx));
    }

    let uses_crlf = content.contains("\r\n");
    let norm_content = content.replace("\r\n", "\n");
    let norm_old = old_text.replace("\r\n", "\n");
    let norm_new = new_text.replace("\r\n", "\n");

    if let Some(pos) = norm_content.find(&norm_old) {
        let line_idx = norm_content[..pos].matches('\n').count();
        let replaced = norm_content.replacen(&norm_old, &norm_new, 1);
        let final_txt = if uses_crlf {
            replaced.replace('\n', "\r\n")
        } else {
            replaced
        };
        return Some((final_txt, line_idx));
    }

    // Fallback: unique line-trimmed block match
    let file_lines: Vec<&str> = norm_content.lines().collect();
    let old_lines: Vec<&str> = norm_old.lines().collect();
    if old_lines.is_empty() || old_lines.len() > file_lines.len() {
        return None;
    }

    let mut matched_starts = Vec::new();
    for i in 0..=file_lines.len() - old_lines.len() {
        let all_eq = old_lines
            .iter()
            .enumerate()
            .all(|(j, ol)| file_lines[i + j].trim() == ol.trim());
        if all_eq {
            matched_starts.push(i);
        }
    }

    if matched_starts.len() != 1 {
        return None;
    }

    let start_idx = matched_starts[0];
    let mut result_lines: Vec<String> = file_lines[..start_idx]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for nl in norm_new.lines() {
        result_lines.push(nl.to_string());
    }
    for after in &file_lines[start_idx + old_lines.len()..] {
        result_lines.push((*after).to_string());
    }
    let mut joined = result_lines.join("\n");
    if norm_content.ends_with('\n') {
        joined.push('\n');
    }
    let final_txt = if uses_crlf {
        joined.replace('\n', "\r\n")
    } else {
        joined
    };
    Some((final_txt, start_idx))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod workspace_read_security_tests;

#[cfg(test)]
mod atomic_write_tests;

#[cfg(test)]
mod tool_input_security_tests;

pub(crate) use bg_tasks::cancel_session_bg_tasks;
pub(crate) use scheduler::cancel_session_scheduled_tasks;
