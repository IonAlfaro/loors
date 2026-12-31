//! The library of saved workflows, a folder of `.loors.json` files.

use crate::paths::workflows_dir;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct SavedWorkflowEntry {
    pub name: String,
    pub path: String,
}

pub(crate) fn list_saved_workflows_blocking() -> Vec<SavedWorkflowEntry> {
    let dir = workflows_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if fname.ends_with(".loors.json") || fname.ends_with(".json") {
                let name = fname
                    .trim_end_matches(".loors.json")
                    .trim_end_matches(".json")
                    .to_string();
                list.push(SavedWorkflowEntry {
                    name,
                    path: path.to_string_lossy().to_string(),
                });
            }
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

pub(crate) fn save_workflow_to_library_blocking(
    name: String,
    content: String,
    create_only: Option<bool>,
) -> Result<String, String> {
    let dir = workflows_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create the workflows folder: {e}"))?;
    let safe_name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let final_name = if safe_name.trim_matches('-').is_empty() {
        "workflow".to_string()
    } else {
        safe_name
    };
    let path = dir.join(format!("{final_name}.loors.json"));
    write_library_workflow(&path, &content, create_only.unwrap_or(false))?;
    Ok(path.to_string_lossy().to_string())
}

fn write_library_workflow(
    path: &std::path::Path,
    content: &str,
    create_only: bool,
) -> Result<(), String> {
    if create_only {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("A workflow is already saved at «{}».", path.display())
                } else {
                    format!("Could not save the workflow: {e}")
                }
            })?;
        if let Err(error) = file.write_all(content.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(format!("Could not save the workflow: {error}"));
        }
    } else {
        crate::safe_write::replace_file(path, content.as_bytes())
            .map_err(|e| format!("Could not save the workflow: {e}"))?;
    }
    Ok(())
}

fn resolve_library_workflow_path_in(dir: &Path, path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("Invalid workflow library path".into());
    }
    let candidate = Path::new(trimmed);
    let meta = fs::symlink_metadata(candidate)
        .map_err(|e| format!("Could not access the workflow: {e}"))?;
    if !meta.is_file() {
        return Err("Workflow path must reference a regular file".into());
    }
    let root =
        fs::canonicalize(dir).map_err(|_| "Workflow library directory unavailable".to_string())?;
    let canonical =
        fs::canonicalize(candidate).map_err(|e| format!("Could not resolve the workflow: {e}"))?;
    if !canonical.starts_with(&root) {
        return Err("Workflow path is outside the saved workflow library".into());
    }
    let is_json = canonical
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if !is_json {
        return Err("Workflow library entries must have a .json extension".into());
    }
    Ok(canonical)
}

pub(crate) fn load_workflow_from_library_blocking(path: String) -> Result<String, String> {
    use std::io::Read;
    const MAX_WORKFLOW_BYTES: usize = 8 * 1024 * 1024;
    let target = resolve_library_workflow_path_in(&workflows_dir(), &path)?;
    let mut raw = String::new();
    fs::File::open(&target)
        .map_err(|e| format!("Could not read the workflow: {e}"))?
        .take(MAX_WORKFLOW_BYTES as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| format!("Could not read the workflow: {e}"))?;
    if raw.len() > MAX_WORKFLOW_BYTES {
        return Err("Workflow file exceeds 8 MiB limit".into());
    }
    Ok(raw)
}

pub(crate) fn delete_workflow_from_library_blocking(path: String) -> Result<(), String> {
    let p = Path::new(path.trim());
    match fs::symlink_metadata(p) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("Could not delete the workflow: {err}")),
        Ok(_) => {}
    }
    let target = resolve_library_workflow_path_in(&workflows_dir(), &path)?;
    fs::remove_file(&target).map_err(|e| format!("Could not delete the workflow: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_library_workflow_preserves_existing_file_on_collision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workflow.loors.json");
        write_library_workflow(&path, "original", true).unwrap();
        let error = write_library_workflow(&path, "replacement", true).unwrap_err();
        assert!(error.contains("already saved"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        write_library_workflow(&path, "update", false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "update");
    }

    #[test]
    fn library_workflow_path_rejects_traversal_outside_library() {
        let root = tempfile::tempdir().unwrap();
        let lib = root.path().join("workflows");
        let outside = root.path().join("secret.json");
        fs::create_dir_all(&lib).unwrap();
        let inside = lib.join("demo.loors.json");
        fs::write(&inside, "{}").unwrap();
        fs::write(&outside, "{}").unwrap();
        let not_json = lib.join("notes.txt");
        fs::write(&not_json, "hi").unwrap();

        assert!(resolve_library_workflow_path_in(&lib, inside.to_str().unwrap()).is_ok());
        assert!(resolve_library_workflow_path_in(&lib, outside.to_str().unwrap()).is_err());
        let escaped = lib.join("..").join("secret.json");
        assert!(resolve_library_workflow_path_in(&lib, escaped.to_str().unwrap()).is_err());
        assert!(resolve_library_workflow_path_in(&lib, not_json.to_str().unwrap()).is_err());
    }
}
