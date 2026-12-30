//! Local models and the runtime that serves them: hardware, installation, downloads, tuning.

use crate::engine::types::EngineEvent;
use crate::hardware::detect_hardware_profile;
use crate::headless::rpc::{get_opt_str, get_str, parse_backend};
use crate::headless::HeadlessState;
use crate::inference;
use crate::models::{list_hf_gguf_files, run_managed_download, search_hf_models};
use crate::runtime::{
    check_runtime_updates, get_runtime_status, install_runtime, remove_runtime,
    save_custom_runtime_path,
};
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

pub(super) async fn dispatch(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "detect_hardware" => {
            let profile = tokio::task::spawn_blocking(detect_hardware_profile)
                .await
                .map_err(|e| format!("Hardware probe failed: {e}"))?;
            Ok(json!(profile))
        }
        "get_runtime_status" => {
            let status = tokio::task::spawn_blocking(get_runtime_status)
                .await
                .map_err(|e| format!("get_runtime_status worker failed: {e}"))?;
            Ok(json!(status))
        }
        "check_runtime_updates" => Ok(json!(
            check_runtime_updates(get_str(args, &["locale"]) == "es").await?
        )),
        "install_runtime" => {
            let emit = |name: &str, payload: Value| state.emit_event(name, payload);
            let spanish = get_str(args, &["locale"]) == "es";
            let info =
                install_runtime(&state.engine.llama, parse_backend(args), spanish, &emit).await?;
            Ok(json!(info))
        }
        "uninstall_runtime" => {
            let emit = |name: &str, payload: Value| state.emit_event(name, payload);
            let spanish = get_str(args, &["locale"]) == "es";
            remove_runtime(&state.engine.llama, parse_backend(args), spanish, &emit).await?;
            Ok(json!(null))
        }
        "set_custom_runtime_binary" => {
            let path = get_str(args, &["path"]);
            save_custom_runtime_path(&path, get_str(args, &["locale"]) == "es")?;
            Ok(json!(null))
        }
        "scan_local_models" => {
            let models = tokio::task::spawn_blocking(crate::models::scan_local_models_sync)
                .await
                .map_err(|e| format!("Model scan failed: {e}"))?;
            Ok(json!(models))
        }
        "speech_status" => {
            let status = tokio::task::spawn_blocking(inference::transcription::speech_status)
                .await
                .map_err(|e| format!("speech_status worker failed: {e}"))?;
            Ok(json!(status))
        }
        "transcribe_audio" => {
            let audio = get_str(args, &["audioBase64", "audio_base64"]);
            let id = get_str(args, &["id"]);
            Ok(json!(
                inference::transcription::transcribe_base64_wav(&audio, &id).await?
            ))
        }
        "cancel_transcription" => {
            inference::transcription::cancel_transcription(&get_str(args, &["id"]));
            Ok(json!(null))
        }
        "search_hf_models" => {
            let query = get_str(args, &["query"]);
            let sort = get_opt_str(args, &["sort"]);
            let repos = search_hf_models(&query, sort.as_deref()).await?;
            Ok(json!(repos))
        }
        "list_hf_gguf_files" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let files = list_hf_gguf_files(&repo_id).await?;
            Ok(json!(files))
        }
        "download_hf_model" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            let st = state.clone();
            let revision = match args.get("revision") {
                None | Some(Value::Null) => None,
                Some(Value::String(sha)) => Some(sha.as_str()),
                Some(_) => return Err("Invalid Hugging Face revision".into()),
            };
            let path =
                run_managed_download(&state.downloads, &repo_id, &filename, revision, move |p| {
                    st.emit_event("loors://model-download", p);
                })
                .await?;
            Ok(json!(path))
        }
        "cancel_model_download" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            Ok(json!(state.downloads.cancel(&repo_id, &filename)))
        }
        "pause_model_download" | "resume_model_download" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            Ok(json!(state.downloads.set_paused(
                &repo_id,
                &filename,
                cmd == "pause_model_download"
            )))
        }
        "list_active_model_downloads" => Ok(json!(state.downloads.list_active())),
        "list_pending_model_downloads" => Ok(json!(state.downloads.list_pending())),
        "forget_model_download" => {
            let repo_id = get_str(args, &["repoId", "repo_id"]);
            let filename = get_str(args, &["filename"]);
            state.downloads.forget(&repo_id, &filename);
            Ok(json!(null))
        }
        "model_partial_stats" => {
            let stats = tokio::task::spawn_blocking(|| crate::models::manage_model_partials(None))
                .await
                .map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "clear_model_partials" => {
            let expected: crate::models::PartialDownloadStats =
                serde_json::from_value(args.get("expected").cloned().unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())?;
            let stats = tokio::task::spawn_blocking(move || {
                crate::models::manage_model_partials(Some(expected))
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(json!(stats))
        }
        "delete_local_model" => {
            let model_path = get_str(args, &["path", "modelPath", "model_path"]);
            // Shared: only clearing partial downloads is exclusive; this model's own use lock protects it.
            let _operation = crate::models::MODEL_FILE_OPERATIONS
                .try_read()
                .map_err(|_| {
                    "Cannot delete a model while partial downloads are being cleared".to_string()
                })?;
            let _filesystem_operations = crate::models::lock_model_operations(false)?;
            let targets = crate::models::local_model_delete_targets(&model_path)?;
            let _model_use = crate::models::lock_model_use(
                targets.first().ok_or("No GGUF files to delete")?, true)
                .map_err(|e| format!("This model is being downloaded or used; cancel the download or unload it first. ({e})"))?;
            for target in targets {
                fs::remove_file(&target)
                    .map_err(|e| format!("Failed to delete {}: {e}", target.display()))?;
            }
            Ok(json!(null))
        }
        "unload_model" => {
            state.engine.llama.shutdown().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: false,
                    model_name: None,
                    context_size: None,
                    cloud: false,
                },
            );
            Ok(json!(null))
        }
        "runtime_memory_sample" => Ok(json!(state.engine.llama.runtime_memory_sample().await)),
        "estimate_model_memory" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let cache_k = get_str(args, &["cacheTypeK", "cache_type_k"]);
            let cache_v = get_str(args, &["cacheTypeV", "cache_type_v"]);
            let estimate = tokio::task::spawn_blocking(move || {
                inference::estimate_model_memory(&model_path, &cache_k, &cache_v)
            })
            .await
            .map_err(|e| e.to_string())?;
            Ok(json!(estimate))
        }
        "get_model_profile" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let agent_mode = args
                .get("agentMode")
                .or_else(|| args.get("agent_mode"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(json!(inference::load_model_profile_for_ui(
                &model_path,
                agent_mode
            )))
        }
        "save_model_tuning_profile" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let profile: inference::ModelTuningProfile =
                serde_json::from_value(args.get("profile").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid profile: {e}"))?;
            inference::save_model_profile(&model_path, &profile)?;
            Ok(json!(null))
        }
        "reload_model_with_profile" => {
            let model_path = get_str(args, &["modelPath", "model_path"]);
            let backend = parse_backend(args);
            let profile: inference::ModelTuningProfile =
                serde_json::from_value(args.get("profile").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid profile: {e}"))?;
            let rt = crate::runtime::find_installed_binary(backend)
                .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
            inference::llama_cpp::validate_model_files(
                &model_path,
                inference::selected_projector(&profile.mmproj_path, &model_path).as_deref(),
            )?;
            let (cfg, normalized) = inference::resolve_load_config_from_profile(
                rt.binary_path,
                &model_path,
                profile,
                None,
                None,
            );
            let result = state.engine.llama.reload(cfg).await;
            let active = state.engine.llama.active_model().await;
            state.emit_event(
                "loors://engine-event",
                EngineEvent::ModelState {
                    loaded: active.is_some(),
                    model_name: active.as_ref().map(|(name, _)| name.clone()),
                    context_size: active.as_ref().map(|(_, ctx)| *ctx),
                    cloud: false,
                },
            );
            result.map_err(|error| error.to_string())?;
            inference::save_model_profile(&model_path, &normalized)
                .map_err(|e| format!("Model loaded, but profile was not saved: {e}"))?;
            Ok(json!(null))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
