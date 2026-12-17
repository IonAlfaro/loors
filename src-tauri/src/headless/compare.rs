//! What changed between two published versions, step by step. Computed on the server so that
//! values that look like credentials never leave it: the change is reported, not the value.

use serde_json::{json, Value};
use std::collections::BTreeMap;

const SHOWN: usize = 300;

/// Settings whose value is not shown.
fn sensitive(key: &str, value: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let value = value.trim();
    // A lone `${…}` only names where the credential is.
    if value.starts_with("${") && value.find('}') == Some(value.len() - 1) {
        return false;
    }
    let named = [
        "password", "token", "secret", "apikey", "api_key", "header", "auth", "webhook", "cookie",
    ];
    let url_with_data = value.contains("://") && (value.contains('?') || value.contains('@'));
    named.iter().any(|part| key.contains(part)) || url_with_data
}

fn shown(key: &str, value: Option<&Value>) -> Value {
    let text = match value {
        None | Some(Value::Null) => return Value::Null,
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    if !text.is_empty() && sensitive(key, &text) {
        return json!("••••");
    }
    if text.chars().count() > SHOWN {
        return json!(format!("{}…", text.chars().take(SHOWN).collect::<String>()));
    }
    json!(text)
}

struct Step<'a> {
    title: String,
    kind: &'a str,
    config: BTreeMap<&'a str, &'a Value>,
    sub: Option<&'a Value>,
}

fn steps(graph: &Value) -> BTreeMap<&str, Step<'_>> {
    graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let id = node["id"].as_str()?;
            let data = &node["data"];
            let config = data["config"].as_object();
            Some((
                id,
                Step {
                    title: data["title"].as_str().unwrap_or(id).to_string(),
                    kind: data["kind"].as_str().unwrap_or_default(),
                    config: config
                        .into_iter()
                        .flatten()
                        .filter(|(key, _)| *key != "workflowGraph")
                        .map(|(key, value)| (key.as_str(), value))
                        .collect(),
                    sub: config.and_then(|c| c.get("workflowGraph")),
                },
            ))
        })
        .collect()
}

fn connections(graph: &Value, steps: &BTreeMap<&str, Step<'_>>) -> Vec<String> {
    let title = |id: &Value| {
        let id = id.as_str().unwrap_or_default();
        steps.get(id).map_or(id, |s| s.title.as_str()).to_string()
    };
    graph["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|edge| {
            let exit = match edge["sourceHandle"].as_str() {
                None | Some("exec") => String::new(),
                Some(handle) => format!(" ({handle})"),
            };
            format!(
                "{}{exit} → {}",
                title(&edge["source"]),
                title(&edge["target"])
            )
        })
        .collect()
}

#[derive(Default)]
struct Changes {
    added: Vec<String>,
    removed: Vec<String>,
    changed: Vec<Value>,
    connected: Vec<String>,
    disconnected: Vec<String>,
}

fn walk(before: &Value, after: &Value, prefix: &str, depth: u8, out: &mut Changes) {
    let (old, new) = (steps(before), steps(after));
    for (id, step) in &new {
        let name = format!("{prefix}{}", step.title);
        let Some(previous) = old.get(id) else {
            out.added.push(name);
            continue;
        };
        let mut change = |field: &str, from: Value, to: Value| {
            out.changed
                .push(json!({"step": name, "field": field, "before": from, "after": to}));
        };
        if previous.title != step.title {
            change("title", json!(previous.title), json!(step.title));
        }
        if previous.kind != step.kind {
            change("kind", json!(previous.kind), json!(step.kind));
        }
        let mut keys: Vec<&str> = previous
            .config
            .keys()
            .chain(step.config.keys())
            .copied()
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let (from, to) = (previous.config.get(key), step.config.get(key));
            if from != to {
                change(key, shown(key, from.copied()), shown(key, to.copied()));
            }
        }
        if let (Some(from), Some(to), true) = (previous.sub, step.sub, depth < 5) {
            walk(from, to, &format!("{name} › "), depth + 1, out);
        }
    }
    out.removed.extend(
        old.iter()
            .filter(|(id, _)| !new.contains_key(*id))
            .map(|(_, step)| format!("{prefix}{}", step.title)),
    );
    let (from, to) = (connections(before, &old), connections(after, &new));
    let missing = |list: &[String], other: &[String]| {
        list.iter()
            .filter(|c| !other.contains(c))
            .map(|c| format!("{prefix}{c}"))
            .collect::<Vec<_>>()
    };
    out.connected.extend(missing(&to, &from));
    out.disconnected.extend(missing(&from, &to));
}

pub(super) fn diff(before: &Value, after: &Value) -> Value {
    let mut out = Changes::default();
    walk(before, after, "", 0, &mut out);
    json!({
        "added": out.added,
        "removed": out.removed,
        "changed": out.changed,
        "connected": out.connected,
        "disconnected": out.disconnected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_settings_and_connections_without_credentials() {
        let node = |id: &str, config: Value| json!({"id": id, "data": {"kind": "http_request", "title": id, "config": config}});
        let sub = |url: &str| json!({"nodes": [node("inner", json!({"url": url}))], "edges": []});
        let before = json!({"nodes": [
            node("a", json!({"url": "https://x.test/1", "headers": "Bearer old-value", "apiKey": "${secret:k}"})),
            node("gone", json!({})),
            node("s", json!({"workflowGraph": sub("https://x.test/old")})),
        ], "edges": [{"source": "a", "target": "gone", "sourceHandle": "exec"}]});
        let after = json!({"nodes": [
            node("a", json!({"url": "https://x.test/2?key=abc", "headers": "Bearer new-value", "apiKey": "${secret:other}"})),
            node("fresh", json!({})),
            node("s", json!({"workflowGraph": sub("https://x.test/new")})),
        ], "edges": [{"source": "a", "target": "fresh", "sourceHandle": "error"}]});
        let out = diff(&before, &after);
        assert_eq!(out["added"], json!(["fresh"]));
        assert_eq!(out["removed"], json!(["gone"]));
        assert_eq!(out["connected"], json!(["a (error) → fresh"]));
        assert_eq!(out["disconnected"], json!(["a → gone"]));
        let text = out["changed"].to_string();
        assert!(
            !text.contains("-value") && !text.contains("key=abc"),
            "{text}"
        );
        assert!(text.contains("${secret:other}"));
        assert!(text.contains("s › inner"));
        assert!(!text.contains("workflowGraph"));
        assert_eq!(diff(&before, &before)["changed"], json!([]));
    }
}
