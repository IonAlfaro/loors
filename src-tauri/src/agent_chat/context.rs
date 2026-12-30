//! Keeping a conversation inside the model's context window: what is shortened, summarised or
//! left out.

use super::{truncate_chars, AgentChatMessage};
use crate::engine::executor::{chat_prompt_tokens, local_tool_preview};
use crate::inference::ChatMessage;
use std::collections::{HashMap, HashSet};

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
    // Rounded up, so that a few bytes more or less from one step to the next do not move the
    // point where older exchanges are dropped.
    let overhead_bytes = tool_bytes.saturating_add(ephemeral_tail.len().next_multiple_of(1024));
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

    let excerpt_limit = (threshold as usize / 8).clamp(80, 800);
    let turn_starts = &user_turns[..=historical_turns];
    let turns: Vec<usize> = turn_starts
        .windows(2)
        .map(|turn| chat_prompt_tokens(&messages[turn[0]..turn[1]], 0))
        .collect();
    // Within a long single turn, discard entire older tool exchanges. Keep
    // the newest exchange in full and leave internal recovery messages intact.
    let active_start = current_user + 1;
    // Room for what `earlier_session_evidence` adds once something is dropped.
    let excerpts = if turns.is_empty() { 3 } else { 7 };
    let evidence = (excerpts * excerpt_limit + 320) * 10 / 26;
    let dropped = plan_drops(
        &turns,
        &messages[active_start..],
        used,
        (threshold as usize).saturating_sub(evidence),
    );
    let history_end = turn_starts[dropped.turns];
    let active = without_exchanges(&messages[active_start..], dropped.exchanges);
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

    let visible: HashSet<String> = projected
        .iter()
        .filter_map(|message| message.tool_call_id.clone())
        .collect();
    if let Some(system) = projected
        .first_mut()
        .filter(|message| message.role == "system")
    {
        let evidence = earlier_session_evidence(
            &messages[first_user..history_end],
            transcript,
            &visible,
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

/// Excerpts of dropped history and, from the calls that are no longer `visible`, the latest command
/// result and the changed paths, as reference data for the system prompt. What is still visible is
/// left out: it would change the beginning of the prompt, and so its cache, after every command.
fn earlier_session_evidence(
    history: &[ChatMessage],
    transcript: &[AgentChatMessage],
    visible: &HashSet<String>,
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
        .find(|call| {
            call.name == "run_cmd" && !call.output_preview.is_empty() && !visible.contains(&call.id)
        })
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
        if call.undone || call.status != "success" || visible.contains(&call.id) {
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

/// How much of the beginning of a conversation is left out of a request.
#[derive(Default)]
struct Drops {
    turns: usize,
    exchanges: usize,
}

/// End of the tool exchange (a call with its results) that starts at `start`, if one does.
fn exchange_end(messages: &[ChatMessage], start: usize) -> Option<usize> {
    let calls = messages[start].tool_calls.as_ref()?;
    if messages[start].role != "assistant" || calls.is_empty() {
        return None;
    }
    let results = messages[start + 1..]
        .iter()
        .take_while(|message| message.role == "tool")
        .count();
    (results > 0).then_some(start + 1 + results)
}

/// Decides what to drop by going through the conversation as it grew: each time it went over
/// `threshold`, the oldest was dropped down to 65% of it. Between two of those moments the answer
/// is the same, so the beginning of the prompt does not change and a local runtime reuses its
/// cache. Dropping only what is over at each step would make it read everything again each time.
fn plan_drops(turns: &[usize], active: &[ChatMessage], used: usize, threshold: usize) -> Drops {
    let target = threshold.saturating_mul(65) / 100;
    let mut size = used.saturating_sub(chat_prompt_tokens(active, 0));
    let mut drops = Drops::default();
    let mut exchanges = Vec::new();
    let mut shrink = |size: &mut usize, exchanges: &[usize]| {
        if *size <= threshold {
            return;
        }
        while *size > target && drops.turns < turns.len() {
            *size = size.saturating_sub(turns[drops.turns]);
            drops.turns += 1;
        }
        // The newest exchange always stays.
        while *size > target && drops.exchanges + 1 < exchanges.len() {
            *size = size.saturating_sub(exchanges[drops.exchanges]);
            drops.exchanges += 1;
        }
    };
    shrink(&mut size, &exchanges);
    let mut index = 0;
    while index < active.len() {
        let end = exchange_end(active, index);
        let next = end.unwrap_or(index + 1);
        let tokens = chat_prompt_tokens(&active[index..next], 0);
        size += tokens;
        if end.is_some() {
            exchanges.push(tokens);
        }
        shrink(&mut size, &exchanges);
        index = next;
    }
    drops
}

/// The messages without their first `count` tool exchanges.
fn without_exchanges(messages: &[ChatMessage], mut count: usize) -> Vec<ChatMessage> {
    let mut kept = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let end = exchange_end(messages, index);
        let next = end.unwrap_or(index + 1);
        if end.is_some() && count > 0 {
            count -= 1;
        } else {
            kept.extend_from_slice(&messages[index..next]);
        }
        index = next;
    }
    kept
}

/// Drops older tool exchanges when `used` is over `threshold`.
pub(super) fn trim_tool_exchanges(
    messages: &[ChatMessage],
    used: usize,
    threshold: usize,
) -> Vec<ChatMessage> {
    without_exchanges(
        messages,
        plan_drops(&[], messages, used, threshold).exchanges,
    )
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

    /// The part of two consecutive requests that a runtime can reuse from its cache.
    fn same_beginning(a: &[ChatMessage], b: &[ChatMessage]) -> bool {
        // The last message carries the state of its step, so it is not compared.
        a[..a.len() - 1]
            .iter()
            .zip(b)
            .all(|(a, b)| a.content == b.content && a.tool_call_id == b.tool_call_id)
    }

    #[test]
    fn a_full_context_is_trimmed_now_and_then_and_not_at_every_step() {
        let mut messages = vec![message("system", "system"), message("user", "Fix it.")];
        let mut saved = vec![saved_message("user", "Fix it.")];
        let threshold = 10_000;
        let mut previous: Option<Vec<ChatMessage>> = None;
        let mut rewritten = 0;
        for step in 0..100 {
            let id = format!("c{step}");
            let output = format!(
                "[Tool status: success]\n{step} {}",
                "line of output ".repeat(80)
            );
            messages.extend(tool_exchange(&id, "run_cmd", "{}", &output));
            let mut turn = saved_message("assistant", "");
            turn.tool_calls.push(
                serde_json::from_value(json!({
                    "id": id, "name": "run_cmd", "argsJson": "{}", "status": "success",
                    "outputPreview": output, "durationMs": 1, "filePath": format!("f{step}")
                }))
                .unwrap(),
            );
            saved.push(turn);
            let tail = format!("\n\nSTATE {}", "x".repeat(step % 7));
            let request = project_for_request(&messages, &saved, 0, threshold, true, &tail);
            assert!(chat_prompt_tokens(&request, 0) <= threshold as usize);
            assert_eq!(request.last().unwrap().tool_call_id, Some(id));
            if previous.is_some_and(|previous| !same_beginning(&previous, &request)) {
                rewritten += 1;
            }
            previous = Some(request);
        }
        assert!((1..=15).contains(&rewritten), "rewritten {rewritten} times");
    }
}
