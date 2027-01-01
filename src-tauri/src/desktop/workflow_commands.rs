//! Commands to open workflow files, manage connected accounts and look at past runs.

use crate::agent_chat::{self, sessions_dir};
use crate::custom_nodes::{
    delete_custom_node as do_delete_custom_node, list_custom_nodes as do_list_custom_nodes,
    save_custom_node as do_save_custom_node, CustomNodeDef,
};
use crate::engine::{self, capture_git_diff, EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::mcp::{self, McpServerConfig, McpToolInfo};
use crate::skills::{discover_skills, SkillSummary};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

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
            // SAFETY: `filename` is a NUL-terminated UTF-16 buffer that outlives the call; the remaining arguments are constants or None.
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
            let status = crate::host_env::host(std::process::Command::new(opener))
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

fn history<T>(
    read: impl FnOnce(&crate::runstore::RunStore) -> Result<T, String>,
) -> Result<T, String> {
    let store = crate::runstore::global()
        .ok_or_else(|| "Run history is disabled (LOORS_RUN_STORE=off).".to_string())?;
    read(store)
}

#[tauri::command]
pub(super) async fn list_connections() -> Result<Vec<crate::connections::ConnectionStatus>, String>
{
    crate::connections::list_status().await
}

#[tauri::command]
pub(super) async fn save_connection(
    connection: crate::connections::Connection,
) -> Result<crate::connections::Connection, String> {
    crate::connections::save_connection(connection)
}

#[tauri::command]
pub(super) async fn delete_connection(id: String) -> Result<bool, String> {
    crate::connections::delete_connection(&id)
}

#[tauri::command]
pub(super) async fn authorize_connection_start(
    id: String,
) -> Result<crate::connections::DeviceAuthorization, String> {
    crate::connections::authorize_start(&id).await
}

#[tauri::command]
pub(super) async fn authorize_connection_poll(
    id: String,
) -> Result<crate::connections::DevicePoll, String> {
    crate::connections::authorize_poll(&id).await
}

#[tauri::command]
pub(super) async fn sign_in_connection(id: String) -> Result<String, String> {
    crate::connections::sign_in(&id, super::settings_cmds::open_in_browser).await
}

#[tauri::command]
pub(super) async fn cancel_sign_in() {
    crate::connections::cancel_sign_in();
}

#[tauri::command]
pub(super) async fn test_connection(id: String) -> Result<String, String> {
    crate::connections::test_connection(&id).await
}

#[tauri::command]
pub(super) async fn list_servers() -> Result<Vec<crate::servers::Server>, String> {
    crate::servers::list()
}

#[tauri::command]
pub(super) async fn add_server(
    server: crate::servers::Server,
    token: String,
) -> Result<crate::servers::ServerCheck, String> {
    crate::servers::add(server, token).await
}

#[tauri::command]
pub(super) async fn test_server(id: String) -> Result<crate::servers::ServerCheck, String> {
    crate::servers::test(&id).await
}

#[tauri::command]
pub(super) async fn call_server(
    id: String,
    command: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    crate::servers::call(&id, &command, args).await
}

#[tauri::command]
pub(super) async fn delete_server(id: String) -> Result<(), String> {
    crate::servers::delete(&id)
}

#[tauri::command]
pub(super) async fn list_secrets() -> Vec<String> {
    crate::secrets::list()
}

#[tauri::command]
pub(super) async fn set_secret(
    name: String,
    value: String,
    overwrite: Option<bool>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        if overwrite == Some(false) {
            crate::secrets::create(&name, &value)
        } else {
            crate::secrets::set(&name, &value)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn delete_secret(name: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::secrets::delete(&name))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn list_runs(
    limit: Option<usize>,
) -> Result<Vec<crate::runstore::RunRow>, String> {
    tokio::task::spawn_blocking(move || {
        history(|store| store.list_runs(limit.unwrap_or(50), 0, None))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn get_run_events(
    run_id: String,
    after_seq: Option<u64>,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    tokio::task::spawn_blocking(move || {
        history(|store| store.run_events(&run_id, after_seq.unwrap_or(0), limit.unwrap_or(1000)))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn list_miniapps() -> Result<Vec<crate::runstore::MiniApp>, String> {
    tokio::task::spawn_blocking(move || history(|store| store.list_miniapps()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn save_miniapp(app: crate::runstore::MiniApp) -> Result<(), String> {
    tokio::task::spawn_blocking(move || history(|store| store.save_miniapp(app)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn list_miniapp_outputs(
    app_id: String,
    after_seq: u64,
) -> Result<Vec<crate::runstore::MiniAppOutput>, String> {
    tokio::task::spawn_blocking(move || history(|store| store.miniapp_outputs(&app_id, after_seq)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn get_run_usage(run_id: String) -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(move || history(|store| store.run_usage(&run_id)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn get_workspace_diff(workspace: String) -> String {
    capture_git_diff(&workspace).await
}

/// The Pythons a person could run the Kernel node in: Loors environments, virtual environments
/// of the project, conda environments and the machine's Pythons.
#[tauri::command]
pub(super) async fn detect_python_environments(
    workspace: String,
) -> Vec<crate::pyenv::PyInterpreter> {
    crate::pyenv::detect(&workspace).await
}

/// Creates a Loors-managed virtual environment from the Python at `base`.
#[tauri::command]
pub(super) async fn create_python_environment(
    base: String,
    name: String,
) -> Result<crate::pyenv::PyInterpreter, String> {
    crate::pyenv::create_env(&base, &name).await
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
    fresh_start: Option<bool>,
) -> Result<String, String> {
    let tid = tab_id
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let emit_tid = tid.clone();
    let run_id = engine.start_run_in_tab_with_context(
        Some(tid),
        graph,
        backend.unwrap_or(RuntimeBackendKind::Auto),
        start_node_id,
        !fresh_start.unwrap_or(false),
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

/// Runs one step with the data earlier steps produced before, and nothing after it.
#[tauri::command]
pub(super) async fn test_step(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    graph: WorkflowGraph,
    backend: Option<RuntimeBackendKind>,
    node_id: String,
    outputs: std::collections::HashMap<String, String>,
    tab_id: Option<String>,
) -> Result<String, String> {
    let tid = tab_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let emit_tid = tid.clone();
    let run_id = engine.test_step_in_tab(
        Some(tid),
        graph,
        backend.unwrap_or(RuntimeBackendKind::Auto),
        node_id,
        outputs,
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

/// Walks the workflow with nothing executed and lists what it would have sent, written or run.
#[tauri::command]
pub(super) async fn simulate_workflow(
    graph: WorkflowGraph,
) -> Result<engine::simulate::Simulation, String> {
    engine::simulate::simulate(graph).await
}

/// Native dialog for a JSON file to save (`save == true`) or open. The path
/// is chosen by the user in the OS dialog, never supplied by the webview.
pub(super) async fn pick_json_file(
    save: bool,
    default_name: &str,
    title: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    pick_transfer_file(save, default_name, title, false).await
}

async fn pick_transfer_file(
    save: bool,
    default_name: &str,
    title: &str,
    application: bool,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(_open) = super::picker_guard::PickerOpen::acquire() else {
        return Ok(None);
    };
    #[cfg(target_os = "linux")]
    {
        let action = if save {
            gtk::FileChooserAction::Save
        } else {
            gtk::FileChooserAction::Open
        };
        Ok(super::picker_guard::pick_with_gtk(
            title.to_owned(),
            action,
            None,
            save.then(|| default_name.to_owned()),
            Some(if application { "*.loorsapp" } else { "*.json" }),
            false,
        )
        .await?
        .into_iter()
        .next())
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let output = {
            #[cfg(target_os = "windows")]
            {
                let dialog = if save { "SaveFileDialog" } else { "OpenFileDialog" };
                let name = default_name.replace('\'', "''");
                let filter = if application { "Loors applications|*.loorsapp" } else { "JSON|*.json" };
                let script = format!(
                    "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
                     Add-Type -AssemblyName System.Windows.Forms; \
                     $d = New-Object System.Windows.Forms.{dialog}; \
                     $d.Title = '{title}'; \
                     $d.Filter = '{filter}|All files (*.*)|*.*'; \
                     $d.FileName = '{name}'; \
                     $f = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
                     if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.FileName }}"
                );
                let mut cmd = crate::host_env::host(tokio::process::Command::new("powershell"));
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
                crate::host_env::host(tokio::process::Command::new("osascript"))
                    .args(["-e", &script])
                    .output()
                    .await
            }
        }
        .map_err(|e| format!("Could not open the file picker: {e}"))?;
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!selected.is_empty()).then(|| std::path::PathBuf::from(selected)))
    }
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum HarnessExport {
    Saved { path: String },
    Cancelled,
    PickerUnavailable,
}

#[tauri::command]
pub(super) async fn export_workflow_app_file(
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
    let filename = format!("{safe_name}.loorsapp");
    let title = if spanish {
        "Exportar aplicación"
    } else {
        "Export application"
    };
    let path = match pick_transfer_file(true, &filename, title, true).await {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(HarnessExport::Cancelled),
        Err(_) => return Ok(HarnessExport::PickerUnavailable),
    };
    crate::safe_write::replace_file(&path, content.as_bytes())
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
    let default_name = format!("loors-conversations-{}.json", chrono_date_stamp());
    let Some(path) = pick_json_file(true, &default_name, "Export conversations").await? else {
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
    let Some(path) = pick_json_file(false, "", "Import conversations").await? else {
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
    // A dialog is already open: do not stack another one.
    let Some(_open) = super::picker_guard::PickerOpen::acquire() else {
        return Ok(None);
    };
    #[cfg(target_os = "windows")]
    {
        let init = initial_dir.unwrap_or_default().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $d.Description = 'Select the project folder (Workspace)'; \
             $d.UseDescriptionForTitle = $true; \
             if ('{init}' -ne '' -and (Test-Path '{init}')) {{ $d.SelectedPath = (Resolve-Path '{init}').Path }}; \
             $f = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
             if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.SelectedPath }}"
        );
        let mut cmd = crate::host_env::host(tokio::process::Command::new("powershell"));
        cmd.args(["-NoProfile", "-STA", "-Command", &script]);
        cmd.creation_flags(0x0800_0000);
        let output = cmd
            .output()
            .await
            .map_err(|e| format!("Could not open the folder picker: {e}"))?;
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
        let output = crate::host_env::host(tokio::process::Command::new("osascript"))
            .args([
                "-e",
                "POSIX path of (choose folder with prompt \"Select the project folder (Workspace)\")",
            ])
            .output()
            .await
            .map_err(|e| format!("Could not open the folder picker: {e}"))?;
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if selected.is_empty() {
            None
        } else {
            Some(selected)
        })
    }

    #[cfg(target_os = "linux")]
    {
        Ok(super::picker_guard::pick_with_gtk(
            "Select Workspace".into(),
            gtk::FileChooserAction::SelectFolder,
            initial_dir,
            None,
            None,
            false,
        )
        .await?
        .into_iter()
        .next()
        .map(|path| path.to_string_lossy().into_owned()))
    }
}
