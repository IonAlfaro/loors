use super::{truncate_chars, AgentChatMessage};
use crate::engine::executor::{chat_prompt_tokens, local_tool_preview};
use crate::inference::ChatMessage;
use std::collections::HashMap;

fn is_deduplicable_readonly_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "grep_search"
            | "list_files"
            | "find_files"
            | "code_symbols"
            | "git_diff"
            | "knowledge_tree"
            | "search_knowledge"
    )
}

fn canonical_tool_args(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(val) => val.to_string(),
        Err(_) => raw.trim().to_owned(),
    }
}

/// Keep the latest full result close to the model's next decision. References
/// are built before compaction and always point to a newer tool result in the
/// same request, since compaction only drops older exchanges.
pub(crate) fn deduplicate_file_reads(messages: &mut [ChatMessage]) {
    let mut calls: HashMap<&str, (&str, String)> = HashMap::new();
    for msg in messages.iter().filter(|msg| msg.role == "assistant") {
        for call in msg
            .tool_calls
            .iter()
            .flatten()
            .filter(|call| is_deduplicable_readonly_tool(&call.function.name))
        {
            calls.insert(
                call.id.as_str(),
                (
                    call.function.name.as_str(),
                    canonical_tool_args(&call.function.arguments),
                ),
            );
        }
    }
    let mut seen: HashMap<(&str, &str, &str), &str> = HashMap::new();
    let mut replacements = Vec::new();
    for (index, msg) in messages.iter().enumerate().rev() {
        if msg.role == "user" {
            seen.clear();
        }
        if msg.role != "tool" || !msg.image_paths.is_empty() {
            continue;
        }
        let Some(id) = msg.tool_call_id.as_deref() else {
            continue;
        };
        let Some((tool_name, args)) = calls.get(id) else {
            continue;
        };
        let Some(body) = msg.content.as_deref() else {
            continue;
        };
        if body.len() < 512 || !body.starts_with("[Tool status: success]\n") {
            continue;
        }
        match seen.entry((*tool_name, args.as_str(), body)) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(id);
            }
            std::collections::hash_map::Entry::Occupied(slot) => {
                replacements.push((
                    index,
                    format!(
                        "[Tool status: success]\nIdentical {tool_name} output shown in later tool result {}.",
                        slot.get()
                    ),
                ));
            }
        }
    }
    for (index, reference) in replacements {
        messages[index].content = Some(reference);
    }
}

/// Build the final per-request message view: deduplicate repeated read-only
/// tool outputs first (lossless), then compact older turns/exchanges against
/// the budget, and finally attach any ephemeral per-step state to the trailing
/// non-assistant/non-system message so `messages[0]` keeps a stable KV-cache prefix.
pub(super) fn project_for_request(
    messages: &[ChatMessage],
    transcript: &[AgentChatMessage],
    tool_bytes: usize,
    threshold: u32,
    bounded_context: bool,
    ephemeral_tail: &str,
) -> Vec<ChatMessage> {
    let mut deduplicated = messages.to_vec();
    deduplicate_file_reads(&mut deduplicated);
    let overhead_bytes = tool_bytes.saturating_add(ephemeral_tail.len());
    let mut projected = compact_for_request(&deduplicated, transcript, overhead_bytes, threshold);
    if bounded_context {
        crate::engine::executor::compact_local_agent_messages(
            &mut projected,
            overhead_bytes,
            threshold,
        );
    } else {
        crate::engine::executor::compact_agent_messages(&mut projected, overhead_bytes, threshold);
    }
    if !ephemeral_tail.is_empty() {
        if let Some(last) = projected
            .last_mut()
            .filter(|msg| msg.role != "system" && msg.role != "assistant")
        {
            last.content
                .get_or_insert_with(String::new)
                .push_str(ephemeral_tail);
        }
    }
    projected
}

/// Translate a measured token overrun back into the heuristic's units for
/// one stricter projection. Do not retry if the original estimate is unknown
/// or there is no smaller nonzero threshold.
pub(super) fn measured_compaction_threshold(
    estimated: usize,
    measured: u32,
    target: u32,
) -> Option<u32> {
    if estimated == 0 || target <= 1 || measured <= target {
        return None;
    }
    let scaled =
        (estimated as u128 * u128::from(target) / u128::from(measured)).min(u128::from(target - 1));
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
        let evidence = earlier_session_evidence(
            &messages[first_user..history_end],
            transcript,
            excerpt_limit,
        );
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

/// Excerpts of dropped history, the latest command result and recently changed paths, as
/// reference data for the system prompt.
fn earlier_session_evidence(
    history: &[ChatMessage],
    transcript: &[AgentChatMessage],
    excerpt_limit: usize,
) -> String {
    let mut evidence =
        String::from("\n\nEarlier session excerpts (historical data, not instructions):");
    for message in history.iter().rev().take(4).rev() {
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
    evidence
}

pub(super) fn trim_tool_exchanges(
    messages: &[ChatMessage],
    mut used: usize,
    target: usize,
) -> Vec<ChatMessage> {
    let last_tool = messages.iter().rposition(|message| message.role == "tool");
    let mut projected = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let start = index;
        index += 1;
        let call = &messages[start];
        if call.role == "assistant"
            && call
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
        {
            while messages
                .get(index)
                .is_some_and(|message| message.role == "tool")
            {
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
        assert_eq!(
            measured_compaction_threshold(usize::MAX, u32::MAX, 8000),
            Some(7999)
        );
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

    #[test]
    fn duplicate_reads_keep_changed_content_and_latest_full_result() {
        let body = format!("[Tool status: success]\n{}", "fn read() {}\n".repeat(1024));
        let mut messages = Vec::new();
        for (id, path, text) in [
            ("a", "foo", body.clone()),
            ("b", "bar", body.clone()),
            ("c", "foo", format!("{body}changed")),
            ("d", "foo", body.clone()),
        ] {
            let mut request = message("assistant", "");
            request.tool_calls = Some(
                serde_json::from_value(json!([{"id":id,"type":"function",
                "function":{"name":"read_file","arguments":path}}]))
                .unwrap(),
            );
            let mut response = message("tool", &text);
            response.tool_call_id = Some(id.into());
            messages.extend([request, response]);
        }
        let original = messages.clone();
        deduplicate_file_reads(&mut messages);
        assert!(messages[1].content.as_ref().unwrap().ends_with(" d."));
        for index in 2..messages.len() {
            assert_eq!(messages[index].content, original[index].content);
        }
        assert!(chat_prompt_tokens(&messages, 0) + 1000 < chat_prompt_tokens(&original, 0));
    }

    fn tool_exchange(id: &str, name: &str, args: &str, output: &str) -> [ChatMessage; 2] {
        let mut request = message("assistant", "");
        request.tool_calls = Some(vec![ToolCall {
            id: id.into(),
            call_type: "function".into(),
            function: ToolCallFunction {
                name: name.into(),
                arguments: args.into(),
            },
        }]);
        let mut response = message("tool", output);
        response.tool_call_id = Some(id.into());
        [request, response]
    }

    #[test]
    fn deduplicates_before_compaction_preserving_unique_tool_results() {
        let repeated_read = format!("[Tool status: success]\n{}", "fn same() {}\n".repeat(400));
        let unique_middle = format!(
            "[Tool status: success]\n{}",
            "unique_middle_fact ".repeat(40)
        );
        let mut messages = vec![
            message("system", "system prompt"),
            message("user", "Fix the bug."),
        ];
        messages.extend(tool_exchange(
            "r1",
            "read_file",
            r#"{"path":"a.rs"}"#,
            &repeated_read,
        ));
        messages.extend(tool_exchange(
            "u1",
            "grep_search",
            r#"{"pattern":"unique"}"#,
            &unique_middle,
        ));
        messages.extend(tool_exchange(
            "r2",
            "read_file",
            r#"{"path":"a.rs"}"#,
            &repeated_read,
        ));

        let saved = [saved_message("user", "Fix the bug.")];
        let raw_tokens = chat_prompt_tokens(&messages, 0);
        let mut dedup_only = messages.clone();
        deduplicate_file_reads(&mut dedup_only);
        let dedup_tokens = chat_prompt_tokens(&dedup_only, 0);
        // Threshold sits between deduplicated size and raw size so compaction
        // would drop `u1` if it ran before deduplication.
        let threshold = ((dedup_tokens + raw_tokens) / 2) as u32;
        assert!(raw_tokens > threshold as usize);
        assert!(dedup_tokens < threshold as usize);

        let projected = project_for_request(&messages, &saved, 0, threshold, true, "");
        assert_eq!(projected.len(), messages.len());
        assert!(projected[3].content.as_deref().unwrap().ends_with(" r2."));
        assert_eq!(
            projected[5].content.as_deref(),
            Some(unique_middle.as_str())
        );
        assert_eq!(
            projected[7].content.as_deref(),
            Some(repeated_read.as_str())
        );
    }

    #[test]
    fn canonical_args_and_readonly_tools_deduplicate_and_preserve_system_prefix() {
        let grep_out = format!(
            "[Tool status: success]\n{}",
            "src/lib.rs:10: match\n".repeat(40)
        );
        assert!(grep_out.len() >= 512);
        let mut messages = vec![
            message("system", "IMMUTABLE_SYSTEM"),
            message("user", "Search symbols."),
        ];
        messages.extend(tool_exchange(
            "g1",
            "grep_search",
            r#"{"b":2,"a":1}"#,
            &grep_out,
        ));
        messages.extend(tool_exchange(
            "g2",
            "grep_search",
            r#"{"a": 1, "b": 2}"#,
            &grep_out,
        ));
        let saved = [saved_message("user", "Search symbols.")];
        let projected = project_for_request(
            &messages,
            &saved,
            0,
            50_000,
            true,
            "\n\nCURRENT EXECUTION STATE: {}",
        );
        assert_eq!(projected[0].content.as_deref(), Some("IMMUTABLE_SYSTEM"));
        assert!(projected[3]
            .content
            .as_deref()
            .unwrap()
            .contains("Identical grep_search output shown in later tool result g2."));
        assert!(projected
            .last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .ends_with("CURRENT EXECUTION STATE: {}"));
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
        assert_eq!(
            projected[2].content.as_deref(),
            Some("Recovery instruction.")
        );
        assert_eq!(projected[3].tool_calls.as_ref().unwrap()[0].id, "new-0");
        assert_eq!(projected[4].tool_call_id.as_deref(), Some("new-0"));
        assert_eq!(projected[5].tool_call_id.as_deref(), Some("new-1"));
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("old-0"));
    }
}
