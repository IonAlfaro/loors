//! Reads what models write: verdicts, routes, tool calls and JSON, however they wrap it.

use super::*;

#[cfg(test)]
pub(super) fn parse_judge_json(raw: &str) -> (bool, String) {
    parse_judge_verdict(raw, false)
}

#[cfg(test)]
pub(super) fn parse_judge_verdict(raw: &str, strict: bool) -> (bool, String) {
    structured_verdict(raw, strict).unwrap_or_else(|| (false, "Invalid verdict".into()))
}

pub(super) fn structured_verdict(raw: &str, strict: bool) -> Option<(bool, String)> {
    let trimmed = raw.trim();
    let candidate = trimmed
        .strip_prefix("```json")
        .and_then(|body| body.strip_suffix("```"))
        .unwrap_or(trimmed)
        .trim();
    let verdict: Value = serde_json::from_str(candidate).ok()?;
    let decision = verdict.get("decision")?.as_str()?.to_lowercase();
    let reason = verdict.get("reason")?.as_str()?.trim();
    if reason.is_empty() {
        return None;
    }
    let passed = match decision.as_str() {
        "pass" => true,
        "fail" => false,
        "keep" | "done" | "approved" | "true" if !strict => true,
        _ => return None,
    };
    Some((passed, reason.to_string()))
}

pub(super) fn sanitize_route_id(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::new();
    let mut invalid_run = false;
    for c in raw.trim().to_ascii_lowercase().chars() {
        let valid = c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        if valid || !invalid_run {
            cleaned.push(if valid { c } else { '_' });
        }
        invalid_run = !valid;
    }
    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() || trimmed == "fallback" || trimmed.ends_with("_ref") {
        fallback.to_string()
    } else {
        trimmed
    }
}

pub(super) fn parse_dispatcher_routes(raw: Option<&Value>) -> Vec<DispatcherRoute> {
    let mut out = Vec::new();
    if let Some(Value::Array(arr)) = raw {
        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let raw_id = obj.get("id").and_then(Value::as_str).unwrap_or("");
            let id = sanitize_route_id(raw_id, &format!("route_{}", idx + 1));
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            if !out.iter().any(|r: &DispatcherRoute| r.id == id) {
                out.push(DispatcherRoute {
                    id,
                    label,
                    description,
                });
            }
        }
    }
    if out.is_empty() {
        out.push(DispatcherRoute {
            id: "route_a".into(),
            label: "Route A".into(),
            description: "First option".into(),
        });
        out.push(DispatcherRoute {
            id: "route_b".into(),
            label: "Route B".into(),
            description: "Second option".into(),
        });
        out.push(DispatcherRoute {
            id: "route_c".into(),
            label: "Route C".into(),
            description: "Third option".into(),
        });
    }
    out
}

pub(super) fn parse_dispatcher_verdict(
    raw: &str,
    routes: &[DispatcherRoute],
) -> Option<(String, String)> {
    let parsed = parse_json_output(raw, "object").ok()?;
    let route_raw = parsed.get("route")?.as_str()?.trim();
    if route_raw.is_empty() {
        return None;
    }
    let reason = parsed
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Classified by LLM Router")
        .to_string();

    if route_raw.eq_ignore_ascii_case("fallback") {
        return Some(("fallback".to_string(), reason));
    }
    if let Some(matched) = routes.iter().find(|r| r.id == route_raw) {
        return Some((matched.id.clone(), reason));
    }
    if let Some(matched) = routes
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(route_raw) || r.label.eq_ignore_ascii_case(route_raw))
    {
        return Some((matched.id.clone(), reason));
    }
    None
}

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

pub(crate) fn parse_json_output(raw: &str, expect_type: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty output — expected valid JSON.".to_string());
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        Ok(value)
    } else {
        let obj_span = trimmed
            .find('{')
            .zip(trimmed.rfind('}'))
            .filter(|(s, e)| e > s);
        let arr_span = trimmed
            .find('[')
            .zip(trimmed.rfind(']'))
            .filter(|(s, e)| e > s);
        let chosen = match expect_type {
            "array" => arr_span.or(obj_span),
            "object" => obj_span.or(arr_span),
            _ => match (obj_span, arr_span) {
                (Some(o), Some(a)) => {
                    if o.0 <= a.0 {
                        Some(o)
                    } else {
                        Some(a)
                    }
                }
                (Some(o), None) => Some(o),
                (None, Some(a)) => Some(a),
                (None, None) => None,
            },
        };
        let Some((s, e)) = chosen else {
            return Err("No JSON object or array found in output.".to_string());
        };
        serde_json::from_str::<Value>(&trimmed[s..=e])
            .map_err(|err| format!("Invalid JSON syntax: {err}"))
    }
}

pub(super) fn transform_json(
    raw: &str,
    root: &str,
    fields: Option<&Value>,
) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Field {
        pointer: String,
        name: String,
    }

    let input = parse_json_output(raw, "any")?;
    let selected = input
        .pointer(root)
        .ok_or_else(|| format!("Root path {root:?} was not found."))?;
    let fields = match fields {
        Some(fields) => serde_json::from_value::<Vec<Field>>(fields.clone())
            .map_err(|error| format!("Invalid field rules: {error}"))?,
        None => Vec::new(),
    };
    if fields.is_empty() {
        return Ok(selected.to_string());
    }

    let mut names = HashSet::new();
    for field in &fields {
        if field.name.trim().is_empty() {
            return Err("Each field rule needs an output name.".into());
        }
        if !names.insert(&field.name) {
            return Err(format!("Duplicate output name {:?}.", field.name));
        }
        if !field.pointer.is_empty() && !field.pointer.starts_with('/') {
            return Err(format!(
                "Field path {:?} must start with '/'.",
                field.pointer
            ));
        }
    }

    let project = |value: &Value| {
        let mut output = serde_json::Map::new();
        for field in &fields {
            let value = value.pointer(&field.pointer).ok_or_else(|| {
                format!(
                    "Field path {:?} was not found for {:?}.",
                    field.pointer, field.name
                )
            })?;
            output.insert(field.name.clone(), value.clone());
        }
        Ok::<_, String>(Value::Object(output))
    };
    let output = match selected {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    project(item).map_err(|error| format!("Item {}: {error}", index + 1))
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        value => project(value)?,
    };
    Ok(output.to_string())
}

pub(super) fn validate_json_output(
    raw: &str,
    expect_type: &str,
    required_keys: &[String],
) -> Result<String, String> {
    let slice = parse_json_output(raw, expect_type)?;

    match expect_type {
        "object" if !slice.is_object() => {
            return Err("Expected a JSON object {...}.".to_string());
        }
        "array" if !slice.is_array() => {
            return Err("Expected a JSON array [...].".to_string());
        }
        _ => {}
    }

    if let Some(obj) = slice.as_object() {
        let missing: Vec<&str> = required_keys
            .iter()
            .filter(|k| match obj.get(k.as_str()) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.trim().is_empty(),
                _ => false,
            })
            .map(|k| k.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Missing required JSON keys: {}",
                missing.join(", ")
            ));
        }
    } else if !required_keys.is_empty() && expect_type == "object" {
        return Err("Expected JSON object with required keys.".to_string());
    }

    serde_json::to_string(&slice).map_err(|e| e.to_string())
}

pub(super) fn parse_email_list(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn parse_attachment_paths(
    raw: &str,
    workspace: &str,
) -> Result<Vec<std::path::PathBuf>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed)
            .map_err(|e| format!("Invalid JSON list of attachments: {e}"))?
    } else {
        trimmed
            .split(['\n', ',', ';'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let mut paths = Vec::new();
    for item in items {
        let resolved = crate::tools::resolve_safe_path(workspace, &item)?;
        paths.push(resolved);
    }
    Ok(paths)
}

#[cfg(test)]
mod rows_tests {
    use super::parse_json_output;

    #[test]
    fn rows_in_a_code_fence_or_after_a_sentence_are_read_as_a_list() {
        for raw in [
            "```json\n[{\"Sku\":\"A1\"},{\"Sku\":\"B2\"}]\n```",
            "Here are the rows:\n[{\"Sku\":\"A1\"},{\"Sku\":\"B2\"}]",
        ] {
            let rows = parse_json_output(raw, "any").unwrap();
            assert_eq!(rows.as_array().map(Vec::len), Some(2), "{raw}");
        }
        let one = parse_json_output("```json\n{\"Sku\":\"A1\"}\n```", "any").unwrap();
        assert_eq!(one["Sku"], "A1");
    }
}
