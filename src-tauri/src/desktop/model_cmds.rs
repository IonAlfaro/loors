//! Commands of the window for the workflow library, hardware, the runtime and models.

use crate::engine::EngineManager;
use crate::hardware::{detect_hardware_profile, HardwareProfile, RuntimeBackendKind};
use crate::models::{
    list_hf_gguf_files as do_list_hf_gguf_files,
    run_managed_download as do_download_hf_model_cancellable,
    search_hf_models as do_search_hf_models, HfGgufFile, HfModelRepo, LocalModelFile,
    ModelDownloadEvent, ModelDownloadManager, MODEL_FILE_OPERATIONS,
};
use crate::runtime::{
    check_runtime_updates as do_check_runtime_updates,
    get_runtime_status as runtime_status_snapshot, RuntimeInstallInfo, RuntimeStatusSnapshot,
};
use crate::workflow_library::SavedWorkflowEntry;
use crate::{engine, inference, models, runtime};
use std::fs;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command]
pub(super) async fn list_saved_workflows() -> Result<Vec<SavedWorkflowEntry>, String> {
    tokio::task::spawn_blocking(crate::workflow_library::list_saved_workflows_blocking)
        .await
        .map_err(|e| format!("list_saved_workflows worker failed: {e}"))
}

#[tauri::command]
pub(super) async fn save_workflow_to_library(
    name: String,
    content: String,
    create_only: Option<bool>,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        crate::workflow_library::save_workflow_to_library_blocking(name, content, create_only)
    })
    .await
    .map_err(|e| format!("save_workflow_to_library worker failed: {e}"))?
}

#[tauri::command]
pub(super) async fn load_workflow_from_library(path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        crate::workflow_library::load_workflow_from_library_blocking(path)
    })
    .await
    .map_err(|e| format!("load_workflow_from_library worker failed: {e}"))?
}

#[tauri::command]
pub(super) async fn delete_workflow_from_library(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        crate::workflow_library::delete_workflow_from_library_blocking(path)
    })
    .await
    .map_err(|e| format!("delete_workflow_from_library worker failed: {e}"))?
}

#[tauri::command]
pub(super) async fn detect_hardware() -> Result<HardwareProfile, String> {
    tokio::task::spawn_blocking(detect_hardware_profile)
        .await
        .map_err(|e| format!("Hardware probe failed: {e}"))
}

#[tauri::command]
pub(super) async fn get_runtime_status() -> Result<RuntimeStatusSnapshot, String> {
    tokio::task::spawn_blocking(get_runtime_status_blocking)
        .await
        .map_err(|e| format!("get_runtime_status worker failed: {e}"))
}

pub(super) fn get_runtime_status_blocking() -> RuntimeStatusSnapshot {
    runtime_status_snapshot()
}

#[tauri::command]
pub(super) async fn check_runtime_updates(
    locale: Option<String>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    do_check_runtime_updates(locale.as_deref() == Some("es")).await
}

#[tauri::command]
pub(super) async fn install_runtime(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    backend: RuntimeBackendKind,
    locale: Option<String>,
) -> Result<RuntimeInstallInfo, String> {
    runtime::install_runtime(&engine.llama, backend, is_spanish(&locale), &emitter(app)).await
}

fn is_spanish(locale: &Option<String>) -> bool {
    locale.as_deref() == Some("es")
}

fn emitter(app: AppHandle) -> impl Fn(&str, serde_json::Value) + Send + Sync {
    move |name, payload| {
        let _ = app.emit(name, payload);
    }
}

/// Tells the interface which model is loaded now, if any.
async fn announce_active_model(app: &AppHandle, engine: &EngineManager) {
    let active = engine.llama.active_model().await;
    let _ = app.emit(
        "loors://engine-event",
        engine::types::EngineEvent::ModelState {
            loaded: active.is_some(),
            model_name: active.as_ref().map(|(name, _)| name.clone()),
            context_size: active.as_ref().map(|(_, ctx)| *ctx),
            cloud: false,
        },
    );
}

// Reads the disk and asks the hardware: off the main thread, so the window never freezes.
#[tauri::command]
pub(super) async fn list_runtime_versions() -> Result<Vec<runtime::RuntimeVersion>, String> {
    tokio::task::spawn_blocking(runtime::list_runtime_versions)
        .await
        .map_err(|e| format!("list_runtime_versions worker failed: {e}"))
}

#[tauri::command]
pub(super) async fn activate_runtime_version(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    backend: RuntimeBackendKind,
    version: String,
    locale: Option<String>,
) -> Result<RuntimeInstallInfo, String> {
    let spanish = is_spanish(&locale);
    runtime::change_runtime_version(&engine.llama, backend, version, spanish, &emitter(app)).await
}

#[tauri::command]
pub(super) async fn delete_runtime_version(
    backend: RuntimeBackendKind,
    version: String,
    locale: Option<String>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        runtime::delete_runtime_version(backend, &version, locale.as_deref() == Some("es"))
    })
    .await
    .map_err(|e| format!("delete_runtime_version worker failed: {e}"))?
}

#[tauri::command]
pub(super) async fn uninstall_runtime(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    backend: RuntimeBackendKind,
    locale: Option<String>,
) -> Result<(), String> {
    runtime::remove_runtime(&engine.llama, backend, is_spanish(&locale), &emitter(app)).await
}

#[tauri::command]
pub(super) async fn set_custom_runtime_binary(
    path: String,
    locale: Option<String>,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || set_custom_runtime_binary_blocking(path, locale))
        .await
        .map_err(|e| format!("set_custom_runtime_binary worker failed: {e}"))?
}

pub(super) fn set_custom_runtime_binary_blocking(
    path: String,
    locale: Option<String>,
) -> Result<(), String> {
    runtime::save_custom_runtime_path(&path, locale.as_deref() == Some("es"))
}

#[tauri::command]
pub(super) async fn search_hf_models(
    query: String,
    sort: Option<String>,
) -> Result<Vec<HfModelRepo>, String> {
    do_search_hf_models(&query, sort.as_deref()).await
}

#[tauri::command]
pub(super) async fn list_hf_gguf_files(repo_id: String) -> Result<Vec<HfGgufFile>, String> {
    do_list_hf_gguf_files(&repo_id).await
}

#[tauri::command]
pub(super) async fn download_hf_model(
    app: AppHandle,
    downloads: State<'_, ModelDownloadManager>,
    repo_id: String,
    filename: String,
    revision: Option<String>,
) -> Result<String, String> {
    do_download_hf_model_cancellable(
        &downloads,
        &repo_id,
        &filename,
        revision.as_deref(),
        move |progress| {
            let _ = app.emit("loors://model-download", progress);
        },
    )
    .await
}

/// The list of unfinished downloads is saved to disk with every one of these: off the main thread,
/// so a slow disk does not freeze the window.
async fn with_downloads<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&ModelDownloadManager) -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || work(&app.state::<ModelDownloadManager>()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(super) async fn cancel_model_download(
    app: AppHandle,
    repo_id: String,
    filename: String,
) -> Result<bool, String> {
    with_downloads(app, move |d| d.cancel(&repo_id, &filename)).await
}

#[tauri::command]
pub(super) async fn pause_model_download(
    app: AppHandle,
    repo_id: String,
    filename: String,
) -> Result<bool, String> {
    with_downloads(app, move |d| d.set_paused(&repo_id, &filename, true)).await
}

#[tauri::command]
pub(super) async fn resume_model_download(
    app: AppHandle,
    repo_id: String,
    filename: String,
) -> Result<bool, String> {
    with_downloads(app, move |d| d.set_paused(&repo_id, &filename, false)).await
}

#[tauri::command]
pub(super) fn list_active_model_downloads(
    downloads: State<'_, ModelDownloadManager>,
) -> Vec<ModelDownloadEvent> {
    downloads.list_active()
}

#[tauri::command]
pub(super) async fn list_pending_model_downloads(
    app: AppHandle,
) -> Result<Vec<ModelDownloadEvent>, String> {
    with_downloads(app, ModelDownloadManager::list_pending).await
}

#[tauri::command]
pub(super) async fn forget_model_download(
    app: AppHandle,
    repo_id: String,
    filename: String,
) -> Result<(), String> {
    with_downloads(app, move |d| d.forget(&repo_id, &filename)).await
}

#[tauri::command]
pub(super) async fn model_partial_stats() -> Result<models::PartialDownloadStats, String> {
    tokio::task::spawn_blocking(|| models::manage_model_partials(None))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn clear_model_partials(
    expected: models::PartialDownloadStats,
) -> Result<models::PartialDownloadStats, String> {
    tokio::task::spawn_blocking(move || models::manage_model_partials(Some(expected)))
        .await
        .map_err(|e| e.to_string())?
}

// Walking model folders and reading GGUF headers can take seconds on large
// libraries; run it off the main thread so the window never freezes.
#[tauri::command]
pub(super) async fn scan_local_models() -> Result<Vec<LocalModelFile>, String> {
    tokio::task::spawn_blocking(crate::models::scan_local_models_sync)
        .await
        .map_err(|e| format!("Model scan failed: {e}"))
}

#[tauri::command]
pub(super) async fn runtime_memory_sample(
    engine: State<'_, EngineManager>,
) -> Result<Option<inference::llama_cpp::RuntimeMemorySample>, String> {
    Ok(engine.llama.runtime_memory_sample().await)
}

#[tauri::command]
pub(super) async fn estimate_model_memory(
    model_path: String,
    cache_type_k: String,
    cache_type_v: String,
) -> Result<inference::ModelMemoryEstimate, String> {
    tokio::task::spawn_blocking(move || {
        inference::estimate_model_memory(&model_path, &cache_type_k, &cache_type_v)
    })
    .await
    .map_err(|e| e.to_string())
}

// Building the UI profile probes system memory and reads GGUF headers;
// keep it off the main thread so opening inference settings never stalls.
#[tauri::command]
pub(super) async fn get_model_profile(
    model_path: String,
    agent_mode: Option<bool>,
) -> Result<inference::ModelTuningProfile, String> {
    tokio::task::spawn_blocking(move || {
        inference::load_model_profile_for_ui(&model_path, agent_mode.unwrap_or(false))
    })
    .await
    .map_err(|e| format!("Model profile worker failed: {e}"))
}

#[tauri::command]
pub(super) async fn save_model_tuning_profile(
    model_path: String,
    profile: inference::ModelTuningProfile,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || inference::save_model_profile(&model_path, &profile))
        .await
        .map_err(|e| format!("Model profile worker failed: {e}"))?
}

#[tauri::command]
pub(super) async fn reload_model_with_profile(
    app: AppHandle,
    engine: State<'_, EngineManager>,
    backend: Option<RuntimeBackendKind>,
    model_path: String,
    profile: inference::ModelTuningProfile,
) -> Result<(), String> {
    if model_path.trim().is_empty() || !Path::new(&model_path).exists() {
        return Err("Select a valid GGUF file on disk.".to_string());
    }
    let rt = runtime::find_installed_binary(backend.unwrap_or(RuntimeBackendKind::Auto))
        .ok_or_else(|| "The llama.cpp runtime is not installed.".to_string())?;
    inference::llama_cpp::validate_model_files(
        &model_path,
        inference::selected_projector(&profile.mmproj_path, &model_path).as_deref(),
    )?;
    let (load_cfg, normalized) = inference::resolve_load_config_from_profile(
        rt.binary_path,
        &model_path,
        profile,
        None,
        None,
    );
    let result = engine.llama.reload(load_cfg).await;
    announce_active_model(&app, &engine).await;
    result.map_err(|error| error.to_string())?;
    // Persist only a configuration that actually loaded.
    inference::save_model_profile(&model_path, &normalized)
        .map_err(|e| format!("Model loaded, but profile was not saved: {e}"))
}

#[tauri::command]
pub(super) async fn speech_status() -> Result<inference::transcription::SpeechStatus, String> {
    tokio::task::spawn_blocking(inference::transcription::speech_status)
        .await
        .map_err(|e| format!("speech_status worker failed: {e}"))
}

#[tauri::command]
pub(super) async fn transcribe_audio(audio_base64: String, id: String) -> Result<String, String> {
    inference::transcription::transcribe_base64_wav(&audio_base64, &id).await
}

#[tauri::command]
pub(super) fn cancel_transcription(id: String) {
    inference::transcription::cancel_transcription(&id);
}

/// Reasoning levels the model's own chat template offers; `None` when it cannot be read.
#[tauri::command]
pub(super) async fn get_reasoning_caps(
    model_path: String,
) -> Option<inference::reasoning_caps::ReasoningCaps> {
    tokio::task::spawn_blocking(move || {
        inference::reasoning_caps::for_model(std::path::Path::new(&model_path))
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub(super) async fn unload_model(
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
            cloud: false,
        },
    );
    Ok(())
}

#[tauri::command]
pub(super) async fn delete_local_model(path: String) -> Result<(), String> {
    // Shared: only clearing partial downloads is exclusive. What protects this
    // model is its own use lock below, so other downloads and deletions don't block it.
    let _operation = MODEL_FILE_OPERATIONS.try_read().map_err(|_| {
        "Cannot delete a model while partial downloads are being cleared.".to_string()
    })?;
    let _filesystem_operations = models::lock_model_operations(false)?;
    let targets = crate::models::local_model_delete_targets(&path)?;
    let _model_use =
        models::lock_model_use(targets.first().ok_or("No GGUF files to delete")?, true).map_err(
            |e| {
                format!(
            "This model is being downloaded or used; cancel the download or unload it first. ({e})"
        )
            },
        )?;
    for shard in targets {
        fs::remove_file(&shard)
            .map_err(|e| format!("Could not delete {}: {e}", shard.display()))?;
    }
    Ok(())
}
