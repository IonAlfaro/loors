mod agent_chat;
mod architect;
mod custom_nodes;
mod engine;
mod hardware;
pub mod headless;
mod inference;
#[cfg(target_os = "linux")]
#[path = "agent_chat/linux_secret.rs"]
mod linux_secret;
mod knowledge;
mod mcp;
#[cfg(any(windows, target_os = "macos"))]
mod native_credentials;
mod models;
mod runtime;
mod skills;
mod tools;
mod triggers;
mod updater;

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
        if text.len() > MAX_REQUEST_BYTES || !text.trim_start().starts_with('{') || text.contains('\0') {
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
            assert_eq!(parse(OsStr::new(r#"{"version":1,"operation":"self_test"}"#)),
                Ok(Operation::SelfTest));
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
    if stdout.write_all(response.as_bytes()).and_then(|_| stdout.flush()).is_err() {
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
pub fn run_appcontainer_broker_pipe(nonce: Option<&std::ffi::OsStr>, parent: Option<&std::ffi::OsStr>) -> i32 {
    let Some(nonce) = nonce.and_then(std::ffi::OsStr::to_str) else { return 2; };
    let Some(parent) = parent.and_then(std::ffi::OsStr::to_str) else { return 2; };
    if parent.is_empty() || parent.len() > 10 || !parent.bytes().all(|b| b.is_ascii_digit()) {
        return 2;
    }
    let Ok(parent_pid) = parent.parse::<u32>() else { return 2; };
    tools::commands::run_appcontainer_pipe_diagnostic(nonce, parent_pid)
}

#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_request(argument: Option<&std::ffi::OsStr>) -> i32 {
    use appcontainer_broker_protocol::{parse, Operation};
    match argument.map(parse) {
        Some(Ok(Operation::SelfTest)) => run_appcontainer_broker_diagnostic(),
        _ => write_broker_response(2, "{\"version\":1,\"ok\":false,\"error\":\"invalid_request\"}\n"),
    }
}

use agent_chat::{
    clear_workspace_memory_file as do_clear_workspace_memory_file, delete_session_in,
    list_sessions_checked, load_session_in, recover_session_in, read_workspace_memory_files as do_read_workspace_memory_files,
    run_agent_turn_with_retry as do_run_agent_turn, save_session_in, sessions_dir, undo_tool_call_in_dir,
    AgentChatState, AgentSession, AgentSessionSummary, PermissionDecision, QuestionDecision,
    WorkspaceMemoryFileInfo,
};
use architect::{
    ensure_and_load_architect_skill, run_architect_chat, ArchitectMessageInput, ArchitectSkillInfo,
    ArchitectState,
};
use custom_nodes::{
    delete_custom_node as do_delete_custom_node, list_custom_nodes as do_list_custom_nodes,
    save_custom_node as do_save_custom_node, CustomNodeDef,
};

use engine::{capture_git_diff, EngineManager, HumanDecision, WorkflowGraph};
use hardware::{detect_hardware_profile, HardwareProfile, RuntimeBackendKind};
use mcp::{
    McpServerConfig, McpToolInfo, SavedMcpServer,
};
use models::{
    run_managed_download as do_download_hf_model_cancellable,
    list_hf_gguf_files as do_list_hf_gguf_files, search_hf_models as do_search_hf_models,
    HfGgufFile, HfModelRepo, ModelDownloadEvent, ModelDownloadManager,
};
use skills::{discover_skills, SkillSummary};
use runtime::{
    check_runtime_updates as do_check_runtime_updates, get_runtime_status as runtime_status_snapshot,
    install_runtime as do_install_runtime,
    uninstall_runtime as do_uninstall_runtime, RuntimeInstallInfo, RuntimeStatusSnapshot,
};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use triggers::{TriggerManager, TriggerStatus};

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

pub(crate) fn workflows_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("workflows")
}

#[tauri::command]
async fn list_saved_workflows() -> Result<Vec<SavedWorkflowEntry>, String> {
    tokio::task::spawn_blocking(list_saved_workflows_blocking)
        .await
        .map_err(|e| format!("list_saved_workflows worker failed: {e}"))
}

fn list_saved_workflows_blocking() -> Vec<SavedWorkflowEntry> {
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

#[tauri::command]
async fn save_workflow_to_library(
    name: String,
    content: String,
    create_only: Option<bool>,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || save_workflow_to_library_blocking(name, content, create_only))
        .await
        .map_err(|e| format!("save_workflow_to_library worker failed: {e}"))?
}

fn save_workflow_to_library_blocking(
    name: String,
    content: String,
    create_only: Option<bool>,
) -> Result<String, String> {
    let dir = workflows_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("No se pudo crear carpeta workflows: {e}"))?;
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

fn write_library_workflow(path: &std::path::Path, content: &str, create_only: bool) -> Result<(), String> {
    if create_only {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("Ya existe un arnés guardado en «{}».", path.display())
                } else {
                    format!("Error guardando flujo: {e}")
                }
            })?;
        if let Err(error) = file.write_all(content.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(format!("Error guardando flujo: {error}"));
        }
    } else {
        fs::write(path, content).map_err(|e| format!("Error guardando flujo: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn new_library_workflow_preserves_existing_file_on_collision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("harness.loors.json");
    write_library_workflow(&path, "original", true).unwrap();
    let error = write_library_workflow(&path, "replacement", true).unwrap_err();
    assert!(error.contains("Ya existe"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    write_library_workflow(&path, "update", false).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "update");
}

#[tauri::command]
async fn load_workflow_from_library(path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || load_workflow_from_library_blocking(path))
        .await
        .map_err(|e| format!("load_workflow_from_library worker failed: {e}"))?
}

fn load_workflow_from_library_blocking(path: String) -> Result<String, String> {
    fs::read_to_string(&path).map_err(|e| format!("Error leyendo flujo: {e}"))
}

#[tauri::command]
async fn delete_workflow_from_library(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || delete_workflow_from_library_blocking(path))
        .await
        .map_err(|e| format!("delete_workflow_from_library worker failed: {e}"))?
}

fn delete_workflow_from_library_blocking(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if p.exists() {
        fs::remove_file(p).map_err(|e| format!("Error eliminando flujo: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
async fn detect_hardware() -> Result<HardwareProfile, String> {
    tokio::task::spawn_blocking(detect_hardware_profile).await
        .map_err(|e| format!("Hardware probe failed: {e}"))
}

#[tauri::command]
async fn get_runtime_status() -> Result<RuntimeStatusSnapshot, String> {
    tokio::task::spawn_blocking(get_runtime_status_blocking)
        .await
        .map_err(|e| format!("get_runtime_status worker failed: {e}"))
}

fn get_runtime_status_blocking() -> RuntimeStatusSnapshot {
    runtime_status_snapshot()
}

#[tauri::command]
async fn check_runtime_updates(locale: Option<String>) -> Result<std::collections::BTreeMap<String, String>, String> {
    do_check_runtime_updates(locale.as_deref() == Some("es")).await
}

#[tauri::command]
async fn install_runtime(
    app: AppHandle,
    backend: RuntimeBackendKind,
    locale: Option<String>,
) -> Result<RuntimeInstallInfo, String> {
    do_install_runtime(backend, locale.as_deref() == Some("es"), move |progress| {
        let _ = app.emit("loors://runtime-download", progress);
    })
    .await
}

#[tauri::command]
async fn uninstall_runtime(backend: RuntimeBackendKind, locale: Option<String>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || uninstall_runtime_blocking(backend, locale))
        .await
        .map_err(|e| format!("uninstall_runtime worker failed: {e}"))?
}

fn uninstall_runtime_blocking(backend: RuntimeBackendKind, locale: Option<String>) -> Result<(), String> {
    do_uninstall_runtime(backend, locale.as_deref() == Some("es"))
}

#[tauri::command]
async fn set_custom_runtime_binary(path: String, locale: Option<String>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || set_custom_runtime_binary_blocking(path, locale))
        .await
        .map_err(|e| format!("set_custom_runtime_binary worker failed: {e}"))?
}

fn set_custom_runtime_binary_blocking(path: String, locale: Option<String>) -> Result<(), String> {
    runtime::save_custom_runtime_path(&path, locale.as_deref() == Some("es"))
}

#[tauri::command]
async fn search_hf_models(
    query: String,
    sort: Option<String>,
) -> Result<Vec<HfModelRepo>, String> {
    do_search_hf_models(&query, sort.as_deref()).await
}

#[tauri::command]
async fn list_hf_gguf_files(repo_id: String) -> Result<Vec<HfGgufFile>, String> {
    do_list_hf_gguf_files(&repo_id).await
}

// Downloads may run concurrently, but deletion requires exclusive access.
pub(crate) static MODEL_FILE_OPERATIONS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

#[tauri::command]
async fn download_hf_model(
    app: AppHandle,
    downloads: State<'_, ModelDownloadManager>,
    repo_id: String,
    filename: String,
    revision: Option<String>,
) -> Result<String, String> {
    do_download_hf_model_cancellable(&downloads, &repo_id, &filename, revision.as_deref(), move |progress| {
        let _ = app.emit("loors://model-download", progress);
    }).await
}

#[tauri::command]
fn cancel_model_download(
    downloads: State<'_, ModelDownloadManager>,
    repo_id: String,
    filename: String,
) -> bool {
    downloads.cancel(&repo_id, &filename)
}

#[tauri::command]
fn list_active_model_downloads(
    downloads: State<'_, ModelDownloadManager>,
) -> Vec<ModelDownloadEvent> {
    downloads.list_active()
}

#[tauri::command]
async fn model_partial_stats() -> Result<models::PartialDownloadStats, String> {
    tokio::task::spawn_blocking(|| models::manage_model_partials(None))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn clear_model_partials(expected: models::PartialDownloadStats) -> Result<models::PartialDownloadStats, String> {
    tokio::task::spawn_blocking(move || models::manage_model_partials(Some(expected)))
        .await.map_err(|e| e.to_string())?
}

fn local_model_roots() -> Vec<PathBuf> {
    let mut candidate_roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        candidate_roots.push(home.join(".lmstudio").join("models"));
        candidate_roots.push(home.join(".cache").join("lm-studio").join("models"));
    }
    candidate_roots.push(models::models_dir());
    candidate_roots.push(PathBuf::from("models"));

    candidate_roots
}

// Walking model folders and reading GGUF headers can take seconds on large
// libraries; run it off the main thread so the window never freezes.
#[tauri::command]
async fn scan_local_models() -> Result<Vec<LocalModelFile>, String> {
    tokio::task::spawn_blocking(scan_local_models_sync).await
        .map_err(|e| format!("Model scan failed: {e}"))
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

fn collect_gguf(
    dir: &Path,
    out: &mut Vec<LocalModelFile>,
    seen_files: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if depth > 5 || out.len() >= 100 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 100 { break; }
        let Ok(kind) = entry.file_type() else { continue; };
        if kind.is_symlink() { continue; }
        let path = entry.path();
        if kind.is_dir() {
            collect_gguf(&path, out, seen_files, depth + 1);
        } else if kind.is_file() && path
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
            let Some(filename) = path.file_name().and_then(|n| n.to_str()) else { continue; };
            if models::split_gguf_name(filename).is_some_and(|(_, index, _)| index != 1) {
                continue;
            }
            let Some(size_bytes) = models::gguf_weight_bytes(&path) else { continue; };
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

#[tauri::command]
async fn open_workflow_document(workspace: String, rel_path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let path = crate::tools::resolve_safe_path(&workspace, &rel_path)?;
        let allowed = path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("xlsx") || ext.eq_ignore_ascii_case("pdf")
        });
        if !allowed || !path.is_file() {
            return Err("The workflow document is missing or has an unsupported format.".into());
        }

        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows::core::{w, PCWSTR};
            use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

            let filename: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            let result = unsafe {
                ShellExecuteW(None, w!("open"), PCWSTR(filename.as_ptr()), None, None, SW_SHOWNORMAL)
            };
            if result.0 as isize <= 32 {
                return Err("Windows could not open the workflow document.".into());
            }
        }
        #[cfg(not(windows))]
        {
            let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            let status = std::process::Command::new(opener).arg(&path).status()
                .map_err(|error| error.to_string())?;
            if !status.success() {
                return Err("The system could not open the workflow document.".into());
            }
        }
        Ok(())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn get_workspace_diff(workspace: String) -> String {
    capture_git_diff(&workspace).await
}

#[tauri::command]
async fn list_custom_nodes(workspace: String) -> Result<Vec<CustomNodeDef>, String> {
    tokio::task::spawn_blocking(move || list_custom_nodes_blocking(workspace))
        .await
        .map_err(|e| format!("list_custom_nodes worker failed: {e}"))
}

fn list_custom_nodes_blocking(workspace: String) -> Vec<CustomNodeDef> {
    do_list_custom_nodes(&workspace)
}

#[tauri::command]
async fn save_custom_node(def: CustomNodeDef) -> Result<String, String> {
    tokio::task::spawn_blocking(move || save_custom_node_blocking(def))
        .await
        .map_err(|e| format!("save_custom_node worker failed: {e}"))?
}

fn save_custom_node_blocking(def: CustomNodeDef) -> Result<String, String> {
    do_save_custom_node(def)
}

#[tauri::command]
async fn delete_custom_node(id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || delete_custom_node_blocking(id))
        .await
        .map_err(|e| format!("delete_custom_node worker failed: {e}"))?
}

fn delete_custom_node_blocking(id: String) -> Result<(), String> {
    do_delete_custom_node(&id)
}

#[tauri::command]
async fn list_skills(workspace: String) -> Result<Vec<SkillSummary>, String> {
    tokio::task::spawn_blocking(move || list_skills_blocking(workspace))
        .await
        .map_err(|e| format!("list_skills worker failed: {e}"))
}

fn list_skills_blocking(workspace: String) -> Vec<SkillSummary> {
    discover_skills(&workspace)
}

#[tauri::command]
async fn test_mcp_server(
    config: McpServerConfig,
    workspace: String,
) -> Result<Vec<McpToolInfo>, String> {
    mcp::probe_public_mcp_server(config, workspace).await
}

#[tauri::command]
fn ping_engine() -> String {
    "loors-core ready (phase 4)".to_string()
}

#[derive(Serialize, Clone)]
struct EngineTabEvent {
    #[serde(rename = "tabId")]
    tab_id: String,
    #[serde(flatten)]
    event: engine::types::EngineEvent,
}

#[tauri::command]
async fn start_workflow(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
    start_node_id: Option<String>,
    tab_id: Option<String>,
) -> Result<String, String> {
    let tid = tab_id
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let emit_tid = tid.clone();
    engine.start_run_in_tab(
        Some(tid),
        graph,
        backend.unwrap_or(RuntimeBackendKind::Auto),
        start_node_id,
        move |event| {
            let _ = app.emit(
                "loors://engine-event",
                EngineTabEvent {
                    tab_id: emit_tid.clone(),
                    event,
                },
            );
        },
    )
}

/// Native dialog for a JSON file to save (`save == true`) or open. The path
/// is chosen by the user in the OS dialog, never supplied by the webview.
async fn pick_json_file(save: bool, default_name: &str) -> Result<Option<std::path::PathBuf>, String> {
    let output = {
        #[cfg(target_os = "windows")]
        {
            let (dialog, title) = if save {
                ("SaveFileDialog", "Exportar conversaciones")
            } else {
                ("OpenFileDialog", "Importar conversaciones")
            };
            let name = default_name.replace('\'', "''");
            let script = format!(
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                 Add-Type -AssemblyName System.Windows.Forms; \
                 $d = New-Object System.Windows.Forms.{dialog}; \
                 $d.Title = '{title}'; \
                 $d.Filter = 'JSON|*.json|Todos (*.*)|*.*'; \
                 $d.FileName = '{name}'; \
                 $f = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
                 if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.FileName }}"
            );
            let mut cmd = tokio::process::Command::new("powershell");
            cmd.args(["-NoProfile", "-STA", "-Command", &script]);
            cmd.creation_flags(0x0800_0000);
            cmd.output().await
        }
        #[cfg(target_os = "macos")]
        {
            let name = default_name.replace(['"', '\\'], "");
            let script = if save {
                format!("POSIX path of (choose file name with prompt \"Exportar conversaciones\" default name \"{name}\")")
            } else {
                "POSIX path of (choose file with prompt \"Importar conversaciones\")".to_string()
            };
            tokio::process::Command::new("osascript").args(["-e", &script]).output().await
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let mut cmd = tokio::process::Command::new("zenity");
            cmd.args(["--file-selection", "--file-filter=*.json"]);
            if save {
                cmd.args(["--save", "--confirm-overwrite"]).arg(format!("--filename={default_name}"));
            }
            cmd.output().await
        }
    }
    .map_err(|e| format!("No se pudo abrir el selector de archivos: {e}"))?;
    let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!selected.is_empty()).then(|| std::path::PathBuf::from(selected)))
}

#[tauri::command]
async fn export_agent_sessions(window: tauri::WebviewWindow) -> Result<Option<serde_json::Value>, String> {
    if window.label() != "main" { return Err("Export unavailable".into()); }
    let default_name = format!("loors-conversaciones-{}.json", chrono_date_stamp());
    let Some(path) = pick_json_file(true, &default_name).await? else { return Ok(None) };
    let target = path.clone();
    let summary = tokio::task::spawn_blocking(move || agent_chat::export_sessions_in(&sessions_dir(), &target))
        .await.map_err(|_| "Export worker failed".to_string())??;
    Ok(Some(serde_json::json!({ "summary": summary, "path": path })))
}

#[tauri::command]
async fn import_agent_sessions(window: tauri::WebviewWindow) -> Result<Option<agent_chat::SessionTransferSummary>, String> {
    if window.label() != "main" { return Err("Import unavailable".into()); }
    let Some(path) = pick_json_file(false, "").await? else { return Ok(None) };
    tokio::task::spawn_blocking(move || agent_chat::import_sessions_in(&sessions_dir(), &path))
        .await.map_err(|_| "Import worker failed".to_string())?
        .map(Some)
}

/// UTC date as YYYY-MM-DD for default file names.
fn chrono_date_stamp() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Civil-from-days (Howard Hinnant), valid for the Unix era.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
#[test]
fn date_stamp_is_iso_formatted() {
    let stamp = chrono_date_stamp();
    assert_eq!(stamp.len(), 10);
    assert_eq!(&stamp[4..5], "-");
    assert!(stamp.starts_with("20"));
}

#[tauri::command]
async fn pick_folder(initial_dir: Option<String>) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        let init = initial_dir
            .unwrap_or_default()
            .replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = 'Selecciona la carpeta del proyecto (Workspace)'; \
             $d.UseDescriptionForTitle = $true; \
             if ('{init}' -ne '' -and (Test-Path '{init}')) {{ $d.SelectedPath = (Resolve-Path '{init}').Path }}; \
             $f = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
             if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.SelectedPath }}"
        );
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-STA", "-Command", &script]);
        cmd.creation_flags(0x0800_0000);
        let output = cmd
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de carpetas: {e}"))?;
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if selected.is_empty() {
            Ok(None)
        } else {
            Ok(Some(selected))
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = initial_dir;
        let output = tokio::process::Command::new("osascript")
            .args([
                "-e",
                "POSIX path of (choose folder with prompt \"Selecciona la carpeta del proyecto (Workspace)\")",
            ])
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de carpetas: {e}"))?;
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if selected.is_empty() { None } else { Some(selected) })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = initial_dir;
        let output = tokio::process::Command::new("zenity")
            .args(["--file-selection", "--directory", "--title=Selecciona Workspace"])
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de carpetas (zenity): {e}"))?;
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if selected.is_empty() { None } else { Some(selected) })
    }
}

#[tauri::command]
async fn pick_files(initial_dir: Option<String>) -> Result<Vec<String>, String> {
    #[cfg(target_os = "windows")]
    {
        let init = initial_dir
            .unwrap_or_default()
            .replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = 'Adjuntar archivos, documentos o imágenes'; \
             $d.Multiselect = $true; \
             $d.Filter = 'Soportados|*.pdf;*.docx;*.xlsx;*.pptx;*.epub;*.odt;*.txt;*.md;*.csv;*.json;*.png;*.jpg;*.jpeg;*.webp;*.rs;*.ts;*.tsx;*.js;*.py;*.cpp;*.c;*.h;*.html;*.css|Documentos (PDF, Office, EPUB)|*.pdf;*.docx;*.xlsx;*.pptx;*.epub;*.odt;*.txt;*.md;*.csv|Imágenes|*.png;*.jpg;*.jpeg;*.webp|Todos (*.*)|*.*'; \
             if ('{init}' -ne '' -and (Test-Path '{init}')) {{ $d.InitialDirectory = (Resolve-Path '{init}').Path }}; \
             $f = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
             if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{ $d.FileNames }}"
        );
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-STA", "-Command", &script]);
        cmd.creation_flags(0x0800_0000);
        let output = cmd
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de archivos: {e}"))?;
        let raw = String::from_utf8_lossy(&output.stdout);
        Ok(raw
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect())
    }

    #[cfg(target_os = "macos")]
    {
        let _ = initial_dir;
        let output = tokio::process::Command::new("osascript")
            .args([
                "-e",
                "set chosen to choose file with multiple selections allowed\nset out to \"\"\nrepeat with f in chosen\nset out to out & POSIX path of f & linefeed\nend repeat\nreturn out",
            ])
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de archivos: {e}"))?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = initial_dir;
        let output = tokio::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--multiple",
                "--separator=\n",
                "--title=Adjuntar archivos",
            ])
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de archivos (zenity): {e}"))?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect())
    }
}

#[tauri::command]
async fn stage_uploaded_file(name: String, bytes: Vec<u8>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || stage_uploaded_file_blocking(name, bytes))
        .await
        .map_err(|e| format!("stage_uploaded_file worker failed: {e}"))?
}

fn stage_uploaded_file_blocking(name: String, bytes: Vec<u8>) -> Result<String, String> {
    let uploads_dir = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("uploads");
    fs::create_dir_all(&uploads_dir)
        .map_err(|e| format!("No se pudo crear carpeta uploads: {e}"))?;
    let base_name = Path::new(name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("adjunto.bin");
    let safe: String = base_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' {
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
    fs::write(&dest, bytes)
        .map_err(|e| format!("No se pudo guardar archivo adjunto: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
async fn get_architect_skill_info(workspace: Option<String>) -> Result<ArchitectSkillInfo, String> {
    tokio::task::spawn_blocking(move || get_architect_skill_info_blocking(workspace))
        .await
        .map_err(|e| format!("get_architect_skill_info worker failed: {e}"))
}

fn get_architect_skill_info_blocking(workspace: Option<String>) -> ArchitectSkillInfo {
    let ws = workspace.unwrap_or_else(|| ".".to_string());
    let (_, info) = ensure_and_load_architect_skill(&ws);
    info
}

#[tauri::command]
fn get_app_version() -> String {
    updater::current_app_version()
}

#[tauri::command]
async fn get_mcp_servers() -> Result<Vec<SavedMcpServer>, String> {
    tokio::task::spawn_blocking(mcp::public_mcp_servers)
        .await.map_err(|_| "MCP configuration worker failed".to_string())
}

#[tauri::command]
async fn save_mcp_servers(servers: Vec<SavedMcpServer>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || mcp::save_public_mcp_servers(&servers))
        .await.map_err(|_| "MCP configuration worker failed".to_string())?
}

#[tauri::command]
async fn get_update_repo() -> Result<String, String> {
    tokio::task::spawn_blocking(get_update_repo_blocking)
        .await
        .map_err(|e| format!("get_update_repo worker failed: {e}"))
}

fn get_update_repo_blocking() -> String {
    updater::configured_update_repo().unwrap_or_default()
}

#[tauri::command]
async fn set_update_repo(repo: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || set_update_repo_blocking(repo))
        .await
        .map_err(|e| format!("set_update_repo worker failed: {e}"))?
}

fn set_update_repo_blocking(repo: String) -> Result<(), String> {
    updater::save_update_repo(&repo)
}

#[tauri::command]
async fn check_app_update(repo: Option<String>) -> Result<updater::UpdateCheckResult, String> {
    updater::check_for_updates(repo).await
}

#[tauri::command]
async fn install_app_update(
    app: AppHandle,
    expected_version: String,
) -> Result<bool, String> {
    static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let guard = INSTALL_LOCK
        .try_lock()
        .map_err(|_| "Ya hay una actualización en curso.".to_string())?;

    let release = updater::check_for_updates(None).await?;
    if !release.update_available || release.latest_version != expected_version {
        return Err("La versión disponible ha cambiado. Vuelve a buscar actualizaciones.".into());
    }
    let installer = updater::download_update_installer(&release, |ev| {
        let _ = app.emit("loors://update-progress", ev);
    })
    .await?;

    let should_exit = updater::launch_installer(&installer.path)?;
    if cfg!(target_os = "windows") || !should_exit {
        let _ = installer.directory.keep();
    }
    if should_exit {
        tokio::spawn(async move {
            let _guard = guard;
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            app.exit(0);
        });
    }
    Ok(should_exit)
}

#[tauri::command]
async fn get_shell_isolation() -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(get_shell_isolation_blocking)
        .await
        .map_err(|e| format!("get_shell_isolation worker failed: {e}"))
}

fn get_shell_isolation_blocking() -> serde_json::Value {
    serde_json::json!({
        "mode": tools::commands::load_shell_isolation(),
        "platform": std::env::consts::OS,
        "overridden": tools::commands::shell_isolation_overridden(),
        "isolatedToolsRequired": tools::commands::isolated_tools_required(),
    })
}

#[tauri::command]
async fn set_shell_isolation(mode: tools::commands::ShellIsolation) -> Result<(), String> {
    tokio::task::spawn_blocking(move || tools::commands::save_shell_isolation(mode))
        .await.map_err(|_| "Settings worker failed".to_string())?
}

#[tauri::command]
async fn get_cloud_providers() -> Result<Vec<inference::cloud::CloudProviderConfig>, String> {
    tokio::task::spawn_blocking(inference::cloud::public_cloud_providers)
        .await.map_err(|_| "Provider configuration worker failed".to_string())
}

#[tauri::command]
async fn save_cloud_providers(
    providers: Vec<inference::cloud::CloudProviderConfig>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || inference::cloud::save_public_cloud_providers(&providers))
        .await.map_err(|_| "Provider configuration worker failed".to_string())?
}

#[tauri::command]
async fn fetch_cloud_provider_models(
    provider: inference::cloud::CloudProviderConfig,
) -> Result<Vec<String>, String> {
    inference::cloud::fetch_public_provider_models(provider).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn architect_chat(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    agent_state: State<'_, AgentChatState>,
    architect_state: State<'_, ArchitectState>,
    backend: Option<RuntimeBackendKind>,
    model_path: String,
    context_size: Option<u32>,
    reasoning_effort: Option<String>,
    messages: Vec<ArchitectMessageInput>,
    current_graph_json: String,
) -> Result<String, String> {
    if engine.is_running() {
        return Err("__GPU_BUSY_HARNESS__".to_string());
    }
    if agent_state.is_running() {
        return Err("__GPU_BUSY_AGENT__".to_string());
    }
    let is_cloud = inference::cloud::is_cloud_model(&model_path);
    if !is_cloud && (model_path.trim().is_empty() || !Path::new(&model_path).exists()) {
        return Err(
            "Selecciona un modelo GGUF válido o un modelo Cloud/API para usar el Chat Arquitecto."
                .to_string(),
        );
    }

    let turn = architect_state.start_guard();
    let cancel = &turn.cancel;
    let (port, has_mmproj, cloud_model_opt, _runtime_lease) = if is_cloud {
        let model_short = inference::cloud::parse_cloud_model(&model_path)
            .map(|(p, m)| format!("{p}/{m}"))
            .unwrap_or_else(|| model_path.clone());
        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(128_000),
            },
        );
        (0u16, true, Some(model_path.as_str()), None)
    } else {
        let rt = runtime::find_installed_binary(backend.unwrap_or(RuntimeBackendKind::Auto))
            .ok_or_else(|| {
                "No hay runtime llama.cpp instalado. Descárgalo primero en Runtime.".to_string()
            })?;

         let model_short = Path::new(&model_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&model_path)
            .to_string();

        let (load_cfg, _profile) = inference::resolve_load_config_with_profile(
            rt.binary_path,
            &model_path,
            context_size,
            None,
        );
        let effective_ctx = load_cfg.context_size;

        let has_mmproj = load_cfg.mmproj_path.is_some();
        let lease = engine.llama.lease_for_request(load_cfg, Some(cancel)).await?;
        let port = lease.port;

        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(effective_ctx),
            },
        );
        (port, has_mmproj, None, Some(lease))
    };

    let app_stream = app.clone();
    let res = run_architect_chat(
        &engine.llama,
        cloud_model_opt,
        port,
        has_mmproj,
        reasoning_effort,
        messages,
        current_graph_json,
        Some(cancel),
        move |ev| {
            let _ = app_stream.emit("loors://architect-event", ev);
        },
    )
    .await;
    res
}

#[tauri::command]
fn stop_architect_chat(architect_state: State<'_, ArchitectState>) -> Result<(), String> {
    architect_state.stop_turn();
    Ok(())
}

#[tauri::command]
async fn runtime_memory_sample(
    engine: State<'_, EngineManager>,
) -> Result<Option<inference::llama_cpp::RuntimeMemorySample>, String> {
    Ok(engine.llama.runtime_memory_sample().await)
}

#[tauri::command]
async fn estimate_model_memory(
    model_path: String, cache_type_k: String, cache_type_v: String,
) -> Result<inference::ModelMemoryEstimate, String> {
    tokio::task::spawn_blocking(move || {
        inference::estimate_model_memory(&model_path, &cache_type_k, &cache_type_v)
    }).await.map_err(|e| e.to_string())
}

// Building the UI profile probes system memory and reads GGUF headers;
// keep it off the main thread so opening inference settings never stalls.
#[tauri::command]
async fn get_model_profile(model_path: String, agent_mode: Option<bool>) -> Result<inference::ModelTuningProfile, String> {
    tokio::task::spawn_blocking(move || {
        inference::load_model_profile_for_ui(&model_path, agent_mode.unwrap_or(false))
    })
    .await
    .map_err(|e| format!("Model profile worker failed: {e}"))
}

#[tauri::command]
async fn save_model_tuning_profile(
    model_path: String,
    profile: inference::ModelTuningProfile,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || inference::save_model_profile(&model_path, &profile))
        .await
        .map_err(|e| format!("Model profile worker failed: {e}"))?
}

#[tauri::command]
async fn reload_model_with_profile(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    backend: Option<RuntimeBackendKind>,
    model_path: String,
    profile: inference::ModelTuningProfile,
) -> Result<(), String> {
    if model_path.trim().is_empty() || !Path::new(&model_path).exists() {
        return Err("Selecciona un archivo GGUF válido en disco.".to_string());
    }
    let rt = runtime::find_installed_binary(backend.unwrap_or(RuntimeBackendKind::Auto))
        .ok_or_else(|| "No hay runtime llama.cpp instalado.".to_string())?;
    inference::llama_cpp::validate_model_files(&model_path,
        Some(profile.mmproj_path.as_str()).filter(|p| !p.trim().is_empty()))?;
    let (load_cfg, normalized) =
        inference::resolve_load_config_from_profile(rt.binary_path, &model_path, profile, None, None);
    let result = engine.llama.reload(load_cfg).await;
    let active = engine.llama.active_model().await;
    let _ = app.emit(
        "loors://engine-event",
        engine::types::EngineEvent::ModelState {
            loaded: active.is_some(),
            model_name: active.as_ref().map(|(name, _)| name.clone()),
            context_size: active.as_ref().map(|(_, ctx)| *ctx),
        },
    );
    result?;
    // Persist only a configuration that actually loaded.
    inference::save_model_profile(&model_path, &normalized)
        .map_err(|e| format!("Model loaded, but profile was not saved: {e}"))
}

#[tauri::command]
async fn unload_model(
    app: AppHandle,
    engine: State<'_, EngineManager>,
) -> Result<(), String> {
    engine.llama.shutdown().await;
    let _ = app.emit(
        "loors://engine-event",
        engine::types::EngineEvent::ModelState {
            loaded: false,
            model_name: None,
            context_size: None,
        },
    );
    Ok(())
}

pub(crate) fn local_model_delete_targets(path: &str) -> Result<Vec<PathBuf>, String> {
    let target = Path::new(path.trim());
    let is_gguf = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gguf"))
        .unwrap_or(false);
    if !is_gguf {
        return Err("Solo se pueden eliminar archivos .gguf locales.".to_string());
    }
    if !target.exists() {
        return Err("El archivo del modelo no existe en disco.".to_string());
    }
    if !fs::symlink_metadata(target).map_err(|e| e.to_string())?.is_file() {
        return Err("Refusing to delete non-regular GGUF file".into());
    }
    let canonical_target = fs::canonicalize(target).map_err(|e| e.to_string())?;
    let authorized = local_model_roots().iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| canonical_target.starts_with(&root));
    if !authorized {
        return Err("GGUF file is outside authorized model directories".into());
    }
    let target = canonical_target.as_path();
    let filename = target.file_name().and_then(|n| n.to_str())
        .ok_or("Invalid GGUF filename")?;
    let mut targets = vec![target.to_path_buf()];
    if let Some((prefix, _, count)) = models::split_gguf_name(filename) {
        let parent = target.parent().ok_or("Invalid GGUF directory")?;
        let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("gguf");
        targets.clear();
        for index in 1..=count {
            let sibling = parent.join(format!("{prefix}-{index:05}-of-{count:05}.{ext}"));
            match fs::symlink_metadata(&sibling) {
                Ok(meta) if meta.is_file() => targets.push(sibling),
                Ok(_) => return Err("Refusing to delete non-regular GGUF shard".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
                Err(e) => return Err(format!("Error inspecting GGUF shard: {e}")),
            }
        }
    } else if !fs::symlink_metadata(target).map_err(|e| e.to_string())?.is_file() {
        return Err("Refusing to delete non-regular GGUF file".into());
    }
    Ok(targets)
}

#[tauri::command]
async fn delete_local_model(
    path: String,
) -> Result<(), String> {
    let _operation = MODEL_FILE_OPERATIONS.try_write()
        .map_err(|_| "No se puede eliminar un modelo mientras hay descargas u otras eliminaciones activas.".to_string())?;
    let _filesystem_operations = models::lock_model_operations(true)?;
    let targets = local_model_delete_targets(&path)?;
    let _model_use = models::lock_model_use(
        targets.first().ok_or("No GGUF files to delete")?, true)?;
    for shard in targets {
        fs::remove_file(&shard)
            .map_err(|e| format!("No se pudo eliminar {}: {e}", shard.display()))?;
    }
    Ok(())
}

#[tauri::command]
fn stop_workflow(engine: State<'_, EngineManager>, tab_id: Option<String>) -> Result<(), String> {
    engine.stop_run_for(tab_id.as_deref())
}

#[tauri::command]
fn send_agent_instruction(instruction: String) -> Result<(), String> {
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return Err("La instrucción está vacía.".to_string());
    }
    engine::executor::push_live_instruction(trimmed.to_string())
}

#[tauri::command]
fn resolve_human_gate(
    engine: State<'_, EngineManager>,
    decision: HumanDecision,
    tab_id: Option<String>,
) -> Result<(), String> {
    engine.resolve_human_gate_for(tab_id.as_deref(), decision)
}

#[tauri::command]
fn get_trigger_status(triggers: State<'_, TriggerManager>) -> TriggerStatus {
    triggers.status()
}

#[tauri::command]
async fn start_webhook_trigger(
    app: AppHandle,
    triggers: State<'_, TriggerManager>,
    port: u16,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
    auth_token: Option<String>,
) -> Result<String, String> {
    triggers
        .start_webhook(app, port, graph, backend.unwrap_or(RuntimeBackendKind::Auto), auth_token)
        .await
}

#[tauri::command]
fn stop_webhook_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_webhook();
    Ok(())
}

#[tauri::command]
fn start_interval_trigger(
    app: AppHandle,
    triggers: State<'_, TriggerManager>,
    minutes: u64,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<(), String> {
    triggers.start_interval(
        app,
        minutes,
        graph,
        backend.unwrap_or(RuntimeBackendKind::Auto),
    )
}

#[tauri::command]
fn stop_interval_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_interval();
    Ok(())
}

#[tauri::command]
fn start_telegram_trigger(
    app: AppHandle,
    triggers: State<'_, TriggerManager>,
    bot_token: String,
    allowed_chat_id: Option<String>,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
) -> Result<(), String> {
    triggers.start_telegram(
        app,
        bot_token,
        allowed_chat_id.unwrap_or_default(),
        graph,
        backend.unwrap_or(RuntimeBackendKind::Auto),
    )
}

#[tauri::command]
fn stop_telegram_trigger(triggers: State<'_, TriggerManager>) -> Result<(), String> {
    triggers.stop_telegram();
    Ok(())
}

#[tauri::command]
async fn list_agent_sessions() -> Result<Vec<AgentSessionSummary>, String> {
    tokio::task::spawn_blocking(|| list_sessions_checked(&sessions_dir()))
        .await.map_err(|_| "Session listing worker failed".to_string())?
}

#[tauri::command]
async fn load_agent_session(id: String) -> Result<AgentSession, String> {
    // Native decryption and anchor checks must not block the UI thread.
    tokio::task::spawn_blocking(move || load_session_in(&sessions_dir(), &id))
        .await.map_err(|_| "Session loading worker failed".to_string())?
}

// Async commands run on a runtime worker instead of the UI thread.
#[tauri::command]
async fn save_agent_session(mut session: AgentSession, agent_state: State<'_, AgentChatState>) -> Result<AgentSession, String> {
    let id = session.id.clone();
    agent_state.with_idle_session(&id, || {
        // Ordinary history saves must not discard a valid review. A change
        // of workspace or permission policy must invalidate it.
        let dir = sessions_dir();
        // Validate the identifier before constructing a filesystem path.
        if session.id.is_empty() || session.id.len() > 128 ||
            !session.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err("Invalid session identifier".into());
        }
        let invalidate = match std::fs::symlink_metadata(dir.join(format!("{}.json", session.id))) {
            Ok(_) => {
                let previous = load_session_in(&dir, &session.id)?;
                previous.workspace != session.workspace || previous.permission_mode != session.permission_mode
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => return Err("Cannot inspect existing session".into()),
        };
        save_session_in(&sessions_dir(), &mut session)?;
        if invalidate {
            agent_state.invalidate_isolated_reviews(&session.id);
        }
        Ok(session)
    })
}

#[tauri::command]
async fn recover_agent_session(id: String, agent_state: State<'_, AgentChatState>) -> Result<AgentSession, String> {
    agent_state.with_idle_session(&id, || recover_session_in(&sessions_dir(), &id))
}

#[tauri::command]
async fn delete_agent_session(id: String, agent_state: State<'_, AgentChatState>) -> Result<(), String> {
    agent_state.with_idle_session(&id, || {
        agent_state.invalidate_isolated_reviews(&id);
        delete_session_in(&sessions_dir(), &id)
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn run_agent_turn(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    agent_state: State<'_, AgentChatState>,
    backend: Option<RuntimeBackendKind>,
    session: AgentSession,
    user_prompt: String,
    override_ctx: Option<u32>,
    attachments: Option<Vec<String>>,
    turn_id: Option<String>,
    retry_message_id: Option<String>,
    locale: Option<String>,
) -> Result<AgentSession, String> {
    let is_cloud = inference::cloud::is_cloud_model(&session.model_path);
    if !is_cloud && engine.is_running() {
        return Err("__GPU_BUSY_HARNESS__".to_string());
    }
    if !is_cloud
        && (session.model_path.trim().is_empty() || !Path::new(&session.model_path).exists())
    {
        return Err(
            "Selecciona un modelo GGUF válido o configura un proveedor Cloud/API para chatear en Modo Agente."
                .to_string(),
        );
    }

    let binary_path = if is_cloud {
        let model_short = inference::cloud::parse_cloud_model(&session.model_path)
            .map(|(p, m)| format!("{p}/{m}"))
            .unwrap_or_else(|| session.model_path.clone());
        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(128_000),
            },
        );
        String::new()
    } else {
        let rt = runtime::find_installed_binary(backend.unwrap_or(RuntimeBackendKind::Auto))
            .ok_or_else(|| {
                "No hay runtime llama.cpp instalado. Abre Runtime para descargarlo.".to_string()
            })?;
        let model_short = Path::new(&session.model_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&session.model_path)
            .to_string();
        let (preview_cfg, profile) = inference::resolve_load_config_with_profile(
            rt.binary_path.clone(),
            &session.model_path,
            override_ctx,
            None,
        );
        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(preview_cfg.context_size / profile.agent_parallelism.max(1)),
            },
        );
        rt.binary_path
    };

    let app_events = app.clone();

    do_run_agent_turn(
        &engine.llama,
        binary_path,
        &agent_state,
        session,
        user_prompt,
        override_ctx,
        attachments.unwrap_or_default(),
        retry_message_id,
        locale.as_deref() == Some("es"),
        move |ev| {
            if let Ok(mut payload) = serde_json::to_value(ev) {
                if let Some(object) = payload.as_object_mut() {
                    object.insert("turn_id".into(), serde_json::json!(turn_id));
                }
                let _ = app_events.emit("loors://agent-chat-event", payload);
            }
        },
    )
    .await
}

#[tauri::command]
fn stop_agent_turn(agent_state: State<'_, AgentChatState>, session_id: Option<String>) -> Result<(), String> {
    agent_state.stop_turn(session_id.as_deref());
    Ok(())
}

#[tauri::command]
fn resolve_agent_permission(
    agent_state: State<'_, AgentChatState>,
    decision: PermissionDecision,
    session_id: Option<String>,
) -> Result<(), String> {
    agent_state.resolve_permission(session_id.as_deref(), decision)
}

#[tauri::command]
fn resolve_agent_question(
    agent_state: State<'_, AgentChatState>,
    decision: QuestionDecision,
    session_id: Option<String>,
) -> Result<(), String> {
    agent_state.resolve_question(session_id.as_deref(), decision)
}

#[tauri::command]
fn undo_agent_tool_call(
    session_id: String,
    message_id: String,
    call_id: String,
    agent_state: State<'_, AgentChatState>,
) -> Result<AgentSession, String> {
    agent_state.with_idle_session(&session_id, || {
        undo_tool_call_in_dir(&sessions_dir(), &session_id, &message_id, &call_id)
    })
}

#[tauri::command]
fn get_engine_busy_state(
    engine: State<'_, EngineManager>,
    agent_state: State<'_, AgentChatState>,
) -> serde_json::Value {
    serde_json::json!({
        "harnessRunning": engine.is_running(),
        "agentRunning": agent_state.is_running()
    })
}

#[tauri::command]
async fn read_workspace_memory_files(workspace: String) -> Result<Vec<WorkspaceMemoryFileInfo>, String> {
    tokio::task::spawn_blocking(move || read_workspace_memory_files_blocking(workspace))
        .await
        .map_err(|e| format!("read_workspace_memory_files worker failed: {e}"))
}

fn read_workspace_memory_files_blocking(workspace: String) -> Vec<WorkspaceMemoryFileInfo> {
    do_read_workspace_memory_files(&workspace)
}

#[tauri::command]
async fn clear_workspace_memory_file(workspace: String, rel_path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || clear_workspace_memory_file_blocking(workspace, rel_path))
        .await
        .map_err(|e| format!("clear_workspace_memory_file worker failed: {e}"))?
}

fn clear_workspace_memory_file_blocking(workspace: String, rel_path: String) -> Result<(), String> {
    do_clear_workspace_memory_file(&workspace, &rel_path)
}

#[tauri::command]
async fn find_workspace_files(workspace: String, query: String) -> Result<Vec<String>, String> {
    let result = tools::execute_tool_result_cancellable(
        &workspace,
        "find_files",
        &serde_json::json!({ "pattern": query.trim() }),
        None,
    )
    .await;
    if result.status.record_status() != "success" {
        return Err(result.error.unwrap_or(result.output));
    }
    if result.output.starts_with("No se encontraron archivos que coincidan") {
        return Ok(Vec::new());
    }
    Ok(result.output.lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty() && *l != "[Partial listing: traversal limit or inaccessible entries]")
            .take(600)
            .collect())
}

#[tauri::command]
async fn read_workspace_file_preview(workspace: String, rel_path: String) -> Result<String, String> {
    let out = tools::execute_tool_cancellable(
        &workspace,
        "read_file",
        &serde_json::json!({ "path": rel_path, "start_line": 1, "end_line": 300 }),
        None,
    )
    .await;
    Ok(out)
}

#[tauri::command]
async fn read_generated_document(
    session_id: String,
    message_id: String,
    call_id: String,
) -> Result<String, String> {
    use base64::Engine as _;

    let session = load_agent_session(session_id).await?;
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
        .ok_or("El documento generado no está disponible.")?;
    let rel_path = call
        .file_path
        .as_deref()
        .ok_or("Falta la ruta del documento.")?;
    let path = tools::resolve_safe_path(&session.workspace, rel_path)?;
    let metadata = tokio::fs::metadata(&path).await.map_err(|err| err.to_string())?;
    if !metadata.is_file() {
        return Err("La ruta no corresponde a un archivo.".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|err| err.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[tauri::command]
async fn browser_interact(
    request: tools::BrowserInteractRequest,
) -> Result<tools::BrowserInteractResponse, String> {
    tools::browser_interact(request).await
}

#[tauri::command]
async fn read_screenshot_base64(path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || read_screenshot_base64_blocking(path))
        .await
        .map_err(|e| format!("read_screenshot_base64 worker failed: {e}"))?
}

fn read_screenshot_base64_blocking(path: String) -> Result<String, String> {
    use base64::Engine as _;
    let p = Path::new(&path);
    let lower = path.to_lowercase();
    let is_img = lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".webp");
    if !is_img || (!lower.contains(".loors") && !p.is_relative()) {
        return Err("Solo se permite previsualizar capturas dentro de .loors/.".to_string());
    }
    let bytes = fs::read(p).map_err(|e| format!("Error leyendo captura: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

// Counts only. The frontend can query after startup if it missed the
// event. No caller-supplied path, no plaintext and no restoration.
#[tauri::command]
async fn get_appcontainer_recovery_inventory() -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| {
            serde_json::to_value(tools::commands::appcontainer_recovery_inventory())
                .map_err(|_| "Cannot serialize recovery inventory".to_owned())
        }).await.map_err(|_| "Recovery inventory unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        Ok(serde_json::Value::Null)
    }
}

// Read-only metadata; no project path, file content or restore authority.
#[tauri::command]
async fn list_appcontainer_recovery_records() -> Result<serde_json::Value, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| {
            serde_json::to_value(tools::commands::appcontainer_recovery_listing())
                .map_err(|_| "Cannot serialize recovery records".to_owned())
        }).await.map_err(|_| "Recovery records unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        Ok(serde_json::Value::Null)
    }
}

// A dedicated picker accepts no path from IPC. The journal's stored path
// is compared only after the user has selected a project.
#[cfg(windows)]
async fn pick_recovery_project() -> Result<Option<std::path::PathBuf>, String> {
    pick_recovery_directory(false).await
}

#[cfg(windows)]
async fn pick_recovery_directory(export: bool) -> Result<Option<std::path::PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if len == 0 || len as usize >= buffer.len() {
        return Err("Windows system directory unavailable".into());
    }
    let system = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len as usize]));
    let windows = system.parent().ok_or("Windows directory unavailable")?;
    let executable = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    if !executable.is_file() { return Err("Recovery folder picker unavailable".into()); }
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
$d = New-Object System.Windows.Forms.FolderBrowserDialog
$d.Description = 'Select the original project for recovery review / Selecciona el proyecto original'
$d.ShowNewFolderButton = $false
$f = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
try {
    if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {
        [Console]::Write($d.SelectedPath)
    }
} finally { $d.Dispose(); $f.Dispose() }
"#;
    // Both descriptions are fixed strings, never caller-supplied script.
    let script = if export {
        script.replace("Select the original project for recovery review / Selecciona el proyecto original",
            "Select a folder for the unencrypted recovery copy / Selecciona una carpeta para la copia sin cifrar")
    } else { script.to_owned() };
    let mut cmd = tokio::process::Command::new(executable);
    cmd.args(["-NoProfile", "-STA", "-Command", &script])
        .current_dir(&system)
        .env_clear()
        .env("SystemRoot", windows)
        .env("WINDIR", windows)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x0800_0000);
    for key in ["USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) { cmd.env(key, value); }
    }
    let output = cmd.output().await.map_err(|_| "Recovery folder picker unavailable".to_owned())?;
    if !output.status.success() || output.stdout.len() > 131072 {
        return Err("Recovery folder picker failed".into());
    }
    if output.stdout.is_empty() { return Ok(None); }
    let path = std::path::PathBuf::from(String::from_utf8(output.stdout)
        .map_err(|_| "Invalid recovery project path")?);
    if !path.is_absolute() { return Err("Invalid recovery project path".into()); }
    Ok(Some(path))
}

// Shared gate for review and restoration. Only one native recovery
// interaction can run at a time, independently of frontend state.
#[cfg(windows)]
static RECOVERY_INTERACTION_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
struct RecoveryInteraction;
#[cfg(windows)]
impl RecoveryInteraction {
    fn acquire() -> Result<Self, String> {
        if RECOVERY_INTERACTION_ACTIVE.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return Err("Recovery interaction already in progress".into());
        }
        Ok(Self)
    }
}
#[cfg(windows)]
impl Drop for RecoveryInteraction {
    fn drop(&mut self) {
        RECOVERY_INTERACTION_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
    }
}

// Review requests originate only in the main desktop webview. They never
// accept filesystem paths, replacement bytes, or model-supplied approvals.
#[tauri::command]
fn list_isolated_change_reviews(window: tauri::WebviewWindow,
    agent_state: State<'_, AgentChatState>, session_id: String) -> Result<serde_json::Value, String> {
    if window.label() != "main" { return Err("Review unavailable".into()); }
    #[cfg(windows)]
    {
        match agent_state.isolated_reviews.list(&session_id) {
            Ok(items) => serde_json::to_value(items).map_err(|_| "Review unavailable".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!([])),
            Err(_) => Err("Review unavailable".into()),
        }
    }
    #[cfg(not(windows))]
    { let _ = (agent_state, session_id); Ok(serde_json::json!([])) }
}

#[tauri::command]
fn read_isolated_change_review(window: tauri::WebviewWindow,
    agent_state: State<'_, AgentChatState>, session_id: String, id: String) -> Result<serde_json::Value, String> {
    if window.label() != "main" { return Err("Review unavailable".into()); }
    #[cfg(windows)]
    {
        let content = agent_state.isolated_reviews.review(&session_id, &id)
            .map_err(|_| "Review unavailable")?;
        serde_json::to_value(content).map_err(|_| "Review unavailable".into())
    }
    #[cfg(not(windows))]
    { let _ = (agent_state, session_id, id); Err("Review unavailable".into()) }
}

#[tauri::command]
fn reject_isolated_change_review(window: tauri::WebviewWindow,
    agent_state: State<'_, AgentChatState>, session_id: String, id: String) -> Result<(), String> {
    if window.label() != "main" { return Err("Review unavailable".into()); }
    #[cfg(windows)]
    {
        agent_state.with_idle_session(&session_id, || agent_state.isolated_reviews.reject(&session_id, &id)
            .map_err(|_| "Review unavailable".into()))
    }
    #[cfg(not(windows))]
    { let _ = (agent_state, session_id, id); Err("Review unavailable".into()) }
}

#[cfg(windows)]
fn confirm_isolated_change(path: &std::path::Path, operation: &str,
    before: Option<&[u8]>, after: Option<&[u8]>) -> bool {
    use sha2::{Digest, Sha256};
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16,
            caption: *const u16, flags: u32) -> i32;
    }
    let prompt = match (operation, before.is_some(), after.is_some()) {
        ("create", false, true) => "Create this reviewed file?\n¿Crear el archivo revisado?",
        ("replace", true, true) => "Apply the reviewed modification?\n¿Aplicar la modificación revisada?",
        ("delete", true, false) => "Delete this reviewed file?\n¿Eliminar el archivo revisado?",
        _ => return false,
    };
    let describe = |bytes: Option<&[u8]>| match bytes {
        Some(bytes) => format!("{} bytes\nSHA-256: {}", bytes.len(), hex::encode(Sha256::digest(bytes))),
        None => "Absent / Ausente".to_owned(),
    };
    let mut message = std::ffi::OsString::from(prompt);
    message.push("\n\n");
    message.push(path.as_os_str());
    message.push(format!("\n\nOriginal: {}\n\nResult / Resultado: {}\n\nAn encrypted recovery record will be saved.\nSe guardará un registro cifrado para deshacer el cambio.",
        describe(before), describe(after)));
    let text: Vec<u16> = message.encode_wide().chain(Some(0)).collect();
    let caption: Vec<u16> = "Loors — Isolated change review".encode_utf16().chain(Some(0)).collect();
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x0004 | 0x0030 | 0x0100 | 0x40000) == 6 }
}

#[tauri::command]
async fn apply_isolated_change_review(window: tauri::WebviewWindow,
    app: AppHandle, session_id: String, id: String) -> Result<(), String> {
    if window.label() != "main" { return Err("Review unavailable".into()); }
    #[cfg(windows)]
    {
        let interaction = RecoveryInteraction::acquire()?;
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            let state = app.state::<AgentChatState>();
            state.with_idle_review(&session_id, || {
                state.isolated_reviews.apply_lifecycle(&session_id, &id, confirm_isolated_change)
                    .map_err(|error| match error.kind() {
                        std::io::ErrorKind::PermissionDenied => "Change not approved".into(),
                        std::io::ErrorKind::Interrupted => "Review cancelled".into(),
                        _ => "Change not applied; check current file and recovery inventory".into(),
                    })
            })
        }).await.map_err(|_| "Review unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    { let _ = (app, session_id, id); Err("Review unavailable".into()) }
}

#[tauri::command]
async fn inspect_appcontainer_recovery(window: tauri::WebviewWindow, id: String) -> Result<Option<&'static str>, String> {
    if window.label() != "main" { return Err("Recovery unavailable".into()); }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else { return Ok(None); };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::inspect_appcontainer_recovery(&id, &project).map(Some)
        }).await.map_err(|_| "Recovery review unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

// A native confirmation is mandatory. A frontend boolean is not approval.
// The target shown here comes from the verified backend, not IPC input.
#[cfg(windows)]
fn confirm_recovery_restore(path: &std::path::Path, operation: &str,
    before: Option<&[u8]>, after: Option<&[u8]>) -> bool {
    use sha2::{Digest, Sha256};
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16,
            caption: *const u16, flags: u32) -> i32;
    }
    let prompt = match (operation, before.is_some(), after.is_some()) {
        ("replace", true, true) => "Restore the original contents?\n¿Restaurar el contenido original?",
        ("create", false, true) => "Recreate the deleted file?\n¿Recuperar el archivo eliminado?",
        ("delete", true, false) => "Undo creation by deleting this file?\n¿Deshacer la creación eliminando este archivo?",
        _ => return false,
    };
    let describe = |bytes: Option<&[u8]>| match bytes {
        Some(bytes) => format!("{} bytes · SHA-256: {}", bytes.len(), hex::encode(Sha256::digest(bytes))),
        None => "Absent / Ausente".to_owned(),
    };
    let mut message = std::ffi::OsString::from(prompt);
    message.push("\n\n");
    message.push(path.as_os_str());
    message.push(format!("\n\nCurrent / Actual: {}\nAfter / Resultado: {}\n\nAn encrypted undo record will be saved.\nSe guardará un registro cifrado para deshacer la operación.",
        describe(before), describe(after)));
    let text: Vec<u16> = message.encode_wide().chain(Some(0)).collect();
    let caption: Vec<u16> = "Loors — File recovery".encode_utf16().chain(Some(0)).collect();
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x0004 | 0x0030 | 0x0100 | 0x40000) == 6 }
}

#[cfg(windows)]
fn confirm_recovery_discard(path: &std::path::Path) -> bool {
    confirm_recovery_action(path, "discard")
}

#[cfg(windows)]
fn confirm_recovery_export(path: &std::path::Path) -> bool {
    confirm_recovery_action(path, "export")
}

#[cfg(windows)]
fn confirm_recovery_action(path: &std::path::Path, action: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16,
            caption: *const u16, flags: u32) -> i32;
    }
    let mut message = std::ffi::OsString::from(if action == "export" {
        "Export an unencrypted copy of the original file to this location?\n¿Exportar una copia sin cifrar del archivo original a esta ubicación?\n\n"
    } else if action == "discard" {
        "Permanently delete the selected recovery backup for this file?\n¿Eliminar definitivamente la copia de recuperación seleccionada de este archivo?\n\n"
    } else {
        "Restore the original contents of this file?\n¿Restaurar el contenido original de este archivo?\n\n"
    });
    message.push(path.as_os_str());
    message.push(if action == "export" {
        "\n\nThe project and encrypted backup will be preserved. Protect the exported copy.\nSe conservarán el proyecto y la copia cifrada. Protege la copia exportada."
    } else if action == "discard" {
        "\n\nThe project file will not be modified, but this backup cannot be restored.\nEl archivo del proyecto no se modificará, pero esta copia dejará de estar disponible."
    } else {
        "\n\nA new encrypted undo record will be saved.\nSe conservará una nueva copia cifrada para deshacer la restauración."
    });
    let text: Vec<u16> = message.encode_wide().chain(Some(0)).collect();
    let caption: Vec<u16> = "Loors — File recovery".encode_utf16().chain(Some(0)).collect();
    // MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST.
    // No is the default; failure and cancellation both deny mutation.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x0004 | 0x0030 | 0x0100 | 0x40000) == 6 }
}

// All native confirmation pages must be accepted before the first write.
#[cfg(windows)]
fn confirm_recovery_batch(project: &std::path::Path, plan: &tools::commands::RecoveryBatchPlan) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16,
            caption: *const u16, flags: u32) -> i32;
    }
    let Some(project) = project.to_str() else { return false; };
    let escaped = |s: &str| s.chars().flat_map(char::escape_default).collect::<String>();
    let pending: Vec<_> = plan.steps.iter().filter(|step| step.status == "replacement_present").collect();
    if plan.status != "ready_for_recheck" || pending.is_empty() || pending.len() > 512 {
        return false;
    }
    let skipped = plan.steps.len() - pending.len();
    let caption: Vec<u16> = "Loors — Batch recovery".encode_utf16().chain(Some(0)).collect();
    // Bound each page rather than truncating paths or hashes. No is default.
    for (index, step) in pending.iter().enumerate() {
        let operation = match step.inverse {
            "create" => "Recreate deleted file / Recuperar archivo eliminado",
            "delete" => "Undo creation by deleting file / Deshacer creación eliminando archivo",
            "replace" => "Restore original contents / Restaurar contenido original",
            _ => return false,
        };
        let message = format!(
            "Approve batch recovery step {}/{}? / ¿Autorizar paso {}/{}?\n\nProject / Proyecto: {}\nBatch / Lote: {}\nFile / Archivo: {}\n{}\n\nCurrent SHA-256: {}\nResult SHA-256: {}\n\nPreviously restored / Ya restaurados: {}\n\nNo file changes until all confirmations are accepted. A failure may leave a partial recovery; all original records are retained.\nNo se modificará ningún archivo hasta aceptar todas las confirmaciones. Un fallo puede dejar una restauración parcial; se conservan los registros originales.",
            index + 1, pending.len(), index + 1, pending.len(), escaped(project), plan.group_id,
            escaped(&step.relative), operation,
            step.current_sha256.as_deref().unwrap_or("Absent / Ausente"),
            step.restored_sha256.as_deref().unwrap_or("Absent / Ausente"), skipped);
        if message.encode_utf16().count() > 6000 { return false; }
        let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        if unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(),
            0x0004 | 0x0030 | 0x0100 | 0x40000) } != 6 { return false; }
    }
    true
}

#[cfg(windows)]
fn valid_recovery_batch_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[tauri::command]
async fn inspect_appcontainer_recovery_batch(window: tauri::WebviewWindow, group_id: String)
    -> Result<Option<serde_json::Value>, String> {
    if window.label() != "main" { return Err("Recovery unavailable".into()); }
    #[cfg(windows)]
    {
        if !valid_recovery_batch_id(&group_id) { return Err("Invalid recovery batch ID".into()); }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else { return Ok(None); };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::preflight_appcontainer_recovery_batch(&group_id, &project).map(Some)
        }).await.map_err(|_| "Recovery batch review unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    { let _ = group_id; Ok(None) }
}

#[tauri::command]
async fn restore_appcontainer_recovery_batch(window: tauri::WebviewWindow, group_id: String, fingerprint: String)
    -> Result<Option<serde_json::Value>, String> {
    if window.label() != "main" { return Err("Recovery unavailable".into()); }
    #[cfg(windows)]
    {
        if !valid_recovery_batch_id(&group_id) || fingerprint.len() != 64
            || !fingerprint.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err("Invalid recovery batch review".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else { return Ok(None); };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            let root = tools::commands::authorize_workspace(&project)?;
            tools::commands::execute_appcontainer_recovery_batch(&group_id, &root, &fingerprint,
                |plan| confirm_recovery_batch(&root, plan)).map(Some)
        }).await.map_err(|_| "Recovery batch restore unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    { let _ = (group_id, fingerprint); Ok(None) }
}

#[tauri::command]
async fn restore_appcontainer_recovery(window: tauri::WebviewWindow, id: String) -> Result<Option<&'static str>, String> {
    if window.label() != "main" { return Err("Recovery unavailable".into()); }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else { return Ok(None); };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::restore_any_appcontainer_recovery(&id, &project, confirm_recovery_restore).map(Some)
        }).await.map_err(|_| "Recovery restore unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

#[tauri::command]
async fn discard_appcontainer_recovery(window: tauri::WebviewWindow, id: String) -> Result<Option<&'static str>, String> {
    if window.label() != "main" { return Err("Recovery unavailable".into()); }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(project) = pick_recovery_project().await? else { return Ok(None); };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::discard_appcontainer_recovery(&id, &project, confirm_recovery_discard).map(Some)
        }).await.map_err(|_| "Recovery record deletion unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

#[tauri::command]
async fn export_appcontainer_recovery(window: tauri::WebviewWindow, id: String) -> Result<Option<&'static str>, String> {
    if window.label() != "main" { return Err("Recovery unavailable".into()); }
    #[cfg(windows)]
    {
        if !tools::commands::valid_appcontainer_recovery_id(&id) {
            return Err("Invalid recovery record ID".into());
        }
        let interaction = RecoveryInteraction::acquire()?;
        let Some(destination) = pick_recovery_directory(true).await? else { return Ok(None); };
        tauri::async_runtime::spawn_blocking(move || {
            let _interaction = interaction;
            tools::commands::export_appcontainer_recovery(&id, &destination, confirm_recovery_export).map(Some)
        }).await.map_err(|_| "Recovery export unavailable".to_owned())?
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Ok(None)
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .manage(EngineManager::default())
        .manage(AgentChatState::desktop())
        .manage(ArchitectState::default())
        .manage(TriggerManager::default())
        .manage(ModelDownloadManager::default())
        .setup(|app| {
            #[cfg(windows)]
            {
                // Retry only owned, demonstrably idle profiles. No registry
                // enumeration or deletion of profiles in uncertain states.
                tauri::async_runtime::spawn(async {
                    match tauri::async_runtime::spawn_blocking(
                        tools::commands::cleanup_abandoned_appcontainer_profiles
                    ).await {
                        Ok(Ok(count)) if count > 0 => eprintln!("Loors: cleaned {count} idle AppContainer profile records"),
                        Ok(Ok(_)) => (),
                        _ => eprintln!("Loors: AppContainer profile cleanup could not be completed"),
                    }
                });
                let recovery_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let summary = get_appcontainer_recovery_inventory().await.unwrap_or_else(|_| {
                        serde_json::json!({"valid":0,"unreadable":0,"unbound":0,"creation_without_identity":0,"stored_bytes":0,"capacity_reached":false,"incomplete":true})
                    });
                    let _ = recovery_handle.emit("loors://appcontainer-recovery-inventory", summary);
                });
            }
            let handle = app.handle().clone();
            let handle_cast = app.handle().clone();
            let handle_load = app.handle().clone();
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.maximize();
            }
            tools::set_browser_frame_listener(move |ev| {
                let _ = handle.emit("loors://browser-frame", ev);
            });
            tools::set_browser_screencast_listener(move |ev| {
                let _ = handle_cast.emit("loors://browser-screencast", ev);
            });
            inference::llama_cpp::set_model_load_listener(move |ev| {
                let _ = handle_load.emit("loors://model-load-progress", ev);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_appcontainer_recovery_inventory,
            list_appcontainer_recovery_records,
            inspect_appcontainer_recovery,
            inspect_appcontainer_recovery_batch,
            restore_appcontainer_recovery_batch,
            restore_appcontainer_recovery,
            discard_appcontainer_recovery,
            export_appcontainer_recovery,
            list_isolated_change_reviews,
            read_isolated_change_review,
            reject_isolated_change_review,
            apply_isolated_change_review,
            detect_hardware,
            get_runtime_status,
            check_runtime_updates,
            install_runtime,
            uninstall_runtime,
            set_custom_runtime_binary,
            scan_local_models,
            search_hf_models,
            list_hf_gguf_files,
            download_hf_model,
            cancel_model_download,
            list_active_model_downloads,
            model_partial_stats,
            clear_model_partials,
            list_saved_workflows,
            save_workflow_to_library,
            load_workflow_from_library,
            delete_workflow_from_library,
            list_custom_nodes,
            save_custom_node,
            delete_custom_node,
            list_skills,
            test_mcp_server,
            get_workspace_diff,
            open_workflow_document,
            ping_engine,
            start_workflow,
            stop_workflow,
            send_agent_instruction,
            pick_folder,
            pick_files,
            stage_uploaded_file,
            get_architect_skill_info,
            get_app_version,
            get_update_repo,
            set_update_repo,
            check_app_update,
            install_app_update,
            get_cloud_providers,
            get_shell_isolation,
            set_shell_isolation,
            export_agent_sessions,
            import_agent_sessions,
            save_cloud_providers,
            fetch_cloud_provider_models,
            get_mcp_servers,
            save_mcp_servers,
            architect_chat,
            stop_architect_chat,
            unload_model,
            delete_local_model,
            get_model_profile,
            estimate_model_memory,
            runtime_memory_sample,
            save_model_tuning_profile,
            reload_model_with_profile,
            resolve_human_gate,
            get_trigger_status,
            start_webhook_trigger,
            stop_webhook_trigger,
            start_interval_trigger,
            stop_interval_trigger,
            start_telegram_trigger,
            stop_telegram_trigger,
            list_agent_sessions,
            load_agent_session,
            save_agent_session,
            delete_agent_session,
            recover_agent_session,
            run_agent_turn,
            stop_agent_turn,
            resolve_agent_permission,
            resolve_agent_question,
            undo_agent_tool_call,
            get_engine_busy_state,
            read_workspace_memory_files,
            clear_workspace_memory_file,
            find_workspace_files,
            read_workspace_file_preview,
            read_generated_document,
            read_screenshot_base64,
            browser_interact
        ])
        .build(tauri::generate_context!())
        .expect("error while building Loors Tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(triggers) = app_handle.try_state::<TriggerManager>() {
                triggers.stop_webhook();
                triggers.stop_interval();
                triggers.stop_telegram();
            }
            if let Some(agent_state) = app_handle.try_state::<AgentChatState>() {
                agent_state.stop_turn(None);
            }
            if let Some(architect_state) = app_handle.try_state::<ArchitectState>() {
                architect_state.stop_turn();
            }
            if let Some(engine) = app_handle.try_state::<EngineManager>() {
                let llama = engine.llama.clone();
                tauri::async_runtime::block_on(async move {
                    llama.shutdown().await;
                    tools::shutdown_browser().await;
                });
            }
        }
    });
}
