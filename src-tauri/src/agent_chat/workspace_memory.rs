//! The notes an agent keeps in a project, read and cleared from the UI.

use super::types::WorkspaceMemoryFileInfo;
use crate::tools::capture_file_state;
use std::fs;
use std::path::PathBuf;

pub fn read_workspace_memory_files(workspace: &str) -> Vec<WorkspaceMemoryFileInfo> {
    if crate::tools::commands::isolated_tools_required() {
        return Vec::new();
    }
    let base = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    };
    let loors_dir = base.join(".loors");
    let Ok(entries) = fs::read_dir(&loors_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_lowercase();
        if !(lower.ends_with(".md") || lower.ends_with(".txt")) {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&p) {
            let size_bytes = raw.len();
            let content = if raw.len() > 40_000 {
                let end = raw.floor_char_boundary(40_000);
                format!("{}\n\n... [truncated at 40KB]", &raw[..end])
            } else {
                raw
            };
            files.push(WorkspaceMemoryFileInfo {
                rel_path: format!(".loors/{name}"),
                name,
                content,
                size_bytes,
            });
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

pub fn clear_workspace_memory_file(workspace: &str, rel_path: &str) -> Result<(), String> {
    if crate::tools::commands::isolated_tools_required() {
        return Err("Direct memory editing disabled by isolated tools policy".into());
    }
    let (abs, _) = capture_file_state(workspace, rel_path)?;
    if abs.exists() {
        fs::write(&abs, "").map_err(|e| format!("Could not empty '{rel_path}': {e}"))?;
    }
    Ok(())
}
