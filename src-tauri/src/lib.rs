//! Loors, the library behind the desktop application and the `loors` command.
//!
//! `docs/architecture.md` is the map of these modules and of how the main flows run.

#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

mod agent_chat;
mod append_log;
mod architect;
mod connections;
mod custom_nodes;
mod db;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "desktop")]
mod diagnostics;
mod email;
mod engine;
mod gateway;
mod hardware;
pub mod headless;
mod host_env;
mod ignored;
mod inference;
mod knowledge;
#[cfg(target_os = "linux")]
#[path = "agent_chat/linux_secret.rs"]
mod linux_secret;
mod lsp;
mod manual;
mod mcp;
mod models;
#[cfg(any(windows, target_os = "macos"))]
mod native_credentials;
mod notifications;
mod operator;
mod otlp;
mod pii;
mod process_guard;
mod request_error;
mod runstore;
mod runtime;
mod safe_write;
mod schema_check;
mod secrets;
// The list of servers belongs to the app; a server does not keep one.
#[cfg(feature = "desktop")]
mod servers;
mod skills;
mod tools;
mod triggers;
pub mod updater;

/// Stack of the async worker threads. A workflow nests deep futures (a Parallel Map attempt running
/// an agent that calls a tool), which overflowed Tokio's 2 MiB default and aborted the process.
pub const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
mod work_calendar;

// One-shot native broker protocol. The request is a single bounded argument,
// not a listener or a blocking stdin stream. Never register it as Tauri IPC.
#[cfg(any(windows, test))]
mod appcontainer_broker_protocol {
    use std::ffi::OsStr;

    const MAX_REQUEST_BYTES: usize = 256;

    #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(super) enum Operation {
        SelfTest,
    }

    #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        version: u32,
        operation: Operation,
    }

    pub(super) fn parse(argument: &OsStr) -> Result<Operation, ()> {
        let text = argument.to_str().ok_or(())?;
        if text.len() > MAX_REQUEST_BYTES
            || !text.trim_start().starts_with('{')
            || text.contains('\0')
        {
            return Err(());
        }
        let request: Request = serde_json::from_str(text).map_err(|_| ())?;
        if request.version != 1 {
            return Err(());
        }
        Ok(request.operation)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn accepts_only_version_one_self_test() {
            assert_eq!(
                parse(OsStr::new(r#"{"version":1,"operation":"self_test"}"#)),
                Ok(Operation::SelfTest)
            );
            for invalid in [
                "",
                r#"{"version":2,"operation":"self_test"}"#,
                r#"{"version":1,"operation":"execute"}"#,
                r#"{"version":1,"operation":"self_test","command":"whoami"}"#,
                r#"{"version":1,"operation":"self_test","workspace":"C:/"}"#,
                r#"{"version":1,"version":1,"operation":"self_test"}"#,
                r#"{"version":1,"operation":"self_test","operation":"self_test"}"#,
                r#"{"operation":"self_test"}"#,
                r#"{"version":1}"#,
                r#"{"version":1,"operation":"self_test"}{}"#,
                r#"{"version":"1","operation":"self_test"}"#,
                "[]",
                r#"[1,"self_test"]"#,
            ] {
                assert!(parse(OsStr::new(invalid)).is_err(), "{invalid}");
            }
        }

        #[test]
        fn request_size_is_checked_before_parsing() {
            let valid = r#"{"version":1,"operation":"self_test"}"#;
            let boundary = format!("{valid}{}", " ".repeat(MAX_REQUEST_BYTES - valid.len()));
            assert_eq!(parse(OsStr::new(&boundary)), Ok(Operation::SelfTest));
            assert!(parse(OsStr::new(&format!("{boundary} "))).is_err());
            assert!(parse(OsStr::new(&format!("{valid}\0"))).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn rejects_invalid_unicode() {
            use std::os::windows::ffi::OsStringExt;
            let argument = std::ffi::OsString::from_wide(&[0xd800]);
            assert!(parse(&argument).is_err());
        }
    }
}

#[cfg(windows)]
fn write_broker_response(status: i32, response: &str) -> i32 {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(response.as_bytes())
        .and_then(|_| stdout.flush())
        .is_err()
    {
        return 1;
    }
    status
}

// Preserve the fixed diagnostic entry point. No OS errors or caller-controlled
// data are reflected back to the protocol consumer.
#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_diagnostic() -> i32 {
    match tools::commands::windows_appcontainer_self_test() {
        Ok(()) => write_broker_response(0, "{\"version\":1,\"ok\":true}\n"),
        Err(_) => write_broker_response(1, "{\"version\":1,\"ok\":false}\n"),
    }
}

#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_pipe(
    nonce: Option<&std::ffi::OsStr>,
    parent: Option<&std::ffi::OsStr>,
) -> i32 {
    let Some(nonce) = nonce.and_then(std::ffi::OsStr::to_str) else {
        return 2;
    };
    let Some(parent) = parent.and_then(std::ffi::OsStr::to_str) else {
        return 2;
    };
    if parent.is_empty() || parent.len() > 10 || !parent.bytes().all(|b| b.is_ascii_digit()) {
        return 2;
    }
    let Ok(parent_pid) = parent.parse::<u32>() else {
        return 2;
    };
    tools::commands::run_appcontainer_pipe_diagnostic(nonce, parent_pid)
}

#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_request(argument: Option<&std::ffi::OsStr>) -> i32 {
    use appcontainer_broker_protocol::{parse, Operation};
    match argument.map(parse) {
        Some(Ok(Operation::SelfTest)) => run_appcontainer_broker_diagnostic(),
        _ => write_broker_response(
            2,
            "{\"version\":1,\"ok\":false,\"error\":\"invalid_request\"}\n",
        ),
    }
}

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct LocalModelFile {
    pub name: String,
    pub path: String,
    pub size_mb: u64,
    pub architecture: Option<String>,
    pub is_projector: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedWorkflowEntry {
    pub name: String,
    pub path: String,
}

pub(crate) fn loors_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("LOORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    // Tests never touch the person's own data: logs are pruned to 200, so they would push out
    // real ones.
    #[cfg(test)]
    return std::env::temp_dir().join(format!("loors-tests-{}", std::process::id()));
    #[cfg(not(test))]
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
}

pub(crate) fn workflows_dir() -> PathBuf {
    loors_data_dir().join("workflows")
}

// Downloads and deletions take this shared, so they run alongside each other (each model is
// protected by its own use lock). Clearing partial downloads takes it exclusively.
pub(crate) static MODEL_FILE_OPERATIONS: tokio::sync::RwLock<()> =
    tokio::sync::RwLock::const_new(());

pub(crate) fn list_saved_workflows_blocking() -> Vec<SavedWorkflowEntry> {
    let dir = workflows_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if fname.ends_with(".loors.json") || fname.ends_with(".json") {
                let name = fname
                    .trim_end_matches(".loors.json")
                    .trim_end_matches(".json")
                    .to_string();
                list.push(SavedWorkflowEntry {
                    name,
                    path: path.to_string_lossy().to_string(),
                });
            }
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

pub(crate) fn save_workflow_to_library_blocking(
    name: String,
    content: String,
    create_only: Option<bool>,
) -> Result<String, String> {
    let dir = workflows_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create the workflows folder: {e}"))?;
    let safe_name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let final_name = if safe_name.trim_matches('-').is_empty() {
        "workflow".to_string()
    } else {
        safe_name
    };
    let path = dir.join(format!("{final_name}.loors.json"));
    write_library_workflow(&path, &content, create_only.unwrap_or(false))?;
    Ok(path.to_string_lossy().to_string())
}

fn write_library_workflow(
    path: &std::path::Path,
    content: &str,
    create_only: bool,
) -> Result<(), String> {
    if create_only {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("A workflow is already saved at «{}».", path.display())
                } else {
                    format!("Could not save the workflow: {e}")
                }
            })?;
        if let Err(error) = file.write_all(content.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(format!("Could not save the workflow: {error}"));
        }
    } else {
        safe_write::replace_file(path, content.as_bytes())
            .map_err(|e| format!("Could not save the workflow: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn new_library_workflow_preserves_existing_file_on_collision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workflow.loors.json");
    write_library_workflow(&path, "original", true).unwrap();
    let error = write_library_workflow(&path, "replacement", true).unwrap_err();
    assert!(error.contains("already saved"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    write_library_workflow(&path, "update", false).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "update");
}

fn resolve_library_workflow_path_in(dir: &Path, path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("Invalid workflow library path".into());
    }
    let candidate = Path::new(trimmed);
    let meta = fs::symlink_metadata(candidate)
        .map_err(|e| format!("Could not access the workflow: {e}"))?;
    if !meta.is_file() {
        return Err("Workflow path must reference a regular file".into());
    }
    let root =
        fs::canonicalize(dir).map_err(|_| "Workflow library directory unavailable".to_string())?;
    let canonical =
        fs::canonicalize(candidate).map_err(|e| format!("Could not resolve the workflow: {e}"))?;
    if !canonical.starts_with(&root) {
        return Err("Workflow path is outside the saved workflow library".into());
    }
    let is_json = canonical
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !is_json {
        return Err("Workflow library entries must have a .json extension".into());
    }
    Ok(canonical)
}

pub(crate) fn load_workflow_from_library_blocking(path: String) -> Result<String, String> {
    use std::io::Read;
    const MAX_WORKFLOW_BYTES: usize = 8 * 1024 * 1024;
    let target = resolve_library_workflow_path_in(&workflows_dir(), &path)?;
    let mut raw = String::new();
    fs::File::open(&target)
        .map_err(|e| format!("Could not read the workflow: {e}"))?
        .take(MAX_WORKFLOW_BYTES as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| format!("Could not read the workflow: {e}"))?;
    if raw.len() > MAX_WORKFLOW_BYTES {
        return Err("Workflow file exceeds 8 MiB limit".into());
    }
    Ok(raw)
}

pub(crate) fn delete_workflow_from_library_blocking(path: String) -> Result<(), String> {
    let p = Path::new(path.trim());
    match fs::symlink_metadata(p) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("Could not delete the workflow: {err}")),
        Ok(_) => {}
    }
    let target = resolve_library_workflow_path_in(&workflows_dir(), &path)?;
    fs::remove_file(&target).map_err(|e| format!("Could not delete the workflow: {e}"))?;
    Ok(())
}

#[cfg(test)]
#[test]
fn library_workflow_path_rejects_traversal_outside_library() {
    let root = tempfile::tempdir().unwrap();
    let lib = root.path().join("workflows");
    let outside = root.path().join("secret.json");
    fs::create_dir_all(&lib).unwrap();
    let inside = lib.join("demo.loors.json");
    fs::write(&inside, "{}").unwrap();
    fs::write(&outside, "{}").unwrap();
    let not_json = lib.join("notes.txt");
    fs::write(&not_json, "hi").unwrap();

    assert!(resolve_library_workflow_path_in(&lib, inside.to_str().unwrap()).is_ok());
    assert!(resolve_library_workflow_path_in(&lib, outside.to_str().unwrap()).is_err());
    let escaped = lib.join("..").join("secret.json");
    assert!(resolve_library_workflow_path_in(&lib, escaped.to_str().unwrap()).is_err());
    assert!(resolve_library_workflow_path_in(&lib, not_json.to_str().unwrap()).is_err());
}

fn local_model_roots() -> Vec<PathBuf> {
    // Loors' own first: a big library of another program must not push out what was downloaded here.
    let mut candidate_roots: Vec<PathBuf> = vec![models::models_dir()];
    if let Some(home) = dirs::home_dir() {
        candidate_roots.push(home.join(".lmstudio").join("models"));
        candidate_roots.push(home.join(".cache").join("lm-studio").join("models"));
    }
    candidate_roots.push(PathBuf::from("models"));

    candidate_roots
}

pub(crate) fn scan_local_models_sync() -> Vec<LocalModelFile> {
    let candidate_roots = local_model_roots();

    let mut seen_roots = std::collections::HashSet::<String>::new();
    let mut seen_files = std::collections::HashSet::<String>::new();
    let mut found = Vec::new();

    for root in candidate_roots {
        if !root.exists() {
            continue;
        }
        let canon_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let root_key = normalize_path_key(&canon_root);
        if !seen_roots.insert(root_key) {
            continue;
        }
        collect_gguf(&canon_root, &mut found, &mut seen_files, 0);
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn strip_windows_verbatim_prefix(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        s
    }
}

fn normalize_path_key(p: &Path) -> String {
    let clean = strip_windows_verbatim_prefix(p);
    if cfg!(target_os = "windows") {
        clean.to_lowercase()
    } else {
        clean
    }
}

const MAX_LISTED_MODELS: usize = 1000;

fn collect_gguf(
    dir: &Path,
    out: &mut Vec<LocalModelFile>,
    seen_files: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if depth > 5 || out.len() >= MAX_LISTED_MODELS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_LISTED_MODELS {
            break;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            collect_gguf(&path, out, seen_files, depth + 1);
        } else if kind.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("gguf"))
                .unwrap_or(false)
        {
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let key = normalize_path_key(&canon);
            if !seen_files.insert(key) {
                continue;
            }
            let Some(filename) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if models::split_gguf_name(filename).is_some_and(|(_, index, _)| index != 1) {
                continue;
            }
            let Some(size_bytes) = models::gguf_weight_bytes(&path) else {
                continue;
            };
            let size_mb = size_bytes / (1024 * 1024);
            let name = canon
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("model.gguf")
                .to_string();
            let architecture = inference::gguf_architecture(&path);
            let is_projector = models::is_local_gguf_projector(filename, architecture.as_deref());
            out.push(LocalModelFile {
                name,
                path: strip_windows_verbatim_prefix(&canon),
                size_mb,
                architecture,
                is_projector,
            });
        }
    }
}

pub(crate) fn stage_uploaded_file_blocking(name: String, bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("Upload exceeds 16 MiB size limit".into());
    }
    let uploads_dir = loors_data_dir().join("uploads");
    fs::create_dir_all(&uploads_dir)
        .map_err(|e| format!("Could not create the uploads folder: {e}"))?;
    let base_name = Path::new(name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("adjunto.bin");
    let safe: String = base_name
        .chars()
        .take(100)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dest = uploads_dir.join(format!("{stamp}_{safe}"));
    fs::write(&dest, bytes).map_err(|e| format!("Could not save the attached file: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

pub(crate) fn get_shell_isolation_blocking() -> serde_json::Value {
    serde_json::json!({
        "mode": tools::commands::load_shell_isolation(),
        "platform": std::env::consts::OS,
        "overridden": tools::commands::shell_isolation_overridden(),
        "isolatedToolsRequired": tools::commands::isolated_tools_required(),
    })
}

pub(crate) fn local_model_delete_targets(path: &str) -> Result<Vec<PathBuf>, String> {
    let target = Path::new(path.trim());
    let is_gguf = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gguf"))
        .unwrap_or(false);
    if !is_gguf {
        return Err("Only local .gguf files can be deleted.".to_string());
    }
    if !target.exists() {
        return Err("The model file does not exist on disk.".to_string());
    }
    if !fs::symlink_metadata(target)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Refusing to delete non-regular GGUF file".into());
    }
    let canonical_target = fs::canonicalize(target).map_err(|e| e.to_string())?;
    let authorized = local_model_roots()
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| canonical_target.starts_with(&root));
    if !authorized {
        return Err("GGUF file is outside authorized model directories".into());
    }
    let target = canonical_target.as_path();
    let filename = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid GGUF filename")?;
    let mut targets = vec![target.to_path_buf()];
    if let Some((prefix, _, count)) = models::split_gguf_name(filename) {
        let parent = target.parent().ok_or("Invalid GGUF directory")?;
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("gguf");
        targets.clear();
        for index in 1..=count {
            let sibling = parent.join(format!("{prefix}-{index:05}-of-{count:05}.{ext}"));
            match fs::symlink_metadata(&sibling) {
                Ok(meta) if meta.is_file() => targets.push(sibling),
                Ok(_) => return Err("Refusing to delete non-regular GGUF shard".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Error inspecting GGUF shard: {e}")),
            }
        }
    } else if !fs::symlink_metadata(target)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Refusing to delete non-regular GGUF file".into());
    }
    Ok(targets)
}

pub(crate) async fn find_workspace_files(
    workspace: String,
    query: String,
) -> Result<Vec<String>, String> {
    // The Files panel has its own scan: the agent's `find_files` tool stops after 100 matches
    // and walks folders in disk order, so one big subfolder could hide the rest of the project.
    tokio::task::spawn_blocking(move || tools::scan_project_files(&workspace, &query))
        .await
        .map_err(|_| "The file scan failed.".to_string())?
}

pub(crate) async fn read_workspace_file_preview(
    workspace: String,
    rel_path: String,
) -> Result<String, String> {
    let out = tools::execute_tool_cancellable(
        &workspace,
        "read_file",
        &serde_json::json!({ "path": rel_path, "start_line": 1, "end_line": 300 }),
        None,
    )
    .await;
    Ok(out)
}

pub(crate) async fn read_generated_document(
    session_id: String,
    message_id: String,
    call_id: String,
) -> Result<String, String> {
    use base64::Engine as _;

    let session = tokio::task::spawn_blocking(move || {
        agent_chat::load_session_in(&agent_chat::sessions_dir(), &session_id)
    })
    .await
    .map_err(|_| "Session loading worker failed".to_string())??;
    let call = session
        .messages
        .iter()
        .find(|message| message.id == message_id)
        .and_then(|message| message.tool_calls.iter().find(|call| call.id == call_id))
        .filter(|call| {
            call.status == "success"
                && !call.undone
                && matches!(
                    call.name.as_str(),
                    "create_excel" | "create_csv" | "create_word" | "create_pdf"
                )
        })
        .ok_or("The generated document is not available.")?;
    let rel_path = call
        .file_path
        .as_deref()
        .ok_or("The document path is missing.")?;
    let path = tools::resolve_safe_path(&session.workspace, rel_path)?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|err| err.to_string())?;
    if !metadata.is_file() {
        return Err("The path is not a file.".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|err| err.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub(crate) fn read_screenshot_base64_blocking(path: String) -> Result<String, String> {
    use base64::Engine as _;
    use std::io::Read;
    const MAX_SCREENSHOT_BYTES: usize = 16 * 1024 * 1024;
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("Solo se permite previsualizar capturas dentro de .loors/.".to_string());
    }
    let p = Path::new(trimmed);
    if p.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Solo se permite previsualizar capturas dentro de .loors/.".to_string());
    }
    let is_img = p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
        ext.eq_ignore_ascii_case("png")
            || ext.eq_ignore_ascii_case("jpg")
            || ext.eq_ignore_ascii_case("jpeg")
            || ext.eq_ignore_ascii_case("webp")
    });
    if !is_img {
        return Err("Solo se permite previsualizar capturas dentro de .loors/.".to_string());
    }
    let meta = fs::symlink_metadata(p).map_err(|e| format!("Could not read the capture: {e}"))?;
    if !meta.is_file() {
        return Err("Solo se permite previsualizar capturas dentro de .loors/.".to_string());
    }
    let canonical = fs::canonicalize(p).map_err(|e| format!("Could not read the capture: {e}"))?;
    let in_loors_dir = canonical.parent().is_some_and(|parent| {
        parent.components().any(|c| {
            matches!(c, std::path::Component::Normal(seg) if seg.eq_ignore_ascii_case(".loors"))
        })
    });
    if !in_loors_dir {
        return Err("Solo se permite previsualizar capturas dentro de .loors/.".to_string());
    }
    let mut bytes = Vec::new();
    fs::File::open(&canonical)
        .map_err(|e| format!("Could not read the capture: {e}"))?
        .take(MAX_SCREENSHOT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read the capture: {e}"))?;
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err("Screenshot exceeds 16 MiB size limit".to_string());
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[cfg(test)]
#[test]
fn screenshot_preview_requires_canonical_loors_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside.png");
    let loors_dir = dir.path().join(".loors").join("shots");
    fs::create_dir_all(&loors_dir).unwrap();
    let inside = loors_dir.join("shot.png");
    fs::write(&outside, b"png-outside").unwrap();
    fs::write(&inside, b"png-inside").unwrap();

    assert!(read_screenshot_base64_blocking(inside.to_string_lossy().into_owned()).is_ok());
    assert!(read_screenshot_base64_blocking(outside.to_string_lossy().into_owned()).is_err());
    let traversal = loors_dir.join("..").join("..").join("outside.png");
    assert!(read_screenshot_base64_blocking(traversal.to_string_lossy().into_owned()).is_err());
}

#[cfg(feature = "desktop")]
#[cfg_attr(all(feature = "desktop", mobile), tauri::mobile_entry_point)]
pub fn run() {
    desktop::run();
}
