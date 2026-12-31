//! The queue of model downloads: start, pause, resume, cancel.

use super::download_transfer::wait_for_download_cancel;
use super::hub_search::{
    download_hf_model_at_revision, is_gguf_projector, list_hf_raw_gguf_files, projectors_for,
    resolve_hf_revision, split_gguf_name,
};
use super::pending_downloads::{PendingDownloads, ProgressNotes};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfModelRepo {
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HfGgufFile {
    pub filename: String,
    pub size_bytes: u64,
    pub download_url: String,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDownloadEvent {
    pub repo_id: String,
    pub filename: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f32>,
    #[serde(default)]
    pub speed_bps: Option<u64>,
    #[serde(default)]
    pub saved_path: Option<String>,
    pub stage: String,
    pub message: String,
}

pub(super) struct ActiveModelDownload {
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) pause: Arc<AtomicBool>,
    pub(super) latest: ModelDownloadEvent,
}

/// Flags a running download polls: `cancel` aborts it, `pause` parks it until cleared.
#[derive(Clone)]
pub struct DownloadControl {
    pub cancel: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
}

/// Clones share the same list of downloads.
#[derive(Clone, Default)]
pub struct ModelDownloadManager {
    pub(super) active: Arc<Mutex<HashMap<String, ActiveModelDownload>>>,
}

impl ModelDownloadManager {
    pub fn key(repo_id: &str, filename: &str) -> String {
        let key = if let Some((prefix, _, count)) = split_gguf_name(filename) {
            format!("{repo_id}::{prefix}-00001-of-{count:05}.gguf")
        } else {
            format!("{repo_id}::{filename}")
        };
        // Also serialize case aliases on case-insensitive filesystems.
        key.to_ascii_lowercase()
    }

    pub fn register(&self, repo_id: &str, filename: &str) -> Result<DownloadControl, String> {
        let key = Self::key(repo_id, filename);
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Internal error in the download manager.".to_string())?;
        if guard.contains_key(&key) {
            return Err(format!("'{filename}' is already downloading."));
        }
        let control = DownloadControl {
            cancel: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
        };
        guard.insert(
            key,
            ActiveModelDownload {
                cancel: control.cancel.clone(),
                pause: control.pause.clone(),
                latest: ModelDownloadEvent {
                    repo_id: repo_id.to_string(),
                    filename: filename.to_string(),
                    downloaded_bytes: 0,
                    total_bytes: None,
                    percent: Some(0.0),
                    speed_bps: None,
                    saved_path: None,
                    stage: "starting".into(),
                    message: format!("Connecting to Hugging Face to download {filename}..."),
                },
            },
        );
        Ok(control)
    }

    /// Ask a running download to pause or resume. False when it is not active.
    pub fn set_paused(&self, repo_id: &str, filename: &str, paused: bool) -> bool {
        let key = Self::key(repo_id, filename);
        if let Ok(guard) = self.active.lock() {
            if let Some(entry) = guard.get(&key) {
                entry.pause.store(paused, Ordering::SeqCst);
                drop(guard);
                PendingDownloads::open().set_paused(repo_id, filename, paused);
                return true;
            }
        }
        false
    }

    pub(super) fn is_active(&self, repo_id: &str, filename: &str) -> bool {
        self.active
            .lock()
            .is_ok_and(|guard| guard.contains_key(&Self::key(repo_id, filename)))
    }

    pub fn update(&self, ev: &ModelDownloadEvent) {
        let key = Self::key(&ev.repo_id, &ev.filename);
        if let Ok(mut guard) = self.active.lock() {
            if let Some(entry) = guard.get_mut(&key) {
                entry.latest = ev.clone();
            }
        }
    }

    pub fn finish(&self, repo_id: &str, filename: &str) {
        let key = Self::key(repo_id, filename);
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(&key);
        }
    }

    /// Cancels a running download. One left by an earlier session is not running: it is
    /// dropped here, partial file included, and the answer is false.
    pub fn cancel(&self, repo_id: &str, filename: &str) -> bool {
        let key = Self::key(repo_id, filename);
        if let Ok(guard) = self.active.lock() {
            if let Some(entry) = guard.get(&key) {
                entry.cancel.store(true, Ordering::SeqCst);
                return true;
            }
        }
        // Held by another Loors process: its partial file is in use.
        if let Ok(_transfer) = lock_model_transfer(repo_id, filename) {
            PendingDownloads::open().discard(repo_id, filename);
        }
        false
    }

    pub fn list_active(&self) -> Vec<ModelDownloadEvent> {
        self.active
            .lock()
            .map(|guard| guard.values().map(|v| v.latest.clone()).collect())
            .unwrap_or_default()
    }
}

// Serialize transfers for the same logical GGUF across all callers in this process.
pub(super) static ACTIVE_TRANSFERS: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

pub(super) struct TransferReservation {
    pub(super) key: String,
}

impl TransferReservation {
    pub(super) fn acquire(repo_id: &str, filename: &str) -> Result<Self, String> {
        let key = ModelDownloadManager::key(repo_id, filename);
        let mut active = ACTIVE_TRANSFERS
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| "Model transfer registry unavailable")?;
        if !active.insert(key.clone()) {
            return Err(format!("Model transfer already in progress: {filename}"));
        }
        Ok(Self { key })
    }
}

impl Drop for TransferReservation {
    fn drop(&mut self) {
        if let Some(registry) = ACTIVE_TRANSFERS.get() {
            if let Ok(mut active) = registry.lock() {
                active.remove(&self.key);
            }
        }
    }
}

// Release registration even when the caller drops the download future.
pub(super) struct DownloadRegistration<'a> {
    pub(super) manager: &'a ModelDownloadManager,
    pub(super) repo_id: &'a str,
    pub(super) filename: &'a str,
}

impl Drop for DownloadRegistration<'_> {
    fn drop(&mut self) {
        self.manager.finish(self.repo_id, self.filename);
    }
}

pub async fn run_managed_download<F>(
    manager: &ModelDownloadManager,
    repo_id: &str,
    filename: &str,
    revision: Option<&str>,
    on_progress: F,
) -> Result<String, String>
where
    F: Fn(ModelDownloadEvent) + Send + Sync + 'static,
{
    let control = manager.register(repo_id, filename)?;
    let registration = DownloadRegistration {
        manager,
        repo_id,
        filename,
    };
    let model_cancel = control.cancel.clone();
    let on_progress = Arc::new(on_progress);
    let (tell_revision, revision_known) = tokio::sync::oneshot::channel::<String>();
    let started = Arc::new(std::sync::OnceLock::<String>::new());
    // A vision model needs its projector to see images: it comes along as a download of its own.
    // It runs apart, so neither a problem with it nor pausing it holds back the model.
    tokio::spawn({
        let manager = manager.clone();
        let (repo_id, model) = (repo_id.to_owned(), filename.to_owned());
        let (model_cancel, started) = (model_cancel.clone(), started.clone());
        let on_progress = on_progress.clone();
        async move {
            let Ok(revision) = revision_known.await else {
                return;
            };
            let Some(projector) = missing_projector(&manager, &repo_id, &model, &revision).await
            else {
                return;
            };
            if model_cancel.load(Ordering::SeqCst) {
                return;
            }
            let Ok(control) = manager.register(&repo_id, &projector) else {
                return;
            };
            let registration = DownloadRegistration {
                manager: &manager,
                repo_id: &repo_id,
                filename: &projector,
            };
            let _ = started.set(projector.clone());
            // Cancelled between the check above and here: the model could not know of this one yet.
            if model_cancel.load(Ordering::SeqCst) {
                return;
            }
            let _ = transfer_registered(
                registration,
                control,
                Some(&revision),
                None,
                on_progress.as_ref(),
            )
            .await;
        }
    });
    let result = transfer_registered(
        registration,
        control,
        revision,
        Some(tell_revision),
        on_progress.as_ref(),
    )
    .await;
    // Without its model the projector is of no use.
    if result.is_err() && model_cancel.load(Ordering::SeqCst) {
        if let Some(projector) = started.get() {
            manager.cancel(repo_id, projector);
        }
    }
    result
}

/// The projector to download with a model, or `None` when the repository has none for it, one is
/// already here or on its way, or the person paused it.
async fn missing_projector(
    manager: &ModelDownloadManager,
    repo_id: &str,
    model: &str,
    revision: &str,
) -> Option<String> {
    if is_gguf_projector(model) {
        return None;
    }
    let files = match list_hf_raw_gguf_files(repo_id, revision).await {
        Ok(files) => files,
        Err(err) => {
            log::warn!("Could not look for the vision projector of {model}: {err}");
            return None;
        }
    };
    let options = projectors_for(&files, model);
    let folder = models_dir().join(repo_id).join(revision);
    let here = |file: &&HfGgufFile| {
        fs::metadata(folder.join(&file.filename))
            .is_ok_and(|meta| meta.is_file() && meta.len() == file.size_bytes)
    };
    if options
        .iter()
        .any(|file| here(file) || manager.is_active(repo_id, &file.filename))
    {
        return None;
    }
    let pending = PendingDownloads::open();
    let unfinished = options
        .iter()
        .find_map(|file| pending.find(repo_id, &file.filename));
    match unfinished {
        Some(item) if item.paused => None,
        Some(item) => Some(item.filename),
        None => options.first().map(|file| file.filename.clone()),
    }
}

/// One download already registered with its manager, from resolving the revision to its outcome.
async fn transfer_registered<F>(
    registration: DownloadRegistration<'_>,
    control: DownloadControl,
    revision: Option<&str>,
    tell_revision: Option<tokio::sync::oneshot::Sender<String>>,
    on_progress: &F,
) -> Result<String, String>
where
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    let DownloadRegistration {
        manager,
        repo_id,
        filename,
    } = &registration;
    let DownloadControl { cancel, pause } = control;
    let pending = PendingDownloads::open();
    let notes = ProgressNotes::new();
    // Continue the same commit the partial file belongs to, even if the repository moved on.
    let revision = match revision
        .map(str::to_owned)
        .or_else(|| pending.find(repo_id, filename).map(|item| item.revision))
    {
        Some(revision) => Ok(revision),
        None => tokio::select! {
            result = resolve_hf_revision(repo_id) => result,
            _ = wait_for_download_cancel(&cancel) => Err("Download cancelled by the user.".into()),
        },
    };
    let result = match revision {
        Ok(revision) => {
            pending.begin(repo_id, filename, &revision, &pause);
            if let Some(tell) = tell_revision {
                let _ = tell.send(revision.clone());
            }
            download_hf_model_at_revision(
                repo_id,
                filename,
                Some(&revision),
                cancel.clone(),
                pause,
                |event| {
                    manager.update(&event);
                    notes.observe(&event);
                    on_progress(event);
                },
            )
            .await
        }
        Err(message) => Err(message),
    };
    // A failed download stays on the list: the next attempt continues from its partial file.
    if result.is_ok() {
        pending.forget(repo_id, filename);
    } else if cancel.load(Ordering::SeqCst) {
        // Unless another Loors process has taken it over in the meantime.
        if let Ok(_transfer) = lock_model_transfer(repo_id, filename) {
            pending.discard(repo_id, filename);
        }
    }

    if let Err(message) = &result {
        if let Some(mut latest) = manager.list_active().into_iter().find(|event| {
            ModelDownloadManager::key(&event.repo_id, &event.filename)
                == ModelDownloadManager::key(repo_id, filename)
        }) {
            if latest.stage != "error" && latest.stage != "cancelled" {
                latest.stage = if cancel.load(Ordering::SeqCst) {
                    "cancelled"
                } else {
                    "error"
                }
                .into();
                latest.message = message.clone();
                latest.speed_bps = None;
                latest.saved_path = None;
                manager.update(&latest);
                on_progress(latest);
            }
        }
    }
    result
}

#[derive(Debug, Deserialize)]
pub(super) struct HfApiModel {
    pub(super) id: String,
    #[serde(default)]
    pub(super) downloads: u64,
    #[serde(default)]
    pub(super) likes: u64,
    #[serde(default, rename = "lastModified")]
    pub(super) last_modified: Option<String>,
    #[serde(default)]
    pub(super) pipeline_tag: Option<String>,
    #[serde(default)]
    pub(super) tags: Option<Vec<String>>,
}

// GGUF is a container format, not a chat capability. Prefer the Hub's
// declared task; for unclassified conversions require positive task metadata.
pub(super) fn is_hf_chat_candidate(model: &HfApiModel) -> bool {
    fn chat_task(task: &str) -> bool {
        matches!(
            task.trim(),
            "text-generation" | "image-text-to-text" | "conversational"
        )
    }

    match model
        .pipeline_tag
        .as_deref()
        .map(str::trim)
        .filter(|task| !task.is_empty())
    {
        Some(task) => chat_task(task),
        None => model
            .tags
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|tag| chat_task(tag)),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct HfTreeEntry {
    #[serde(rename = "type")]
    pub(super) entry_type: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) size: u64,
    pub(super) lfs: Option<HfLfsInfo>,
}

#[derive(Debug, Deserialize)]
pub(super) struct HfLfsInfo {
    pub(super) size: u64,
    pub(super) oid: Option<String>,
}

pub fn models_dir() -> PathBuf {
    super::get_model_directory()
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_models_dir())
}

pub(crate) fn default_models_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("models")
}

// Keep lock files on disk: removing a locked inode would let a new process
// create another file under the same name and bypass the lock.
pub(super) fn open_model_lock(path: &std::path::Path, exclusive: bool) -> Result<fs::File, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("Refusing non-regular model lock file".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Cannot inspect model lock: {e}")),
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("Cannot open model lock: {e}"))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Refusing non-regular model lock handle".into());
    }
    let result = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match result {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            Err("Another Loors process is using this model lock".into())
        }
        Err(fs::TryLockError::Error(e)) => Err(format!("Cannot lock model files: {e}")),
    }
}

pub(crate) fn lock_model_operations(exclusive: bool) -> Result<fs::File, String> {
    let root = models_dir();
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create model directory: {e}"))?;
    open_model_lock(&root.join(".gguf-operations.lock"), exclusive)
}

// A logical model and every one of its shards share the same lock identity.
// Use the canonical parent so relative paths and directory aliases agree.
pub(super) fn model_use_key(path: &std::path::Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid GGUF filename")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let parent =
        fs::canonicalize(parent).map_err(|e| format!("Cannot resolve GGUF directory: {e}"))?;
    let name = match split_gguf_name(name) {
        Some((prefix, _, count)) => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .ok_or("Invalid GGUF extension")?;
            format!("{prefix}-00001-of-{count:05}.{ext}")
        }
        None => name.to_owned(),
    };
    let full = parent.join(name);
    let key = full.to_str().ok_or("Invalid GGUF path encoding")?;
    #[cfg(windows)]
    let key = key.to_lowercase();
    Ok(format!("{:x}", Sha256::digest(key.as_bytes())))
}

pub(crate) fn lock_model_use(path: &std::path::Path, exclusive: bool) -> Result<fs::File, String> {
    let key = model_use_key(path)?;
    let root = models_dir();
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create model lock directory: {e}"))?;
    open_model_lock(&root.join(format!(".gguf-use-{key}.lock")), exclusive)
        .map_err(|e| format!("Model is busy or cannot be locked: {}: {e}", path.display()))
}

pub(super) fn lock_model_transfer(repo_id: &str, filename: &str) -> Result<fs::File, String> {
    let key = ModelDownloadManager::key(repo_id, filename);
    let digest = format!("{:x}", Sha256::digest(key.as_bytes()));
    open_model_lock(
        &models_dir().join(format!(".gguf-transfer-{digest}.lock")),
        true,
    )
}

pub(super) fn hf_destination(repo_id: &str, filename: &str) -> Result<PathBuf, String> {
    fn valid_component(s: &str) -> bool {
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.ends_with('.')
            && !s.ends_with(' ')
            && !s.chars().any(|c| {
                c.is_control()
                    || matches!(
                        c,
                        '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '%'
                    )
            })
            && !matches!(
                s.split('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase()
                    .as_str(),
                "CON"
                    | "PRN"
                    | "AUX"
                    | "NUL"
                    | "COM1"
                    | "COM2"
                    | "COM3"
                    | "COM4"
                    | "COM5"
                    | "COM6"
                    | "COM7"
                    | "COM8"
                    | "COM9"
                    | "LPT1"
                    | "LPT2"
                    | "LPT3"
                    | "LPT4"
                    | "LPT5"
                    | "LPT6"
                    | "LPT7"
                    | "LPT8"
                    | "LPT9"
            )
    }
    let repo: Vec<_> = repo_id.split('/').collect();
    if repo.len() != 2
        || !repo.iter().all(|s| {
            valid_component(s)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
    {
        return Err("Invalid Hugging Face repository ID".into());
    }
    if !filename.to_ascii_lowercase().ends_with(".gguf")
        || !filename.split('/').all(valid_component)
    {
        return Err("Invalid GGUF filename".into());
    }
    let mut path = models_dir();
    for component in repo.into_iter().chain(filename.split('/')) {
        path.push(component);
    }
    Ok(path)
}
