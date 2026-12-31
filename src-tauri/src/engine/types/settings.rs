//! Reading the settings of a node as the type each one has.
//!
//! A setting that is missing, or saved with another type, takes its default: a workflow written by
//! hand or by a model runs with what it does say.

use super::GraphNode;
use serde_json::Value;

impl GraphNode {
    /// The setting as it is saved.
    pub fn setting(&self, key: &str) -> Option<&Value> {
        self.data.config.get(key)
    }

    /// A text, exactly as it was written.
    pub(crate) fn text(&self, key: &str, default: &str) -> String {
        self.setting(key)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .to_string()
    }

    /// A text without the spaces around it.
    pub(crate) fn trimmed(&self, key: &str, default: &str) -> String {
        self.setting(key)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .trim()
            .to_string()
    }

    /// A text without the spaces around it, if anything is left.
    pub(crate) fn optional(&self, key: &str) -> Option<String> {
        Some(self.trimmed(key, "")).filter(|text| !text.is_empty())
    }

    pub(crate) fn flag(&self, key: &str, default: bool) -> bool {
        self.setting(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    pub(crate) fn number(&self, key: &str, default: u64) -> u64 {
        self.setting(key).and_then(Value::as_u64).unwrap_or(default)
    }

    pub(crate) fn decimal(&self, key: &str, default: f32) -> f32 {
        self.setting(key)
            .and_then(Value::as_f64)
            .map_or(default, |value| value as f32)
    }

    /// The texts of a list; other elements are left out.
    pub(crate) fn texts(&self, key: &str) -> Vec<String> {
        self.setting(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::types::GraphNode;
    use serde_json::json;

    #[test]
    fn a_setting_of_another_type_takes_its_default() {
        let node: GraphNode = serde_json::from_value(json!({
            "id": "n",
            "data": { "kind": "shell", "title": "N", "config": {
                "command": "  ls ", "timeout": "soon", "on": true, "count": 3,
                "names": ["a", 1, "b"], "blank": "  "
            }}
        }))
        .unwrap();
        assert_eq!(node.text("command", ""), "  ls ");
        assert_eq!(node.trimmed("command", ""), "ls");
        assert_eq!(node.optional("blank"), None);
        assert_eq!(node.number("timeout", 30), 30);
        assert_eq!(node.number("count", 0), 3);
        assert!(node.flag("on", false) && !node.flag("command", false));
        assert_eq!(node.texts("names"), ["a", "b"]);
    }
}
