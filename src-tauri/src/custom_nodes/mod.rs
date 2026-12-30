//! Node kinds a person defines, stored as JSON files.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldDef {
    pub key: String,
    pub label: String,
    pub field_type: String, // "text" | "textarea" | "number"
    #[serde(default)]
    pub default_value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomNodeDef {
    pub id: String,
    pub label: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default)]
    pub description: String,
    /// "shell" | "prompt" | "http"
    pub runner: String,
    #[serde(default)]
    pub command_template: String,
    #[serde(default)]
    pub prompt_template: String,
    #[serde(default)]
    pub http_method: String,
    #[serde(default)]
    pub http_url: String,
    #[serde(default)]
    pub http_headers: String,
    #[serde(default)]
    pub http_body: String,
    #[serde(default)]
    pub branch_on_exit: bool,
    #[serde(default)]
    pub fields: Vec<CustomFieldDef>,
}

fn default_category() -> String {
    "Custom".to_string()
}

fn default_accent() -> String {
    "#f472b6".to_string()
}

pub fn global_custom_nodes_dir() -> PathBuf {
    crate::paths::loors_data_dir().join("custom_nodes")
}

pub fn list_custom_nodes(workspace: &str) -> Vec<CustomNodeDef> {
    let mut dirs_to_scan = vec![global_custom_nodes_dir()];

    let ws = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace)
    };
    dirs_to_scan.push(ws.join(".loors").join("nodes"));

    let mut nodes = Vec::new();
    for dir in dirs_to_scan {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
            {
                if let Ok(raw) = fs::read_to_string(&path) {
                    if let Ok(def) = serde_json::from_str::<CustomNodeDef>(&raw) {
                        nodes.push(def);
                    }
                }
            }
        }
    }

    without_repeated_ids(nodes)
}

/// Sorted by label, keeping the first node found with each id.
fn without_repeated_ids(mut nodes: Vec<CustomNodeDef>) -> Vec<CustomNodeDef> {
    let mut seen = std::collections::HashSet::new();
    nodes.retain(|node| seen.insert(node.id.clone()));
    nodes.sort_by(|a, b| a.label.cmp(&b.label));
    nodes
}

/// The id as it is used for the file name, so it cannot point outside the folder.
fn file_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

pub fn save_custom_node(mut def: CustomNodeDef) -> Result<String, String> {
    let dir = global_custom_nodes_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create the custom_nodes folder: {e}"))?;
    let safe_id = file_id(&def.id);
    let final_id = if safe_id.trim_matches('-').is_empty() {
        // No usable id: take a free one instead of writing over another node.
        (1..)
            .map(|n| format!("custom-{n}"))
            .find(|id| !dir.join(format!("{id}.json")).exists())
            .unwrap_or_default()
    } else {
        safe_id
    };
    def.id = final_id.clone();

    let path = dir.join(format!("{final_id}.json"));
    let raw = serde_json::to_string_pretty(&def)
        .map_err(|e| format!("Could not serialize the custom node: {e}"))?;
    crate::safe_write::replace_file(&path, raw.as_bytes())
        .map_err(|e| format!("Could not save the custom node: {e}"))?;
    Ok(path.to_string_lossy().to_string())
}

pub fn delete_custom_node(id: &str) -> Result<(), String> {
    let path = global_custom_nodes_dir().join(format!("{}.json", file_id(id)));
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Could not delete the custom node: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, label: &str) -> CustomNodeDef {
        serde_json::from_value(serde_json::json!({"id": id, "label": label, "runner": "shell"}))
            .unwrap()
    }

    #[test]
    fn a_node_is_listed_once_however_it_is_labelled() {
        let listed = without_repeated_ids(vec![
            node("lint", "Lint"),
            node("build", "Build"),
            node("lint", "A lint of the project"),
        ]);
        let labels: Vec<_> = listed.iter().map(|n| n.label.as_str()).collect();
        assert_eq!(labels, ["Build", "Lint"]);
    }

    #[test]
    fn ids_stay_inside_the_folder_and_do_not_collide() {
        // Other tests point the data directory elsewhere while they run.
        let _env = crate::connections::tests::authorization::ENV_LOCK.blocking_lock();
        let dir = global_custom_nodes_dir();
        fs::create_dir_all(&dir).unwrap();
        let outside = dir.parent().unwrap().join("outside-custom-nodes.json");
        fs::write(&outside, "{}").unwrap();
        delete_custom_node("../outside-custom-nodes").unwrap();
        assert!(outside.exists());
        fs::remove_file(&outside).unwrap();

        let first = save_custom_node(node("", "日本")).unwrap();
        let second = save_custom_node(node("", "中国")).unwrap();
        assert_ne!(first, second);
        for path in [first, second] {
            let id = PathBuf::from(path);
            delete_custom_node(id.file_stem().unwrap().to_str().unwrap()).unwrap();
            assert!(!id.exists());
        }
    }
}
