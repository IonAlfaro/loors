#![allow(unused_imports)]

use self::agent_cmds::*;
use self::model_cmds::*;
use self::notify::*;
use self::recovery::*;
use self::settings_cmds::*;
use self::trigger_cmds::*;
use super::*;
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

#[tauri::command]
pub(super) async fn open_workflow_document(
    workspace: String,
    rel_path: String,
) -> Result<(), String> {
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
pub(super) async fn get_workspace_diff(workspace: String) -> String {
    capture_git_diff(&workspace).await
}

#[tauri::command]
pub(super) async fn list_custom_nodes(workspace: String) -> Result<Vec<CustomNodeDef>, String> {
    tokio::task::spawn_blocking(move || list_custom_nodes_blocking(workspace))
        .await
        .map_err(|e| format!("list_custom_nodes worker failed: {e}"))
}

pub(super) fn list_custom_nodes_blocking(workspace: String) -> Vec<CustomNodeDef> {
    do_list_custom_nodes(&workspace)
}

#[tauri::command]
pub(super) async fn save_custom_node(def: CustomNodeDef) -> Result<String, String> {
    tokio::task::spawn_blocking(move || save_custom_node_blocking(def))
        .await
        .map_err(|e| format!("save_custom_node worker failed: {e}"))?
}

pub(super) fn save_custom_node_blocking(def: CustomNodeDef) -> Result<String, String> {
    do_save_custom_node(def)
}

#[tauri::command]
pub(super) async fn delete_custom_node(id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || delete_custom_node_blocking(id))
        .await
        .map_err(|e| format!("delete_custom_node worker failed: {e}"))?
}

pub(super) fn delete_custom_node_blocking(id: String) -> Result<(), String> {
    do_delete_custom_node(&id)
}

#[tauri::command]
pub(super) async fn list_skills(workspace: String) -> Result<Vec<SkillSummary>, String> {
    tokio::task::spawn_blocking(move || list_skills_blocking(workspace))
        .await
        .map_err(|e| format!("list_skills worker failed: {e}"))
}

pub(super) fn list_skills_blocking(workspace: String) -> Vec<SkillSummary> {
    discover_skills(&workspace)
}

#[tauri::command]
pub(super) async fn test_mcp_server(
    config: McpServerConfig,
    workspace: String,
) -> Result<Vec<McpToolInfo>, String> {
    mcp::probe_public_mcp_server(config, workspace).await
}

#[tauri::command]
pub(super) fn ping_engine() -> String {
    "loors-core ready (phase 4)".to_string()
}

#[derive(Serialize, Clone)]
pub(super) struct EngineTabEvent {
    #[serde(rename = "tabId")]
    pub(super) tab_id: String,
    #[serde(flatten)]
    pub(super) event: engine::types::EngineEvent,
}

#[tauri::command]
pub(super) async fn start_workflow(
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
pub(super) async fn pick_json_file(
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
pub(super) enum HarnessExport {
    Saved { path: String },
    Cancelled,
    PickerUnavailable,
}

#[tauri::command]
pub(super) async fn export_harness_file(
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
pub(super) async fn export_agent_sessions(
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
pub(super) async fn import_agent_sessions(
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
pub(super) fn chrono_date_stamp() -> String {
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
pub(super) fn date_stamp_is_iso_formatted() {
    let stamp = chrono_date_stamp();
    assert_eq!(stamp.len(), 10);
    assert_eq!(&stamp[4..5], "-");
    assert!(stamp.starts_with("20"));
}

#[tauri::command]
pub(super) async fn pick_folder(initial_dir: Option<String>) -> Result<Option<String>, String> {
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
