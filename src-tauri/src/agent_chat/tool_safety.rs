use super::*;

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
                    "Workspace: {workspace}\nTool: {tool_name}\nArguments:\n{}",
                    truncate_chars(args_json, 1200)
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
