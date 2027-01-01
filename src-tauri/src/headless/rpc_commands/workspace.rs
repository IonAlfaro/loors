//! Files of the workspace and the shared browser.

use crate::engine::capture_git_diff;
use crate::headless::rpc::get_str;
use crate::headless::HeadlessState;
use crate::tools::{browser_interact, BrowserInteractRequest};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) async fn dispatch(
    _state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "read_workspace_pdf" => {
            let workspace = get_str(args, &["workspace"]);
            let path = get_str(args, &["path"]);
            Ok(json!(crate::workspace_files::read_workspace_pdf(workspace, path).await?))
        }
        "save_edited_pdf" => {
            let workspace = get_str(args, &["workspace"]);
            let name = get_str(args, &["name"]);
            let data = get_str(args, &["base64Data", "base64_data"]);
            Ok(json!(crate::workspace_files::save_edited_pdf(workspace, name, data).await?))
        }
        "get_workspace_diff" => {
            let workspace = get_str(args, &["workspace"]);
            Ok(json!(capture_git_diff(&workspace).await))
        }
        "find_workspace_files" => {
            let workspace = get_str(args, &["workspace"]);
            let query = get_str(args, &["query"]);
            Ok(json!(crate::workspace_files::find_workspace_files(workspace, query).await?))
        }
        "read_workspace_file_preview" => {
            let workspace = get_str(args, &["workspace"]);
            let rel_path = get_str(args, &["relPath", "rel_path"]);
            Ok(json!(
                crate::workspace_files::read_workspace_file_preview(workspace, rel_path).await?
            ))
        }
        "read_generated_document" => {
            let session_id = get_str(args, &["sessionId", "session_id"]);
            let message_id = get_str(args, &["messageId", "message_id"]);
            let call_id = get_str(args, &["callId", "call_id"]);
            Ok(json!(
                crate::workspace_files::read_generated_document(session_id, message_id, call_id).await?
            ))
        }
        "read_screenshot_base64" => {
            let path = get_str(args, &["path"]);
            Ok(json!(crate::workspace_files::read_screenshot_base64_blocking(path)?))
        }
        "browser_interact" => {
            let req: BrowserInteractRequest = serde_json::from_value(
                args.get("request").cloned().unwrap_or_else(|| args.clone()),
            )
            .map_err(|e| format!("Invalid browser request: {e}"))?;
            Ok(json!(browser_interact(req).await?))
        }
        "pick_folder" | "pick_files" => {
            Err("Native OS file dialogs are only available in Desktop mode; enter the server path directly.".to_string())
        }
        "stage_uploaded_file" => {
            use base64::Engine as _;
            let name = get_str(args, &["name", "filename"]);
            let bytes = if let Some(raw_bytes) = args.get("bytes") {
                serde_json::from_value::<Vec<u8>>(raw_bytes.clone())
                    .map_err(|_| "Invalid byte array upload".to_string())?
            } else {
                let encoded = get_str(args, &["base64Data", "base64_data"]);
                if encoded.len() > 24 * 1024 * 1024 {
                    return Err("Upload exceeds size limit".into());
                }
                base64::engine::general_purpose::STANDARD
                    .decode(&encoded)
                    .map_err(|_| "Invalid base64 upload")?
            };
            let staged = tokio::task::spawn_blocking(move || {
                crate::workspace_files::stage_uploaded_file_blocking(name, bytes)
            })
            .await
            .map_err(|e| format!("stage_uploaded_file worker failed: {e}"))??;
            Ok(json!(staged))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
