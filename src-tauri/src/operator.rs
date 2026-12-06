//! Workflows an operator may launch without being able to edit anything: the ones a builder
//! has published, with the typed inputs they ask for.
//!
//! Publication lives in the workflow itself, on its entry node (`task_input` or `trigger`):
//! `publishedForOperators: true`, an optional `description` and an optional `inputSchema`
//! (a JSON Schema object). The values an operator submits are checked against the schema and
//! put into the entry node's text before the run starts.
use crate::engine::{gate_form, WorkflowGraph};
use serde::Serialize;
use serde_json::{json, Value};

const MAX_INPUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedWorkflow {
    pub name: String,
    pub description: String,
    pub input_schema: Option<Value>,
}

fn entry_node(graph: &WorkflowGraph) -> Option<usize> {
    graph
        .nodes
        .iter()
        .position(|n| matches!(n.data.kind.as_str(), "task_input" | "trigger"))
}

/// The text field of the entry node that inputs are written into.
fn text_key(kind: &str) -> &'static str {
    if kind == "trigger" {
        "payloadTemplate"
    } else {
        "prompt"
    }
}

/// `Some` when the graph is published for operators.
pub fn describe(name: &str, graph: &WorkflowGraph) -> Option<PublishedWorkflow> {
    let node = &graph.nodes[entry_node(graph)?];
    if node
        .data
        .config
        .get("publishedForOperators")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return None;
    }
    let text = |key: &str| {
        node.data
            .config
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let input_schema = gate_form::parse_schema(&text("inputSchema")).ok().flatten();
    Some(PublishedWorkflow {
        name: name.to_string(),
        description: text("description"),
        input_schema,
    })
}

/// Every published workflow in the library; unreadable or malformed files are skipped.
pub fn list_published() -> Vec<PublishedWorkflow> {
    crate::list_saved_workflows_blocking()
        .into_iter()
        .filter_map(|entry| {
            let raw = crate::load_workflow_from_library_blocking(entry.path).ok()?;
            let graph: WorkflowGraph = serde_json::from_str(&raw).ok()?;
            describe(&entry.name, &graph)
        })
        .collect()
}

/// A value as it reads inside a prompt. `{{` is broken up so that what a person types can never
/// be taken for one of the run's own variables.
fn plain(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    text.replace("{{", "{ {")
}

fn fill(template: &str, inputs: &serde_json::Map<String, Value>) -> (String, bool) {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut used = false;
    while let Some(start) = rest.find("{{input.") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 8..];
        match after.find("}}") {
            Some(end) => {
                out.push_str(
                    &inputs
                        .get(after[..end].trim())
                        .map(plain)
                        .unwrap_or_default(),
                );
                used = true;
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    (out, used)
}

/// Checks `inputs` against the workflow's schema and returns the graph ready to run.
pub fn prepare(mut graph: WorkflowGraph, inputs: &Value) -> Result<WorkflowGraph, String> {
    let index = entry_node(&graph).ok_or("This workflow has no entry node")?;
    let inputs = if inputs.is_null() {
        json!({})
    } else {
        inputs.clone()
    };
    if inputs.to_string().len() > MAX_INPUT_BYTES {
        return Err("The inputs are too large".into());
    }
    let map = inputs
        .as_object()
        .ok_or("The inputs must be a JSON object")?
        .clone();
    let node = &mut graph.nodes[index];
    let schema_text = node
        .data
        .config
        .get("inputSchema")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(schema) = gate_form::parse_schema(&schema_text)? {
        gate_form::validate_submission(&schema, &inputs)?;
    }
    if map.is_empty() {
        return Ok(graph);
    }
    let key = text_key(&node.data.kind);
    let current = node
        .data
        .config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (mut text, used) = fill(&current, &map);
    if !used {
        let lines: Vec<String> = map
            .iter()
            .map(|(k, v)| format!("- {k}: {}", plain(v)))
            .collect();
        if !text.trim().is_empty() {
            text.push_str("\n\n");
        }
        text.push_str("Inputs:\n");
        text.push_str(&lines.join("\n"));
    }
    node.data
        .config
        .insert(key.to_string(), Value::String(text));
    Ok(graph)
}

/// The graph an operator launches: the published workflow `name` with `inputs` applied.
pub fn launch_graph(name: &str, inputs: &Value) -> Result<WorkflowGraph, String> {
    let entry = crate::list_saved_workflows_blocking()
        .into_iter()
        .find(|e| e.name == name)
        .ok_or("This workflow is not available")?;
    let raw = crate::load_workflow_from_library_blocking(entry.path)?;
    let graph: WorkflowGraph =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid workflow: {e}"))?;
    // Same answer for "missing" and "not published": an operator cannot probe the library.
    describe(name, &graph).ok_or("This workflow is not available")?;
    prepare(graph, inputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(kind: &str, config: Value) -> WorkflowGraph {
        serde_json::from_value(json!({
            "name": "wf",
            "nodes": [{"id": "n1", "data": {"kind": kind, "title": "Start", "config": config}}],
            "edges": []
        }))
        .unwrap()
    }

    #[test]
    fn only_workflows_published_on_their_entry_node_are_listed() {
        let published = graph(
            "task_input",
            json!({"publishedForOperators": true, "description": "Monthly close",
            "inputSchema": "{\"type\":\"object\",\"required\":[\"month\"],\"properties\":{\"month\":{\"type\":\"string\"}}}"}),
        );
        let found = describe("close", &published).unwrap();
        assert_eq!(
            (found.name.as_str(), found.description.as_str()),
            ("close", "Monthly close")
        );
        assert_eq!(found.input_schema.unwrap()["required"][0], json!("month"));
        assert!(describe("x", &graph("task_input", json!({"prompt": "hi"}))).is_none());
        assert!(describe(
            "x",
            &graph("task_input", json!({"publishedForOperators": "yes"}))
        )
        .is_none());
        assert!(describe(
            "x",
            &graph("condition", json!({"publishedForOperators": true}))
        )
        .is_none());
    }

    #[test]
    fn inputs_are_checked_against_the_schema_before_anything_runs() {
        let config = json!({"prompt": "Close {{input.month}} for {{input.team}}",
            "inputSchema": "{\"type\":\"object\",\"required\":[\"month\"],\"properties\":{\"month\":{\"type\":\"string\"},\"team\":{\"type\":\"string\"}}}"});
        assert!(
            prepare(graph("task_input", config.clone()), &json!({"team": "ops"}))
                .unwrap_err()
                .contains("month")
        );
        assert!(prepare(graph("task_input", config.clone()), &json!({"month": 5})).is_err());
        assert!(prepare(graph("task_input", config.clone()), &json!("text")).is_err());
        let ready = prepare(
            graph("task_input", config),
            &json!({"month": "May", "team": "ops"}),
        )
        .unwrap();
        assert_eq!(
            ready.nodes[0].data.config["prompt"],
            json!("Close May for ops")
        );
    }

    #[test]
    fn inputs_without_a_placeholder_are_appended_and_cannot_forge_variables() {
        let ready = prepare(
            graph("task_input", json!({"prompt": "Summarise"})),
            &json!({"topic": "{{memory}} and {{git_diff}}", "n": 3}),
        )
        .unwrap();
        let prompt = ready.nodes[0].data.config["prompt"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(prompt.starts_with("Summarise\n\nInputs:\n"));
        assert!(
            prompt.contains("- n: 3") && prompt.contains("{ {memory}}"),
            "{prompt}"
        );
        assert!(!prompt.contains("{{memory}}"));
        // A trigger takes the text in its payload template; no inputs leaves the graph alone.
        let trig = prepare(graph("trigger", json!({})), &json!({"a": "b"})).unwrap();
        assert_eq!(
            trig.nodes[0].data.config["payloadTemplate"],
            json!("Inputs:\n- a: b")
        );
        let same = prepare(graph("task_input", json!({"prompt": "p"})), &json!({})).unwrap();
        assert_eq!(same.nodes[0].data.config["prompt"], json!("p"));
        assert!(prepare(
            graph("task_input", json!({})),
            &json!({"x": "a".repeat(70_000)})
        )
        .unwrap_err()
        .contains("too large"));
    }
}
