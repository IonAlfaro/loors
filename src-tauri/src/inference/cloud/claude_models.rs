//! What each generation of Claude accepts in a request: how it thinks, the sampling it allows, how
//! much it can write, and where its prompt cache starts.

use super::*;

/// Output limit for a model that thinks when the request sets none: thinking counts towards it.
const THINKING_OUTPUT_TOKENS: u32 = 64_000;
/// Output limit for an answer without thinking when the request sets none.
const PLAIN_OUTPUT_TOKENS: u32 = 8_192;
/// With less room than this, thinking could use up the whole answer.
const MIN_THINKING_ROOM: u32 = 2_048;

/// The first version that decides by itself how much to think, guided by an effort level.
const ADAPTIVE_SINCE: (u32, u32) = (4, 6);
/// The first version that rejects any temperature but its own.
const FIXED_SAMPLING_SINCE: (u32, u32) = (4, 7);
/// The first version that thinks unless it is told not to.
const THINKS_BY_DEFAULT_SINCE: (u32, u32) = (5, 0);

/// Version in a Claude model name: `claude-opus-4-8` is 4.8, `claude-3-5-sonnet-20241022` is 3.5.
/// A Claude name without a version counts as the newest; any other name is `None`.
pub(super) fn claude_version(model_id: &str) -> Option<(u32, u32)> {
    let lower = model_id.to_ascii_lowercase();
    let (_, name) = lower.split_once("claude")?;
    // Longer numbers are release dates.
    let numbers: Vec<Option<u32>> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|part| part.parse().ok().filter(|&n| n < 1000))
        .collect();
    let Some(at) = numbers.iter().position(Option::is_some) else {
        return Some((u32::MAX, 0));
    };
    let minor = numbers.get(at + 1).copied().flatten().unwrap_or(0);
    numbers[at].map(|major| (major, minor))
}

/// The part of a request that depends on the model.
#[derive(Debug, PartialEq)]
pub(super) struct ModelSettings {
    pub max_tokens: u32,
    pub thinking: Option<Value>,
    pub effort: Option<&'static str>,
    pub temperature: Option<f32>,
}

/// Settings for `model_id` from what the request asks for. `limit` is the output limit, if any.
pub(super) fn model_settings(
    model_id: &str,
    effort: Option<&'static str>,
    limit: Option<u32>,
    temperature: f32,
) -> ModelSettings {
    match claude_version(model_id) {
        Some(version) if version >= ADAPTIVE_SINCE => adaptive_settings(
            &model_id.to_ascii_lowercase(),
            version,
            effort,
            limit.map(|limit| limit.min(128_000)),
            temperature,
        ),
        Some(_) => budget_settings(
            effort,
            limit.map(|limit| limit.min(64_000)),
            temperature.min(1.0),
        ),
        None => budget_settings(effort, limit, temperature),
    }
}

fn adaptive_settings(
    model_id: &str,
    version: (u32, u32),
    effort: Option<&'static str>,
    limit: Option<u32>,
    temperature: f32,
) -> ModelSettings {
    let by_default = version >= THINKS_BY_DEFAULT_SINCE;
    let level = effort.filter(|&effort| effort != "off");
    let wanted = level.is_some() || (by_default && effort.is_none());
    if wanted && limit.is_none_or(|limit| limit >= MIN_THINKING_ROOM) {
        return ModelSettings {
            max_tokens: limit.unwrap_or(THINKING_OUTPUT_TOKENS),
            // Recent models keep the text of their reasoning to themselves unless asked.
            thinking: Some(json!({ "type": "adaptive", "display": "summarized" })),
            effort: level,
            temperature: None,
        };
    }
    let can_stop = match version {
        (5, 0) => model_id.contains("opus") || model_id.contains("sonnet"),
        (5, 5) => model_id.contains("haiku"),
        _ => !by_default,
    };
    if can_stop {
        ModelSettings {
            max_tokens: limit.unwrap_or(PLAIN_OUTPUT_TOKENS),
            thinking: by_default.then(|| json!({ "type": "disabled" })),
            effort: level,
            temperature: (version < FIXED_SAMPLING_SINCE).then(|| temperature.min(1.0)),
        }
    } else {
        // It always thinks: as little as possible, and not at the expense of the answer.
        ModelSettings {
            max_tokens: limit.map_or(THINKING_OUTPUT_TOKENS, |limit| limit + MIN_THINKING_ROOM),
            thinking: None,
            effort: Some("low"),
            temperature: None,
        }
    }
}

/// Models before 4.6, and others behind the same API, think up to a number of tokens.
fn budget_settings(
    effort: Option<&'static str>,
    limit: Option<u32>,
    temperature: f32,
) -> ModelSettings {
    let wanted = effort.and_then(|effort| match effort {
        "low" => Some(1024u32),
        "medium" => Some(4096),
        "high" => Some(10240),
        _ => None,
    });
    let budget = match limit {
        Some(limit) => wanted
            .map(|budget| budget.min(limit.saturating_sub(1)))
            .filter(|&budget| budget >= 1024),
        None => wanted,
    };
    let room = budget.map_or(0, |budget| budget + 4096);
    ModelSettings {
        max_tokens: limit.unwrap_or(PLAIN_OUTPUT_TOKENS.max(room)),
        thinking: budget.map(|budget| json!({ "type": "enabled", "budget_tokens": budget })),
        effort: None,
        temperature: budget.is_none().then_some(temperature),
    }
}

/// Marks what the next request of an agent will repeat, so that it is read from the cache at a
/// fraction of the price. A request without tools is a single question: it would pay for writing
/// the cache and never read it.
///
/// The API takes at most four marks, used here for:
/// - the tools, which outlive a change of the system prompt;
/// - the system prompt;
/// - the last user message, where the next request will continue;
/// - the one before it, because the text a turn adds at the very end (`project_for_request`) is
///   gone from that message in the next request, which then finds this mark instead.
pub(super) fn mark_cached_prefix(body: &mut Value) {
    let marker = json!({ "type": "ephemeral" });
    let Some(last_tool) = body["tools"].as_array_mut().and_then(|t| t.last_mut()) else {
        return;
    };
    last_tool["cache_control"] = marker.clone();
    if let Some(text) = body["system"].as_str().map(str::to_owned) {
        body["system"] = json!([{ "type": "text", "text": text, "cache_control": marker }]);
    }
    let messages = body["messages"].as_array_mut().into_iter().flatten();
    for message in messages.rev().filter(|m| m["role"] == "user").take(2) {
        let last_block = message["content"].as_array_mut().and_then(|c| c.last_mut());
        // The API rejects a mark on an empty text.
        if let Some(block) = last_block.filter(|b| b["text"].as_str() != Some("")) {
            block["cache_control"] = marker.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(model: &str, effort: Option<&'static str>, limit: Option<u32>) -> ModelSettings {
        model_settings(model, effort, limit, 0.2)
    }

    #[test]
    fn versions_are_read_from_every_form_of_the_name() {
        for (name, version) in [
            ("claude-opus-5-6", (5, 6)),
            ("claude-fable-5", (5, 0)),
            ("claude-opus-4-20250514", (4, 0)),
            ("claude-opus-4-5-20251101", (4, 5)),
            ("claude-3-5-sonnet-20241022", (3, 5)),
            ("anthropic/claude-sonnet-4.6", (4, 6)),
            ("claude-haiku-4-5@20251001", (4, 5)),
            ("claude-mythos-preview", (u32::MAX, 0)),
        ] {
            assert_eq!(claude_version(name), Some(version), "{name}");
        }
        assert_eq!(claude_version("glm-5"), None);
    }

    #[test]
    fn recent_models_think_by_effort_and_get_no_temperature() {
        for model in [
            "claude-sonnet-4-6",
            "claude-opus-4-7",
            "claude-opus-5-6",
            "claude-haiku-5-5",
            "claude-mythos-preview",
        ] {
            assert_eq!(
                settings(model, Some("medium"), None),
                ModelSettings {
                    max_tokens: 64_000,
                    thinking: Some(json!({ "type": "adaptive", "display": "summarized" })),
                    effort: Some("medium"),
                    temperature: None,
                },
                "{model}"
            );
        }
    }

    #[test]
    fn older_models_keep_their_thinking_budget() {
        let medium = settings("claude-haiku-4-5-20251001", Some("medium"), None);
        assert_eq!(
            medium.thinking,
            Some(json!({ "type": "enabled", "budget_tokens": 4096 }))
        );
        assert_eq!((medium.max_tokens, medium.temperature), (8192, None));
        let high = settings("claude-opus-4-5", Some("high"), None);
        assert_eq!(high.max_tokens, 10240 + 4096);
        // No room to think: a plain answer.
        let short = settings("claude-haiku-4-5", Some("low"), Some(160));
        assert_eq!((short.max_tokens, short.thinking), (160, None));
        assert_eq!(short.temperature, Some(0.2));
    }

    #[test]
    fn turning_thinking_off_uses_what_each_model_accepts() {
        let off = |model| settings(model, Some("off"), Some(500));
        let old = off("claude-opus-4-6");
        assert_eq!((old.thinking, old.temperature), (None, Some(0.2)));
        let fixed = off("claude-opus-4-8");
        assert_eq!((fixed.thinking, fixed.temperature), (None, None));
        for model in ["claude-opus-5", "claude-sonnet-5", "claude-haiku-5-5"] {
            let plan = off(model);
            assert_eq!(
                plan.thinking,
                Some(json!({ "type": "disabled" })),
                "{model}"
            );
            assert_eq!((plan.max_tokens, plan.effort), (500, None), "{model}");
        }
        // These cannot stop thinking, so the answer gets room of its own.
        for model in ["claude-fable-5", "claude-opus-5-5", "claude-sonnet-5-6"] {
            let plan = off(model);
            assert_eq!((plan.thinking, plan.effort), (None, Some("low")), "{model}");
            assert_eq!(plan.max_tokens, 500 + MIN_THINKING_ROOM, "{model}");
        }
    }

    #[test]
    fn output_limits_stay_within_what_the_model_can_write() {
        let limit = |model| settings(model, Some("high"), Some(900_000)).max_tokens;
        assert_eq!(limit("claude-opus-5-6"), 128_000);
        assert_eq!(limit("claude-opus-4-5"), 64_000);
        assert_eq!(limit("glm-5"), 900_000);
    }

    #[test]
    fn an_agent_request_marks_what_the_next_one_repeats() {
        let user = |blocks: Value| json!({ "role": "user", "content": blocks });
        let text = |text: &str| json!({ "type": "text", "text": text });
        let mut body = json!({
            "system": "rules",
            "tools": [{ "name": "a" }, { "name": "b" }],
            "messages": [
                user(json!([text("first")])),
                user(json!([text("task")])),
                { "role": "assistant", "content": [text("ok")] },
                user(json!([{ "type": "tool_result", "content": "1" }, { "type": "tool_result", "content": "2" }])),
            ],
        });
        let plain = body.clone();
        mark_cached_prefix(&mut body);
        let marker = json!({ "type": "ephemeral" });
        assert_eq!(body["system"][0]["text"], "rules");
        for marked in [
            &body["tools"][1],
            &body["system"][0],
            &body["messages"][1]["content"][0],
            &body["messages"][3]["content"][1],
        ] {
            assert_eq!(marked["cache_control"], marker);
        }
        assert_eq!(body.to_string().matches("cache_control").count(), 4);

        let mut single = plain;
        single.as_object_mut().unwrap().remove("tools");
        let before = single.clone();
        mark_cached_prefix(&mut single);
        assert_eq!(single["system"], before["system"]);
        assert!(!single.to_string().contains("cache_control"));
    }
}
