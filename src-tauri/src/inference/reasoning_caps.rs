//! Which reasoning levels a local model really offers, read from its own chat template.
//! The template is Jinja, so this is a bounded heuristic: it looks for the effort names the
//! template spells out, and falls back to the generic levels when it only has an on/off switch.
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningCaps {
    /// The model can think at all.
    pub supported: bool,
    /// Effort levels, lowest first. Empty when `supported` is false.
    pub levels: Vec<String>,
    /// Thinking can be switched off.
    pub can_disable: bool,
}

const KNOWN_LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

pub fn from_template(template: &str) -> ReasoningCaps {
    let lower = template.to_ascii_lowercase();
    let toggle = lower.contains("enable_thinking") || lower.contains("thinking_mode");
    if lower.contains("reasoning_effort") {
        let mut levels: Vec<String> = KNOWN_LEVELS
            .iter()
            .filter(|name| {
                lower.contains(&format!("'{name}'")) || lower.contains(&format!("\"{name}\""))
            })
            .map(|name| name.to_string())
            .collect();
        if levels.is_empty() {
            levels = ["low", "medium", "high"].map(String::from).to_vec();
        }
        return ReasoningCaps {
            supported: true,
            levels,
            can_disable: toggle,
        };
    }
    if toggle || lower.contains("<think>") || lower.contains("</think>") {
        return ReasoningCaps {
            supported: true,
            levels: ["low", "medium", "high"].map(String::from).to_vec(),
            can_disable: toggle,
        };
    }
    ReasoningCaps {
        supported: false,
        levels: Vec::new(),
        can_disable: false,
    }
}

/// `None` when the file has no readable template: the caller then keeps its own guess.
pub fn for_model(path: &Path) -> Option<ReasoningCaps> {
    super::gguf_metadata::read_chat_template(path).map(|template| from_template(&template))
}

/// `for_model`, read once per model file: it runs before every local request.
pub fn for_model_cached(path: &str) -> Option<ReasoningCaps> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<ReasoningCaps>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(found) = cache.lock().ok().and_then(|c| c.get(path).cloned()) {
        return found;
    }
    let found = for_model(Path::new(path));
    if let Ok(mut c) = cache.lock() {
        c.insert(path.to_string(), found.clone());
    }
    found
}

const ORDER: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The level the model really runs for `requested`: the requested one when the model offers
/// it, otherwise the closest one it does (the lower one on a tie), as the chat's selector picks
/// it. Medium on a model with only low, high and xhigh (Qwen4) is low. A model without a
/// thinking mode, or an unknown level, keeps the request as it is.
pub fn snap_effort(requested: &str, caps: &ReasoningCaps) -> String {
    let wanted = requested.trim().to_ascii_lowercase();
    let Some(rank) = ORDER.iter().position(|level| *level == wanted) else {
        return requested.to_string();
    };
    if !caps.supported || caps.levels.is_empty() {
        return requested.to_string();
    }
    let offered: Vec<usize> = ORDER
        .iter()
        .enumerate()
        .filter(|(_, level)| {
            (**level == "off" && caps.can_disable) || caps.levels.iter().any(|l| l == *level)
        })
        .map(|(i, _)| i)
        .collect();
    offered
        .into_iter()
        .min_by_key(|i| (i.abs_diff(rank), *i))
        .map(|i| ORDER[i].to_string())
        .unwrap_or_else(|| requested.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_the_model_lacks_becomes_the_closest_one_it_offers() {
        let qwen4 = from_template(
            r#"{% if reasoning_effort in ['low', 'high', 'xhigh'] %}{% endif %}{% if enable_thinking %}<think>{% endif %}"#,
        );
        assert_eq!(snap_effort("medium", &qwen4), "low");
        assert_eq!(snap_effort("high", &qwen4), "high");
        assert_eq!(snap_effort("max", &qwen4), "xhigh");
        assert_eq!(snap_effort("off", &qwen4), "off");
        let no_switch = from_template("{{ reasoning_effort }}");
        assert_eq!(snap_effort("off", &no_switch), "low");
        let plain = from_template("{{ messages }}");
        assert_eq!(snap_effort("medium", &plain), "medium");
        assert_eq!(snap_effort("auto", &qwen4), "auto");
    }

    #[test]
    fn a_template_that_spells_its_effort_levels_exposes_exactly_those() {
        let t = r#"{%- if reasoning_effort is defined and reasoning_effort in ['low', 'high', 'xhigh'] -%}…{%- endif -%}{% if enable_thinking %}<think>{% endif %}"#;
        let caps = from_template(t);
        assert!(caps.supported && caps.can_disable);
        assert_eq!(caps.levels, vec!["low", "high", "xhigh"]);
    }

    #[test]
    fn effort_without_named_levels_gets_the_generic_three_and_cannot_be_switched_off() {
        let caps = from_template("{{ reasoning_effort }}");
        assert_eq!(caps.levels, vec!["low", "medium", "high"]);
        assert!(!caps.can_disable);
    }

    #[test]
    fn a_thinking_switch_alone_offers_budget_levels_and_off() {
        let caps = from_template("{% if enable_thinking %}<think>\n{% endif %}");
        assert!(caps.supported && caps.can_disable);
        assert_eq!(caps.levels, vec!["low", "medium", "high"]);
    }

    #[test]
    fn a_plain_template_has_no_reasoning() {
        let caps = from_template("{% for m in messages %}{{ m.content }}{% endfor %}");
        assert!(!caps.supported && caps.levels.is_empty());
    }
}
