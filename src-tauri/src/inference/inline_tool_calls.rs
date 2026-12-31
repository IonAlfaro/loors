//! Tool calls a model wrote in its answer, as text, instead of asking for them the proper way.

use super::{ToolCall, ToolCallFunction};

/// The calls found in `<tool_call>{"name": …, "arguments": …}</tool_call>` blocks.
pub fn parse_inline_tool_calls(content: &str) -> Vec<ToolCall> {
    let mut out = Vec::new();
    let Ok(re) = regex::Regex::new(r"(?s)<tool_call>\s*(.*?)\s*</tool_call>") else {
        return out;
    };
    for (idx, caps) in re.captures_iter(content).enumerate() {
        let raw = caps[1].trim();
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let Some(name) = val.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let args_str = match val.get("arguments") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => "{}".to_string(),
        };
        out.push(ToolCall {
            id: format!("rescued_{idx}"),
            call_type: "function".to_string(),
            function: ToolCallFunction {
                name: name.to_string(),
                arguments: args_str,
            },
        });
    }
    out
}
