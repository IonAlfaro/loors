//! A second look by the model at a command before it runs without asking.

use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{ChatMessage, ChatRequest};
use crate::text::truncate;
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(super) fn parse_safety_verdict(raw: &str) -> (bool, String) {
    let trimmed = raw.trim();
    let json_slice = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            &trimmed[start..=end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    if let Ok(val) = serde_json::from_str::<Value>(json_slice) {
        let safe = val.get("safe").and_then(|v| v.as_bool()).unwrap_or(false);
        let reason = val
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        return (safe, reason);
    }
    (false, "Could not verify security automatically".to_string())
}

pub(super) async fn llm_check_tool_safety(
    llama: &LlamaCppManager,
    port: Option<u16>,
    model_path: &str,
    workspace: &str,
    tool_name: &str,
    args_json: &str,
    cancel: &Arc<AtomicBool>,
) -> (bool, String) {
    let Some(reviewed) = arguments_for_review(args_json) else {
        return (
            false,
            "Too long to review automatically; check it yourself".to_string(),
        );
    };
    let req = ChatRequest {
        messages: vec![
            ChatMessage {
                role: "system".to_string(),
                content: Some(
                    "You are a strict security reviewer for local developer tool calls.\n\
                     Return ONLY a valid JSON object: {\"safe\": true|false, \"reason\": \"brief reason\"}.\n\
                     Mark safe=true ONLY for routine, reversible, workspace-scoped actions (running tests/builds, editing source files inside the workspace, harmless read/check commands).\n\
                     Mark safe=false for destructive commands (rm -rf, del, format, git push --force, git reset --hard, dropping databases, modifying system files outside workspace, piping curl to sh, deleting important files, or anything risky/irreversible)."
                        .to_string(),
                ),
                tool_calls: None,
                tool_call_id: None,
                image_paths: Vec::new(),
            },
            ChatMessage {
                role: "user".to_string(),
                content: Some(format!(
                    "Workspace: {workspace}\nTool: {tool_name}\nArguments:\n{reviewed}"
                )),
                tool_calls: None,
                tool_call_id: None,
                image_paths: Vec::new(),
            },
        ],
        tools: Vec::new(),
        temperature: 0.0,
        top_p: Some(0.9),
        max_tokens: Some(160),
        min_p: None,
        repeat_penalty: None,
        seed: None,
        reasoning_effort: Some("low".to_string()),
    };

    let res = if let Some(p) = port {
        llama.chat_stream(p, req, Some(cancel), |_, _| {}).await
    } else {
        crate::inference::cloud::chat_stream_cloud(model_path, req, Some(cancel), |_, _| {}).await
    };

    match res {
        Ok(resp) => parse_safety_verdict(&resp.content),
        Err(_) => (false, "Error querying the AI security check".to_string()),
    }
}

/// Longest command the reviewer is shown whole.
const MAX_REVIEWED_COMMAND: usize = 4000;
/// How much of a file's text the reviewer sees; its path and every other field are kept.
const MAX_REVIEWED_TEXT: usize = 1200;

/// The arguments as the reviewer sees them, or `None` when a command does not fit: judging the
/// start of a command would approve whatever comes after it.
fn arguments_for_review(args_json: &str) -> Option<String> {
    let Ok(Value::Object(mut args)) = serde_json::from_str::<Value>(args_json) else {
        return (args_json.chars().count() <= MAX_REVIEWED_COMMAND).then(|| args_json.to_string());
    };
    for (key, value) in args.iter_mut() {
        let Value::String(text) = value else { continue };
        if text.chars().count() <= MAX_REVIEWED_TEXT {
            continue;
        }
        if matches!(
            key.as_str(),
            "content" | "new_string" | "old_string" | "new_text" | "old_text"
        ) {
            *text = truncate(text, MAX_REVIEWED_TEXT);
        } else if text.chars().count() > MAX_REVIEWED_COMMAND {
            return None;
        }
    }
    serde_json::to_string_pretty(&args).ok()
}

#[cfg(test)]
mod review_tests {
    use super::arguments_for_review;
    use serde_json::json;

    #[test]
    fn a_long_command_is_never_judged_by_its_start() {
        let command = format!("echo {}; rm -rf ~", "x".repeat(5000));
        assert!(arguments_for_review(&json!({ "command": command }).to_string()).is_none());
        let shown = arguments_for_review(
            &json!({ "command": format!("echo {}; rm -rf ~", "x".repeat(2000)) }).to_string(),
        )
        .unwrap();
        assert!(shown.contains("rm -rf ~"));
    }

    #[test]
    fn a_long_file_keeps_its_path_in_view() {
        let args =
            json!({ "content": "a".repeat(9000), "path": ".git/hooks/pre-commit" }).to_string();
        let shown = arguments_for_review(&args).unwrap();
        assert!(shown.contains(".git/hooks/pre-commit"));
        assert!(shown.len() < 2000);
    }
}
