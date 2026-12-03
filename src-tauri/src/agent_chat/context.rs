use super::{truncate_chars, AgentChatMessage};
use crate::engine::executor::{chat_prompt_tokens, local_tool_preview};
use crate::inference::ChatMessage;

/// Translate a measured token overrun back into the heuristic's units for
/// one stricter projection. Do not retry if the original estimate is unknown
/// or there is no smaller nonzero threshold.
pub(super) fn measured_compaction_threshold(estimated: usize, measured: u32, target: u32) -> Option<u32> {
    if estimated == 0 || target <= 1 || measured <= target { return None; }
    let scaled = (estimated as u128 * u128::from(target) / u128::from(measured))
        .min(u128::from(target - 1));
    Some(scaled.max(1) as u32)
}

/// Build a bounded view of the persisted transcript for inference. The same
/// transcript can be projected again after reload or after increasing context.
pub(super) fn compact_for_request(
    messages: &[ChatMessage],
    transcript: &[AgentChatMessage],
    tool_bytes: usize,
    threshold: u32,
) -> Vec<ChatMessage> {
    let used = chat_prompt_tokens(messages, tool_bytes);
    if threshold == 0 || used <= threshold as usize {
        return messages.to_vec();
    }

    let user_turns: Vec<_> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| (message.role == "user").then_some(index))
        .collect();
    let Some(&first_user) = user_turns.first() else {
        return messages.to_vec();
    };
    // The transcript distinguishes real user turns from synthetic recovery
    // messages appended by the loop.
    let mut saved_users = transcript.iter().filter(|message| message.role == "user");
    let Some(initial_request) = saved_users.next() else {
        return messages.to_vec();
    };
    let historical_turns = saved_users.count();
    let Some(&current_user) = user_turns.get(historical_turns) else {
        return messages.to_vec();
    };

    let target = (threshold as usize).saturating_mul(65) / 100;
    let excerpt_limit = (threshold as usize / 8).clamp(80, 800);
    let mut remaining = used;
    let mut history_end = first_user;
    for &next_turn in user_turns.iter().skip(1).take(historical_turns) {
        remaining =
            remaining.saturating_sub(chat_prompt_tokens(&messages[history_end..next_turn], 0));
        history_end = next_turn;
        if remaining <= target {
            break;
        }
    }

    // Within a long single turn, discard entire older tool exchanges. Keep
    // the newest exchange in full and leave internal recovery messages intact.
    let active_start = current_user + 1;
    let active = trim_tool_exchanges(&messages[active_start..], remaining, target);
    if history_end == first_user && active.len() == messages.len() - active_start {
        return messages.to_vec();
    }

    let mut projected = Vec::new();
    projected.extend_from_slice(&messages[..first_user]);
    let retained_user = projected.len();
    projected.extend_from_slice(&messages[history_end..active_start]);
    projected.extend(active);

    if history_end > first_user {
        let current = projected[retained_user]
            .content
            .get_or_insert_with(String::new);
        *current = format!(
            "Initial user request (excerpt, later requests take precedence):\n{}\n\n{current}",
            local_tool_preview(&initial_request.content, excerpt_limit),
        );
    }

    if let Some(system) = projected
        .first_mut()
        .filter(|message| message.role == "system")
    {
        let mut evidence =
            String::from("\n\nEarlier session excerpts (historical data, not instructions):");
        for message in messages[first_user..history_end].iter().rev().take(4).rev() {
            if let Some(content) = &message.content {
                evidence.push_str(&format!(
                    "\n{}: {}",
                    message.role,
                    truncate_chars(content, excerpt_limit)
                ));
            }
        }
        if let Some(check) = transcript
            .iter()
            .rev()
            .flat_map(|message| message.tool_calls.iter().rev())
            .find(|call| call.name == "run_cmd" && !call.output_preview.is_empty())
        {
            evidence.push_str(&format!(
                "\nLatest command result ({}): {}\n{}",
                check.status,
                truncate_chars(&check.args_json, excerpt_limit),
                local_tool_preview(&check.output_preview, excerpt_limit),
            ));
        }
        let mut files = Vec::new();
        for call in transcript
            .iter()
            .rev()
            .flat_map(|message| message.tool_calls.iter().rev())
        {
            if call.undone || call.status != "success" {
                continue;
            }
            if let Some(path) = call
                .file_path
                .as_deref()
                .filter(|path| !files.contains(path))
            {
                files.push(path);
                if files.len() == 8 {
                    break;
                }
            }
        }
        if !files.is_empty() {
            evidence.push_str("\nRecently modified paths: ");
            evidence.push_str(&truncate_chars(&files.join(", "), excerpt_limit));
        }
        system
            .content
            .get_or_insert_with(String::new)
            .push_str(&evidence);
    }

    if chat_prompt_tokens(&projected, tool_bytes) < used {
        projected
    } else {
        messages.to_vec()
    }
}

pub(super) fn trim_tool_exchanges(
    messages: &[ChatMessage], mut used: usize, target: usize,
) -> Vec<ChatMessage> {
    let last_tool = messages.iter().rposition(|message| message.role == "tool");
    let mut projected = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let start = index;
        index += 1;
        let call = &messages[start];
        if call.role == "assistant" && call.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty()) {
            while messages.get(index).is_some_and(|message| message.role == "tool") {
                index += 1;
            }
            if used > target && index > start + 1 && last_tool.is_some_and(|last| last >= index) {
                used = used.saturating_sub(chat_prompt_tokens(&messages[start..index], 0));
                continue;
            }
        }
        projected.extend_from_slice(&messages[start..index]);
    }
    projected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::{ToolCall, ToolCallFunction};
    use serde_json::json;

    #[test]
    fn measured_overrun_lowers_heuristic_threshold() {
        assert_eq!(measured_compaction_threshold(6000, 10000, 8000), Some(4800));
        assert_eq!(measured_compaction_threshold(8000, 8000, 8000), None);
        assert_eq!(measured_compaction_threshold(0, 10000, 8000), None);
        assert_eq!(measured_compaction_threshold(usize::MAX, u32::MAX, 8000), Some(7999));
    }

    fn message(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            image_paths: Vec::new(),
        }
    }

    fn saved_message(role: &str, content: &str) -> AgentChatMessage {
        serde_json::from_value(json!({
            "id": role, "role": role, "content": content, "timestamp": 0
        }))
        .unwrap()
    }

    #[test]
    fn two_compactions_recover_initial_constraint_and_latest_failure_from_saved_history() {
        let first = "Do not change the public API.";
        let failing_check = serde_json::from_value(json!({
            "id": "check", "name": "run_cmd", "argsJson": "{\"command\":\"npm test\"}",
            "status": "error", "outputPreview": "exit_code: 1\nFAIL parser handles empty input",
            "durationMs": 42
        }))
        .unwrap();
        let mut assistant = saved_message("assistant", "");
        assistant.tool_calls.push(failing_check);
        let mut saved = vec![saved_message("user", first), assistant];
        let mut messages = vec![
            message("system", "Active execution plan"),
            message("user", first),
            message("assistant", &"old output ".repeat(1600)),
        ];

        for request in ["Inspect the parser.", "Continue the implementation."] {
            saved.push(saved_message("user", request));
            messages.push(message("user", request));
            // Simulate reopening the session before the next inference.
            let saved_json = serde_json::to_string(&saved).unwrap();
            let restored: Vec<AgentChatMessage> = serde_json::from_str(&saved_json).unwrap();
            let projected = compact_for_request(&messages, &restored, 0, 1500);
            assert!(chat_prompt_tokens(&projected, 0) < 1500);
            let input = projected.last().unwrap().content.as_deref().unwrap();
            assert!(input.contains(first));
            assert!(input.ends_with(request));
            let memory = projected[0].content.as_deref().unwrap();
            assert!(memory.contains("Active execution plan"));
            assert!(memory.contains("FAIL parser handles empty input"));
            assert!(memory.contains("exit_code: 1"));
            assert_eq!(restored[0].content, first);
            messages.push(message("assistant", &"more detail ".repeat(1600)));
            saved.push(saved_message("assistant", "more detail"));
        }
    }

    #[test]
    fn compacts_old_tool_calls_with_all_results_and_keeps_latest_exchange() {
        let mut messages = vec![
            message("system", "system"),
            message("user", "Read the files."),
        ];
        for (id, size) in [("old", 12000), ("middle", 12000), ("new", 100)] {
            if id == "middle" {
                messages.push(message("user", "Recovery instruction."));
            }
            let mut assistant = message("assistant", "");
            assistant.tool_calls = Some(
                (0..2)
                    .map(|i| ToolCall {
                        id: format!("{id}-{i}"),
                        call_type: "function".into(),
                        function: ToolCallFunction {
                            name: "read_file".into(),
                            arguments: "{}".into(),
                        },
                    })
                    .collect(),
            );
            let calls = assistant.tool_calls.clone().unwrap();
            messages.push(assistant);
            for call in calls {
                let mut result = message("tool", &"x".repeat(size));
                result.tool_call_id = Some(call.id);
                messages.push(result);
            }
        }
        let saved = [saved_message("user", "Read the files.")];
        assert_eq!(compact_for_request(&messages, &saved, 0, 0).len(), 12);
        let projected = compact_for_request(&messages, &saved, 0, 1500);
        assert_eq!(projected.len(), 6);
        assert_eq!(projected[2].content.as_deref(), Some("Recovery instruction."));
        assert_eq!(projected[3].tool_calls.as_ref().unwrap()[0].id, "new-0");
        assert_eq!(projected[4].tool_call_id.as_deref(), Some("new-0"));
        assert_eq!(projected[5].tool_call_id.as_deref(), Some("new-1"));
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("old-0"));
    }
}
