//! Download of one GGUF file from Hugging Face: cache reuse, recovery of a partial file,
//! the (pausable, resumable) transfer and the final integrity check.

use super::*;
use bytes::Bytes;
use std::io::{Seek, SeekFrom};

type ByteStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = reqwest::Result<Bytes>> + Send>>;

const CANCELLED: &str = "Download cancelled by the user.";

fn percent_f64(bytes: u64, total: u64) -> f32 {
    (bytes as f64 / total as f64 * 100.0) as f32
}

fn is_sha256_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The file being written, its running hash and how much of it is already there.
struct Partial {
    staging: GgufStaging,
    hasher: Sha256,
    downloaded: u64,
}

/// State of the byte transfer itself.
struct Transfer {
    partial: Partial,
    total: Option<u64>,
    /// `None` only while paused with the connection released.
    stream: Option<ByteStream>,
    initial_downloaded: u64,
    last_reported_bytes: u64,
    last_reported_at: Instant,
    started_at: Instant,
    resume_attempts: u32,
}

impl Transfer {
    fn percent(&self) -> Option<f32> {
        self.total.map(|t| {
            if t > 0 {
                (self.partial.downloaded as f64 / t as f64 * 100.0) as f32
            } else {
                0.0
            }
        })
    }
}

struct Download<'a, F> {
    repo_id: &'a str,
    filename: &'a str,
    expected_size: Option<u64>,
    expected_hash: Option<&'a str>,
    cancel: &'a Arc<AtomicBool>,
    pause: &'a Arc<AtomicBool>,
    on_progress: &'a F,
    url: reqwest::Url,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn download_single_gguf_inner<F>(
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
    let dl = Download {
        repo_id,
        filename,
        expected_size,
        expected_hash,
        cancel: &cancel,
        pause: &pause,
        on_progress: &on_progress,
        url,
    };
    dl.run(&final_path, dest_dir, model_lock_held).await
}

impl<F> Download<'_, F>
where
    F: Fn(ModelDownloadEvent) + Send + Sync,
{
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// A progress event with nothing but the stage and message filled in.
    fn event(&self, stage: &str, message: String) -> ModelDownloadEvent {
        ModelDownloadEvent {
            repo_id: self.repo_id.to_owned(),
            filename: self.filename.to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            percent: None,
            speed_bps: None,
            saved_path: None,
            stage: stage.into(),
            message,
        }
    }

    fn report(
        &self,
        stage: &str,
        message: String,
        downloaded: u64,
        total: Option<u64>,
        percent: Option<f32>,
    ) {
        (self.on_progress)(ModelDownloadEvent {
            downloaded_bytes: downloaded,
            total_bytes: total,
            percent,
            ..self.event(stage, message)
        });
    }

    /// Reports a failure and hands the message back as the error.
    fn fail(&self, message: String, downloaded: u64, total: Option<u64>) -> String {
        self.report("error", message.clone(), downloaded, total, None);
        message
    }

    fn report_cancelled(&self, downloaded: u64, total: Option<u64>) -> String {
        self.report("cancelled", CANCELLED.into(), downloaded, total, None);
        CANCELLED.into()
    }

    fn report_done(&self, path: &str, size: u64, message: String) {
        (self.on_progress)(ModelDownloadEvent {
            downloaded_bytes: size,
            total_bytes: Some(size),
            percent: Some(100.0),
            saved_path: Some(path.to_owned()),
            ..self.event("done", message)
        });
    }

    async fn run(
        &self,
        final_path: &std::path::Path,
        dest_dir: &std::path::Path,
        model_lock_held: bool,
    ) -> Result<String, String> {
        let filename = self.filename;
        self.report(
            "starting",
            format!("Conectando con Hugging Face para descargar {filename}..."),
            0,
            None,
            Some(0.0),
        );
        if self.cancelled() {
            self.report(
                "cancelled",
                format!("Download cancelled: {filename}"),
                0,
                None,
                None,
            );
            return Err(CANCELLED.to_string());
        }
        if let Some(path) = self.reuse_verified(final_path).await? {
            return Ok(path);
        }

        // Verified cache hits above are read-only. Any replacement must exclude
        // active inference, even when another process is using a sibling shard.
        let _model_use = if model_lock_held {
            None
        } else {
            Some(lock_model_use(final_path, true)?)
        };
        let identity = self
            .expected_size
            .zip(self.expected_hash)
            .filter(|(size, hash)| *size > 0 && is_sha256_hex(hash));
        let staging = GgufStaging::open(final_path, identity)?;
        let partial = match self.recover_partial(staging, final_path, identity).await? {
            Recovered::Complete(path) => return Ok(path),
            Recovered::Partial(partial) => partial,
        };
        self.check_disk_space(dest_dir, partial.downloaded)?;

        let client = reqwest::Client::builder()
            .user_agent("loors-studio/0.1")
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

        let mut transfer = self.start_transfer(&client, partial).await?;
        self.stream_to_disk(&client, &mut transfer).await?;
        self.finalize(transfer, final_path)
    }

    /// Reuses a file already on disk when it matches the expected size and hash.
    async fn reuse_verified(&self, final_path: &std::path::Path) -> Result<Option<String>, String> {
        let (Some(size), Some(hash)) = (self.expected_size, self.expected_hash) else {
            return Ok(None);
        };
        let verified = verify_cached_gguf(final_path, size, hash, self.cancel, &|checked| {
            self.report(
                "starting",
                format!(
                    "Checking the file already on disk: {} MB",
                    checked / (1024 * 1024)
                ),
                checked,
                Some(size),
                Some(percent_f64(checked, size)),
            );
        })
        .await?;
        if !verified {
            return Ok(None);
        }
        let path = final_path.to_string_lossy().to_string();
        self.report_done(
            &path,
            size,
            format!("Reusing verified GGUF: {}", self.filename),
        );
        Ok(Some(path))
    }

    /// Re-hashes whatever a previous session left behind and decides what to do with it.
    async fn recover_partial(
        &self,
        mut staging: GgufStaging,
        final_path: &std::path::Path,
        identity: Option<(u64, &str)>,
    ) -> Result<Recovered, String> {
        let expected_size = self.expected_size;
        let (mut hasher, mut downloaded) =
            hash_partial(&mut staging.file, self.cancel, &|checked| {
                // Checking a large partial takes minutes: say so, or the bar looks stuck.
                self.report(
                    "starting",
                    format!(
                        "Checking the partial download from a previous session: {} MB",
                        checked / (1024 * 1024)
                    ),
                    checked,
                    expected_size,
                    expected_size.map(|size| percent_f64(checked, size)),
                );
            })
            .await?;
        if let Some((size, hash)) = identity {
            if downloaded >= size {
                if downloaded == size
                    && format!("{:x}", hasher.clone().finalize()).eq_ignore_ascii_case(hash)
                {
                    staging.file.sync_all().map_err(|e| e.to_string())?;
                    if self.cancelled() {
                        return Err(CANCELLED.into());
                    }
                    staging.publish(final_path)?;
                    let path = final_path.to_string_lossy().to_string();
                    self.report_done(
                        &path,
                        size,
                        format!("Recovered complete GGUF: {}", self.filename),
                    );
                    return Ok(Recovered::Complete(path));
                }
                let path = staging.path.clone();
                drop(staging);
                fs::remove_file(path).map_err(|e| e.to_string())?;
                staging = GgufStaging::open(final_path, identity)?;
                hasher = Sha256::new();
                downloaded = 0;
            }
        }
        if downloaded > 0 {
            self.report(
                "starting",
                format!("Recovered {downloaded} bytes from a previous session"),
                downloaded,
                expected_size,
                expected_size.map(|size| percent_f64(downloaded, size)),
            );
        }
        Ok(Recovered::Partial(Partial {
            staging,
            hasher,
            downloaded,
        }))
    }

    /// Check only the remaining bytes on the destination filesystem.
    fn check_disk_space(&self, dest_dir: &std::path::Path, downloaded: u64) -> Result<(), String> {
        let Some(required) = self
            .expected_size
            .map(|size| size.saturating_sub(downloaded))
        else {
            return Ok(());
        };
        let target = fs::canonicalize(dest_dir)
            .map_err(|e| format!("Error resolving model directory: {e}"))?;
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let Some(disk) = disks
            .list()
            .iter()
            .filter(|disk| target.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().components().count())
        else {
            return Ok(());
        };
        let available = disk.available_space();
        if available < required {
            return Err(self.fail(
                format!(
                    "Insufficient disk space for {}: need {} bytes, available {} bytes",
                    self.filename, required, available
                ),
                downloaded,
                self.expected_size,
            ));
        }
        Ok(())
    }

    /// Opens the HTTP response (resuming a partial file when there is one) and sets up the
    /// transfer state.
    async fn start_transfer(
        &self,
        client: &reqwest::Client,
        mut partial: Partial,
    ) -> Result<Transfer, String> {
        // Retry only transient failures before consuming the body. Never retry a partial
        // transfer here: that requires an explicit range/resume protocol.
        let resp = if partial.downloaded > 0 {
            self.resume_response(client, &mut partial).await?
        } else {
            self.fresh_response(client).await?
        };
        let total = self.expected_size.or(resp.content_length());
        let downloaded = partial.downloaded;
        Ok(Transfer {
            partial,
            total,
            stream: Some(Box::pin(resp.bytes_stream())),
            initial_downloaded: downloaded,
            last_reported_bytes: downloaded,
            last_reported_at: Instant::now(),
            started_at: Instant::now(),
            resume_attempts: 0,
        })
    }

    async fn resume_response(
        &self,
        client: &reqwest::Client,
        partial: &mut Partial,
    ) -> Result<reqwest::Response, String> {
        let size = self.expected_size.ok_or("Missing GGUF partial size")?;
        let (response, restart) = resume_gguf_response(
            client,
            &self.url,
            partial.downloaded,
            size,
            self.cancel,
            true,
        )
        .await?;
        if restart {
            if self.cancelled() {
                return Err(CANCELLED.into());
            }
            partial
                .staging
                .file
                .set_len(0)
                .map_err(|e| format!("Cannot reset GGUF partial: {e}"))?;
            partial
                .staging
                .file
                .seek(SeekFrom::Start(0))
                .map_err(|e| e.to_string())?;
            partial.downloaded = 0;
            partial.hasher = Sha256::new();
            self.report(
                "starting",
                "Server does not support resumption; restarting GGUF download".into(),
                0,
                Some(size),
                Some(0.0),
            );
        }
        Ok(response)
    }

    async fn fresh_response(&self, client: &reqwest::Client) -> Result<reqwest::Response, String> {
        let mut attempt = 1u32;
        let response = loop {
            let response = tokio::select! {
                response = client.get(self.url.clone()).header(reqwest::header::ACCEPT_ENCODING, "identity").send() => response,
                _ = wait_for_download_cancel(self.cancel) => {
                    return Err(CANCELLED.into());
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
            self.report(
                "starting",
                format!("Retrying Hugging Face request ({}/3)...", attempt + 1),
                0,
                self.expected_size,
                Some(0.0),
            );
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                _ = wait_for_download_cancel(self.cancel) => {
                    return Err(CANCELLED.into());
                }
            }
            attempt += 1;
        };
        let resp = match response {
            Ok(r) => r.error_for_status().map_err(|e| {
                self.fail(format!("Hugging Face returned an HTTP error: {e}"), 0, None)
            })?,
            Err(e) => {
                return Err(self.fail(format!("Could not download the model: {e}"), 0, None));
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
        if let (Some(expected), Some(actual)) = (self.expected_size, resp.content_length()) {
            if expected != actual {
                return Err("GGUF response length differs from repository metadata".into());
            }
        }
        Ok(resp)
    }

    /// Writes the body to the staging file until the stream ends, honouring pause and cancel.
    async fn stream_to_disk(
        &self,
        client: &reqwest::Client,
        t: &mut Transfer,
    ) -> Result<(), String> {
        loop {
            if self.pause.load(Ordering::SeqCst) {
                self.wait_while_paused(client, t).await?;
                continue;
            }
            let Some(active) = t.stream.as_mut() else {
                return Err("Download stream is unavailable".into());
            };
            let chunk = tokio::select! {
                chunk = active.next() => chunk,
                _ = wait_for_download_cancel(self.cancel) => {
                    return Err(self.report_cancelled(t.partial.downloaded, t.total));
                }
                // Pause requested while waiting for data: handled at the top of the loop.
                _ = wait_for_download_pause(self.pause) => continue,
            };
            if self.cancelled() {
                self.report(
                    "cancelled",
                    format!("Download cancelled: {}", self.filename),
                    t.partial.downloaded,
                    t.total,
                    None,
                );
                return Err(CANCELLED.to_string());
            }

            // Resume only verified, immutable LFS objects with known lengths.
            if chunk.as_ref().is_none_or(|result| result.is_err())
                && self.reopen_after_interruption(client, t).await?
            {
                continue;
            }
            let bytes = match chunk {
                None => break,
                Some(Ok(b)) => b,
                Some(Err(e)) => {
                    return Err(self.fail(
                        format!("Error reading the model download: {e}"),
                        t.partial.downloaded,
                        t.total,
                    ));
                }
            };
            self.write_chunk(t, &bytes)?;
            self.report_progress(t);
        }
        Ok(())
    }

    /// Pause handling: the partial file is the checkpoint, and a verified object releases its
    /// connection while waiting.
    async fn wait_while_paused(
        &self,
        client: &reqwest::Client,
        t: &mut Transfer,
    ) -> Result<(), String> {
        let downloaded = t.partial.downloaded;
        // Flush it so a pause survives an app exit.
        let _ = t.partial.staging.file.sync_data();
        // A verified, immutable object can be re-requested with Range, so release the
        // connection instead of leaving a socket idle for minutes. Otherwise keep it.
        let reopen = matches!((self.expected_size, self.expected_hash),
            (Some(size), Some(_)) if downloaded > 0 && downloaded < size);
        if reopen {
            t.stream = None;
        }
        self.report(
            "paused",
            format!("Download paused: {}", self.filename),
            downloaded,
            t.total,
            t.percent(),
        );
        while self.pause.load(Ordering::SeqCst) && !self.cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        if self.cancelled() {
            return Err(self.report_cancelled(downloaded, t.total));
        }
        if t.stream.is_none() {
            let size = self.expected_size.ok_or("Missing GGUF size to resume")?;
            let (response, _) =
                resume_gguf_response(client, &self.url, downloaded, size, self.cancel, false)
                    .await?;
            t.stream = Some(Box::pin(response.bytes_stream()));
        }
        // Speed must not average in the time spent paused.
        t.initial_downloaded = downloaded;
        t.started_at = Instant::now();
        t.last_reported_bytes = downloaded;
        t.last_reported_at = Instant::now();
        self.report(
            "downloading",
            format!("Resuming download: {}", self.filename),
            downloaded,
            t.total,
            t.percent(),
        );
        Ok(())
    }

    /// After a dropped connection, re-requests the remaining range (twice at most).
    /// True when the stream was reopened.
    async fn reopen_after_interruption(
        &self,
        client: &reqwest::Client,
        t: &mut Transfer,
    ) -> Result<bool, String> {
        let downloaded = t.partial.downloaded;
        let (Some(size), Some(_)) = (self.expected_size, self.expected_hash) else {
            return Ok(false);
        };
        if !(downloaded > 0 && downloaded < size && t.resume_attempts < 2) {
            return Ok(false);
        }
        t.resume_attempts += 1;
        let attempts = t.resume_attempts;
        self.report(
            "downloading",
            format!("Resuming GGUF transfer ({attempts}/2)..."),
            downloaded,
            Some(size),
            Some(percent_f64(downloaded, size)),
        );
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(attempts as u64)) => {},
            _ = wait_for_download_cancel(self.cancel) => return Err(CANCELLED.into()),
        }
        let (response, _) =
            resume_gguf_response(client, &self.url, downloaded, size, self.cancel, false).await?;
        t.stream = Some(Box::pin(response.bytes_stream()));
        Ok(true)
    }

    fn write_chunk(&self, t: &mut Transfer, bytes: &Bytes) -> Result<(), String> {
        let downloaded = t.partial.downloaded;
        // Reject oversized responses before writing them to disk.
        if t.total
            .is_some_and(|limit| downloaded.saturating_add(bytes.len() as u64) > limit)
        {
            return Err(self.fail(
                format!("GGUF response exceeds expected size for {}", self.filename),
                downloaded,
                t.total,
            ));
        }
        if let Err(e) = t.partial.staging.file.write_all(bytes) {
            return Err(self.fail(
                format!("Could not write the model to disk: {e}"),
                downloaded,
                t.total,
            ));
        }
        t.partial.hasher.update(bytes);
        t.partial.downloaded += bytes.len() as u64;
        Ok(())
    }

    fn report_progress(&self, t: &mut Transfer) {
        let downloaded = t.partial.downloaded;
        let total = t.total;
        let elapsed_since_report = t.last_reported_at.elapsed().as_millis();
        if downloaded - t.last_reported_bytes < 512 * 1024
            && elapsed_since_report < 350
            && total != Some(downloaded)
        {
            return;
        }
        t.last_reported_bytes = downloaded;
        t.last_reported_at = Instant::now();
        let pct = total.map(|t| {
            if t > 0 {
                (downloaded as f32 / t as f32) * 100.0
            } else {
                0.0
            }
        });
        let total_secs = t.started_at.elapsed().as_secs_f64().max(0.05);
        let speed_bps =
            Some((downloaded.saturating_sub(t.initial_downloaded) as f64 / total_secs) as u64);
        (self.on_progress)(ModelDownloadEvent {
            downloaded_bytes: downloaded,
            total_bytes: total,
            percent: pct,
            speed_bps,
            ..self.event(
                "downloading",
                format!(
                    "Downloading {}: {:.1} MB{}",
                    self.filename,
                    downloaded as f64 / (1024.0 * 1024.0),
                    total
                        .map(|t| format!(" / {:.1} MB", t as f64 / (1024.0 * 1024.0)))
                        .unwrap_or_default()
                ),
            )
        });
    }

    /// Verifies the completed file and moves it into place.
    fn finalize(&self, t: Transfer, final_path: &std::path::Path) -> Result<String, String> {
        let Transfer { partial, total, .. } = t;
        let Partial {
            staging,
            hasher,
            downloaded,
        } = partial;
        if self.cancelled() || downloaded == 0 || total.is_some_and(|size| size != downloaded) {
            let cancelled = self.cancelled();
            let message = if cancelled {
                CANCELLED
            } else {
                "Incomplete GGUF download"
            };
            self.report(
                if cancelled { "cancelled" } else { "error" },
                message.into(),
                downloaded,
                total,
                None,
            );
            return Err(message.into());
        }
        if let Some(expected) = self.expected_hash {
            let actual = format!("{:x}", hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                let path = staging.path.clone();
                let persistent = staging.temporary.is_none();
                drop(staging);
                if persistent {
                    fs::remove_file(path)
                        .map_err(|e| format!("Cannot remove invalid GGUF partial: {e}"))?;
                }
                return Err(self.fail(
                    format!("SHA-256 mismatch for {}", self.filename),
                    downloaded,
                    total,
                ));
            }
        }
        staging
            .file
            .sync_all()
            .map_err(|e| format!("Error syncing GGUF: {e}"))?;
        if self.cancelled() {
            return Err(CANCELLED.into());
        }
        staging
            .publish(final_path)
            .map_err(|e| format!("Error finalising the GGUF file: {e}"))?;

        let final_str = final_path.to_string_lossy().to_string();
        (self.on_progress)(ModelDownloadEvent {
            downloaded_bytes: downloaded,
            total_bytes: total.or(Some(downloaded)),
            percent: Some(100.0),
            saved_path: Some(final_str.clone()),
            ..self.event("done", format!("Model downloaded to {final_str}"))
        });
        Ok(final_str)
    }
}

enum Recovered {
    Complete(String),
    Partial(Partial),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_requires_exactly_64_hex_digits() {
        assert!(is_sha256_hex(&"a".repeat(64)));
        assert!(is_sha256_hex(&"0123456789abcdefABCDEF".repeat(3)[..64]));
        assert!(!is_sha256_hex(&"a".repeat(63)));
        assert!(!is_sha256_hex(&"a".repeat(65)));
        assert!(!is_sha256_hex(&format!("{}g", "a".repeat(63))));
        assert!(!is_sha256_hex(""));
    }

    #[test]
    fn progress_percentage_is_proportional() {
        assert_eq!(percent_f64(0, 200), 0.0);
        assert_eq!(percent_f64(50, 200), 25.0);
        assert_eq!(percent_f64(200, 200), 100.0);
    }
}
