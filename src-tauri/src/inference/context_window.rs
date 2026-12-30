//! Fitting a conversation in a model's context window. Agent Mode and the agent node share it.

use super::ChatMessage;
use serde_json::Value;
use std::collections::HashMap;

pub fn compaction_threshold(context_size: u32, configured: u32) -> u32 {
    match (context_size, configured) {
        (0, tokens) => tokens,
        (context, 0) => ((u64::from(context) * 3 + 2) / 4) as u32,
        (context, tokens) => context.min(tokens),
    }
}

/// Leave room for a response even if the configured compaction trigger is
/// the entire context. Match the interactive agent's conservative reserve.
pub(crate) fn local_compaction_threshold(
    context_size: u32,
    configured: u32,
    output_limit: Option<u32>,
) -> u32 {
    let threshold = compaction_threshold(context_size, configured);
    if context_size == 0 {
        return threshold;
    }
    let quarter = (context_size / 4).max(1);
    let reserve = output_limit
        .filter(|&n| n > 0)
        .map_or(quarter, |n| n.min(quarter));
    threshold.min(context_size.saturating_sub(reserve))
}

pub fn chat_tool_bytes(tools: &[Value]) -> usize {
    if tools.is_empty() {
        return 0;
    }
    serde_json::to_vec(tools).map_or(0, |bytes| bytes.len())
}

fn chat_prompt_bytes(messages: &[ChatMessage], tool_bytes: usize) -> usize {
    tool_bytes
        + messages
            .iter()
            .map(|message| {
                let content = message.content.as_ref().map_or(0, String::len);
                let calls = message.tool_calls.as_ref().map_or(0, |calls| {
                    calls
                        .iter()
                        .map(|call| {
                            call.id.len()
                                + call.function.name.len()
                                + call.function.arguments.len()
                                + 24
                        })
                        .sum::<usize>()
                });
                // Allow for role markers and separators in the chat template.
                16 + content + calls + message.tool_call_id.as_ref().map_or(0, String::len)
            })
            .sum::<usize>()
}

pub fn chat_prompt_tokens(messages: &[ChatMessage], tool_bytes: usize) -> usize {
    chat_prompt_bytes(messages, tool_bytes)
        .saturating_mul(10)
        .div_ceil(26)
}

pub fn compact_agent_messages(
    messages: &mut [ChatMessage],
    tool_bytes: usize,
    threshold: u32,
) -> bool {
    compact_tool_outputs(messages, tool_bytes, threshold, |text| {
        crate::text::truncate(text, 180)
    })
}

pub(crate) fn compact_local_agent_messages(
    messages: &mut [ChatMessage],
    tool_bytes: usize,
    threshold: u32,
) -> bool {
    compact_tool_outputs(messages, tool_bytes, threshold, |text| {
        local_tool_preview(text, 180)
    })
}

pub(crate) fn local_tool_preview(text: &str, head_chars: usize) -> String {
    let Some((head_end, _)) = text.char_indices().nth(head_chars) else {
        return text.to_string();
    };
    let mut tail_start = text.len().saturating_sub(320);
    if tail_start <= head_end {
        return text.to_string();
    }
    while !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!("{}\n[…]\n{}", &text[..head_end], &text[tail_start..])
}

fn compact_tool_outputs(
    messages: &mut [ChatMessage],
    tool_bytes: usize,
    threshold: u32,
    preview: impl Fn(&str) -> String,
) -> bool {
    // Estimate one token per 2.6 UTF-8 bytes and aim for 60% of the trigger.
    let trigger_budget = (threshold as usize).saturating_mul(26) / 10;
    let target_budget = trigger_budget.saturating_mul(3) / 5;
    let mut total_bytes = chat_prompt_bytes(messages, tool_bytes);
    if threshold == 0 || total_bytes <= trigger_budget {
        return false;
    }

    let recent_start = messages.len().saturating_sub(4).max(2).min(messages.len());
    let (older, recent) = messages.split_at_mut(recent_start);
    let mut compacted_any = false;
    // Preserve the initial prompt and recent conversation. Shorten recent tool output
    // only if older output alone could not bring the prompt below the trigger.
    for (candidates, budget) in [(older, target_budget), (recent, trigger_budget)] {
        for msg in candidates
            .iter_mut()
            .filter(|message| message.role == "tool")
        {
            if total_bytes <= budget {
                break;
            }
            if let Some(text) = &mut msg.content {
                if text.contains("[tool output compacted]") {
                    continue;
                }
                let replacement = format!("{}\n[tool output compacted]", preview(text));
                if replacement.len() < text.len() {
                    total_bytes -= text.len() - replacement.len();
                    *text = replacement;
                    compacted_any = true;
                }
            }
        }
        if total_bytes <= trigger_budget {
            break;
        }
    }
    compacted_any
}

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
