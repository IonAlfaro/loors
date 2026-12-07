use crate::agent_chat::{
    self, clear_workspace_memory_file as do_clear_workspace_memory_file, delete_session_in,
    list_sessions_checked, load_session_in,
    read_workspace_memory_files as do_read_workspace_memory_files, recover_session_in,
    run_agent_turn_with_retry as do_run_agent_turn, save_session_in, sessions_dir,
    undo_tool_call_in_dir, AgentChatState, AgentSession, AgentSessionSummary, PermissionDecision,
    QuestionDecision, WorkspaceMemoryFileInfo,
};
use crate::architect::{
    ensure_and_load_architect_skill, run_architect_chat, ArchitectMessageInput, ArchitectSkillInfo,
    ArchitectState,
};
use crate::custom_nodes::{
    delete_custom_node as do_delete_custom_node, list_custom_nodes as do_list_custom_nodes,
    save_custom_node as do_save_custom_node, CustomNodeDef,
};
use crate::engine::{self, capture_git_diff, EngineManager, HumanDecision, WorkflowGraph};
use crate::hardware::{detect_hardware_profile, HardwareProfile, RuntimeBackendKind};
use crate::inference;
use crate::mcp::{self, McpServerConfig, McpToolInfo, SavedMcpServer};
use crate::models::{
    self, list_hf_gguf_files as do_list_hf_gguf_files,
    run_managed_download as do_download_hf_model_cancellable,
    search_hf_models as do_search_hf_models, HfGgufFile, HfModelRepo, ModelDownloadEvent,
    ModelDownloadManager,
};
use crate::notifications;
use crate::runtime::{
    self, check_runtime_updates as do_check_runtime_updates,
    get_runtime_status as runtime_status_snapshot, install_runtime as do_install_runtime,
    uninstall_runtime as do_uninstall_runtime, RuntimeInstallInfo, RuntimeStatusSnapshot,
};
use crate::skills::{discover_skills, SkillSummary};
use crate::tools;
use crate::triggers::{self, TriggerManager, TriggerStatus};
use crate::updater;
use crate::{LocalModelFile, SavedWorkflowEntry, MODEL_FILE_OPERATIONS};
use serde::Serialize;
use std::fs;
use std::path::Path;
use tauri::{AppHandle, Emitter, Listener, Manager, RunEvent, State};
use tauri_plugin_notification::NotificationExt;

mod agent_cmds;
mod model_cmds;
mod notify;
mod recovery;
mod settings_cmds;
mod trigger_cmds;
use self::agent_cmds::*;
use self::model_cmds::*;
use self::notify::*;
use self::recovery::*;
use self::settings_cmds::*;
use self::trigger_cmds::*;

#[tauri::command]
async fn open_workflow_document(workspace: String, rel_path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let path = crate::tools::resolve_safe_path(&workspace, &rel_path)?;
        let allowed = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx") || ext.eq_ignore_ascii_case("pdf"));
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
                ShellExecuteW(
                    None,
                    w!("open"),
                    PCWSTR(filename.as_ptr()),
                    None,
                    None,
                    SW_SHOWNORMAL,
                )
            };
            if result.0 as isize <= 32 {
                return Err("Windows could not open the workflow document.".into());
            }
        }
        #[cfg(not(windows))]
        {
            let opener = if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            let status = std::process::Command::new(opener)
                .arg(&path)
                .status()
                .map_err(|error| error.to_string())?;
            if !status.success() {
                return Err("The system could not open the workflow document.".into());
            }
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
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
    let run_id = engine.start_run_in_tab(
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
    )?;
    crate::runstore::run_started_by(
        &run_id,
        &format!("studio:{}", engine::gate_audit::local_os_user()),
    );
    Ok(run_id)
}

/// Native dialog for a JSON file to save (`save == true`) or open. The path
/// is chosen by the user in the OS dialog, never supplied by the webview.
async fn pick_json_file(
    save: bool,
    default_name: &str,
    title: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    let output = {
        #[cfg(target_os = "windows")]
        {
            let dialog = if save { "SaveFileDialog" } else { "OpenFileDialog" };
            let name = default_name.replace('\'', "''");
            let script = format!(
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                 Add-Type -AssemblyName System.Windows.Forms; \
                 $d = New-Object System.Windows.Forms.{dialog}; \
                 $d.Title = '{title}'; \
                 $d.Filter = 'JSON|*.json|All files (*.*)|*.*'; \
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
                format!("POSIX path of (choose file name with prompt \"{title}\" default name \"{name}\")")
            } else {
                format!("POSIX path of (choose file with prompt \"{title}\")")
            };
            tokio::process::Command::new("osascript")
                .args(["-e", &script])
                .output()
                .await
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let mut cmd = tokio::process::Command::new("zenity");
            cmd.args(["--file-selection", "--file-filter=*.json"]);
            cmd.arg(format!("--title={title}"));
            if save {
                cmd.args(["--save", "--confirm-overwrite"])
                    .arg(format!("--filename={default_name}"));
            }
            cmd.output().await
        }
    }
    .map_err(|e| format!("Could not open the file picker: {e}"))?;
    let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!selected.is_empty()).then(|| std::path::PathBuf::from(selected)))
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum HarnessExport {
    Saved { path: String },
    Cancelled,
    PickerUnavailable,
}

#[tauri::command]
async fn export_harness_file(
    window: tauri::WebviewWindow,
    name: String,
    content: String,
    spanish: bool,
) -> Result<HarnessExport, String> {
    if window.label() != "main" {
        return Err("Export unavailable".into());
    }
    let safe_name: String = name
        .chars()
        .take(100)
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let safe_name = safe_name.trim_matches([' ', '.']);
    let safe_name = if safe_name.is_empty() {
        "workflow"
    } else {
        safe_name
    };
    let filename = format!("{safe_name}.loors.json");
    let title = if spanish {
        "Exportar arnés"
    } else {
        "Export harness"
    };
    let path = match pick_json_file(true, &filename, title).await {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(HarnessExport::Cancelled),
        Err(_) => return Ok(HarnessExport::PickerUnavailable),
    };
    tokio::fs::write(&path, content)
        .await
        .map_err(|error| error.to_string())?;
    Ok(HarnessExport::Saved {
        path: path.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
async fn export_agent_sessions(
    window: tauri::WebviewWindow,
) -> Result<Option<serde_json::Value>, String> {
    if window.label() != "main" {
        return Err("Export unavailable".into());
    }
    let default_name = format!("loors-conversaciones-{}.json", chrono_date_stamp());
    let Some(path) = pick_json_file(true, &default_name, "Exportar conversaciones").await? else {
        return Ok(None);
    };
    let target = path.clone();
    let summary = tokio::task::spawn_blocking(move || {
        agent_chat::export_sessions_in(&sessions_dir(), &target)
    })
    .await
    .map_err(|_| "Export worker failed".to_string())??;
    Ok(Some(
        serde_json::json!({ "summary": summary, "path": path }),
    ))
}

#[tauri::command]
async fn import_agent_sessions(
    window: tauri::WebviewWindow,
) -> Result<Option<agent_chat::SessionTransferSummary>, String> {
    if window.label() != "main" {
        return Err("Import unavailable".into());
    }
    let Some(path) = pick_json_file(false, "", "Importar conversaciones").await? else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || agent_chat::import_sessions_in(&sessions_dir(), &path))
        .await
        .map_err(|_| "Import worker failed".to_string())?
        .map(Some)
}

/// UTC date as YYYY-MM-DD for default file names.
fn chrono_date_stamp() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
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
        let init = initial_dir.unwrap_or_default().replace('\'', "''");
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
        Ok(if selected.is_empty() {
            None
        } else {
            Some(selected)
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = initial_dir;
        let output = tokio::process::Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                "--title=Selecciona Workspace",
            ])
            .output()
            .await
            .map_err(|e| format!("No se pudo abrir el selector de carpetas (zenity): {e}"))?;
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if selected.is_empty() {
            None
        } else {
            Some(selected)
        })
    }
}

#[tauri::command]
async fn pick_files(initial_dir: Option<String>) -> Result<Vec<String>, String> {
    #[cfg(target_os = "windows")]
    {
        let init = initial_dir.unwrap_or_default().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = 'Attach files, documents or images'; \
             $d.Multiselect = $true; \
             $d.Filter = 'Supported|*.pdf;*.docx;*.xlsx;*.pptx;*.epub;*.odt;*.txt;*.md;*.csv;*.json;*.png;*.jpg;*.jpeg;*.webp;*.rs;*.ts;*.tsx;*.js;*.py;*.cpp;*.c;*.h;*.html;*.css|Documents (PDF, Office, EPUB)|*.pdf;*.docx;*.xlsx;*.pptx;*.epub;*.odt;*.txt;*.md;*.csv|Images|*.png;*.jpg;*.jpeg;*.webp|All files (*.*)|*.*'; \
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
            .map_err(|e| format!("Could not open the file picker: {e}"))?;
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
            .map_err(|e| format!("Could not open the file picker: {e}"))?;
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
            .map_err(|e| format!("Could not open the file picker (zenity): {e}"))?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect())
    }
}

#[tauri::command]
async fn stage_uploaded_file(name: String, bytes: Vec<u8>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || crate::stage_uploaded_file_blocking(name, bytes))
        .await
        .map_err(|e| format!("stage_uploaded_file worker failed: {e}"))?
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
            "Select a valid GGUF model or a Cloud/API model to use the Architect Chat.".to_string(),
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
                "No llama.cpp runtime is installed. Download it first in Runtime.".to_string()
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
        let lease = engine
            .llama
            .lease_for_request(load_cfg, Some(cancel))
            .await?;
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
    run_architect_chat(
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
    .await
}

#[tauri::command]
fn stop_architect_chat(architect_state: State<'_, ArchitectState>) -> Result<(), String> {
    architect_state.stop_turn();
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
        return Err("The instruction is empty.".to_string());
    }
    engine::executor::push_live_instruction(trimmed.to_string())
}

#[tauri::command]
fn resolve_human_gate(
    engine: State<'_, EngineManager>,
    mut decision: HumanDecision,
    tab_id: Option<String>,
) -> Result<(), String> {
    decision.channel = Some("studio".to_string());
    decision.decided_by = Some(format!("studio:{}", engine::gate_audit::local_os_user()));
    engine.resolve_human_gate_for(tab_id.as_deref(), decision)
}

pub(crate) fn run() {
    use crate::diagnostics::record;

    let _ = record("INFO", "desktop", "Loors starting");
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(location) = info.location() {
            let _ = record(
                "ERROR",
                "panic",
                &format!("{}:{}", location.file(), location.line()),
            );
        }
        previous_hook(info);
    }));
    let app = tauri::Builder::default()
        .manage(EngineManager::default())
        .manage(AgentChatState::desktop())
        .manage(ArchitectState::default())
        .manage(TriggerManager::default())
        .manage(ModelDownloadManager::default())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            // System notifications: one listener per event stream instead of a hook at every emit site.
            {
                let _ = app.notification().request_permission();
                let handle = app.handle().clone();
                app.listen("loors://engine-event", move |event| {
                    show_notification(&handle, event.payload(), notifications::engine_toast);
                });
                let handle = app.handle().clone();
                app.listen("loors://agent-chat-event", move |event| {
                    show_notification(&handle, event.payload(), notifications::agent_toast);
                });
            }
            #[cfg(windows)]
            {
                // Retry only owned, demonstrably idle profiles. No registry
                // enumeration or deletion of profiles in uncertain states.
                tauri::async_runtime::spawn(async {
                    match tauri::async_runtime::spawn_blocking(
                        tools::commands::cleanup_abandoned_appcontainer_profiles,
                    )
                    .await
                    {
                        Ok(Ok(count)) if count > 0 => {
                            let _ = record("INFO", "appcontainer", &format!("Cleaned {count} idle AppContainer profile records"));
                        }
                        Ok(Ok(_)) => (),
                        _ => { let _ = record("WARN", "appcontainer", "Idle profile cleanup could not be completed"); }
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
                let level = match ev.stage.as_str() {
                    "error" | "crashed" => Some("ERROR"),
                    "cancelled" | "unloaded" | "ready" => Some("INFO"),
                    _ if crate::diagnostics::debug_enabled() => Some("DEBUG"),
                    _ => None,
                };
                if let Some(level) = level {
                    let _ = record(level, "inference", &format!("Model stage: {}", ev.stage));
                }
                let _ = handle_load.emit("loors://model-load-progress", ev);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_notification_prefs,
            set_notification_prefs,
            crate::diagnostics::record_webview_diagnostic,
            crate::diagnostics::read_diagnostics,
            crate::diagnostics::set_diagnostic_debug,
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
            pause_model_download,
            resume_model_download,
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
            get_web_fetch_settings,
            set_web_fetch_settings,
            export_agent_sessions,
            export_harness_file,
            import_agent_sessions,
            save_cloud_providers,
            fetch_cloud_provider_models,
            get_mcp_servers,
            save_mcp_servers,
            architect_chat,
            stop_architect_chat,
            unload_model,
            list_runtime_versions,
            activate_runtime_version,
            delete_runtime_version,
            get_reasoning_caps,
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
            start_cron_trigger,
            stop_cron_trigger,
            start_telegram_trigger,
            stop_telegram_trigger,
            start_email_trigger,
            stop_email_trigger,
            stop_trigger_service,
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
                triggers.stop_all();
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
