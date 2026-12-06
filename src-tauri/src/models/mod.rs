use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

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

struct ActiveModelDownload {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    latest: ModelDownloadEvent,
}

/// Flags a running download polls: `cancel` aborts it, `pause` parks it until cleared.
#[derive(Clone)]
pub struct DownloadControl {
    pub cancel: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct ModelDownloadManager {
    active: Mutex<HashMap<String, ActiveModelDownload>>,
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
            .map_err(|_| "Error interno accediendo al gestor de descargas.".to_string())?;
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
                    message: format!("Conectando con Hugging Face para descargar {filename}..."),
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
                return true;
            }
        }
        false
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

    pub fn cancel(&self, repo_id: &str, filename: &str) -> bool {
        let key = Self::key(repo_id, filename);
        if let Ok(guard) = self.active.lock() {
            if let Some(entry) = guard.get(&key) {
                entry.cancel.store(true, Ordering::SeqCst);
                return true;
            }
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
static ACTIVE_TRANSFERS: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

struct TransferReservation {
    key: String,
}

impl TransferReservation {
    fn acquire(repo_id: &str, filename: &str) -> Result<Self, String> {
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
struct DownloadRegistration<'a> {
    manager: &'a ModelDownloadManager,
    repo_id: &'a str,
    filename: &'a str,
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
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    let DownloadControl { cancel, pause } = manager.register(repo_id, filename)?;
    let _registration = DownloadRegistration {
        manager,
        repo_id,
        filename,
    };
    let result = download_hf_model_at_revision(
        repo_id,
        filename,
        revision,
        cancel.clone(),
        pause,
        |event| {
            manager.update(&event);
            on_progress(event);
        },
    )
    .await;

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
struct HfApiModel {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    #[serde(default, rename = "lastModified")]
    last_modified: Option<String>,
    #[serde(default)]
    pipeline_tag: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

// GGUF is a container format, not a chat capability. Prefer the Hub's
// declared task; for unclassified conversions require positive task metadata.
fn is_hf_chat_candidate(model: &HfApiModel) -> bool {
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
struct HfTreeEntry {
    #[serde(rename = "type")]
    entry_type: String,
    path: String,
    #[serde(default)]
    size: u64,
    lfs: Option<HfLfsInfo>,
}

#[derive(Debug, Deserialize)]
struct HfLfsInfo {
    size: u64,
    oid: Option<String>,
}

pub fn models_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("models")
}

// Keep lock files on disk: removing a locked inode would let a new process
// create another file under the same name and bypass the lock.
fn open_model_lock(path: &std::path::Path, exclusive: bool) -> Result<fs::File, String> {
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
fn model_use_key(path: &std::path::Path) -> Result<String, String> {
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

fn lock_model_transfer(repo_id: &str, filename: &str) -> Result<fs::File, String> {
    let key = ModelDownloadManager::key(repo_id, filename);
    let digest = format!("{:x}", Sha256::digest(key.as_bytes()));
    open_model_lock(
        &models_dir().join(format!(".gguf-transfer-{digest}.lock")),
        true,
    )
}

fn hf_destination(repo_id: &str, filename: &str) -> Result<PathBuf, String> {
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

pub async fn search_hf_models(query: &str, sort: Option<&str>) -> Result<Vec<HfModelRepo>, String> {
    const RESULT_LIMIT: usize = 24;
    const MAX_PAGES: usize = 5;
    let client = reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Error creating HTTP client: {e}"))?;

    let sort_key = match sort.unwrap_or("trendingScore") {
        "downloads" => "downloads",
        "likes" => "likes",
        "lastModified" => "lastModified",
        _ => "trendingScore",
    };

    let mut url = reqwest::Url::parse("https://huggingface.co/api/models")
        .map_err(|e| format!("Invalid Hugging Face URL: {e}"))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs
            .append_pair("filter", "gguf")
            .append_pair("sort", sort_key)
            .append_pair("direction", "-1")
            .append_pair("limit", "50");
        for field in ["pipeline_tag", "tags", "downloads", "likes", "lastModified"] {
            pairs.append_pair("expand", field);
        }
        let trimmed = query.trim();
        if !trimmed.is_empty() {
            pairs.append_pair("search", trimmed);
        }
    }

    let mut results = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut visited = std::collections::HashSet::new();
    for _ in 0..MAX_PAGES {
        if !visited.insert(url.clone()) {
            return Err("Repeated Hugging Face pagination URL".into());
        }
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| format!("Error querying Hugging Face: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Hugging Face returned HTTP error: {e}"))?;
        let next = response
            .headers()
            .get_all(reqwest::header::LINK)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .find_map(|link| {
                let (target, params) = link.trim().split_once('>')?;
                if !params
                    .split(';')
                    .any(|p| matches!(p.trim(), "rel=\"next\"" | "rel=next"))
                {
                    return None;
                }
                target.strip_prefix('<').map(str::to_owned)
            });
        let page: Vec<HfApiModel> = response
            .json()
            .await
            .map_err(|e| format!("Error reading Hugging Face response: {e}"))?;
        for model in page {
            if !is_hf_chat_candidate(&model) || !seen.insert(model.id.clone()) {
                continue;
            }
            results.push(HfModelRepo {
                id: model.id,
                downloads: model.downloads,
                likes: model.likes,
                last_modified: model.last_modified,
            });
            if results.len() == RESULT_LIMIT {
                return Ok(results);
            }
        }
        let Some(next) = next else {
            break;
        };
        let candidate = url
            .join(&next)
            .map_err(|e| format!("Invalid pagination URL: {e}"))?;
        if candidate.scheme() != "https"
            || candidate.host_str() != Some("huggingface.co")
            || candidate.port_or_known_default() != Some(443)
            || !candidate.username().is_empty()
            || candidate.password().is_some()
            || candidate.path() != "/api/models"
        {
            return Err("Unexpected Hugging Face pagination URL".into());
        }
        url = candidate;
    }
    Ok(results)
}

#[derive(Deserialize)]
struct HfRevision {
    sha: String,
}

async fn resolve_hf_revision(repo_id: &str) -> Result<String, String> {
    hf_destination(repo_id, "validation.gguf")?;
    let info: HfRevision = reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?
        .get(format!(
            "https://huggingface.co/api/models/{repo_id}/revision/main"
        ))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    if info.sha.len() != 40 || !info.sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid Hugging Face commit SHA".into());
    }
    Ok(info.sha)
}

async fn list_hf_raw_gguf_files(repo_id: &str, revision: &str) -> Result<Vec<HfGgufFile>, String> {
    let client = reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| format!("Error creando cliente HTTP: {e}"))?;

    hf_destination(repo_id, "validation.gguf")?;
    let mut url = reqwest::Url::parse(&format!(
        "https://huggingface.co/api/models/{repo_id}/tree/{revision}"
    ))
    .map_err(|e| format!("Invalid Hugging Face repository URL: {e}"))?;
    url.query_pairs_mut().append_pair("recursive", "true");
    let expected_path = url.path().to_owned();
    let mut visited = std::collections::HashSet::new();
    let mut entries = Vec::<HfTreeEntry>::new();
    loop {
        if !visited.insert(url.clone()) || visited.len() > 1000 {
            return Err("Invalid or excessive Hugging Face pagination".into());
        }
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| format!("Error listando archivos de '{repo_id}': {e}"))?
            .error_for_status()
            .map_err(|e| format!("Error HTTP listando '{repo_id}': {e}"))?;
        let next = response
            .headers()
            .get_all(reqwest::header::LINK)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .find_map(|link| {
                let (target, params) = link.trim().split_once('>')?;
                if !params
                    .split(';')
                    .any(|p| matches!(p.trim(), "rel=\"next\"" | "rel=next"))
                {
                    return None;
                }
                target.strip_prefix('<').map(str::to_owned)
            });
        let page: Vec<HfTreeEntry> = response
            .json()
            .await
            .map_err(|e| format!("Error parsing file tree: {e}"))?;
        entries.extend(page);
        let Some(next) = next else {
            break;
        };
        let candidate = url
            .join(&next)
            .map_err(|e| format!("Invalid pagination URL: {e}"))?;
        if candidate.scheme() != "https"
            || candidate.host_str() != Some("huggingface.co")
            || candidate.port_or_known_default() != Some(443)
            || !candidate.username().is_empty()
            || candidate.password().is_some()
            || candidate.path() != expected_path
        {
            return Err("Unexpected Hugging Face pagination URL".into());
        }
        url = candidate;
    }

    let mut files: Vec<HfGgufFile> = entries
        .into_iter()
        .filter(|e| e.entry_type == "file" && e.path.to_lowercase().ends_with(".gguf"))
        .filter_map(|e| {
            hf_destination(repo_id, &e.path).ok()?;
            let size_bytes = e.lfs.as_ref().map(|l| l.size).unwrap_or(e.size);
            let sha256 = e.lfs.and_then(|l| l.oid);
            let download_url = hf_download_url(repo_id, revision, &e.path)
                .ok()?
                .to_string();
            Some(HfGgufFile {
                filename: e.path,
                size_bytes,
                download_url,
                sha256,
            })
        })
        .collect();

    files.sort_by_key(|f| f.size_bytes);
    Ok(files)
}

// llama.cpp split GGUF names use five-digit, one-based shard indices.
pub(crate) fn split_gguf_name(name: &str) -> Option<(&str, u32, u32)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("gguf") {
        return None;
    }
    let (left, count) = stem.rsplit_once("-of-")?;
    let (prefix, index) = left.rsplit_once('-')?;
    if index.len() != 5
        || count.len() != 5
        || !index.bytes().all(|b| b.is_ascii_digit())
        || !count.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (index, count): (u32, u32) = (index.parse().ok()?, count.parse().ok()?);
    if prefix.rsplit('/').next().unwrap_or(prefix).is_empty() {
        return None;
    }
    (count > 1 && index > 0 && index <= count).then_some((prefix, index, count))
}

// Numeric split suffixes with invalid widths, indices or totals must not
// silently become standalone models when the strict parser rejects them.
fn has_numeric_shard_suffix(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if !ext.eq_ignore_ascii_case("gguf") {
        return false;
    }
    let Some((left, count)) = stem.rsplit_once("-of-") else {
        return false;
    };
    let Some((_, index)) = left.rsplit_once('-') else {
        return false;
    };
    !index.is_empty()
        && !count.is_empty()
        && index.bytes().all(|b| b.is_ascii_digit())
        && count.bytes().all(|b| b.is_ascii_digit())
}

// Count all shards, not just the selected first file. Incomplete sets are unknown.
pub(crate) fn gguf_weight_bytes(path: &std::path::Path) -> Option<u64> {
    let filename = path.file_name()?.to_str()?;
    let regular_size = |p: &std::path::Path| {
        let meta = fs::symlink_metadata(p).ok()?;
        if meta.is_file() && meta.len() > 0 {
            Some(meta.len())
        } else {
            None
        }
    };
    if let Some((prefix, _, count)) = split_gguf_name(filename) {
        let parent = path.parent()?;
        let ext = path.extension()?.to_str()?;
        let mut total = 0u64;
        for index in 1..=count {
            let shard = parent.join(format!("{prefix}-{index:05}-of-{count:05}.{ext}"));
            total = total.checked_add(regular_size(&shard)?)?;
        }
        Some(total)
    } else if has_numeric_shard_suffix(filename) {
        None
    } else {
        regular_size(path)
    }
}

// Multimodal projectors are companion weights, not standalone language models.
pub(crate) fn is_gguf_projector(filename: &str) -> bool {
    let name = filename
        .rsplit('/')
        .next()
        .unwrap_or(filename)
        .to_ascii_lowercase();
    name.strip_suffix(".gguf")
        .is_some_and(|stem| stem.split(['-', '_', '.']).any(|part| part == "mmproj"))
}

// Prefer actual GGUF metadata; filename heuristics are only a fallback.
pub(crate) fn is_local_gguf_projector(filename: &str, architecture: Option<&str>) -> bool {
    architecture.map_or_else(
        || is_gguf_projector(filename),
        |arch| arch.eq_ignore_ascii_case("clip"),
    )
}

fn complete_gguf_groups(files: Vec<HfGgufFile>) -> Vec<Vec<HfGgufFile>> {
    let mut groups = HashMap::<(String, u32, String), Vec<HfGgufFile>>::new();
    let mut result = Vec::new();
    for file in files {
        if file.size_bytes == 0 {
            continue;
        }
        if let Some((prefix, _, count)) = split_gguf_name(&file.filename) {
            // llama.cpp derives sibling filenames from the first shard, including
            // the extension spelling. Do not merge incompatible case variants.
            let ext = file
                .filename
                .rsplit_once('.')
                .map(|(_, ext)| ext.to_owned())
                .unwrap_or_default();
            groups
                .entry((prefix.to_owned(), count, ext))
                .or_default()
                .push(file);
        } else if !has_numeric_shard_suffix(&file.filename) {
            result.push(vec![file]);
        }
    }
    for ((_, count, _), mut group) in groups {
        group.sort_by(|a, b| a.filename.cmp(&b.filename));
        if group.len() == count as usize
            && group
                .iter()
                .try_fold(0u64, |sum, f| sum.checked_add(f.size_bytes))
                .is_some()
            && group.iter().enumerate().all(|(i, f)| {
                split_gguf_name(&f.filename)
                    .map(|(_, index, _)| index == i as u32 + 1)
                    .unwrap_or(false)
            })
        {
            result.push(group);
        }
    }
    result
}

pub async fn list_hf_gguf_files(repo_id: &str) -> Result<Vec<HfGgufFile>, String> {
    let revision = resolve_hf_revision(repo_id).await?;
    let mut files: Vec<_> = complete_gguf_groups(list_hf_raw_gguf_files(repo_id, &revision).await?)
        .into_iter()
        .map(|group| {
            let mut first = group[0].clone();
            first.size_bytes = group.iter().map(|f| f.size_bytes).sum();
            if group.len() > 1 {
                first.sha256 = None;
            }
            first
        })
        .collect();
    files.sort_by_key(|f| f.size_bytes);
    Ok(files)
}

pub async fn download_hf_model_at_revision<F>(
    repo_id: &str,
    filename: &str,
    requested_revision: Option<&str>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    on_progress: F,
) -> Result<String, String>
where
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    // Shared with deletions of other models; only clearing partial downloads is exclusive.
    let _operation = crate::MODEL_FILE_OPERATIONS.try_read().map_err(|_| {
        "Cannot download a model while partial downloads are being cleared".to_string()
    })?;
    hf_destination(repo_id, filename)?;
    if has_numeric_shard_suffix(filename) && split_gguf_name(filename).is_none() {
        return Err("Invalid numeric GGUF shard suffix".into());
    }
    let _reservation = TransferReservation::acquire(repo_id, filename)?;
    let _filesystem_operations = lock_model_operations(false)?;
    let _filesystem_transfer = lock_model_transfer(repo_id, filename)?;
    let metadata = tokio::select! {
        result = async {
            let revision = match requested_revision {
                Some(sha) if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => sha.to_ascii_lowercase(),
                Some(_) => return Err("Invalid Hugging Face commit SHA".into()),
                None => resolve_hf_revision(repo_id).await?,
            };
            let files = list_hf_raw_gguf_files(repo_id, &revision).await?;
            Ok::<_, String>((revision, files))
        } => result,
        _ = wait_for_download_cancel(&cancel) => Err("Descarga cancelada por el usuario.".into()),
    };
    let (revision, files) = match metadata {
        Ok(value) => value,
        Err(message) => {
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: 0,
                total_bytes: None,
                percent: None,
                speed_bps: None,
                saved_path: None,
                stage: if cancel.load(Ordering::SeqCst) {
                    "cancelled"
                } else {
                    "error"
                }
                .into(),
                message: message.clone(),
            });
            return Err(message);
        }
    };
    if let Some((prefix, _, count)) = split_gguf_name(filename) {
        let group = complete_gguf_groups(files)
            .into_iter()
            .find(|g| {
                split_gguf_name(&g[0].filename)
                    .map(|(p, _, c)| p == prefix && c == count)
                    .unwrap_or(false)
                    && g.iter().any(|part| part.filename == filename)
            })
            .ok_or_else(|| "Incomplete split GGUF model on Hugging Face".to_string())?;
        let total: u64 = group.iter().map(|f| f.size_bytes).sum();
        let mut completed = 0u64;
        let mut first_path = None;
        // Hold this model's use lock across every shard so it cannot be deleted
        // between shards and left half-downloaded. Other models stay unaffected.
        let first_shard = prepare_model_destination(repo_id, &revision, &group[0].filename)?;
        let _group_model_use = lock_model_use(&first_shard, true)?;
        // Download the first shard last so local scanners cannot discover it prematurely.
        for part in group.iter().skip(1).chain(group.iter().take(1)) {
            if cancel.load(Ordering::SeqCst) {
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_owned(),
                    filename: filename.to_owned(),
                    downloaded_bytes: completed,
                    total_bytes: Some(total),
                    percent: None,
                    speed_bps: None,
                    saved_path: None,
                    stage: "cancelled".into(),
                    message: "Descarga cancelada por el usuario.".into(),
                });
                return Err("Descarga cancelada por el usuario.".into());
            }
            let path = download_single_gguf(
                repo_id,
                &revision,
                &part.filename,
                Some(part.size_bytes),
                part.sha256.as_deref(),
                cancel.clone(),
                pause.clone(),
                true,
                |mut ev| {
                    ev.filename = filename.to_owned();
                    ev.downloaded_bytes =
                        completed.saturating_add(ev.downloaded_bytes.min(part.size_bytes));
                    ev.total_bytes = Some(total);
                    ev.percent = Some(if total == 0 {
                        0.0
                    } else {
                        100.0 * ev.downloaded_bytes as f32 / total as f32
                    });
                    if ev.stage == "done" {
                        ev.stage = "downloading".into();
                        ev.saved_path = None;
                    }
                    on_progress(ev);
                },
            )
            .await?;
            completed += part.size_bytes;
            if part.filename == group[0].filename {
                first_path = Some(path);
            }
        }
        let path = first_path.ok_or_else(|| "Missing first GGUF shard".to_string())?;
        on_progress(ModelDownloadEvent {
            repo_id: repo_id.to_owned(),
            filename: filename.to_owned(),
            downloaded_bytes: total,
            total_bytes: Some(total),
            percent: Some(100.0),
            speed_bps: None,
            saved_path: Some(path.clone()),
            stage: "done".into(),
            message: format!("Modelo descargado en {path}"),
        });
        return Ok(path);
    }
    let file = files
        .iter()
        .find(|f| f.filename == filename && f.size_bytes > 0)
        .ok_or_else(|| "Non-empty GGUF file not found in pinned revision".to_string())?;
    download_single_gguf(
        repo_id,
        &revision,
        filename,
        Some(file.size_bytes),
        file.sha256.as_deref(),
        cancel,
        pause,
        false,
        on_progress,
    )
    .await
}

// Reuse only files whose size and cryptographic digest match the pinned revision.
async fn verify_cached_gguf(
    path: &std::path::Path,
    size: u64,
    hash: &str,
    cancel: &AtomicBool,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<bool, String> {
    use tokio::io::AsyncReadExt;
    let metadata = match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Error inspecting cached GGUF: {e}")),
    };
    if !metadata.is_file() || metadata.len() != size || size == 0 {
        return Ok(false);
    }
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut read = 0u64;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Descarga cancelada por el usuario.".into());
        }
        let n = file.read(&mut buffer).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        read += n as u64;
        hasher.update(&buffer[..n]);
        if read / (64 * 1024 * 1024) != (read - n as u64) / (64 * 1024 * 1024) {
            progress(read);
        }
    }
    Ok(read == size && format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(hash))
}

async fn wait_for_download_cancel(cancel: &AtomicBool) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

async fn wait_for_download_pause(pause: &AtomicBool) {
    while !pause.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn hf_download_url(repo_id: &str, revision: &str, filename: &str) -> Result<reqwest::Url, String> {
    hf_destination(repo_id, filename)?;
    if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid Hugging Face revision".into());
    }
    let mut url = reqwest::Url::parse("https://huggingface.co/").map_err(|e| e.to_string())?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| "Invalid Hugging Face URL")?;
        segments.pop_if_empty();
        segments.extend(repo_id.split('/'));
        segments.push("resolve").push(revision);
        segments.extend(filename.split('/'));
    }
    Ok(url)
}

fn retryable_download_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 500 | 502 | 503 | 504)
}

// A continuation must represent exactly the remaining bytes of the immutable file.
fn valid_resume_range(header: &str, offset: u64, total: u64) -> bool {
    if offset == 0 || offset >= total {
        return false;
    }
    let Some((range, size)) = header
        .strip_prefix("bytes ")
        .and_then(|s| s.split_once('/'))
    else {
        return false;
    };
    let Some((start, end)) = range.split_once('-') else {
        return false;
    };
    start.parse::<u64>().ok() == Some(offset)
        && end.parse::<u64>().ok() == total.checked_sub(1)
        && size.parse::<u64>().ok() == Some(total)
}

async fn resume_gguf_response(
    client: &reqwest::Client,
    url: &reqwest::Url,
    offset: u64,
    total: u64,
    cancel: &AtomicBool,
    allow_full_restart: bool,
) -> Result<(reqwest::Response, bool), String> {
    let response = tokio::select! {
        response = client.get(url.clone())
            .header(reqwest::header::RANGE, format!("bytes={offset}-"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send() => response.map_err(|e| format!("Error resuming GGUF: {e}"))?,
        _ = wait_for_download_cancel(cancel) => return Err("Descarga cancelada por el usuario.".into()),
    };
    let identity_encoding = response
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .is_none_or(|v| v.to_str().is_ok_and(|s| s.eq_ignore_ascii_case("identity")));
    // A server may ignore Range. Accept a restart only when it supplies a full,
    // unencoded response with the exact expected length, not on transient failures.
    if allow_full_restart
        && response.status() == reqwest::StatusCode::OK
        && !response
            .headers()
            .contains_key(reqwest::header::CONTENT_RANGE)
        && response.content_length() == Some(total)
        && identity_encoding
    {
        return Ok((response, true));
    }
    let range = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
        || !valid_resume_range(range, offset, total)
        || response
            .content_length()
            .is_some_and(|len| len != total - offset)
        || !identity_encoding
    {
        return Err("Hugging Face returned an invalid GGUF continuation".into());
    }
    Ok((response, false))
}

// Only immutable objects with a known digest can be retained across sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialDownloadStats {
    pub files: u64,
    pub bytes: u64,
}

fn is_persistent_partial(name: &str) -> bool {
    name.strip_prefix(".gguf-resume-")
        .and_then(|s| s.strip_suffix(".part"))
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn collect_persistent_partials(root: &std::path::Path) -> Result<Vec<(PathBuf, u64)>, String> {
    let mut result = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let path = entry.path();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                let canonical = fs::canonicalize(&path).map_err(|e| e.to_string())?;
                if canonical.starts_with(root) && canonical == path {
                    pending.push(path);
                }
                continue;
            }
            if !kind.is_file()
                || !entry
                    .file_name()
                    .to_str()
                    .is_some_and(is_persistent_partial)
            {
                continue;
            }
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "Invalid partial path")?;
            let mut parts = relative.components();
            if parts.next().is_none() || parts.next().is_none() {
                continue;
            }
            let Some(revision) = parts
                .next()
                .and_then(|c| c.as_os_str().to_str().map(str::to_owned))
            else {
                continue;
            };
            if revision.len() != 40
                || !revision.bytes().all(|b| b.is_ascii_hexdigit())
                || parts.next().is_none()
            {
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.nlink() != 1 {
                        continue;
                    }
                }
                result.push((path, meta.len()));
            }
        }
    }
    Ok(result)
}

fn partial_stats(entries: &[(PathBuf, u64)]) -> Result<PartialDownloadStats, String> {
    let bytes = entries
        .iter()
        .try_fold(0u64, |sum, (_, size)| sum.checked_add(*size))
        .ok_or("Partial download size overflow")?;
    Ok(PartialDownloadStats {
        files: entries.len() as u64,
        bytes,
    })
}

pub(crate) fn manage_model_partials(
    expected: Option<PartialDownloadStats>,
) -> Result<PartialDownloadStats, String> {
    // Exclusive in-process and filesystem locks for cleanup; preview may run
    // concurrently with downloads, but the count and size are rechecked on deletion.
    let _operation = if expected.is_some() {
        Some(
            crate::MODEL_FILE_OPERATIONS
                .try_write()
                .map_err(|_| "Cannot clear partial downloads while model operations are active")?,
        )
    } else {
        None
    };
    let _filesystem = lock_model_operations(expected.is_some())?;
    let root = fs::canonicalize(models_dir()).map_err(|e| e.to_string())?;
    let entries = collect_persistent_partials(&root)?;
    let stats = partial_stats(&entries)?;
    if let Some(expected) = expected {
        if stats != expected {
            return Err(
                "Partial downloads changed; review the updated totals and confirm again".into(),
            );
        }
        for (removed, (path, _)) in entries.into_iter().enumerate() {
            if !fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .is_file()
            {
                return Err(format!("Partial file changed after {removed} removals"));
            }
            fs::remove_file(&path)
                .map_err(|e| format!("Partial cleanup stopped after {removed} removals: {e}"))?;
        }
    }
    Ok(stats)
}

fn persistent_partial_path(destination: &std::path::Path, hash: &str) -> PathBuf {
    let identity = format!(
        "{}:{}",
        destination
            .file_name()
            .unwrap_or_default()
            .to_string_lossy(),
        hash.to_ascii_lowercase()
    );
    let key = format!("{:x}", Sha256::digest(identity.as_bytes()));
    destination.with_file_name(format!(".gguf-resume-{key}.part"))
}

struct GgufStaging {
    file: fs::File,
    path: PathBuf,
    temporary: Option<tempfile::TempPath>,
}

impl GgufStaging {
    fn open(destination: &std::path::Path, identity: Option<(u64, &str)>) -> Result<Self, String> {
        let dir = destination.parent().ok_or("Invalid GGUF destination")?;
        if let Some((size, hash)) = identity {
            let path = persistent_partial_path(destination, hash);
            match fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if !meta.is_file() {
                        return Err("Refusing non-regular GGUF partial file".into());
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        if meta.nlink() != 1 {
                            return Err("Refusing hard-linked GGUF partial file".into());
                        }
                    }
                    // A completed but unpublished file is handled by the same digest check
                    // below; an oversized file is never eligible for resumption.
                    if meta.len() > size {
                        fs::remove_file(&path).map_err(|e| e.to_string())?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            let file = match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .map_err(|e| e.to_string())?,
                Err(e) => return Err(e.to_string()),
            };
            if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                return Err("Refusing non-regular GGUF partial handle".into());
            }
            return Ok(Self {
                file,
                path,
                temporary: None,
            });
        }
        let temp = tempfile::Builder::new()
            .prefix(".gguf-")
            .suffix(".part")
            .tempfile_in(dir)
            .map_err(|e| e.to_string())?;
        let (file, temporary) = temp.into_parts();
        let path = temporary.to_path_buf();
        Ok(Self {
            file,
            path,
            temporary: Some(temporary),
        })
    }

    fn publish(self, destination: &std::path::Path) -> Result<(), String> {
        let Self {
            file,
            path,
            temporary,
        } = self;
        drop(file);
        if let Some(temp) = temporary {
            temp.persist(destination).map_err(|e| e.to_string())
        } else {
            fs::rename(path, destination).map_err(|e| e.to_string())
        }
    }
}

async fn hash_partial(
    file: &mut fs::File,
    cancel: &AtomicBool,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<(Sha256, u64), String> {
    use std::io::{Seek, SeekFrom};
    use tokio::io::AsyncReadExt;
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut reader = tokio::fs::File::from_std(file.try_clone().map_err(|e| e.to_string())?);
    let mut hasher = Sha256::new();
    let mut count = 0u64;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Descarga cancelada por el usuario.".into());
        }
        let len = reader.read(&mut buf).await.map_err(|e| e.to_string())?;
        if len == 0 {
            break;
        }
        count = count
            .checked_add(len as u64)
            .ok_or("Invalid GGUF partial length")?;
        hasher.update(&buf[..len]);
        if count / (64 * 1024 * 1024) != (count - len as u64) / (64 * 1024 * 1024) {
            progress(count);
        }
    }
    drop(reader);
    let end = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if end != count {
        return Err("GGUF partial changed while hashing".into());
    }
    Ok((hasher, count))
}

// Create (and validate) the destination directory for one GGUF file and return its final path.
fn prepare_model_destination(
    repo_id: &str,
    revision: &str,
    filename: &str,
) -> Result<PathBuf, String> {
    // Keep immutable revisions separate even when filenames and sizes match.
    if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid Hugging Face revision".into());
    }
    hf_destination(repo_id, filename)?;
    let final_path = models_dir().join(repo_id).join(revision).join(filename);
    let dest_dir = final_path.parent().ok_or("Invalid GGUF destination")?;
    let root = models_dir();
    fs::create_dir_all(&root).map_err(|e| format!("Error creating models directory: {e}"))?;
    let canonical_root = fs::canonicalize(&root).map_err(|e| e.to_string())?;
    let relative = dest_dir
        .strip_prefix(&root)
        .map_err(|_| "Invalid model destination")?;
    let mut current = canonical_root.clone();
    for component in relative.components() {
        current.push(component.as_os_str());
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Error creating model directory: {e}")),
        }
        let meta = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("Refusing linked or non-directory model destination".into());
        }
        let resolved = fs::canonicalize(&current).map_err(|e| e.to_string())?;
        if !resolved.starts_with(&canonical_root) {
            return Err("Model destination escapes models directory".into());
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if !meta.is_file() {
            return Err("Refusing non-regular GGUF destination".into());
        }
    }
    Ok(final_path)
}

// `model_lock_held`: the caller already holds this model's exclusive use lock
// (a sharded download holds it across all shards), so do not take it again.
#[allow(clippy::too_many_arguments)]
async fn download_single_gguf<F>(
    repo_id: &str,
    revision: &str,
    filename: &str,
    expected_size: Option<u64>,
    expected_hash: Option<&str>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    model_lock_held: bool,
    on_progress: F,
) -> Result<String, String>
where
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    let result = download_single_gguf_inner(
        repo_id,
        revision,
        filename,
        expected_size,
        expected_hash,
        cancel.clone(),
        pause,
        model_lock_held,
        on_progress,
    )
    .await;
    // Cancelling discards the partial file; pausing (or a failure) keeps it for resumption.
    if result.is_err() && cancel.load(Ordering::SeqCst) {
        if let Some(hash) =
            expected_hash.filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            if hf_destination(repo_id, filename).is_ok() {
                let final_path = models_dir().join(repo_id).join(revision).join(filename);
                let partial = persistent_partial_path(&final_path, hash);
                if fs::symlink_metadata(&partial).is_ok_and(|m| m.is_file()) {
                    let _ = fs::remove_file(partial);
                }
            }
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn download_single_gguf_inner<F>(
    repo_id: &str,
    revision: &str,
    filename: &str,
    expected_size: Option<u64>,
    expected_hash: Option<&str>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    model_lock_held: bool,
    on_progress: F,
) -> Result<String, String>
where
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    let final_path = prepare_model_destination(repo_id, revision, filename)?;
    let dest_dir = final_path.parent().ok_or("Invalid GGUF destination")?;

    let url = hf_download_url(repo_id, revision, filename)?;
    on_progress(ModelDownloadEvent {
        repo_id: repo_id.to_string(),
        filename: filename.to_string(),
        downloaded_bytes: 0,
        total_bytes: None,
        percent: Some(0.0),
        speed_bps: None,
        saved_path: None,
        stage: "starting".into(),
        message: format!("Conectando con Hugging Face para descargar {filename}..."),
    });

    if cancel.load(Ordering::SeqCst) {
        on_progress(ModelDownloadEvent {
            repo_id: repo_id.to_string(),
            filename: filename.to_string(),
            downloaded_bytes: 0,
            total_bytes: None,
            percent: None,
            speed_bps: None,
            saved_path: None,
            stage: "cancelled".into(),
            message: format!("Descarga cancelada: {filename}"),
        });
        return Err("Descarga cancelada por el usuario.".to_string());
    }

    if let (Some(size), Some(hash)) = (expected_size, expected_hash) {
        if verify_cached_gguf(&final_path, size, hash, &cancel, &|checked| {
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: checked,
                total_bytes: Some(size),
                percent: Some((checked as f64 / size as f64 * 100.0) as f32),
                speed_bps: None,
                saved_path: None,
                stage: "starting".into(),
                message: format!(
                    "Checking the file already on disk: {} MB",
                    checked / (1024 * 1024)
                ),
            });
        })
        .await?
        {
            let path = final_path.to_string_lossy().to_string();
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: size,
                total_bytes: Some(size),
                percent: Some(100.0),
                speed_bps: None,
                saved_path: Some(path.clone()),
                stage: "done".into(),
                message: format!("Reusing verified GGUF: {filename}"),
            });
            return Ok(path);
        }
    }

    // Verified cache hits above are read-only. Any replacement must exclude
    // active inference, even when another process is using a sibling shard.
    let _model_use = if model_lock_held {
        None
    } else {
        Some(lock_model_use(&final_path, true)?)
    };
    let identity = expected_size.zip(expected_hash).filter(|(size, hash)| {
        *size > 0 && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
    });
    let mut staging = GgufStaging::open(&final_path, identity)?;
    let (mut hasher, mut downloaded) = hash_partial(&mut staging.file, &cancel, &|checked| {
        // Checking a large partial takes minutes: say so, or the bar looks stuck.
        on_progress(ModelDownloadEvent {
            repo_id: repo_id.to_owned(),
            filename: filename.to_owned(),
            downloaded_bytes: checked,
            total_bytes: expected_size,
            percent: expected_size.map(|size| (checked as f64 / size as f64 * 100.0) as f32),
            speed_bps: None,
            saved_path: None,
            stage: "starting".into(),
            message: format!(
                "Checking the partial download from a previous session: {} MB",
                checked / (1024 * 1024)
            ),
        });
    })
    .await?;
    if let Some((size, hash)) = identity {
        if downloaded >= size {
            if downloaded == size
                && format!("{:x}", hasher.clone().finalize()).eq_ignore_ascii_case(hash)
            {
                staging.file.sync_all().map_err(|e| e.to_string())?;
                if cancel.load(Ordering::SeqCst) {
                    return Err("Descarga cancelada por el usuario.".into());
                }
                staging.publish(&final_path)?;
                let path = final_path.to_string_lossy().to_string();
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_owned(),
                    filename: filename.to_owned(),
                    downloaded_bytes: size,
                    total_bytes: Some(size),
                    percent: Some(100.0),
                    speed_bps: None,
                    saved_path: Some(path.clone()),
                    stage: "done".into(),
                    message: format!("Recovered complete GGUF: {filename}"),
                });
                return Ok(path);
            }
            let path = staging.path.clone();
            drop(staging);
            fs::remove_file(path).map_err(|e| e.to_string())?;
            staging = GgufStaging::open(&final_path, identity)?;
            hasher = Sha256::new();
            downloaded = 0;
        }
    }
    if downloaded > 0 {
        on_progress(ModelDownloadEvent {
            repo_id: repo_id.to_owned(),
            filename: filename.to_owned(),
            downloaded_bytes: downloaded,
            total_bytes: expected_size,
            percent: expected_size.map(|size| (downloaded as f64 / size as f64 * 100.0) as f32),
            speed_bps: None,
            saved_path: None,
            stage: "starting".into(),
            message: format!("Recovered {downloaded} bytes from a previous session"),
        });
    }

    // Check only the remaining bytes on the destination filesystem.
    if let Some(required) = expected_size.map(|size| size.saturating_sub(downloaded)) {
        let target = fs::canonicalize(dest_dir)
            .map_err(|e| format!("Error resolving model directory: {e}"))?;
        let disks = sysinfo::Disks::new_with_refreshed_list();
        if let Some(disk) = disks
            .list()
            .iter()
            .filter(|disk| target.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().components().count())
        {
            let available = disk.available_space();
            if available < required {
                let message = format!(
                    "Insufficient disk space for {filename}: need {} bytes, available {} bytes",
                    required, available
                );
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_owned(),
                    filename: filename.to_owned(),
                    downloaded_bytes: downloaded,
                    total_bytes: expected_size,
                    percent: None,
                    speed_bps: None,
                    saved_path: None,
                    stage: "error".into(),
                    message: message.clone(),
                });
                return Err(message);
            }
        }
    }

    let client = reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Error creando cliente HTTP: {e}"))?;

    // Retry only transient failures before consuming the body. Never retry a partial
    // transfer here: that requires an explicit range/resume protocol.
    let mut attempt = 1u32;
    let resp = if downloaded > 0 {
        let size = expected_size.ok_or("Missing GGUF partial size")?;
        let (response, restart) =
            resume_gguf_response(&client, &url, downloaded, size, &cancel, true).await?;
        if restart {
            use std::io::{Seek, SeekFrom};
            if cancel.load(Ordering::SeqCst) {
                return Err("Descarga cancelada por el usuario.".into());
            }
            staging
                .file
                .set_len(0)
                .map_err(|e| format!("Cannot reset GGUF partial: {e}"))?;
            staging
                .file
                .seek(SeekFrom::Start(0))
                .map_err(|e| e.to_string())?;
            downloaded = 0;
            hasher = Sha256::new();
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: 0,
                total_bytes: Some(size),
                percent: Some(0.0),
                speed_bps: None,
                saved_path: None,
                stage: "starting".into(),
                message: "Server does not support resumption; restarting GGUF download".into(),
            });
        }
        response
    } else {
        let response = loop {
            let response = tokio::select! {
                response = client.get(url.clone()).header(reqwest::header::ACCEPT_ENCODING, "identity").send() => response,
                _ = wait_for_download_cancel(&cancel) => {
                    return Err("Descarga cancelada por el usuario.".into());
                }
            };
            let transient = match &response {
                Ok(r) => retryable_download_status(r.status()),
                Err(e) => e.is_connect() || e.is_timeout(),
            };
            if !transient || attempt >= 3 {
                break response;
            }
            // Drop any failed response before retrying.
            drop(response);
            let delay = std::time::Duration::from_secs(1u64 << (attempt - 1));
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: 0,
                total_bytes: expected_size,
                percent: Some(0.0),
                speed_bps: None,
                saved_path: None,
                stage: "starting".into(),
                message: format!("Retrying Hugging Face request ({}/3)...", attempt + 1),
            });
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                _ = wait_for_download_cancel(&cancel) => {
                    return Err("Descarga cancelada por el usuario.".into());
                }
            }
            attempt += 1;
        };
        let resp = match response {
            Ok(r) => match r.error_for_status() {
                Ok(ok) => ok,
                Err(e) => {
                    let msg = format!("Hugging Face returned an HTTP error: {e}");
                    on_progress(ModelDownloadEvent {
                        repo_id: repo_id.to_string(),
                        filename: filename.to_string(),
                        downloaded_bytes: 0,
                        total_bytes: None,
                        percent: None,
                        speed_bps: None,
                        saved_path: None,
                        stage: "error".into(),
                        message: msg.clone(),
                    });
                    return Err(msg);
                }
            },
            Err(e) => {
                let msg = format!("Error descargando modelo: {e}");
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_string(),
                    filename: filename.to_string(),
                    downloaded_bytes: 0,
                    total_bytes: None,
                    percent: None,
                    speed_bps: None,
                    saved_path: None,
                    stage: "error".into(),
                    message: msg.clone(),
                });
                return Err(msg);
            }
        };

        if resp.status() != reqwest::StatusCode::OK
            || resp.headers().contains_key(reqwest::header::CONTENT_RANGE)
            || resp
                .headers()
                .get(reqwest::header::CONTENT_ENCODING)
                .is_some_and(|v| {
                    v.to_str()
                        .map_or(true, |s| !s.eq_ignore_ascii_case("identity"))
                })
        {
            return Err("Unexpected HTTP response for full GGUF download".into());
        }
        if let (Some(expected), Some(actual)) = (expected_size, resp.content_length()) {
            if expected != actual {
                return Err("GGUF response length differs from repository metadata".into());
            }
        }
        resp
    };
    let mut initial_downloaded = downloaded;
    let total = expected_size.or(resp.content_length());
    // `None` only while paused with the connection released (see the pause block below).
    let mut stream = Some(resp.bytes_stream());
    let mut last_reported_bytes = downloaded;
    let mut last_reported_at = Instant::now();
    let mut started_at = Instant::now();
    let mut resume_attempts = 0u32;
    let percent_of = |bytes: u64| {
        total.map(|t| {
            if t > 0 {
                (bytes as f64 / t as f64 * 100.0) as f32
            } else {
                0.0
            }
        })
    };

    loop {
        if pause.load(Ordering::SeqCst) {
            // The partial file is the checkpoint; flush it so a pause survives an app exit.
            let _ = staging.file.sync_data();
            // A verified, immutable object can be re-requested with Range, so release the
            // connection instead of leaving a socket idle for minutes. Otherwise keep it.
            let reopen = matches!((expected_size, expected_hash),
                (Some(size), Some(_)) if downloaded > 0 && downloaded < size);
            if reopen {
                stream = None;
            }
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: percent_of(downloaded),
                speed_bps: None,
                saved_path: None,
                stage: "paused".into(),
                message: format!("Download paused: {filename}"),
            });
            while pause.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            if cancel.load(Ordering::SeqCst) {
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_owned(),
                    filename: filename.to_owned(),
                    downloaded_bytes: downloaded,
                    total_bytes: total,
                    percent: None,
                    speed_bps: None,
                    saved_path: None,
                    stage: "cancelled".into(),
                    message: "Descarga cancelada por el usuario.".into(),
                });
                return Err("Descarga cancelada por el usuario.".into());
            }
            if stream.is_none() {
                let size = expected_size.ok_or("Missing GGUF size to resume")?;
                let (response, _) =
                    resume_gguf_response(&client, &url, downloaded, size, &cancel, false).await?;
                stream = Some(response.bytes_stream());
            }
            // Speed must not average in the time spent paused.
            initial_downloaded = downloaded;
            started_at = Instant::now();
            last_reported_bytes = downloaded;
            last_reported_at = Instant::now();
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: percent_of(downloaded),
                speed_bps: None,
                saved_path: None,
                stage: "downloading".into(),
                message: format!("Resuming download: {filename}"),
            });
            continue;
        }
        let Some(active) = stream.as_mut() else {
            return Err("Download stream is unavailable".into());
        };
        let chunk = tokio::select! {
            chunk = active.next() => chunk,
            _ = wait_for_download_cancel(&cancel) => {
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_owned(), filename: filename.to_owned(),
                    downloaded_bytes: downloaded, total_bytes: total, percent: None,
                    speed_bps: None, saved_path: None, stage: "cancelled".into(),
                    message: "Descarga cancelada por el usuario.".into(),
                });
                return Err("Descarga cancelada por el usuario.".into());
            }
            // Pause requested while waiting for data: handled at the top of the loop.
            _ = wait_for_download_pause(&pause) => continue,
        };
        if cancel.load(Ordering::SeqCst) {
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_string(),
                filename: filename.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: None,
                speed_bps: None,
                saved_path: None,
                stage: "cancelled".into(),
                message: format!("Descarga cancelada: {filename}"),
            });
            return Err("Descarga cancelada por el usuario.".to_string());
        }

        // Resume only verified, immutable LFS objects with known lengths.
        if chunk.as_ref().is_none_or(|result| result.is_err()) {
            if let (Some(size), Some(_)) = (expected_size, expected_hash) {
                if downloaded > 0 && downloaded < size && resume_attempts < 2 {
                    resume_attempts += 1;
                    on_progress(ModelDownloadEvent {
                        repo_id: repo_id.to_owned(),
                        filename: filename.to_owned(),
                        downloaded_bytes: downloaded,
                        total_bytes: Some(size),
                        percent: Some((downloaded as f64 / size as f64 * 100.0) as f32),
                        speed_bps: None,
                        saved_path: None,
                        stage: "downloading".into(),
                        message: format!("Resuming GGUF transfer ({resume_attempts}/2)..."),
                    });
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_secs(resume_attempts as u64)) => {},
                        _ = wait_for_download_cancel(&cancel) => return Err("Descarga cancelada por el usuario.".into()),
                    }
                    let (response, _) =
                        resume_gguf_response(&client, &url, downloaded, size, &cancel, false)
                            .await?;
                    stream = Some(response.bytes_stream());
                    continue;
                }
            }
        }
        let bytes = match chunk {
            None => break,
            Some(Ok(b)) => b,
            Some(Err(e)) => {
                let msg = format!("Error leyendo descarga del modelo: {e}");
                on_progress(ModelDownloadEvent {
                    repo_id: repo_id.to_string(),
                    filename: filename.to_string(),
                    downloaded_bytes: downloaded,
                    total_bytes: total,
                    percent: None,
                    speed_bps: None,
                    saved_path: None,
                    stage: "error".into(),
                    message: msg.clone(),
                });
                return Err(msg);
            }
        };

        // Reject oversized responses before writing them to disk.
        if total.is_some_and(|limit| downloaded.saturating_add(bytes.len() as u64) > limit) {
            let message = format!("GGUF response exceeds expected size for {filename}");
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: None,
                speed_bps: None,
                saved_path: None,
                stage: "error".into(),
                message: message.clone(),
            });
            return Err(message);
        }
        if let Err(e) = staging.file.write_all(&bytes) {
            let msg = format!("Error escribiendo modelo en disco: {e}");
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_string(),
                filename: filename.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: None,
                speed_bps: None,
                saved_path: None,
                stage: "error".into(),
                message: msg.clone(),
            });
            return Err(msg);
        }
        hasher.update(&bytes);
        downloaded += bytes.len() as u64;

        let elapsed_since_report = last_reported_at.elapsed().as_millis();
        if downloaded - last_reported_bytes >= 512 * 1024
            || elapsed_since_report >= 350
            || total == Some(downloaded)
        {
            last_reported_bytes = downloaded;
            last_reported_at = Instant::now();
            let pct = total.map(|t| {
                if t > 0 {
                    (downloaded as f32 / t as f32) * 100.0
                } else {
                    0.0
                }
            });
            let total_secs = started_at.elapsed().as_secs_f64().max(0.05);
            let speed_bps =
                Some((downloaded.saturating_sub(initial_downloaded) as f64 / total_secs) as u64);
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_string(),
                filename: filename.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: pct,
                speed_bps,
                saved_path: None,
                stage: "downloading".into(),
                message: format!(
                    "Descargando {filename}: {:.1} MB{}",
                    downloaded as f64 / (1024.0 * 1024.0),
                    total
                        .map(|t| format!(" / {:.1} MB", t as f64 / (1024.0 * 1024.0)))
                        .unwrap_or_default()
                ),
            });
        }
    }

    if cancel.load(Ordering::SeqCst)
        || downloaded == 0
        || total.is_some_and(|size| size != downloaded)
    {
        let cancelled = cancel.load(Ordering::SeqCst);
        let message = if cancelled {
            "Descarga cancelada por el usuario."
        } else {
            "Incomplete GGUF download"
        };
        on_progress(ModelDownloadEvent {
            repo_id: repo_id.to_owned(),
            filename: filename.to_owned(),
            downloaded_bytes: downloaded,
            total_bytes: total,
            percent: None,
            speed_bps: None,
            saved_path: None,
            stage: if cancelled { "cancelled" } else { "error" }.into(),
            message: message.into(),
        });
        return Err(message.into());
    }
    if let Some(expected) = expected_hash {
        let actual = format!("{:x}", hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            let path = staging.path.clone();
            let persistent = staging.temporary.is_none();
            drop(staging);
            if persistent {
                fs::remove_file(path)
                    .map_err(|e| format!("Cannot remove invalid GGUF partial: {e}"))?;
            }
            let message = format!("SHA-256 mismatch for {filename}");
            on_progress(ModelDownloadEvent {
                repo_id: repo_id.to_owned(),
                filename: filename.to_owned(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: None,
                speed_bps: None,
                saved_path: None,
                stage: "error".into(),
                message: message.clone(),
            });
            return Err(message);
        }
    }
    staging
        .file
        .sync_all()
        .map_err(|e| format!("Error syncing GGUF: {e}"))?;
    if cancel.load(Ordering::SeqCst) {
        return Err("Descarga cancelada por el usuario.".into());
    }
    staging
        .publish(&final_path)
        .map_err(|e| format!("Error finalizando archivo GGUF: {e}"))?;

    let final_str = final_path.to_string_lossy().to_string();
    on_progress(ModelDownloadEvent {
        repo_id: repo_id.to_string(),
        filename: filename.to_string(),
        downloaded_bytes: downloaded,
        total_bytes: total.or(Some(downloaded)),
        percent: Some(100.0),
        speed_bps: None,
        saved_path: Some(final_str.clone()),
        stage: "done".into(),
        message: format!("Modelo descargado en {final_str}"),
    });

    Ok(final_str)
}

#[cfg(test)]
mod split_gguf_tests {
    use super::*;

    #[test]
    fn hf_catalog_filters_by_task_not_gguf_format() {
        for (task, expected) in [
            ("text-generation", true),
            ("image-text-to-text", true),
            ("conversational", true),
            ("image-to-image", false),
            ("text-to-speech", false),
            ("automatic-speech-recognition", false),
            ("feature-extraction", false),
            ("text-to-image", false),
            ("audio-to-audio", false),
        ] {
            let model: HfApiModel = serde_json::from_value(serde_json::json!({
                "id": "owner/model-GGUF",
                "pipeline_tag": task,
                "tags": ["gguf", "llama.cpp", "text-generation"],
            }))
            .unwrap();
            assert_eq!(is_hf_chat_candidate(&model), expected, "{task}");
        }
    }

    #[test]
    fn hf_catalog_requires_positive_evidence_for_missing_task() {
        for (metadata, expected) in [
            (
                serde_json::json!({"tags": ["gguf", "text-generation"]}),
                true,
            ),
            (
                serde_json::json!({"pipeline_tag": null, "tags": ["image-text-to-text"]}),
                true,
            ),
            (
                serde_json::json!({"pipeline_tag": "", "tags": ["text-generation"]}),
                true,
            ),
            (serde_json::json!({"tags": ["gguf", "llama.cpp"]}), false),
            (
                serde_json::json!({"tags": ["gguf", "text-to-speech"]}),
                false,
            ),
            (serde_json::json!({"tags": null}), false),
            (serde_json::json!({}), false),
        ] {
            let mut metadata = metadata;
            metadata["id"] = serde_json::json!("owner/model-GGUF");
            let model: HfApiModel = serde_json::from_value(metadata).unwrap();
            assert_eq!(is_hf_chat_candidate(&model), expected);
        }
    }

    #[test]
    fn model_use_identity_groups_shards_but_not_other_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("revision-a");
        let b = dir.path().join("revision-b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let first = a.join("model-00001-of-00002.gguf");
        let second = a.join("model-00002-of-00002.gguf");
        assert_eq!(
            model_use_key(&first).unwrap(),
            model_use_key(&second).unwrap()
        );
        assert_ne!(
            model_use_key(&first).unwrap(),
            model_use_key(&b.join(first.file_name().unwrap())).unwrap()
        );
        assert_ne!(
            model_use_key(&first).unwrap(),
            model_use_key(&a.join("mmproj.gguf")).unwrap()
        );
    }

    #[test]
    fn invalid_numeric_shards_and_mixed_extensions_are_not_models() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "model-00000-of-00002.gguf",
            "model-00003-of-00002.gguf",
            "model-00001-of-00001.gguf",
            "model-1-of-2.gguf",
        ] {
            let path = dir.path().join(name);
            fs::write(&path, b"a").unwrap();
            assert_eq!(gguf_weight_bytes(&path), None);
            assert!(complete_gguf_groups(vec![file(name, 1)]).is_empty());
        }
        let groups = complete_gguf_groups(vec![
            file("model-00001-of-00002.gguf", 1),
            file("model-00002-of-00002.GGUF", 1),
            file("model-00001-of-00002.Gguf", 1),
            file("model-00002-of-00002.Gguf", 1),
            file("ordinary-model.gguf", 1),
        ]);
        assert_eq!(groups.len(), 2);
        assert!(groups
            .iter()
            .any(|group| group.len() == 2
                && group.iter().all(|part| part.filename.ends_with(".Gguf"))));
    }

    #[test]
    fn local_weight_size_counts_complete_sets_from_any_shard() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("model-00001-of-00002.gguf");
        let second = dir.path().join("model-00002-of-00002.gguf");
        fs::write(&first, b"abc").unwrap();
        assert_eq!(gguf_weight_bytes(&first), None);
        fs::write(&second, b"defg").unwrap();
        assert_eq!(gguf_weight_bytes(&first), Some(7));
        assert_eq!(gguf_weight_bytes(&second), Some(7));
        fs::write(&second, b"").unwrap();
        assert_eq!(gguf_weight_bytes(&first), None);
    }

    #[test]
    fn partial_cleanup_selects_only_managed_resume_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let revision = root.join("owner/repo").join("a".repeat(40));
        fs::create_dir_all(&revision).unwrap();
        let partial = revision.join(format!(".gguf-resume-{}.part", "b".repeat(64)));
        fs::write(&partial, b"abc").unwrap();
        fs::write(revision.join("model.gguf"), b"abcd").unwrap();
        fs::write(revision.join("unrelated.part"), b"x").unwrap();
        fs::write(
            root.join(format!(".gguf-resume-{}.part", "b".repeat(64))),
            b"x",
        )
        .unwrap();
        let found = collect_persistent_partials(&root).unwrap();
        assert_eq!(found, vec![(partial, 3)]);
        assert_eq!(
            partial_stats(&found).unwrap(),
            PartialDownloadStats { files: 1, bytes: 3 }
        );
    }

    #[tokio::test]
    async fn persistent_staging_reopens_and_hashes_saved_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.gguf");
        let hash = format!("{:x}", Sha256::digest(b"abcdef"));
        let mut staging = GgufStaging::open(&dest, Some((6, &hash))).unwrap();
        staging.file.write_all(b"abc").unwrap();
        drop(staging);
        let mut staging = GgufStaging::open(&dest, Some((6, &hash))).unwrap();
        let (mut hasher, count) = hash_partial(&mut staging.file, &AtomicBool::new(false), &|_| {})
            .await
            .unwrap();
        assert_eq!(count, 3);
        staging.file.write_all(b"def").unwrap();
        hasher.update(b"def");
        assert_eq!(format!("{:x}", hasher.finalize()), hash);
        staging.publish(&dest).unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"abcdef");
    }

    #[test]
    fn model_file_locks_exclude_writers_and_release_on_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.lock");
        let reader = open_model_lock(&path, false).unwrap();
        let second_reader = open_model_lock(&path, false).unwrap();
        assert!(open_model_lock(&path, true).is_err());
        drop(reader);
        drop(second_reader);
        let writer = open_model_lock(&path, true).unwrap();
        assert!(open_model_lock(&path, false).is_err());
        assert!(open_model_lock(&path, true).is_err());
        drop(writer);
        assert!(open_model_lock(&path, true).is_ok());
    }

    #[test]
    fn resume_requires_exact_remaining_range() {
        assert!(valid_resume_range("bytes 40-99/100", 40, 100));
        for header in [
            "bytes 39-99/100",
            "bytes 40-98/100",
            "bytes 40-99/101",
            "bytes 40-99/*",
            "",
        ] {
            assert!(!valid_resume_range(header, 40, 100));
        }
        assert!(!valid_resume_range("bytes 0-99/100", 0, 100));
        assert!(!valid_resume_range("bytes 100-99/100", 100, 100));
    }

    #[test]
    fn retry_policy_excludes_permanent_errors_and_rate_limits() {
        for code in [408, 500, 502, 503, 504] {
            assert!(retryable_download_status(
                reqwest::StatusCode::from_u16(code).unwrap()
            ));
        }
        for code in [200, 400, 401, 403, 404, 429] {
            assert!(!retryable_download_status(
                reqwest::StatusCode::from_u16(code).unwrap()
            ));
        }
    }

    #[test]
    fn transfer_reservations_cover_shard_aliases_and_release_on_drop() {
        let first = TransferReservation::acquire(
            "test-owner/reservation-test",
            "Q4/model-00001-of-00002.gguf",
        )
        .unwrap();
        assert!(TransferReservation::acquire(
            "TEST-OWNER/reservation-test",
            "q4/model-00002-of-00002.gguf"
        )
        .is_err());
        let other =
            TransferReservation::acquire("test-owner/reservation-test", "Q8/model.gguf").unwrap();
        drop(first);
        assert!(TransferReservation::acquire(
            "test-owner/reservation-test",
            "Q4/model-00002-of-00002.gguf"
        )
        .is_ok());
        drop(other);
    }

    #[test]
    fn pause_flag_is_per_download_and_reports_missing_downloads() {
        let manager = ModelDownloadManager::default();
        let a = manager.register("test-owner/pause-a", "a.gguf").unwrap();
        let b = manager.register("test-owner/pause-b", "b.gguf").unwrap();
        assert!(manager.set_paused("test-owner/pause-a", "a.gguf", true));
        assert!(a.pause.load(Ordering::SeqCst));
        assert!(!b.pause.load(Ordering::SeqCst));
        assert!(manager.set_paused("test-owner/pause-a", "a.gguf", false));
        assert!(!a.pause.load(Ordering::SeqCst));
        assert!(!manager.set_paused("test-owner/missing", "x.gguf", true));
    }

    #[test]
    fn download_url_encodes_segments_and_rejects_invalid_paths() {
        let revision = "a".repeat(40);
        let url = hf_download_url("owner/repo", &revision, "Q4/model test.gguf").unwrap();
        assert_eq!(
            url.path(),
            format!("/owner/repo/resolve/{revision}/Q4/model%20test.gguf")
        );
        assert!(hf_download_url("owner/repo", &revision, "../model.gguf").is_err());
        assert!(hf_download_url("owner/repo", "main", "model.gguf").is_err());
        assert!(hf_download_url("owner/repo", &revision, "model#test.gguf").is_err());
    }

    fn file(name: &str, size: u64) -> HfGgufFile {
        HfGgufFile {
            filename: name.into(),
            size_bytes: size,
            download_url: String::new(),
            sha256: None,
        }
    }

    #[tokio::test]
    async fn cached_gguf_requires_matching_size_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        fs::write(&path, b"abc").unwrap();
        let hash = format!("{:x}", Sha256::digest(b"abc"));
        let cancel = AtomicBool::new(false);
        assert!(verify_cached_gguf(&path, 3, &hash, &cancel, &|_| {})
            .await
            .unwrap());
        assert!(!verify_cached_gguf(&path, 4, &hash, &cancel, &|_| {})
            .await
            .unwrap());
        fs::write(&path, b"abd").unwrap();
        assert!(!verify_cached_gguf(&path, 3, &hash, &cancel, &|_| {})
            .await
            .unwrap());
        cancel.store(true, Ordering::SeqCst);
        assert!(verify_cached_gguf(&path, 3, &hash, &cancel, &|_| {})
            .await
            .is_err());
    }

    #[test]
    fn projectors_are_classified_and_retained_for_download() {
        assert!(is_gguf_projector("vision/mmproj-F16.gguf"));
        assert!(is_gguf_projector("model-mmproj.gguf"));
        assert!(is_gguf_projector("model-mmproj-F16.gguf"));
        assert!(!is_gguf_projector("not-mmprojector.gguf"));
        assert!(!is_gguf_projector("model-Q4_K_M.gguf"));
        assert!(is_local_gguf_projector("renamed.gguf", Some("clip")));
        assert!(is_local_gguf_projector("mmproj-F16.gguf", None));
        assert!(!is_local_gguf_projector("mmproj-F16.gguf", Some("llama")));
        assert!(!is_local_gguf_projector("model-Q4_K_M.gguf", None));
        let groups =
            complete_gguf_groups(vec![file("mmproj-F16.gguf", 10), file("model.gguf", 20)]);
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().any(|g| is_gguf_projector(&g[0].filename)));
    }

    #[test]
    fn groups_complete_shards_in_order_and_keeps_single_files() {
        let groups = complete_gguf_groups(vec![
            file("q4/model-00002-of-00002.gguf", 20),
            file("q4/model-00001-of-00002.gguf", 30),
            file("single.gguf", 10),
            file("q8/model-00001-of-00002.gguf", 40),
        ]);
        assert_eq!(groups.len(), 2);
        let split = groups.iter().find(|g| g.len() == 2).unwrap();
        assert_eq!(split[0].filename, "q4/model-00001-of-00002.gguf");
        assert_eq!(split.iter().map(|f| f.size_bytes).sum::<u64>(), 50);
    }

    #[test]
    fn download_keys_serialize_case_aliases_and_shards() {
        assert_eq!(
            ModelDownloadManager::key("Owner/Repo", "Q4/Model-00002-of-00002.GGUF"),
            ModelDownloadManager::key("owner/repo", "q4/model-00001-of-00002.gguf")
        );
        assert_ne!(
            ModelDownloadManager::key("owner/repo", "q4/model.gguf"),
            ModelDownloadManager::key("owner/repo", "q8/model.gguf")
        );
    }

    #[test]
    fn rejects_empty_and_overflowing_shard_sets() {
        assert!(complete_gguf_groups(vec![
            file("model-00001-of-00002.gguf", 0),
            file("model-00002-of-00002.gguf", 10),
        ])
        .is_empty());
        assert!(complete_gguf_groups(vec![
            file("model-00001-of-00002.gguf", u64::MAX),
            file("model-00002-of-00002.gguf", 1),
        ])
        .is_empty());
        assert!(split_gguf_name("-00001-of-00002.gguf").is_none());
    }

    #[test]
    fn duplicate_shards_do_not_form_complete_group() {
        assert!(complete_gguf_groups(vec![
            file("model-00001-of-00002.gguf", 10),
            file("model-00001-of-00002.gguf", 10),
        ])
        .is_empty());
    }
}
