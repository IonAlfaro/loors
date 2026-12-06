pub mod bg_tasks;
mod catalog;
mod dispatch;
mod files;
#[allow(unused_imports)] // Public to the rest of the crate for secure workspace reads.
pub(crate) use files::{isolated_list_paths, isolated_read_text_with_limit};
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

/// Estado de una herramienta después de su ejecución.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// La herramienta se ejecutó correctamente.
    Success,
    /// La herramienta encontró un error (parámetros, archivo no encontrado, etc.).
    Failed,
    /// La herramienta fue denegada por políticas de permisos.
    Denied,
    /// La herramienta fue cancelada explícitamente.
    Cancelled,
    /// La herramienta excedió el tiempo límite.
    Timeout,
}

/// Resultado tipado de una herramienta.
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
mod typed_result_tests {
    use super::*;
    #[test]
    fn native_exit_status_is_independent_of_stdout() {
        let result = ToolResult::command(Some(7), "exit_code: 0\nstdout:\nhello".into());
        assert_eq!(result.exit_code, Some(7));
        assert_eq!(result.status, ToolStatus::Failed);
        let result = ToolResult::command(Some(0), "Error: denied timeout cancelled".into());
        assert_eq!(result.status, ToolStatus::Success);
        assert_eq!(
            ToolResult::command(None, "exit_code: 0".into()).status,
            ToolStatus::Failed
        );
    }
    #[test]
    fn timeout_and_non_process_success_have_no_fabricated_exit_code() {
        assert_eq!(ToolResult::timeout("timeout").exit_code, None);
        assert_eq!(ToolResult::success("data").exit_code, None);
        assert_eq!(ToolResult::cancelled("cancelled").exit_code, None);
    }
}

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
        std::env::current_dir().map_err(|e| format!("Error obteniendo directorio actual: {e}"))?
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
        return Err("Solo se permiten rutas relativas dentro del workspace.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("Ruta rechazada: no se permite salir del workspace con '..'.".to_string());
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
                    return Err("Ruta rechazada: el destino queda fuera del workspace.".into());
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
        diff.push_str(&format!("- ... (+{} líneas eliminadas)\n", removed - 40));
    }
    for l in new_lines[prefix..new_mid_end].iter().take(40) {
        diff.push_str(&format!("+ {l}\n"));
    }
    if added > 40 {
        diff.push_str(&format!("+ ... (+{} líneas añadidas)\n", added - 40));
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
            return ToolResult::cancelled(format!(
                "Herramienta '{name}' cancelada por el usuario."
            ))
            .elapsed(start);
        }
        tokio::select! {
            biased;
            res = execute => res,
            _ = async {
                while !flag.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(90)).await;
                }
            } => ToolResult::cancelled(format!("Herramienta '{name}' cancelada; comprueba el estado antes de reintentar.")),
        }
    } else {
        execute.await
    };
    result.elapsed(start)
}

fn typed_read(result: Result<String, String>) -> ToolResult {
    match result {
        Ok(output) => ToolResult::success(output),
        Err(error) if error.starts_with("Ruta rechazada:") => ToolResult::denied(error),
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
mod tests {
    #[cfg(unix)]
    #[test]
    fn file_tools_reject_links_outside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("external")).unwrap();
        let root = workspace.path().to_str().unwrap();
        assert!(super::resolve_safe_path(root, "external/new-file").is_err());
        assert!(super::resolve_safe_path(root, "local/new-file").is_ok());
    }
    use super::*;

    #[tokio::test]
    async fn document_tools_write_and_read_csv_with_quoted_fields() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let args = json!({
            "path": "datos.csv",
            "columns": ["nombre", "nota", "total"],
            "rows": [
                {"total": 42, "nombre": "Revisión, Q4", "nota": "Dijo \"sí\"\nDespués"},
                {"nombre": "Vacío", "total": null}
            ]
        });
        let result = execute_tool(root, "create_csv", &args).await;
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            json!({"path": "datos.csv"})
        );
        let path = workspace.path().join("datos.csv");
        assert_eq!(
            docs::read_document_or_text(&path).await.unwrap(),
            "nombre,nota,total\r\n\"Revisión, Q4\",\"Dijo \"\"sí\"\"\nDespués\",42\r\nVacío,\"\",\"\"\r\n"
        );
        let read = execute_tool(root, "read_file", &json!({ "path": "datos.csv" })).await;
        assert!(read.contains("\"Revisión, Q4\""));
    }

    #[tokio::test]
    async fn document_tools_generate_and_read_excel_and_word() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let report = json!({
            "title": "Informe de producción",
            "sections": [{
                "heading": "Resultados",
                "paragraphs": ["Revisión & control."],
                "table": { "headers": ["Métrica", "Valor"], "rows": [["Total", "42"]] }
            }]
        });
        for (tool, args, expected) in [
            (
                "create_excel",
                json!({
                    "path": "datos.xlsx",
                    "rows": [
                        {"id": 42, "title": "Revisión & control.", "active": true},
                        {"id": 43, "title": "=1+1"}
                    ],
                    "columns": ["title", "id", "active"]
                }),
                "Revisión & control.",
            ),
            (
                "create_word",
                json!({ "path": "informe.docx", "content": report }),
                "Informe de producción",
            ),
        ] {
            let path = args["path"].as_str().unwrap();
            let result = execute_tool(root, tool, &args).await;
            assert_eq!(
                serde_json::from_str::<Value>(&result).unwrap(),
                json!({"path": path}),
                "{result}"
            );
            let read = execute_tool(root, "read_file", &json!({"path": path})).await;
            assert!(read.contains(expected), "{tool}: {read}");
            assert!(read.contains("42"), "{tool}: {read}");

            let duplicate = execute_tool(root, tool, &args).await;
            assert!(serde_json::from_str::<Value>(&duplicate).unwrap()["error"].is_string());
        }
        let file = fs::File::open(workspace.path().join("datos.xlsx")).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("xl/worksheets/sheet1.xml").unwrap(),
            &mut xml,
        )
        .unwrap();
        assert!(xml.contains("<c><v>42</v></c>"));
        assert!(xml.contains("<c t=\"b\"><v>1</v></c>"));
        assert!(xml.contains(">=1+1</t>") && !xml.contains("<f>"));
    }

    #[tokio::test]
    #[ignore = "Requires permission to launch an installed Chromium-based browser"]
    async fn document_tools_generate_and_read_pdf() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let result = execute_tool(
            root,
            "create_pdf",
            &json!({
                "path": "informe.pdf",
                "content": {
                    "title": "Informe de producción",
                    "sections": [{
                        "heading": "Resultados",
                        "paragraphs": ["Revisión & control."],
                        "table": { "headers": ["Métrica", "Valor"], "rows": [["Total", "42"]] }
                    }]
                }
            }),
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            json!({"path": "informe.pdf"}),
            "{result}"
        );
        let read = execute_tool(root, "read_file", &json!({"path": "informe.pdf"})).await;
        assert!(read.contains("Informe de producción"), "{read}");
        assert!(read.contains("Revisión & control."), "{read}");
        assert!(read.contains("42"), "{read}");
    }

    #[tokio::test]
    async fn file_read_distinguishes_missing_files_from_empty_files() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        fs::write(root.path().join("empty.txt"), "").unwrap();
        let missing = json!({"path": "missing.txt"});
        let error = execute_tool_result_cancellable(workspace, "read_file", &missing, None).await;
        assert_eq!(error.status, ToolStatus::Failed);
        assert_eq!(
            execute_tool(workspace, "read_file", &missing).await,
            error.into_message()
        );
        let empty = execute_tool_result_cancellable(
            workspace,
            "read_file",
            &json!({"path": "empty.txt"}),
            None,
        )
        .await;
        assert_eq!(empty.status, ToolStatus::Success);
        assert!(empty.output.is_empty());
    }

    #[tokio::test]
    async fn typed_file_results_distinguish_payload_from_failures_and_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        fs::write(
            root.path().join("Error.txt"),
            "exit_code: 0\nError: content",
        )
        .unwrap();
        let listing =
            execute_tool_result_cancellable(workspace, "list_files", &json!({}), None).await;
        assert_eq!(listing.status, ToolStatus::Success);
        assert!(listing.output.contains("Error.txt"));
        let read = execute_tool_result_cancellable(
            workspace,
            "read_file",
            &json!({"path": "Error.txt"}),
            None,
        )
        .await;
        assert_eq!(read.status, ToolStatus::Success);
        assert!(read.output.contains("Error: content"));
        let missing_edit = execute_tool_result_cancellable(
            workspace,
            "edit_file",
            &json!({
                "path": "Error.txt", "old_text": "does not exist", "new_text": "replacement"
            }),
            None,
        )
        .await;
        assert_eq!(missing_edit.status, ToolStatus::Failed);
        let cancel = Arc::new(AtomicBool::new(true));
        let cancelled = execute_tool_result_cancellable(
            workspace,
            "write_file",
            &json!({
                "path": "cancelled.txt", "content": "must not be written"
            }),
            Some(&cancel),
        )
        .await;
        assert_eq!(cancelled.status, ToolStatus::Cancelled);
        assert!(!root.path().join("cancelled.txt").exists());
    }

    #[tokio::test]
    async fn every_catalog_tool_stops_before_dispatch_when_already_cancelled() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let names = [
            "binary_inspect",
            "browser_action",
            "code_symbols",
            "compare_documents",
            "create_csv",
            "create_excel",
            "create_pdf",
            "create_word",
            "debug_crash",
            "delete_file",
            "differential_test",
            "docker_exec",
            "edit_file",
            "fetch_url",
            "find_files",
            "git_diff",
            "git_log",
            "grep_search",
            "list_files",
            "read_file",
            "run_cmd",
            "sql_query",
            "web_search",
            "write_file",
        ];
        let enabled = names
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>();
        let definitions = tool_definitions(&enabled);
        assert_eq!(definitions.len(), names.len());

        let before = fs::read_dir(workspace.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        let cancel = Arc::new(AtomicBool::new(true));
        for definition in definitions {
            let name = definition["function"]["name"].as_str().unwrap();
            let result =
                execute_tool_result_cancellable(root, name, &json!({}), Some(&cancel)).await;
            assert!(
                matches!(result.status, ToolStatus::Cancelled | ToolStatus::Denied),
                "{name} returned {:?} before dispatch",
                result.status
            );
        }
        let after = fs::read_dir(workspace.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            after, before,
            "pre-cancelled tool dispatch changed its workspace"
        );
    }

    #[tokio::test]
    async fn malformed_call_matrix_returns_typed_errors_without_workspace_mutations() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let cases = [
            ("list_files", json!({"path":"../escape"})),
            ("find_files", json!({})),
            ("grep_search", json!({})),
            ("create_excel", json!({})),
            ("create_csv", json!({})),
            ("create_word", json!({})),
            ("create_pdf", json!({})),
            ("read_file", json!({})),
            ("compare_documents", json!({})),
            ("edit_file", json!({})),
            ("write_file", json!({})),
            ("delete_file", json!({})),
            ("run_cmd", json!({})),
            ("git_diff", json!({"path":"../escape"})),
            ("fetch_url", json!({"url":"file:///etc/passwd"})),
            ("web_search", json!({})),
            // `browser_action` with no arguments is a valid snapshot, so it is not malformed input.
            ("code_symbols", json!({})),
            ("git_log", json!({})),
            ("debug_crash", json!({})),
            ("differential_test", json!({})),
            ("binary_inspect", json!({})),
            ("sql_query", json!({})),
            ("docker_exec", json!({})),
        ];
        let before = fs::read_dir(workspace.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        for (name, args) in cases {
            let result = execute_tool_result_cancellable(root, name, &args, None).await;
            let status = result.status.clone();
            let message = result.into_message();
            assert!(
                matches!(status, ToolStatus::Failed | ToolStatus::Denied),
                "{name} returned {:?} for malformed input: {}",
                status,
                message
            );
        }
        let after = fs::read_dir(workspace.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            after, before,
            "malformed tool calls mutated their workspace"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn in_flight_command_cancellation_returns_cancelled_and_stops_the_process() {
        if commands::isolated_tools_required() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancel);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            signal.store(true, Ordering::SeqCst);
        });
        let result = execute_tool_result_cancellable(
            root,
            "run_cmd",
            &json!({"command":"sleep 30","timeout":60}),
            Some(&cancel),
        )
        .await;
        assert_eq!(result.status, ToolStatus::Cancelled);
        assert_eq!(fs::read_dir(workspace.path()).unwrap().count(), 0);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn command_timeout_is_a_typed_timeout_result() {
        if commands::isolated_tools_required() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let result = execute_tool_result_cancellable(
            root,
            "run_cmd",
            &json!({"command":"sleep 5","timeout":1}),
            None,
        )
        .await;
        assert_eq!(result.status, ToolStatus::Timeout);
        assert_eq!(result.exit_code, None);
    }
    #[tokio::test]
    async fn execution_failure_matrix_returns_typed_errors_without_workspace_mutations() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let cases = [
            ("read_file", json!({"path":"missing.txt"})),
            (
                "compare_documents",
                json!({"path_a":"missing-a.txt","path_b":"missing-b.txt"}),
            ),
            (
                "edit_file",
                json!({"path":"missing.txt","old_text":"old","new_text":"new"}),
            ),
            ("create_csv", json!({"path":"../escape.csv","rows":[]})),
            ("create_excel", json!({"path":"../escape.xlsx","rows":[]})),
            (
                "create_word",
                json!({"path":"../escape.docx","content":{"title":"x","sections":[]}}),
            ),
            (
                "create_pdf",
                json!({"path":"../escape.pdf","content":{"title":"x","sections":[]}}),
            ),
            (
                "sql_query",
                json!({"engine":"sqlite","target":"../escape.sqlite","query":"SELECT 1"}),
            ),
            (
                "binary_inspect",
                json!({"path":"../escape.bin","mode":"summary"}),
            ),
        ];
        let before = fs::read_dir(workspace.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        for (name, args) in cases {
            let result = execute_tool_result_cancellable(root, name, &args, None).await;
            let status = result.status.clone();
            let message = result.into_message();
            assert!(
                matches!(status, ToolStatus::Failed | ToolStatus::Denied),
                "{name} returned {status:?} for a failing execution: {message}"
            );
        }
        let after = fs::read_dir(workspace.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(after, before, "failed tools mutated their workspace");
        assert!(!workspace
            .path()
            .parent()
            .unwrap()
            .join("escape.csv")
            .exists());
        assert!(!workspace
            .path()
            .parent()
            .unwrap()
            .join("escape.xlsx")
            .exists());
        assert!(!workspace
            .path()
            .parent()
            .unwrap()
            .join("escape.docx")
            .exists());
        assert!(!workspace
            .path()
            .parent()
            .unwrap()
            .join("escape.pdf")
            .exists());
        assert!(!workspace
            .path()
            .parent()
            .unwrap()
            .join("escape.sqlite")
            .exists());
    }
    #[tokio::test]
    async fn edit_file_and_read_file_line_ranges_work() {
        let dir = std::env::temp_dir().join("loors_tools_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_string_lossy().to_string();

        let write_res = execute_tool(
            &ws,
            "write_file",
            &json!({ "path": "hello.txt", "content": "line1\nline2\nline3\n" }),
        )
        .await;
        assert!(write_res.contains("escrito"));

        let edit_res = execute_tool(
            &ws,
            "edit_file",
            &json!({ "path": "hello.txt", "old_text": "line2", "new_text": "line2_edited" }),
        )
        .await;
        assert!(edit_res.contains("editado"));
        assert!(edit_res.contains("2 | line2_edited"));

        let read_res = execute_tool(
            &ws,
            "read_file",
            &json!({ "path": "hello.txt", "start_line": 2, "end_line": 2 }),
        )
        .await;
        assert!(read_res.contains("2 | line2_edited"));

        // Regression test for bug found by Loors self-audit: start_line > end_line must not panic
        let inverted_res = execute_tool(
            &ws,
            "read_file",
            &json!({ "path": "hello.txt", "start_line": 3, "end_line": 1 }),
        )
        .await;
        assert!(inverted_res.contains("Mostrando") || inverted_res.is_empty());

        let grep_res = execute_tool(&ws, "grep_search", &json!({ "pattern": "edited" })).await;
        assert!(grep_res.contains("hello.txt:2:"));

        // Fuzzy CRLF edit + compact diff check
        fs::write(dir.join("win.txt"), "alpha\r\n  beta  \r\ngamma\r\n").unwrap();
        let crlf_edit = execute_tool(
            &ws,
            "edit_file",
            &json!({ "path": "win.txt", "old_text": "beta", "new_text": "  beta_fixed" }),
        )
        .await;
        assert!(crlf_edit.contains("editado"));
        let after = fs::read_to_string(dir.join("win.txt")).unwrap();
        assert!(after.contains("\r\n"));
        let (diff, add, rem) = compute_compact_diff(Some("a\nb\nc"), Some("a\nb2\nc"), "win.txt");
        assert_eq!(add, 1);
        assert_eq!(rem, 1);
        assert!(diff.contains("+ b2"));

        let diff_res = execute_tool(
            &ws,
            "differential_test",
            &json!({ "cmd_a": "echo alpha", "cmd_b": "echo beta" }),
        )
        .await;
        assert!(diff_res.contains("\"mismatch\":true"));

        // Minimal ELF64 header + strings check for binary_inspect
        let mut fake_elf = vec![0u8; 128];
        fake_elf[0..4].copy_from_slice(b"\x7FELF");
        fake_elf[4] = 2; // ELF64
        fake_elf[5] = 1; // Little-Endian
        fake_elf[18] = 0x3E; // x86_64
        fake_elf.extend_from_slice(b"\0libcrypto.so.3\0VirtualAlloc\0https://example.org/c2\0");
        fs::write(dir.join("sample.bin"), &fake_elf).unwrap();

        let bin_sum = execute_tool(
            &ws,
            "binary_inspect",
            &json!({ "path": "sample.bin", "mode": "summary" }),
        )
        .await;
        assert!(bin_sum.contains("ELF64"));
        assert!(bin_sum.contains("x86_64"));
        assert!(bin_sum.contains("libcrypto.so.3"));
        assert!(bin_sum.contains("VirtualAlloc"));

        let bin_str = execute_tool(
            &ws,
            "binary_inspect",
            &json!({ "path": "sample.bin", "mode": "strings", "filter": "example.org" }),
        )
        .await;
        assert!(bin_str.contains("https://example.org/c2"));

        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod workspace_read_security_tests {
    use super::*;
    #[tokio::test]
    async fn rejects_absolute_file_outside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let args = json!({"path": outside.path().to_str().unwrap()});
        assert!(
            files::read_file_result(workspace.path().to_str().unwrap(), &args)
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn accepts_absolute_file_inside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().join("test.txt");
        fs::write(&path, "hello").unwrap();
        let args = json!({"path": path.to_str().unwrap()});
        assert!(
            files::read_file_result(workspace.path().to_str().unwrap(), &args)
                .await
                .unwrap()
                .contains("hello")
        );
    }
}

#[cfg(test)]
mod atomic_write_tests {
    use super::*;
    #[test]
    fn oversized_write_preserves_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        atomic_write_workspace_file(&path, "original").unwrap();
        assert!(atomic_write_workspace_file(&path, &"x".repeat(MAX_EDIT_BYTES + 1)).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "original");
    }
}

#[cfg(test)]
mod tool_input_security_tests {
    use super::*;
    #[test]
    fn rejects_invalid_tool_inputs() {
        assert!(validate_tool_input("read_file", &serde_json::json!({"path":"a.txt"})).is_ok());
        assert!(validate_tool_input("read_file", &Value::Null).is_err());
        assert!(validate_tool_input("../read_file", &serde_json::json!({})).is_err());
        assert!(validate_tool_input(
            "write_file",
            &serde_json::json!({"content":"a".repeat(1024*1024+1)})
        )
        .is_err());
    }
}

pub(crate) use bg_tasks::cancel_session_bg_tasks;
pub(crate) use scheduler::cancel_session_scheduled_tasks;
