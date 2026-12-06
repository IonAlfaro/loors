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

#[cfg(test)]
mod tests {
    use super::*;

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
