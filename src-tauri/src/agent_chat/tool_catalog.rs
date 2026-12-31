use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) const ENABLE_TOOL: &str = "enable_tools";
pub(super) const INSTRUCTIONS: &str = "\nSome tools are loaded on demand. Use the tools already shown when they suffice. If the task needs another tool, call enable_tools with its name, then use the newly available tool on the next step. In large repositories, use grep_search to locate relevant code, then read a narrow line range around a match.";

// Tools a coding agent needs on most turns stay visible from the first
// request. Loading them on demand cost an extra inference per tool and, since
// tool definitions sit at the start of the prompt, a full prompt-cache
// re-prefill on local models. Rare and specialized tools remain deferred.
const INITIAL_TOOLS: &[&str] = &[
    "list_files",
    "find_files",
    "read_file",
    "grep_search",
    "edit_file",
    "write_file",
    "run_cmd",
    "git_diff",
    "web_search",
    "fetch_url",
    "search_knowledge",
    "knowledge_tree",
    "update_todo_list",
    "present_plan",
    "ask_question",
    "spawn_subagent",
    // Checking a page it built means opening it; loading the tool first costs a step.
    "browser_action",
];

fn name(definition: &Value) -> &str {
    definition["function"]["name"].as_str().unwrap_or_default()
}

// Keep tool arguments and structured model output on the same JSON Schema subset.
fn validate_schema(value: &Value, schema: &Value, _depth: usize) -> Result<(), String> {
    crate::schema_check::validate(schema, value)
        .into_iter()
        .next()
        .map_or(Ok(()), Err)
}

pub(super) struct ToolCatalog {
    definitions: Vec<Value>,
    visible: Option<HashSet<String>>,
}

impl ToolCatalog {
    pub(super) fn new(definitions: Vec<Value>, adaptive: bool, extra_tools: &[&str]) -> Self {
        let visible = adaptive.then(|| {
            definitions
                .iter()
                .map(name)
                .filter(|name| INITIAL_TOOLS.contains(name) || extra_tools.contains(name))
                .map(str::to_owned)
                .collect()
        });
        Self {
            definitions,
            visible,
        }
    }

    /// The tools shown so far, when they are loaded on demand.
    pub(super) fn visible_names(&self) -> Vec<String> {
        self.visible.iter().flatten().cloned().collect()
    }

    pub(super) fn request_tools(&self) -> Vec<Value> {
        let Some(visible) = &self.visible else {
            return self.definitions.clone();
        };
        let (mut tools, hidden): (Vec<_>, Vec<_>) = self
            .definitions
            .iter()
            .cloned()
            .partition(|tool| visible.contains(name(tool)));
        if !hidden.is_empty() {
            tools.push(json!({
                "type": "function",
                "function": {
                    "name": ENABLE_TOOL,
                    "description": "Load missing tools for the current task. The next step will show their parameters.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "names": {"type": "array", "minItems": 1, "items": {
                                "type": "string", "enum": hidden.iter().map(name).collect::<Vec<_>>()
                            }}
                        },
                        "required": ["names"]
                    }
                }
            }));
        }
        tools
    }

    // Recover from a rejected transport-level call without dispatching it.
    // The catalog was already filtered by work mode and isolation policy.
    pub(super) fn reveal_rejected_tool(&mut self, advertised: &[Value], tool: &str) -> bool {
        if advertised.iter().any(|definition| name(definition) == tool)
            || !self
                .definitions
                .iter()
                .any(|definition| name(definition) == tool)
        {
            return false;
        }
        self.visible
            .as_mut()
            .is_some_and(|visible| visible.insert(tool.to_owned()))
    }

    // Resolve against the tools advertised for this request, even within a batch of calls.
    pub(super) fn route(
        &mut self,
        advertised: &[Value],
        tool: &str,
        args: &Value,
    ) -> Option<Result<String, String>> {
        if !args.is_object() {
            return Some(Err("Tool arguments must be a JSON object.".into()));
        }
        if let Some(definition) = advertised
            .iter()
            .find(|definition| name(definition) == tool)
        {
            if let Some(schema) = definition["function"].get("parameters") {
                if let Err(error) = validate_schema(args, schema, 0) {
                    return Some(Err(error));
                }
            }
        }
        let Some(visible) = self.visible.as_mut() else {
            return if advertised.iter().any(|definition| name(definition) == tool)
                && self
                    .definitions
                    .iter()
                    .any(|definition| name(definition) == tool)
            {
                None
            } else {
                Some(Err("Tool unavailable in this session.".into()))
            };
        };
        let loadable = |tool: &str| {
            self.definitions
                .iter()
                .any(|definition| name(definition) == tool)
        };
        let advertised = |tool: &str| advertised.iter().any(|definition| name(definition) == tool);
        if tool == ENABLE_TOOL && advertised(tool) {
            let names = args["names"].as_array().filter(|names| !names.is_empty());
            let Some(names) = names else {
                return Some(Err(
                    "Provide a nonempty names array from the enable_tools list.".into(),
                ));
            };
            let names: Option<Vec<_>> = names.iter().map(Value::as_str).collect();
            let Some(names) = names.filter(|names| names.iter().all(|name| loadable(name))) else {
                return Some(Err("Use only tool names available in this session.".into()));
            };
            visible.extend(names.iter().map(|name| (*name).to_owned()));
            return Some(Ok(format!(
                "Loaded {}. Call the tools you need on the next step.",
                names.join(", ")
            )));
        }
        if advertised(tool) {
            return None;
        }
        if loadable(tool) {
            visible.insert(tool.to_owned());
            return Some(Err(format!(
                "Loaded {tool}. Retry on the next step using its tool definition."
            )));
        }
        Some(Err(
            "Tool unavailable in this session. Use a tool from the current list.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_required_types_and_extra_properties() {
        let schema = json!({"type":"object","required":["path"],"properties":{"path":{"type":"string"}},"additionalProperties":false});
        assert!(validate_schema(&json!({"path":"a"}), &schema, 0).is_ok());
        assert!(validate_schema(&json!({}), &schema, 0).is_err());
        assert!(validate_schema(&json!({"path":1}), &schema, 0).is_err());
        assert!(validate_schema(&json!({"path":"a","extra":true}), &schema, 0).is_err());
    }

    #[test]
    fn tool_arguments_use_the_shared_schema_subset() {
        let schema = json!({
            "type": "object",
            "properties": {"count": {"type": ["integer", "null"]}},
            "additionalProperties": {"type": "string"}
        });
        assert!(validate_schema(&json!({"count": 1.0, "label": "ok"}), &schema, 0).is_ok());
        assert!(validate_schema(&json!({"label": 1}), &schema, 0).is_err());
        assert!(validate_schema(&json!({"count": false}), &schema, 0).is_err());
    }

    fn catalog(adaptive: bool) -> ToolCatalog {
        ToolCatalog::new(
            ["read_file", "edit_file", "docker_exec", "mcp__example"]
                .into_iter()
                .map(|name| json!({"function": {"name": name}}))
                .collect(),
            adaptive,
            &[],
        )
    }

    #[test]
    fn loads_only_requested_tools_in_the_next_request() {
        let mut catalog = catalog(true);
        let first = catalog.request_tools();
        assert_eq!(
            first.iter().map(name).collect::<Vec<_>>(),
            ["read_file", "edit_file", ENABLE_TOOL]
        );
        assert!(matches!(
            catalog.route(&first, ENABLE_TOOL, &json!({"names": ["docker_exec"]})),
            Some(Ok(_))
        ));
        assert!(matches!(
            catalog.route(&first, "docker_exec", &json!({})),
            Some(Err(_))
        ));
        let second = catalog.request_tools();
        assert!(catalog.route(&second, "docker_exec", &json!({})).is_none());
        assert!(!second
            .iter()
            .any(|definition| name(definition) == "mcp__example"));
    }

    #[test]
    fn rejects_unavailable_names_without_loading_partial_requests() {
        let mut catalog = catalog(true);
        let first = catalog.request_tools();
        assert!(matches!(
            catalog.route(
                &first,
                ENABLE_TOOL,
                &json!({"names": ["docker_exec", "unknown"]})
            ),
            Some(Err(_))
        ));
        assert!(matches!(
            catalog.route(&first, "unknown", &json!({})),
            Some(Err(_))
        ));
        assert_eq!(catalog.request_tools(), first);
        assert!(matches!(
            catalog.route(&first, "mcp__example", &json!({})),
            Some(Err(_))
        ));
        assert!(catalog
            .request_tools()
            .iter()
            .any(|definition| name(definition) == "mcp__example"));
    }

    #[test]
    fn rejected_transport_call_can_reveal_only_a_permitted_hidden_tool() {
        let mut catalog = catalog(true);
        let first = catalog.request_tools();
        assert!(!catalog.reveal_rejected_tool(&first, "unknown"));
        assert!(!catalog.reveal_rejected_tool(&first, "read_file"));
        assert!(catalog.reveal_rejected_tool(&first, "mcp__example"));
        assert!(!catalog.reveal_rejected_tool(&first, "mcp__example"));
        assert!(!first
            .iter()
            .any(|definition| name(definition) == "mcp__example"));
        let second = catalog.request_tools();
        assert!(second
            .iter()
            .any(|definition| name(definition) == "mcp__example"));
        assert!(catalog.route(&second, "mcp__example", &json!({})).is_none());
    }

    #[test]
    fn essential_tools_are_visible_without_loading() {
        let catalog = ToolCatalog::new(
            [
                "read_file",
                "run_cmd",
                "git_diff",
                "browser_action",
                "docker_exec",
            ]
            .into_iter()
            .map(|name| json!({"function": {"name": name}}))
            .collect(),
            true,
            &[],
        );
        assert_eq!(
            catalog.request_tools().iter().map(name).collect::<Vec<_>>(),
            [
                "read_file",
                "run_cmd",
                "git_diff",
                "browser_action",
                ENABLE_TOOL
            ]
        );
    }

    #[test]
    fn full_catalog_keeps_its_original_tools() {
        let mut catalog = catalog(false);
        let tools = catalog.request_tools();
        assert_eq!(tools.len(), 4);
        assert!(catalog.route(&tools, "docker_exec", &json!({})).is_none());
        assert!(matches!(
            catalog.route(&tools, "unknown", &json!({})),
            Some(Err(_))
        ));
        assert!(matches!(
            catalog.route(&tools, "docker_exec", &Value::Null),
            Some(Err(_))
        ));
        assert!(matches!(
            catalog.route(&[], "docker_exec", &json!({})),
            Some(Err(_))
        ));
    }

    #[test]
    fn requested_initial_tools_must_exist_in_the_filtered_catalog() {
        let definitions = catalog(false).request_tools();
        let tools =
            ToolCatalog::new(definitions, true, &["docker_exec", "not_available"]).request_tools();
        assert!(tools
            .iter()
            .any(|definition| name(definition) == "docker_exec"));
        assert!(!tools
            .iter()
            .any(|definition| name(definition) == "not_available"));
    }
}
