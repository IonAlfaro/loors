use super::*;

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

pub(super) fn chat_prompt_bytes(messages: &[ChatMessage], tool_bytes: usize) -> usize {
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
                let reasoning = message.reasoning.as_ref().map_or(0, |r| r.bytes());
                // Allow for role markers and separators in the chat template.
                16 + content
                    + reasoning
                    + calls
                    + message.tool_call_id.as_ref().map_or(0, String::len)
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
    compact_tool_outputs(messages, tool_bytes, threshold, |text| truncate(text, 180))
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

pub(super) fn compact_tool_outputs(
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
