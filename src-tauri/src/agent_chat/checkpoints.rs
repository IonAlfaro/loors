//! Undoing one tool call of a conversation, and noticing files an interrupted turn left half done.

use super::now_epoch_secs;
use super::session_storage::{load_session_in, save_session_in};
use super::types::{AgentChatMessage, AgentSession, AgentToolCallRecord};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) fn needs_interrupted_file_check(
    messages: &[AgentChatMessage],
    next: &AgentToolCallRecord,
) -> bool {
    if !matches!(
        next.name.as_str(),
        "edit_file" | "write_file" | "delete_file"
    ) {
        return false;
    }
    let path = |call: &AgentToolCallRecord| -> Option<PathBuf> {
        let args: Value = serde_json::from_str(&call.args_json).ok()?;
        Some(Path::new(args["path"].as_str()?).components().collect())
    };
    let Some(target) = path(next) else {
        return false;
    };
    for call in messages
        .iter()
        .rev()
        .flat_map(|message| message.tool_calls.iter().rev())
    {
        if path(call).as_ref() != Some(&target) {
            continue;
        }
        if call.name == "read_file" && call.status == "success" {
            return false;
        }
        if call.status == "uncertain"
            && matches!(
                call.name.as_str(),
                "edit_file" | "write_file" | "delete_file"
            )
        {
            return true;
        }
    }
    false
}

pub fn undo_tool_call_in_dir(
    dir: &Path,
    session_id: &str,
    message_id: &str,
    call_id: &str,
) -> Result<AgentSession, String> {
    let isolated = crate::tools::commands::isolated_tools_required();
    let mut session = load_session_in(dir, session_id)?;
    let ws = session.workspace.clone();
    let msg = session
        .messages
        .iter_mut()
        .find(|m| m.id == message_id)
        .ok_or_else(|| "Message not found.".to_string())?;
    let call = msg
        .tool_calls
        .iter_mut()
        .find(|c| c.id == call_id)
        .ok_or_else(|| "Tool call not found.".to_string())?;

    if call.undone {
        return Err("That change was already undone.".to_string());
    }
    let rel = call
        .file_path
        .as_deref()
        .ok_or_else(|| "This tool did not modify any file.".to_string())?;
    if call.status != "success"
        || !matches!(
            call.name.as_str(),
            "edit_file" | "write_file" | "delete_file"
        )
    {
        return Err("Only successful, verified text-file mutations can be undone".into());
    }
    let expected = call
        .undo_expected_state
        .as_deref()
        .ok_or("No verified post-mutation snapshot; undo is unavailable for this record")?;
    let previous = if call.file_existed {
        Some(
            call.previous_content
                .as_deref()
                .ok_or("Missing original snapshot")?,
        )
    } else {
        None
    };
    if isolated {
        let expected = expected
            .strip_prefix("isolated:")
            .ok_or("No verified isolated mutation receipt")?;
        match (call.name.as_str(), previous, expected) {
            ("write_file", None, hash) if hash.starts_with("sha256:") => {}
            ("edit_file", Some(_), hash) if hash.starts_with("sha256:") => {}
            ("delete_file", Some(_), "missing") => {}
            _ => return Err("Invalid isolated undo receipt".into()),
        }
        #[cfg(target_os = "linux")]
        crate::tools::undo_isolated_mutation(&ws, rel, expected, previous)?;
        #[cfg(not(target_os = "linux"))]
        return Err("Isolated undo is not supported on this platform".into());
    } else {
        if expected.starts_with("isolated:") {
            return Err("Enable the isolated tools policy to restore an isolated mutation".into());
        }
        crate::tools::restore_file_state(&ws, rel, expected, previous)?;
    }

    call.undone = true;
    session.updated_at = now_epoch_secs();
    save_session_in(dir, &mut session)?;
    Ok(session)
}
