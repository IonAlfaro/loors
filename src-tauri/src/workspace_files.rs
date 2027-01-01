//! The files the interface shows or receives: a project's files, generated documents, screenshots
//! and attachments. The app and the web panel both come here.

use crate::{agent_chat, tools};
use std::fs;
use std::path::Path;

pub(crate) async fn find_workspace_files(
    workspace: String,
    query: String,
) -> Result<Vec<String>, String> {
    // The Files panel has its own scan: the agent's `find_files` tool stops after 100 matches
    // and walks folders in disk order, so one big subfolder could hide the rest of the project.
    tokio::task::spawn_blocking(move || tools::scan_project_files(&workspace, &query))
        .await
        .map_err(|_| "The file scan failed.".to_string())?
}

pub(crate) async fn read_workspace_file_preview(
    workspace: String,
    rel_path: String,
) -> Result<String, String> {
    let out = tools::execute_tool_cancellable(
        &workspace,
        "read_file",
        &serde_json::json!({ "path": rel_path, "start_line": 1, "end_line": 300 }),
        None,
    )
    .await;
    Ok(out)
}

pub(crate) async fn read_workspace_pdf(workspace: String, path: String) -> Result<String, String> {
    use base64::Engine as _;
    use tokio::io::AsyncReadExt;
    if workspace.trim().is_empty() || workspace.trim() == "." {
        return Err("Choose a workspace first.".into());
    }
    let resolved = tools::resolve_safe_path(&workspace, &path)?;
    if resolved
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("pdf"))
    {
        return Err("The selected file is not a PDF.".into());
    }
    let file = tokio::fs::File::open(resolved)
        .await
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    if bytes.len() > 32 * 1024 * 1024 || !bytes.starts_with(b"%PDF-") {
        return Err("Invalid PDF or file exceeds 32 MiB.".into());
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Saves an edited PDF as a new workspace file, preserving the original.
pub(crate) async fn save_edited_pdf(
    workspace: String,
    name: String,
    base64_data: String,
) -> Result<String, String> {
    use base64::Engine as _;
    use tokio::io::AsyncWriteExt;
    if workspace.trim().is_empty()
        || workspace.trim() == "."
        || base64_data.len() > 44 * 1024 * 1024
    {
        return Err("Invalid workspace or PDF size.".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data)
        .map_err(|_| "Invalid PDF encoding.")?;
    if !bytes.starts_with(b"%PDF-") || bytes.len() > 32 * 1024 * 1024 {
        return Err("Invalid PDF or file exceeds 32 MiB.".into());
    }
    let stem: String = Path::new(&name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .take(80)
        .collect();
    let stem = if stem.is_empty() { "document" } else { &stem };
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let relative = format!("{stem}.edited-{timestamp}.pdf");
    let path = tools::resolve_safe_path(&workspace, &relative)?;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes).await.map_err(|e| e.to_string())?;
    Ok(relative)
}

pub(crate) async fn read_generated_document(
    session_id: String,
    message_id: String,
    call_id: String,
) -> Result<String, String> {
    use base64::Engine as _;

    let session = tokio::task::spawn_blocking(move || {
        agent_chat::load_session_in(&agent_chat::sessions_dir(), &session_id)
    })
    .await
    .map_err(|_| "Session loading worker failed".to_string())??;
    let call = session
        .messages
        .iter()
        .find(|message| message.id == message_id)
        .and_then(|message| message.tool_calls.iter().find(|call| call.id == call_id))
        .filter(|call| {
            call.status == "success"
                && !call.undone
                && matches!(
                    call.name.as_str(),
                    "create_excel" | "create_csv" | "create_word" | "create_pdf"
                )
        })
        .ok_or("The generated document is not available.")?;
    let rel_path = call
        .file_path
        .as_deref()
        .ok_or("The document path is missing.")?;
    let path = tools::resolve_safe_path(&session.workspace, rel_path)?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|err| err.to_string())?;
    if !metadata.is_file() {
        return Err("The path is not a file.".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|err| err.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub(crate) fn read_screenshot_base64_blocking(path: String) -> Result<String, String> {
    use base64::Engine as _;
    use std::io::Read;
    const MAX_SCREENSHOT_BYTES: usize = 16 * 1024 * 1024;
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("Only screenshots inside .loors/ can be previewed.".to_string());
    }
    let p = Path::new(trimmed);
    if p.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Only screenshots inside .loors/ can be previewed.".to_string());
    }
    let is_img = p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
        ext.eq_ignore_ascii_case("png")
            || ext.eq_ignore_ascii_case("jpg")
            || ext.eq_ignore_ascii_case("jpeg")
            || ext.eq_ignore_ascii_case("webp")
    });
    if !is_img {
        return Err("Only screenshots inside .loors/ can be previewed.".to_string());
    }
    let meta = fs::symlink_metadata(p).map_err(|e| format!("Could not read the capture: {e}"))?;
    if !meta.is_file() {
        return Err("Only screenshots inside .loors/ can be previewed.".to_string());
    }
    let canonical = fs::canonicalize(p).map_err(|e| format!("Could not read the capture: {e}"))?;
    let in_loors_dir = canonical.parent().is_some_and(|parent| {
        parent.components().any(|c| {
            matches!(c, std::path::Component::Normal(seg) if seg.eq_ignore_ascii_case(".loors"))
        })
    });
    if !in_loors_dir {
        return Err("Only screenshots inside .loors/ can be previewed.".to_string());
    }
    let mut bytes = Vec::new();
    fs::File::open(&canonical)
        .map_err(|e| format!("Could not read the capture: {e}"))?
        .take(MAX_SCREENSHOT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read the capture: {e}"))?;
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err("Screenshot exceeds 16 MiB size limit".to_string());
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub(crate) fn stage_uploaded_file_blocking(name: String, bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("Upload exceeds 16 MiB size limit".into());
    }
    let uploads_dir = crate::paths::loors_data_dir().join("uploads");
    fs::create_dir_all(&uploads_dir)
        .map_err(|e| format!("Could not create the uploads folder: {e}"))?;
    let base_name = Path::new(name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment.bin");
    let safe: String = base_name
        .chars()
        .take(100)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dest = uploads_dir.join(format!("{stamp}_{safe}"));
    fs::write(&dest, bytes).map_err(|e| format!("Could not save the attached file: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_preview_requires_canonical_loors_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.png");
        let loors_dir = dir.path().join(".loors").join("shots");
        fs::create_dir_all(&loors_dir).unwrap();
        let inside = loors_dir.join("shot.png");
        fs::write(&outside, b"png-outside").unwrap();
        fs::write(&inside, b"png-inside").unwrap();

        assert!(read_screenshot_base64_blocking(inside.to_string_lossy().into_owned()).is_ok());
        assert!(read_screenshot_base64_blocking(outside.to_string_lossy().into_owned()).is_err());
        let traversal = loors_dir.join("..").join("..").join("outside.png");
        assert!(read_screenshot_base64_blocking(traversal.to_string_lossy().into_owned()).is_err());
    }
}
