//! Small JSON Schema checker for structured model output.
//!
//! Supports the subset that matters for answers from a model: `type` (also as a list),
//! `enum`, `const`, `properties`, `required`, `additionalProperties: false`, `items`,
//! `minItems`/`maxItems`, `minLength`/`maxLength`, `minimum`/`maximum`, `anyOf`/`oneOf`.
//! Anything else in the schema is ignored, so a richer schema never rejects a valid answer.

use serde_json::Value;

const MAX_ERRORS: usize = 8;
const MAX_DEPTH: usize = 32;

/// Returns what is wrong with `value` (empty when it fits). Paths read like `$.items[2].total`.
pub fn validate(schema: &Value, value: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    check(schema, value, "$", 0, &mut errors);
    errors
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "number" => value.is_number(),
        "integer" => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|f| f.fract() == 0.0)
        }
        other => type_name(value) == other,
    }
}

fn fail(errors: &mut Vec<String>, path: &str, msg: String) {
    if errors.len() < MAX_ERRORS {
        errors.push(format!("{path}: {msg}"));
    }
}

fn check(schema: &Value, value: &Value, path: &str, depth: usize, errors: &mut Vec<String>) {
    if errors.len() >= MAX_ERRORS {
        return;
    }
    if depth > MAX_DEPTH {
        fail(errors, path, "schema nesting exceeds limit".into());
        return;
    }
    if schema == &Value::Bool(false) {
        fail(errors, path, "is not allowed by the schema".into());
        return;
    }
    if schema == &Value::Bool(true) {
        return;
    }
    let Some(schema) = schema.as_object() else {
        return;
    };

    if let Some(expected) = schema.get("type") {
        let names: Vec<&str> = match expected {
            Value::String(s) => vec![s.as_str()],
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !names.is_empty() && !names.iter().any(|n| type_matches(n, value)) {
            fail(
                errors,
                path,
                format!("expected {}, got {}", names.join(" or "), type_name(value)),
            );
            return;
        }
    }
    if let Some(Value::Array(options)) = schema.get("enum") {
        if !options.contains(value) {
            fail(
                errors,
                path,
                format!("must be one of {}", Value::Array(options.clone())),
            );
        }
    }
    if let Some(expected) = schema.get("const") {
        if expected != value {
            fail(errors, path, format!("must equal {expected}"));
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(options)) = schema.get(key) {
            let matching = options
                .iter()
                .filter(|option| {
                    let mut option_errors = Vec::new();
                    check(option, value, path, depth + 1, &mut option_errors);
                    option_errors.is_empty()
                })
                .count();
            if matching == 0 || (key == "oneOf" && matching > 1) {
                fail(
                    errors,
                    path,
                    format!(
                        "does not satisfy {key} ({matching} of {} match)",
                        options.len()
                    ),
                );
            }
        }
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(required)) = schema.get("required") {
                for name in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(name) {
                        fail(errors, path, format!("missing required property '{name}'"));
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(properties) = properties {
                for (name, sub) in properties {
                    if let Some(child) = map.get(name) {
                        check(sub, child, &format!("{path}.{name}"), depth + 1, errors);
                    }
                }
            }
            if let Some(additional) = schema.get("additionalProperties") {
                for (name, child) in map {
                    if properties.is_some_and(|p| p.contains_key(name)) {
                        continue;
                    }
                    if additional == &Value::Bool(false) {
                        fail(errors, path, format!("unexpected property '{name}'"));
                    } else {
                        check(
                            additional,
                            child,
                            &format!("{path}.{name}"),
                            depth + 1,
                            errors,
                        );
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                if (items.len() as u64) < min {
                    fail(
                        errors,
                        path,
                        format!("needs at least {min} items, has {}", items.len()),
                    );
                }
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                if items.len() as u64 > max {
                    fail(
                        errors,
                        path,
                        format!("allows at most {max} items, has {}", items.len()),
                    );
                }
            }
            if let Some(sub) = schema.get("items") {
                for (i, item) in items.iter().enumerate() {
                    check(sub, item, &format!("{path}[{i}]"), depth + 1, errors);
                }
            }
        }
        Value::String(text) => {
            let len = text.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if len < min {
                    fail(errors, path, format!("must have at least {min} characters"));
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                if len > max {
                    fail(errors, path, format!("must have at most {max} characters"));
                }
            }
        }
        Value::Number(n) => {
            let n = n.as_f64().unwrap_or(0.0);
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if n < min {
                    fail(errors, path, format!("must be >= {min}"));
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if n > max {
                    fail(errors, path, format!("must be <= {max}"));
                }
            }
        }
        _ => {}
    }
}

/// Pulls the JSON value out of a model answer: bare JSON, a fenced block, or JSON surrounded by prose.
pub fn extract_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str(trimmed) {
        return Some(v);
    }
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```JSON"))
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim_end().trim_end_matches("```").trim());
    if let Some(inner) = unfenced {
        if let Ok(v) = serde_json::from_str(inner) {
            return Some(v);
        }
    }
    // First balanced {...} or [...] in the text.
    let bytes = trimmed.as_bytes();
    let start = bytes.iter().position(|b| *b == b'{' || *b == b'[')?;
    let mut stream = serde_json::Deserializer::from_str(&trimmed[start..]).into_iter::<Value>();
    stream.next()?.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "required": ["name", "total"],
            "additionalProperties": false,
            "properties": {
                "name": {"type": "string", "minLength": 1},
                "total": {"type": "number", "minimum": 0},
                "kind": {"enum": ["invoice", "credit"]},
                "lines": {"type": "array", "items": {"type": "object", "required": ["qty"], "properties": {"qty": {"type": "integer"}}}}
            }
        })
    }

    #[test]
    fn a_fitting_value_has_no_errors_and_a_wrong_one_names_each_problem() {
        assert!(validate(
            &schema(),
            &json!({"name": "ACME", "total": 12.5, "kind": "invoice", "lines": [{"qty": 2}]})
        )
        .is_empty());
        let errors = validate(
            &schema(),
            &json!({"name": "", "total": "12", "kind": "refund", "extra": 1, "lines": [{"qty": 1.5}, {}]}),
        );
        let all = errors.join("\n");
        assert!(all.contains("$.name: must have at least 1"), "{all}");
        assert!(
            all.contains("$.total: expected number, got string"),
            "{all}"
        );
        assert!(all.contains("$.kind: must be one of"), "{all}");
        assert!(all.contains("unexpected property 'extra'"), "{all}");
        assert!(
            all.contains("$.lines[0].qty: expected integer, got number"),
            "{all}"
        );
        assert!(
            all.contains("$.lines[1]: missing required property 'qty'"),
            "{all}"
        );
        assert!(validate(&schema(), &json!([]))
            .join("")
            .contains("expected object"));
    }

    #[test]
    fn json_is_found_in_fences_and_prose() {
        assert_eq!(extract_json(r#"{"a":1}"#), Some(json!({"a": 1})));
        assert_eq!(
            extract_json("```json\n{\"a\": 1}\n```"),
            Some(json!({"a": 1}))
        );
        assert_eq!(
            extract_json("Aquí tienes:\n{\"a\": [1, 2]} ¡Listo!"),
            Some(json!({"a": [1, 2]}))
        );
        assert_eq!(extract_json("sin json"), None);
    }

    #[test]
    fn unknown_keywords_never_reject() {
        assert!(validate(
            &json!({"type": "string", "format": "email", "pattern": "^x"}),
            &json!("anything")
        )
        .is_empty());
    }

    #[test]
    fn boolean_and_schema_valued_additional_properties_follow_schema_rules() {
        assert!(validate(&json!(false), &json!(null))
            .iter()
            .any(|e| e.contains("not allowed")));
        assert!(validate(&json!(true), &json!(null)).is_empty());
        let schema = json!({"type":"object", "properties":{"known":{"type":"string"}}, "additionalProperties":{"type":"integer"}});
        assert!(validate(&schema, &json!({"known":"ok", "extra":2})).is_empty());
        assert!(validate(&schema, &json!({"extra":"bad"}))
            .iter()
            .any(|e| e.contains("expected integer")));
    }

    #[test]
    fn alternatives_preserve_the_schema_depth_limit() {
        let mut schema = json!({"type":"string"});
        for _ in 0..MAX_DEPTH + 3 {
            schema = json!({"anyOf":[schema]});
        }
        assert!(!validate(&schema, &json!("value")).is_empty());
    }
}
