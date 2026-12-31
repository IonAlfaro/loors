//! The model files on this computer: finding them, and what deleting one would remove.

use super::split_gguf_name;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct LocalModelFile {
    pub name: String,
    pub path: String,
    pub size_mb: u64,
    pub architecture: Option<String>,
    pub is_projector: bool,
}

// Downloads and deletions take this shared, so they run alongside each other (each model is
// protected by its own use lock). Clearing partial downloads takes it exclusively.
pub(crate) static MODEL_FILE_OPERATIONS: tokio::sync::RwLock<()> =
    tokio::sync::RwLock::const_new(());

fn local_model_roots() -> Vec<PathBuf> {
    vec![super::models_dir()]
}

pub(crate) fn scan_local_models_sync() -> Vec<LocalModelFile> {
    let candidate_roots = local_model_roots();

    let mut seen_roots = std::collections::HashSet::<String>::new();
    let mut seen_files = std::collections::HashSet::<String>::new();
    let mut found = Vec::new();

    for root in candidate_roots {
        if !root.exists() {
            continue;
        }
        let canon_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let root_key = normalize_path_key(&canon_root);
        if !seen_roots.insert(root_key) {
            continue;
        }
        collect_gguf(&canon_root, &mut found, &mut seen_files, 0);
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn strip_windows_verbatim_prefix(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        s
    }
}

fn normalize_path_key(p: &Path) -> String {
    let clean = strip_windows_verbatim_prefix(p);
    if cfg!(target_os = "windows") {
        clean.to_lowercase()
    } else {
        clean
    }
}

const MAX_LISTED_MODELS: usize = 1000;

fn collect_gguf(
    dir: &Path,
    out: &mut Vec<LocalModelFile>,
    seen_files: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if depth > 5 || out.len() >= MAX_LISTED_MODELS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_LISTED_MODELS {
            break;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            collect_gguf(&path, out, seen_files, depth + 1);
        } else if kind.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("gguf"))
                .unwrap_or(false)
        {
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let key = normalize_path_key(&canon);
            if !seen_files.insert(key) {
                continue;
            }
            let Some(filename) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if split_gguf_name(filename).is_some_and(|(_, index, _)| index != 1) {
                continue;
            }
            let Some(size_bytes) = super::gguf_weight_bytes(&path) else {
                continue;
            };
            let size_mb = size_bytes / (1024 * 1024);
            let name = canon
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("model.gguf")
                .to_string();
            let architecture = crate::inference::gguf_architecture(&path);
            let is_projector = super::is_local_gguf_projector(filename, architecture.as_deref());
            out.push(LocalModelFile {
                name,
                path: strip_windows_verbatim_prefix(&canon),
                size_mb,
                architecture,
                is_projector,
            });
        }
    }
}

pub(crate) fn local_model_delete_targets(path: &str) -> Result<Vec<PathBuf>, String> {
    let target = Path::new(path.trim());
    let is_gguf = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gguf"))
        .unwrap_or(false);
    if !is_gguf {
        return Err("Only local .gguf files can be deleted.".to_string());
    }
    if !target.exists() {
        return Err("The model file does not exist on disk.".to_string());
    }
    if !fs::symlink_metadata(target)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Refusing to delete non-regular GGUF file".into());
    }
    let canonical_target = fs::canonicalize(target).map_err(|e| e.to_string())?;
    let authorized = local_model_roots()
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| canonical_target.starts_with(&root));
    if !authorized {
        return Err("GGUF file is outside authorized model directories".into());
    }
    let target = canonical_target.as_path();
    let filename = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid GGUF filename")?;
    let mut targets = vec![target.to_path_buf()];
    if let Some((prefix, _, count)) = split_gguf_name(filename) {
        let parent = target.parent().ok_or("Invalid GGUF directory")?;
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("gguf");
        targets.clear();
        for index in 1..=count {
            let sibling = parent.join(format!("{prefix}-{index:05}-of-{count:05}.{ext}"));
            match fs::symlink_metadata(&sibling) {
                Ok(meta) if meta.is_file() => targets.push(sibling),
                Ok(_) => return Err("Refusing to delete non-regular GGUF shard".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Error inspecting GGUF shard: {e}")),
            }
        }
    } else if !fs::symlink_metadata(target)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Refusing to delete non-regular GGUF file".into());
    }
    Ok(targets)
}

// The selected directory lives outside the model directory so it remains discoverable
// when the user changes drives.
pub(crate) fn model_directory_config() -> PathBuf {
    crate::paths::loors_data_dir().join("model-directory.json")
}

pub fn get_model_directory() -> Result<String, String> {
    match fs::read(model_directory_config()) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("Invalid model directory: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(super::default_models_dir().to_string_lossy().into_owned())
        }
        Err(e) => Err(format!("Cannot read model directory: {e}")),
    }
}

pub fn set_model_directory(path: String) -> Result<String, String> {
    let _operation = MODEL_FILE_OPERATIONS
        .try_write()
        .map_err(|_| "Cannot change the model directory while model operations are active")?;
    let _filesystem = if super::models_dir().is_dir() {
        Some(super::lock_model_operations(true)?)
    } else {
        None
    };
    if path.trim().is_empty() {
        return Err("Model directory cannot be empty".into());
    }
    let root = PathBuf::from(path.trim());
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create model directory: {e}"))?;
    let root = fs::canonicalize(root).map_err(|e| format!("Cannot access model directory: {e}"))?;
    // Verify that downloads can actually be written to the selected directory.
    let _probe = tempfile::NamedTempFile::new_in(&root)
        .map_err(|e| format!("Cannot write to model directory: {e}"))?;
    let selected = strip_windows_verbatim_prefix(&root);
    let file = model_directory_config();
    let parent = file
        .parent()
        .ok_or("Invalid model directory configuration path")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut temp, &selected).map_err(|e| e.to_string())?;
    temp.persist(&file).map_err(|e| e.to_string())?;
    Ok(selected)
}
