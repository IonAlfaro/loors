//! Reads the settings of a node, with their defaults.

use super::*;

/// Names and values written as a JSON object in a setting. The error does not repeat what is
/// written there, which may be a secret.
fn text_map(node: &GraphNode, key: &str, label: &str) -> Result<HashMap<String, String>, String> {
    let raw = config_str(node, key, "{}");
    if raw.trim().is_empty() {
        return Ok(HashMap::new());
    }
    serde_json::from_str(&raw).map_err(|err| {
        format!(
            "{label} must be a JSON object whose values are all text (line {}, column {})",
            err.line(),
            err.column()
        )
    })
}

/// The arguments written in one line, separated by spaces. One with spaces goes in double quotes,
/// whole or after an equals sign (`--root="C:\My files"`); any other quote is part of the text, so
/// JSON can be written as it is. The Studio reads them the same way (`commandArguments.ts`).
fn split_arguments(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let quoted = rest[..word_end].find('"').and_then(|open| {
            let name = &rest[..open];
            let opens = name.is_empty() || name.find('=') == Some(open - 1);
            let inside = &rest[open + 1..];
            let close = inside.find('"').filter(|_| opens)?;
            let after = &inside[close + 1..];
            let ends = after.is_empty() || after.starts_with(char::is_whitespace);
            ends.then(|| (format!("{name}{}", &inside[..close]), after))
        });
        let (argument, after) =
            quoted.unwrap_or_else(|| (rest[..word_end].to_string(), &rest[word_end..]));
        found.push(argument);
        rest = after.trim_start();
    }
    found
}

/// The server a node describes. Settings that cannot be read are an error: without them it would
/// connect with no credentials.
pub(super) fn mcp_config_from_node(node: &GraphNode) -> Result<McpServerConfig, String> {
    let name = config_str(node, "serverName", &node.data.title);
    let command = config_str(node, "command", "");
    let args_raw = config_str(node, "args", "");
    let args: Vec<String> = split_arguments(&args_raw);
    let url = config_str(node, "url", "").trim().to_string();
    // A server by address ignores the environment, and one by command has no headers.
    let (env, headers) = if url.is_empty() {
        (
            text_map(node, "envJson", "Environment variables")?,
            HashMap::new(),
        )
    } else {
        (HashMap::new(), text_map(node, "headersJson", "Headers")?)
    };
    let allowed_raw = config_str(node, "allowedTools", "");
    let allowed_tools: Vec<String> = allowed_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Ok(McpServerConfig {
        name,
        command,
        args,
        env,
        allowed_tools,
        url,
        connection: config_str(node, "connection", "").trim().to_string(),
        headers,
        allow_private_network: node
            .data
            .config
            .get("allowPrivateNetwork")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

pub(super) fn opt_config_str(node: &GraphNode, key: &str) -> Option<String> {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Reasoning effort used when a node leaves it unset: the same as the agent chat's default.
const DEFAULT_REASONING_EFFORT: &str = "medium";

/// The node's reasoning effort; an unset one is Medium, so what a run uses is always visible.
pub(super) fn node_reasoning_effort(node: &GraphNode) -> Option<String> {
    Some(
        opt_config_str(node, "reasoningEffort")
            .unwrap_or_else(|| DEFAULT_REASONING_EFFORT.to_string()),
    )
}

pub(super) fn config_str(node: &GraphNode, key: &str, default: &str) -> String {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| default.to_string())
}

pub(super) fn effective_workspace(
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    node: &GraphNode,
    ctx: &ExecutionContext,
) -> String {
    // 1. Pluggable Workspace node connected via `workspace_ref` handle
    let ws_nodes = find_connected_nodes_by_handle(graph, node_map, &node.id, "workspace_ref");
    if let Some(wn) = ws_nodes.first() {
        let p = config_str(wn, "path", "");
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return ctx.render_template(trimmed);
        }
    }
    // 2. Per-node override field in config
    let custom = config_str(node, "workspace", "");
    let trimmed = custom.trim();
    if trimmed.is_empty() {
        ctx.workspace.clone()
    } else {
        ctx.render_template(trimmed)
    }
}

pub(super) fn config_bool(node: &GraphNode, key: &str, default: bool) -> bool {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}

pub(super) fn config_u64(node: &GraphNode, key: &str, default: u64) -> u64 {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_u64())
        .unwrap_or(default)
}

pub(super) fn config_f32(node: &GraphNode, key: &str, default: f32) -> f32 {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_f64())
        .map(|v| v as f32)
        .unwrap_or(default)
}

pub(super) fn config_str_list(node: &GraphNode, key: &str) -> Vec<String> {
    node.data
        .config
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(config: Value) -> Result<McpServerConfig, String> {
        mcp_config_from_node(&GraphNode {
            id: "mcp".into(),
            data: crate::engine::types::GraphNodeData {
                kind: "mcp_server".into(),
                title: "Tools".into(),
                config: serde_json::from_value(config).unwrap(),
            },
        })
    }

    #[test]
    fn an_mcp_server_whose_credentials_cannot_be_read_is_an_error() {
        let command = |env: &str| read(serde_json::json!({"command": "x", "envJson": env}));
        assert_eq!(command(r#"{"A": "1"}"#).unwrap().env["A"], "1");
        assert!(command(" ").unwrap().env.is_empty());
        for wrong in [r#"{"TOKEN": "s3cret""#, r#""s3cret""#, r#"{"PORT": 80}"#] {
            let err = command(wrong).err().unwrap();
            assert!(err.starts_with("Environment variables"), "{err}");
            assert!(!err.contains("s3cret"), "{err}");
        }
        let url = |headers: &str| {
            read(
                serde_json::json!({"url": "https://x.test", "envJson": "{", "headersJson": headers}),
            )
        };
        assert_eq!(url(r#"{"X": "1"}"#).unwrap().headers["X"], "1");
        assert!(url("{X: 1}").err().unwrap().starts_with("Headers"));
    }
}

#[cfg(test)]
mod split_arguments_tests {
    use super::split_arguments;

    /// The same cases as `tests/commandArguments.test.mjs`.
    #[test]
    fn quotes_keep_spaces_together_and_json_stays_as_written() {
        let cases: [(&str, &[&str]); 6] = [
            ("", &[]),
            ("  -y  pkg ", &["-y", "pkg"]),
            (r#""C:\My files" x"#, &[r"C:\My files", "x"]),
            (r#"--root="C:\My files" x"#, &[r"--root=C:\My files", "x"]),
            (r#"--json {"a":1}"#, &["--json", r#"{"a":1}"#]),
            (r#""open end"#, &[r#""open"#, "end"]),
        ];
        for (line, expected) in cases {
            assert_eq!(split_arguments(line), expected, "{line}");
        }
    }
}
