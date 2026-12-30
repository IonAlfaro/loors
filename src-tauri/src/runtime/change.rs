//! Changes the files of the installed runtime: nothing may be running on them meanwhile, because
//! Windows refuses to replace files that are open (os error 32). The model that was running is
//! stopped only for that moment and loaded again afterwards.

use super::config::{
    activate_runtime_version, backend_key, resolve_backend, runtimes_base_dir, uninstall_runtime,
    RuntimeDownloadEvent, RuntimeInstallInfo,
};
use super::releases::prepare_latest_release;
use crate::engine::types::EngineEvent;
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{transcription, ModelLoadConfig};
use serde_json::{json, Value};
use std::path::Path;

/// Sends an event to the interface.
pub type Emit<'a> = dyn Fn(&str, Value) + Send + Sync + 'a;

/// Whether a llama-server binary belongs to the runtime Loors manages for `backend`.
fn runs_on_backend(binary: &str, base: &Path, backend: &RuntimeBackendKind) -> bool {
    let backend = resolve_backend(backend.clone());
    Path::new(binary).starts_with(base.join(backend_key(&backend)))
}

/// Downloads the latest release and then changes to it. The model goes on working during the
/// download, and nothing happens to it if the download fails.
pub async fn install_runtime(
    llama: &LlamaCppManager,
    requested: RuntimeBackendKind,
    spanish: bool,
    emit: &Emit<'_>,
) -> Result<RuntimeInstallInfo, String> {
    static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _only_one = INSTALLING
        .try_lock()
        .map_err(|_| "Another runtime is being installed. Wait for it to finish.")?;
    let progress = |event: RuntimeDownloadEvent| emit("loors://runtime-download", json!(event));
    let prepared = prepare_latest_release(requested, spanish, progress).await?;
    let backend = prepared.backend().clone();
    let info = change_files(llama, &backend, emit, move || prepared.activate().map(Some))
        .await?
        .ok_or("The runtime was not installed.")?;
    progress(RuntimeDownloadEvent {
        backend,
        stage: "done".into(),
        downloaded_bytes: 0,
        total_bytes: None,
        percent: Some(100.0),
        message: if spanish {
            format!("llama.cpp {} instalado correctamente.", info.version)
        } else {
            format!("llama.cpp {} installed successfully.", info.version)
        },
    });
    Ok(info)
}

/// Goes back to an archived version, or forward to a newer one.
pub async fn change_runtime_version(
    llama: &LlamaCppManager,
    backend: RuntimeBackendKind,
    version: String,
    spanish: bool,
    emit: &Emit<'_>,
) -> Result<RuntimeInstallInfo, String> {
    let target = backend.clone();
    change_files(llama, &backend, emit, move || {
        activate_runtime_version(target, &version, spanish).map(Some)
    })
    .await?
    .ok_or_else(|| "The version was not changed.".into())
}

/// Removes a runtime; the model that was running on it stays unloaded.
pub async fn remove_runtime(
    llama: &LlamaCppManager,
    backend: RuntimeBackendKind,
    spanish: bool,
    emit: &Emit<'_>,
) -> Result<(), String> {
    let target = backend.clone();
    change_files(llama, &backend, emit, move || {
        uninstall_runtime(target, spanish).map(|()| None)
    })
    .await
    .map(|_| ())
}

/// Does `work` with nothing running on the files of `backend`, and brings back the model that
/// was: on the binary `work` returns, or on the one it had if `work` fails.
async fn change_files(
    llama: &LlamaCppManager,
    backend: &RuntimeBackendKind,
    emit: &Emit<'_>,
    work: impl FnOnce() -> Result<Option<RuntimeInstallInfo>, String> + Send + 'static,
) -> Result<Option<RuntimeInstallInfo>, String> {
    // Dictation has a llama-server of its own.
    let transcriptions = transcription::hold_transcriptions().await;
    let base = runtimes_base_dir();
    let hold = llama
        .hold_for_file_change(|config| runs_on_backend(&config.binary_path, &base, backend))
        .await?;
    let stopped = hold.stopped.clone();
    if stopped.is_some() {
        emit_model_state(emit, None);
    }
    // Both holds go with the work: it ends even if nobody waits for it any more.
    let result = tokio::task::spawn_blocking(move || {
        let _holds = (transcriptions, hold);
        work()
    })
    .await
    .map_err(|e| format!("The runtime change failed: {e}"))?;
    if let Some(mut config) = stopped {
        match &result {
            Ok(None) => {}
            Ok(Some(info)) => {
                config.binary_path = info.binary_path.clone();
                reload_model(llama, config, emit).await;
            }
            Err(_) => reload_model(llama, config, emit).await,
        }
    }
    result
}

fn emit_model_state(emit: &Emit<'_>, active: Option<(String, u32)>) {
    let (model_name, context_size) = active.unzip();
    emit(
        "loors://engine-event",
        json!(EngineEvent::ModelState {
            loaded: model_name.is_some(),
            model_name,
            context_size,
            cloud: false,
        }),
    );
}

/// Loads the model that was running before the change, telling how it goes.
async fn reload_model(llama: &LlamaCppManager, config: ModelLoadConfig, emit: &Emit<'_>) {
    let model = Path::new(&config.model_path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let tell = |status: &str, message: Option<String>| {
        emit(
            "loors://runtime-reload",
            json!({ "status": status, "model": model, "message": message }),
        );
    };
    if !Path::new(&config.binary_path).exists() || !Path::new(&config.model_path).exists() {
        let gone = "The previous model or runtime is no longer on disk.";
        tell("failed", Some(gone.into()));
        return;
    }
    tell("reloading", None);
    let result = llama.reload(config).await;
    emit_model_state(emit, llama.active_model().await);
    match result {
        Ok(_) => tell("loaded", None),
        Err(error) => tell("failed", Some(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_model_on_the_backend_being_changed_is_stopped() {
        let base = Path::new("/data/loors/runtimes");
        let vulkan = "/data/loors/runtimes/vulkan/llama-b13171/llama-server";
        assert!(runs_on_backend(vulkan, base, &RuntimeBackendKind::Vulkan));
        // Installing ROCm next to a model running on Vulkan leaves the model alone.
        assert!(!runs_on_backend(vulkan, base, &RuntimeBackendKind::Rocm));
        assert!(!runs_on_backend(vulkan, base, &RuntimeBackendKind::Cpu));
        // A llama-server Loors does not manage is never stopped for a runtime change.
        assert!(!runs_on_backend(
            "/usr/bin/llama-server",
            base,
            &RuntimeBackendKind::Vulkan
        ));
    }

    #[tokio::test]
    async fn no_model_is_loaded_while_the_files_change() {
        let llama = LlamaCppManager::new();
        let hold = llama.hold_for_file_change(|_| true).await.unwrap();
        assert!(hold.stopped.is_none());
        let config: ModelLoadConfig = crate::inference::resolve_load_config_from_profile(
            "missing-binary".into(),
            "missing-model.gguf",
            Default::default(),
            Some(512),
            None,
        )
        .0;
        let wait = std::time::Duration::from_millis(50);
        let load = llama.reload(config.clone());
        assert!(tokio::time::timeout(wait, load).await.is_err());
        drop(hold);
        // Let through again: now it says what is wrong with the model.
        assert!(llama.reload(config).await.is_err());
    }
}
