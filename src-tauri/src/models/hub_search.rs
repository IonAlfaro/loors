//! Finding models and their files on Hugging Face.

use super::download_transfer::{
    download_single_gguf, hf_download_url, persistent_partial_path, prepare_model_destination,
    wait_for_download_cancel, ModelFileRequest,
};
use super::downloads::{
    hf_destination, is_hf_chat_candidate, lock_model_operations, lock_model_transfer,
    lock_model_use, HfApiModel, HfGgufFile, HfModelRepo, HfTreeEntry, ModelDownloadEvent,
    TransferReservation,
};
use super::pending_downloads::PendingDownloads;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The address of the next page, from the `Link` header of a page.
fn next_page_link(response: &reqwest::Response) -> Option<String> {
    response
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
        })
}

/// Resolves the address of the next page; only the same path of Hugging Face is followed.
fn follow_page_link(
    current: &reqwest::Url,
    next: &str,
    expected_path: &str,
) -> Result<reqwest::Url, String> {
    let candidate = current
        .join(next)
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
    Ok(candidate)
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
        let next = next_page_link(&response);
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
        url = follow_page_link(&url, &next, "/api/models")?;
    }
    Ok(results)
}

#[derive(Deserialize)]
pub(super) struct HfRevision {
    pub(super) sha: String,
}

pub(super) async fn resolve_hf_revision(repo_id: &str) -> Result<String, String> {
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

pub(super) async fn list_hf_raw_gguf_files(
    repo_id: &str,
    revision: &str,
) -> Result<Vec<HfGgufFile>, String> {
    let client = reqwest::Client::builder()
        .user_agent("loors-studio/0.1")
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {e}"))?;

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
            .map_err(|e| format!("Error listing files of '{repo_id}': {e}"))?
            .error_for_status()
            .map_err(|e| format!("Error HTTP listando '{repo_id}': {e}"))?;
        let next = next_page_link(&response);
        let page: Vec<HfTreeEntry> = response
            .json()
            .await
            .map_err(|e| format!("Error parsing file tree: {e}"))?;
        entries.extend(page);
        let Some(next) = next else {
            break;
        };
        url = follow_page_link(&url, &next, &expected_path)?;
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
pub(super) fn has_numeric_shard_suffix(name: &str) -> bool {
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

/// Lowercase words of a GGUF file name, without folders or extension.
fn gguf_name_words(filename: &str) -> Vec<String> {
    let name = filename
        .rsplit('/')
        .next()
        .unwrap_or(filename)
        .to_ascii_lowercase();
    name.strip_suffix(".gguf")
        .unwrap_or(&name)
        .split(['-', '_', '.'])
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The model a projector's name says it is for: `mmproj-Qwen2.5-VL-7B-f16.gguf` gives
/// `qwen2-5-vl-7b`. Empty for a generic name such as `mmproj-model-f16.gguf`.
fn projector_subject(filename: &str) -> String {
    let mut words = gguf_name_words(filename);
    match words.as_slice() {
        [.., last] if matches!(last.as_str(), "f16" | "bf16" | "fp16" | "f32" | "fp32") => {
            words.pop();
        }
        [.., bits, zero] if bits.starts_with('q') && zero == "0" => {
            words.truncate(words.len() - 2);
        }
        _ => {}
    }
    words.retain(|word| word != "mmproj" && word != "model");
    words.join("-")
}

/// Whether a projector's name allows it for this model: it names the model, or none at all.
fn projector_fits(projector: &str, model: &str) -> bool {
    let subject = projector_subject(projector);
    let model = format!("-{}-", gguf_name_words(model).join("-"));
    subject.is_empty() || model.contains(&format!("-{subject}-"))
}

/// Order of preference among the projectors for one model: those that fit its name, and of
/// several precisions the most compact that keeps quality.
pub(crate) fn projector_rank(projector: &str, model: &str) -> (bool, bool, bool, String) {
    let name = projector
        .rsplit('/')
        .next()
        .unwrap_or(projector)
        .to_ascii_lowercase();
    (
        !projector_fits(&name, model),
        !name.contains("f16") || name.contains("bf16"),
        !name.contains("bf16"),
        name,
    )
}

/// The projectors of a repository that serve one of its models, best first. They are looked for
/// where loading looks: the model's folder, or the one above. When the repository has projectors
/// for several models and none names this one, there is no telling: a wrong one would keep the
/// model from loading.
pub(super) fn projectors_for<'a>(files: &'a [HfGgufFile], model: &str) -> Vec<&'a HfGgufFile> {
    let folder_of = |name: &str| name.rsplit_once('/').map(|(dir, _)| dir.to_owned());
    let folder = folder_of(model);
    let mut folders = vec![folder.clone()];
    if let Some(folder) = folder {
        folders.push(folder_of(&folder));
    }
    for folder in folders {
        let mut found: Vec<_> = files
            .iter()
            .filter(|file| {
                file.size_bytes > 0
                    && is_gguf_projector(&file.filename)
                    && !has_numeric_shard_suffix(&file.filename)
                    && folder_of(&file.filename) == folder
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        if found.iter().any(|f| projector_fits(&f.filename, model)) {
            found.retain(|f| projector_fits(&f.filename, model));
        } else {
            let subject = projector_subject(&found[0].filename);
            if found
                .iter()
                .any(|f| projector_subject(&f.filename) != subject)
            {
                return Vec::new();
            }
        }
        found.sort_by_key(|file| projector_rank(&file.filename, model));
        return found;
    }
    Vec::new()
}

// Prefer actual GGUF metadata; filename heuristics are only a fallback.
pub(crate) fn is_local_gguf_projector(filename: &str, architecture: Option<&str>) -> bool {
    architecture.map_or_else(
        || is_gguf_projector(filename),
        |arch| arch.eq_ignore_ascii_case("clip"),
    )
}

pub(super) fn complete_gguf_groups(files: Vec<HfGgufFile>) -> Vec<Vec<HfGgufFile>> {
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

/// Before the first byte, not after filling the disk with the first files of a model that does
/// not fit whole. What is already here does not count.
fn check_group_space(first_shard: &std::path::Path, group: &[HfGgufFile]) -> Result<(), String> {
    let folder = first_shard.parent().ok_or("Invalid GGUF destination")?;
    let size_of = |path: &std::path::Path| fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let required: u64 = group
        .iter()
        .map(|part| {
            let name = part.filename.rsplit('/').next().unwrap_or(&part.filename);
            let destination = folder.join(name);
            let here = if size_of(&destination) == part.size_bytes {
                part.size_bytes
            } else {
                part.sha256.as_deref().map_or(0, |hash| {
                    size_of(&persistent_partial_path(&destination, hash))
                })
            };
            part.size_bytes.saturating_sub(here)
        })
        .sum();
    match super::gguf_download::available_space(folder)? {
        Some(available) if available < required => Err(format!(
            "Insufficient disk space for this model: need {required} bytes, available {available} bytes"
        )),
        _ => Ok(()),
    }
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
    let _operation = crate::models::MODEL_FILE_OPERATIONS
        .try_read()
        .map_err(|_| {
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
        _ = wait_for_download_cancel(&cancel) => Err("Download cancelled by the user.".into()),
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
        PendingDownloads::open().note_files(repo_id, filename, group.iter());
        let total: u64 = group.iter().map(|f| f.size_bytes).sum();
        let mut completed = 0u64;
        let mut first_path = None;
        // Hold this model's use lock across every shard so it cannot be deleted
        // between shards and left half-downloaded. Other models stay unaffected.
        let first_shard = prepare_model_destination(repo_id, &revision, &group[0].filename)?;
        let _group_model_use = lock_model_use(&first_shard, true)?;
        check_group_space(&first_shard, &group)?;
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
                    message: "Download cancelled by the user.".into(),
                });
                return Err("Download cancelled by the user.".into());
            }
            let path = download_single_gguf(
                ModelFileRequest {
                    repo_id,
                    revision: &revision,
                    filename: &part.filename,
                    expected_size: Some(part.size_bytes),
                    expected_hash: part.sha256.as_deref(),
                    model_lock_held: true,
                },
                cancel.clone(),
                pause.clone(),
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
            message: format!("Model downloaded to {path}"),
        });
        return Ok(path);
    }
    let file = files
        .iter()
        .find(|f| f.filename == filename && f.size_bytes > 0)
        .ok_or_else(|| "Non-empty GGUF file not found in pinned revision".to_string())?;
    PendingDownloads::open().note_files(repo_id, filename, std::iter::once(file));
    download_single_gguf(
        ModelFileRequest {
            repo_id,
            revision: &revision,
            filename,
            expected_size: Some(file.size_bytes),
            expected_hash: file.sha256.as_deref(),
            model_lock_held: false,
        },
        cancel,
        pause,
        on_progress,
    )
    .await
}
