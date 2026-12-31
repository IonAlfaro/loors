//! Moving the bytes of a model file: resuming, retrying and checking what is already there.

use super::downloads::{hf_destination, lock_model_operations, models_dir, ModelDownloadEvent};
use super::gguf_download;
use gguf_download::download_single_gguf_inner;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// Reuse only files whose size and cryptographic digest match the pinned revision.
pub(super) async fn verify_cached_gguf(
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
            return Err("Download cancelled by the user.".into());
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

pub(super) async fn wait_for_download_cancel(cancel: &AtomicBool) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

pub(super) async fn wait_for_download_pause(pause: &AtomicBool) {
    while !pause.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

pub(super) fn hf_download_url(
    repo_id: &str,
    revision: &str,
    filename: &str,
) -> Result<reqwest::Url, String> {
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

pub(super) fn retryable_download_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 500 | 502 | 503 | 504)
}

// A continuation must represent exactly the remaining bytes of the immutable file.
pub(super) fn valid_resume_range(header: &str, offset: u64, total: u64) -> bool {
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

/// Why the rest of a file could not be requested.
pub(super) struct ResumeError {
    pub(super) message: String,
    /// The connection or the server failed for a moment: worth asking again.
    pub(super) transient: bool,
}

impl ResumeError {
    fn permanent(message: &str) -> Self {
        Self {
            message: message.into(),
            transient: false,
        }
    }
}

pub(super) async fn resume_gguf_response(
    client: &reqwest::Client,
    url: &reqwest::Url,
    offset: u64,
    total: u64,
    cancel: &AtomicBool,
    allow_full_restart: bool,
) -> Result<(reqwest::Response, bool), ResumeError> {
    let response = tokio::select! {
        response = client.get(url.clone())
            .header(reqwest::header::RANGE, format!("bytes={offset}-"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send() => response.map_err(|e| ResumeError {
                message: format!("Error resuming GGUF: {e}"),
                transient: true,
            })?,
        _ = wait_for_download_cancel(cancel) => {
            return Err(ResumeError::permanent("Download cancelled by the user."));
        }
    };
    if retryable_download_status(response.status()) {
        return Err(ResumeError {
            message: format!("Hugging Face returned HTTP {}", response.status()),
            transient: true,
        });
    }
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
        return Err(ResumeError::permanent(
            "Hugging Face returned an invalid GGUF continuation",
        ));
    }
    Ok((response, false))
}

// Only immutable objects with a known digest can be retained across sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialDownloadStats {
    pub files: u64,
    pub bytes: u64,
}

pub(super) fn is_persistent_partial(name: &str) -> bool {
    name.strip_prefix(".gguf-resume-")
        .and_then(|s| s.strip_suffix(".part"))
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(super) fn collect_persistent_partials(
    root: &std::path::Path,
) -> Result<Vec<(PathBuf, u64)>, String> {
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

pub(super) fn partial_stats(entries: &[(PathBuf, u64)]) -> Result<PartialDownloadStats, String> {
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
            crate::models::MODEL_FILE_OPERATIONS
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
        super::pending_downloads::PendingDownloads::open().partials_cleared();
    }
    Ok(stats)
}

pub(super) fn persistent_partial_path(destination: &std::path::Path, hash: &str) -> PathBuf {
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

pub(super) struct GgufStaging {
    pub(super) file: fs::File,
    pub(super) path: PathBuf,
    pub(super) temporary: Option<tempfile::TempPath>,
}

impl GgufStaging {
    pub(super) fn open(
        destination: &std::path::Path,
        identity: Option<(u64, &str)>,
    ) -> Result<Self, String> {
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

    pub(super) fn publish(self, destination: &std::path::Path) -> Result<(), String> {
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

pub(super) async fn hash_partial(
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
            return Err("Download cancelled by the user.".into());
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
pub(super) fn prepare_model_destination(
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

/// One file of a repository, and what is known of it beforehand.
#[derive(Clone, Copy)]
pub(super) struct ModelFileRequest<'a> {
    pub(super) repo_id: &'a str,
    pub(super) revision: &'a str,
    pub(super) filename: &'a str,
    pub(super) expected_size: Option<u64>,
    pub(super) expected_hash: Option<&'a str>,
    /// The caller already holds this model's exclusive use lock (a sharded download holds it
    /// across all shards), so it is not taken again.
    pub(super) model_lock_held: bool,
}

/// Downloads one file, resuming where an earlier attempt stopped, and returns its path.
pub(super) async fn download_single_gguf<F>(
    file: ModelFileRequest<'_>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    on_progress: F,
) -> Result<String, String>
where
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    let ModelFileRequest {
        repo_id,
        revision,
        filename,
        expected_hash,
        ..
    } = file;
    let result = download_single_gguf_inner(file, cancel.clone(), pause, on_progress).await;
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
