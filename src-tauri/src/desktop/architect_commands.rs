//! Workflow Designer commands of the window, file pickers and answers to human gates.

use super::*;
use crate::agent_chat::AgentChatState;
use crate::architect::{
    ensure_and_load_architect_skill, run_architect_chat, ArchitectMessageInput, ArchitectSkillInfo,
    ArchitectState,
};
use crate::engine::{self, EngineManager, HumanDecision};
use crate::hardware::RuntimeBackendKind;
use crate::inference;
use crate::models::ModelDownloadManager;
use crate::notifications;
use crate::runtime::{self};
use crate::tools;
use crate::triggers::TriggerManager;
use std::path::Path;
use tauri::{AppHandle, Emitter, Listener, Manager, RunEvent, State};
use tauri_plugin_notification::NotificationExt;

#[tauri::command]
pub(super) async fn start_native_microphone(id: String) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return super::microphone::start(id).await;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        Err("Native microphone is unavailable".into())
    }
}

#[tauri::command]
pub(super) fn native_microphone_level(id: String) -> f32 {
    #[cfg(target_os = "linux")]
    return super::microphone::current_level(&id);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        0.0
    }
}

#[tauri::command]
pub(super) async fn finish_native_microphone(id: String, discard: bool) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    return super::microphone::finish(id, discard).await;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (id, discard);
        Err("Native microphone is unavailable".into())
    }
}

#[tauri::command]
pub(super) async fn pick_files(initial_dir: Option<String>) -> Result<Vec<String>, String> {
    // A dialog is already open: do not stack another one.
    let Some(_open) = super::picker_guard::PickerOpen::acquire() else {
        return Ok(Vec::new());
    };
    #[cfg(target_os = "windows")]
    {
        let init = initial_dir.unwrap_or_default().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Title = 'Attach files, documents or images'; \
             $d.Multiselect = $true; \
             $d.Filter = 'Supported|*.pdf;*.docx;*.doc;*.xlsx;*.xls;*.pptx;*.ppt;*.epub;*.odt;*.txt;*.md;*.csv;*.json;*.png;*.jpg;*.jpeg;*.webp;*.rs;*.ts;*.tsx;*.js;*.py;*.cpp;*.c;*.h;*.html;*.css|Documents (PDF, Office, EPUB)|*.pdf;*.docx;*.doc;*.xlsx;*.xls;*.pptx;*.ppt;*.epub;*.odt;*.txt;*.md;*.csv|Images|*.png;*.jpg;*.jpeg;*.webp|All files (*.*)|*.*'; \
             if ('{init}' -ne '' -and (Test-Path '{init}')) {{ $d.InitialDirectory = (Resolve-Path '{init}').Path }}; \
             $f = New-Object System.Windows.Forms.Form -Property @{{ TopMost = $true }}; \
             if ($d.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{ $d.FileNames }}"
        );
        let mut cmd = crate::host_env::host(tokio::process::Command::new("powershell"));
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
        let output = crate::host_env::host(tokio::process::Command::new("osascript"))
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

    #[cfg(target_os = "linux")]
    {
        Ok(super::picker_guard::pick_with_gtk(
            "Attach files".into(),
            gtk::FileChooserAction::Open,
            initial_dir,
            None,
            None,
            true,
        )
        .await?
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
    }
}

#[tauri::command]
pub(super) async fn stage_uploaded_file(name: String, bytes: Vec<u8>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        crate::workspace_files::stage_uploaded_file_blocking(name, bytes)
    })
    .await
    .map_err(|e| format!("stage_uploaded_file worker failed: {e}"))?
}

#[tauri::command]
pub(super) async fn get_architect_skill_info(
    workspace: Option<String>,
) -> Result<ArchitectSkillInfo, String> {
    tokio::task::spawn_blocking(move || get_architect_skill_info_blocking(workspace))
        .await
        .map_err(|e| format!("get_architect_skill_info worker failed: {e}"))
}

pub(super) fn get_architect_skill_info_blocking(workspace: Option<String>) -> ArchitectSkillInfo {
    let ws = workspace.unwrap_or_else(|| ".".to_string());
    let (_, info) = ensure_and_load_architect_skill(&ws);
    info
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // they are the arguments of the command
pub(super) async fn architect_chat(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    architect_state: State<'_, ArchitectState>,
    backend: Option<RuntimeBackendKind>,
    model_path: String,
    context_size: Option<u32>,
    reasoning_effort: Option<String>,
    messages: Vec<ArchitectMessageInput>,
    current_graph_json: String,
) -> Result<String, String> {
    let is_cloud = inference::cloud::is_cloud_model(&model_path);
    // Like the chat: the local runtime is shared, or the request waits for its turn.
    if !is_cloud && (model_path.trim().is_empty() || !Path::new(&model_path).exists()) {
        return Err(
            "Select a valid GGUF model or a Cloud/API model to use the Workflow Designer chat."
                .to_string(),
        );
    }

    let turn = architect_state.start_guard();
    let cancel = &turn.cancel;
    let _owner = inference::model_uses::name_owner(cancel, "designer", "");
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
                cloud: true,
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
            .await
            .map_err(|error| error.to_string())?;
        let port = lease.port;

        let _ = app.emit(
            "loors://engine-event",
            engine::types::EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(effective_ctx),
                cloud: false,
            },
        );
        (port, has_mmproj, None, Some(lease))
    };

    let app_stream = app.clone();
    run_architect_chat(
        &engine.llama,
        cloud_model_opt,
        port,
        crate::architect::ArchitectRequest {
            messages,
            current_graph_json,
            reasoning_effort,
            has_mmproj,
        },
        Some(cancel),
        move |ev| {
            let _ = app_stream.emit("loors://architect-event", ev);
        },
    )
    .await
}

#[tauri::command]
pub(super) async fn generate_miniapp_design(
    engine: State<'_, EngineManager>,
    backend: Option<RuntimeBackendKind>,
    model_path: String,
    reasoning_effort: Option<String>,
    context: serde_json::Value,
) -> Result<serde_json::Value, String> {
    crate::architect::generate_miniapp_design(
        &engine.llama,
        backend.unwrap_or(RuntimeBackendKind::Auto),
        model_path,
        reasoning_effort,
        context,
    )
    .await
}

#[tauri::command]
pub(super) fn stop_architect_chat(
    architect_state: State<'_, ArchitectState>,
) -> Result<(), String> {
    architect_state.stop_turn();
    Ok(())
}

#[tauri::command]
pub(super) fn stop_workflow(
    engine: State<'_, EngineManager>,
    tab_id: Option<String>,
) -> Result<(), String> {
    engine.stop_run_for(tab_id.as_deref())
}

#[tauri::command]
pub(super) fn send_agent_instruction(instruction: String) -> Result<(), String> {
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return Err("The instruction is empty.".to_string());
    }
    engine::executor::push_live_instruction(trimmed.to_string())
}

#[tauri::command]
pub(super) fn resolve_human_gate(
    engine: State<'_, EngineManager>,
    mut decision: HumanDecision,
    tab_id: Option<String>,
) -> Result<(), String> {
    decision.channel = Some("studio".to_string());
    decision.decided_by = Some(format!("studio:{}", engine::gate_audit::local_os_user()));
    engine.resolve_human_gate_for(tab_id.as_deref(), decision)
}

pub(super) fn install_panic_hook() {
    use crate::diagnostics::record;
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
}

pub(super) fn setup_app(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use crate::diagnostics::record;
    // The rail lists the models in use (local and cloud) and who uses them.
    {
        let handle = app.handle().clone();
        inference::model_uses::set_listener(move |uses| {
            let _ = handle.emit("loors://model-uses", uses);
        });
    }
    #[cfg(target_os = "linux")]
    std::thread::spawn(super::shortcut_icon::refresh);
    // A runtime orphaned by a crash or forced close would keep the model in RAM and VRAM.
    std::thread::spawn(|| {
        let dir = crate::runtime::runtimes_base_dir();
        let stopped = crate::process_guard::reap_orphaned_runtimes(&dir);
        if stopped > 0 {
            let _ = crate::diagnostics::record(
                "WARN",
                "desktop",
                &format!("Stopped {stopped} orphaned runtime process(es) from an earlier run"),
            );
        }
    });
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
                    let _ = record(
                        "INFO",
                        "appcontainer",
                        &format!("Cleaned {count} idle AppContainer profile records"),
                    );
                }
                Ok(Ok(_)) => (),
                _ => {
                    let _ = record(
                        "WARN",
                        "appcontainer",
                        "Idle profile cleanup could not be completed",
                    );
                }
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
    #[cfg(target_os = "linux")]
    {
        super::webview_guard::install(app);
        super::pinch_zoom::install(app);
        super::microphone::install(app);
    }
    if let Err(e) = super::tray::install(app) {
        let _ = record("WARN", "desktop", &format!("System tray unavailable: {e}"));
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
}

pub(super) fn handle_run_event(app_handle: &AppHandle, event: RunEvent) {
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
}

pub(crate) fn run() {
    use crate::diagnostics::record;

    let _ = record("INFO", "desktop", "Loors starting");
    crate::logging::keep_with(|level, module, message| {
        let _ = record(level, module, &crate::diagnostics::reason(message));
    });
    install_panic_hook();
    // Before Tauri creates its own runtime, whose threads are too small for nested workflows.
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(crate::WORKER_STACK_BYTES)
        .build()
    {
        // Leaked on purpose: it has to live as long as the process.
        Ok(runtime) => tauri::async_runtime::set(Box::leak(Box::new(runtime)).handle().clone()),
        Err(err) => log::warn!("Using the default async runtime: {err}"),
    }
    let app = tauri::Builder::default()
        // Must be the first plugin: launching Loors again while it runs (often
        // hidden in the tray) brings the existing window forward and exits,
        // instead of starting a second app with a second tray icon.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            super::tray::show_main(app);
        }))
        .manage(EngineManager::default())
        .manage(AgentChatState::desktop())
        .manage(ArchitectState::default())
        .manage(TriggerManager::default())
        .manage(ModelDownloadManager::default())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| setup_app(app))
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
            get_model_directory,
            set_model_directory,
            start_native_microphone,
            native_microphone_level,
            finish_native_microphone,
            speech_status,
            transcribe_audio,
            cancel_transcription,
            search_hf_models,
            list_hf_gguf_files,
            download_hf_model,
            cancel_model_download,
            pause_model_download,
            resume_model_download,
            list_active_model_downloads,
            list_pending_model_downloads,
            forget_model_download,
            model_partial_stats,
            clear_model_partials,
            list_saved_workflows,
            save_workflow_to_library,
            load_workflow_from_library,
            delete_workflow_from_library,
            detect_python_environments,
            create_python_environment,
            list_custom_nodes,
            save_custom_node,
            delete_custom_node,
            list_skills,
            test_mcp_server,
            get_workspace_diff,
            open_workflow_document,
            ping_engine,
            start_workflow,
            test_step,
            simulate_workflow,
            stop_workflow,
            send_agent_instruction,
            pick_folder,
            pick_files,
            stage_uploaded_file,
            get_architect_skill_info,
            get_app_version,
            check_app_update,
            install_app_update,
            get_cloud_providers,
            get_shell_isolation,
            set_shell_isolation,
            get_web_fetch_settings,
            set_web_fetch_settings,
            export_agent_sessions,
            export_workflow_app_file,
            import_agent_sessions,
            save_cloud_providers,
            fetch_cloud_provider_models,
            chatgpt_status,
            get_provider_usage,
            chatgpt_sign_in,
            chatgpt_cancel_sign_in,
            chatgpt_sign_out,
            get_model_uses,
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
            start_slack_trigger,
            list_connections,
            save_connection,
            delete_connection,
            authorize_connection_start,
            authorize_connection_poll,
            sign_in_connection,
            cancel_sign_in,
            test_connection,
            list_servers,
            add_server,
            test_server,
            call_server,
            delete_server,
            list_secrets,
            set_secret,
            delete_secret,
            list_runs,
            get_run_events,
            list_miniapps,
            generate_miniapp_design,
            save_miniapp,
            list_miniapp_outputs,
            get_run_usage,
            stop_email_trigger,
            stop_trigger_service,
            list_agent_sessions,
            load_agent_session,
            agent_session_as_workflow,
            save_agent_session,
            delete_agent_session,
            recover_agent_session,
            run_agent_turn,
            stop_agent_turn,
            steer_agent_turn,
            unsteer_agent_turn,
            list_bg_tasks,
            stop_bg_task,
            dismiss_bg_tasks,
            take_bg_notices,
            resolve_agent_permission,
            resolve_agent_question,
            undo_agent_tool_call,
            list_agent_commands,
            rewind_agent_session,
            restore_rewound_session,
            fork_agent_session,
            get_engine_busy_state,
            clear_workspace_memory_file,
            find_workspace_files,
            read_workspace_file_preview,
            read_generated_document,
            read_screenshot_base64,
            read_workspace_pdf,
            save_edited_pdf,
            browser_interact
        ])
        .build(tauri::generate_context!())
        .expect("error while building Loors Tauri application");

    app.run(handle_run_event);
}
