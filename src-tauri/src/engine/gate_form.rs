//! Forms on Human Gates: the schema a reviewer fills in, the check applied to what they
//! submit, the difference from the pre-filled values and the four-eyes rule.
use super::types::HumanDecision;
use serde_json::{json, Map, Value};

const MAX_FORM_BYTES: usize = 256 * 1024;

/// Parses a node's `formSchema`. Empty means the gate has no form. A form is always an object.
pub fn parse_schema(raw: &str) -> Result<Option<Value>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.len() > MAX_FORM_BYTES {
        return Err("formSchema is too large".into());
    }
    let mut schema: Value =
        serde_json::from_str(raw).map_err(|e| format!("formSchema is not valid JSON: {e}"))?;
    // JSON maps are sorted when parsed; remember the order the author wrote the fields in.
    if let (Some(order), Some(obj)) = (property_order(raw), schema.as_object_mut()) {
        obj.insert("x-order".into(), Value::from(order));
    }
    if !schema.is_object()
        || schema
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t != "object")
    {
        return Err("formSchema must describe an object".into());
    }
    Ok(Some(schema))
}

/// Names of `properties` in the order they appear in the text.
fn property_order(raw: &str) -> Option<Vec<String>> {
    use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
    struct Keys(Vec<String>);
    impl<'de> serde::Deserialize<'de> for Keys {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Keys;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("an object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Keys, A::Error> {
                    let mut keys = Vec::new();
                    while let Some((k, _)) = m.next_entry::<String, IgnoredAny>()? {
                        keys.push(k);
                    }
                    Ok(Keys(keys))
                }
            }
            d.deserialize_map(V)
        }
    }
    #[derive(serde::Deserialize)]
    struct Top {
        properties: Option<Keys>,
    }
    serde_json::from_str::<Top>(raw)
        .ok()?
        .properties
        .map(|k| k.0)
}

/// Parses the pre-filled values; they must be a JSON object too.
pub fn parse_initial(rendered: &str) -> Option<Value> {
    serde_json::from_str::<Value>(rendered.trim())
        .ok()
        .filter(Value::is_object)
}

/// `Ok` when `data` satisfies `schema`; otherwise every problem found, in one message.
pub fn validate_submission(schema: &Value, data: &Value) -> Result<(), String> {
    if !data.is_object() {
        return Err("The form data must be a JSON object".into());
    }
    if data.to_string().len() > MAX_FORM_BYTES {
        return Err("The form data is too large".into());
    }
    let problems = crate::schema_check::validate(schema, data);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "The form data is not valid: {}",
            problems.join("; ")
        ))
    }
}

/// What the reviewer changed: `{"field": {"from": <pre-filled>, "to": <submitted>}}`.
/// A field the form added or removed shows `null` on the missing side.
pub fn diff(initial: Option<&Value>, data: &Value) -> Value {
    let empty = Map::new();
    let before = initial.and_then(Value::as_object).unwrap_or(&empty);
    let after = data.as_object().unwrap_or(&empty);
    let mut changes = Map::new();
    for key in before.keys().chain(after.keys()) {
        if changes.contains_key(key) {
            continue;
        }
        let (from, to) = (before.get(key), after.get(key));
        if from != to {
            changes.insert(key.clone(), json!({"from": from.cloned().unwrap_or(Value::Null), "to": to.cloned().unwrap_or(Value::Null)}));
        }
    }
    Value::Object(changes)
}

/// Applied before a decision reaches a waiting gate, whichever door it came through: an approval
/// must carry valid form data when the gate has a form, and a gate with the four-eyes rule
/// refuses the person who started the run. Gates the history does not know are not restricted.
pub fn authorize_decision(decision: &HumanDecision) -> Result<(), String> {
    let Some(Ok(Some(gate))) =
        crate::runstore::with_current(|store| store.get_gate(&decision.request_id))
    else {
        return Ok(());
    };
    if gate.status != "pending" {
        return Ok(());
    }
    if gate.four_eyes {
        let starter = crate::runstore::with_current(|store| store.run_starter(&gate.run_id))
            .and_then(Result::ok)
            .flatten();
        // A person deciding from an e-mail link is `link:<address>`; it is still that person.
        let deciding = decision
            .decided_by
            .as_deref()
            .map(|d| d.strip_prefix("link:").unwrap_or(d));
        match (starter.as_deref(), deciding) {
            (Some(started), Some(deciding)) if started == deciding => {
                return Err(
                    "Four-eyes rule: the person who started this run cannot decide its gate".into(),
                );
            }
            (_, None) => {
                return Err(
                    "Four-eyes rule: the decision must come from an identified person".into(),
                )
            }
            _ => {}
        }
    }
    if let (true, Some(schema)) = (decision.approved, gate.form_schema.as_ref()) {
        let data = decision
            .data
            .as_ref()
            .ok_or("This gate needs its form filled in before it can be approved")?;
        validate_submission(schema, data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({"type":"object","required":["total","currency"],"properties":{
            "total":{"type":"number","minimum":0},
            "currency":{"type":"string","enum":["EUR","USD"]},
            "note":{"type":"string"}}})
    }

    #[test]
    fn a_form_schema_must_be_an_object() {
        assert_eq!(parse_schema("  ").unwrap(), None);
        assert!(parse_schema("{").is_err());
        assert!(parse_schema("[]").is_err());
        assert!(parse_schema(r#"{"type":"string"}"#).is_err());
        assert!(parse_schema(&schema().to_string()).unwrap().is_some());
        assert_eq!(parse_initial("not json"), None);
        assert_eq!(parse_initial("[1]"), None);
        assert!(parse_initial(r#"{"total":1}"#).is_some());
    }

    #[test]
    fn a_submission_is_checked_against_the_schema() {
        assert!(validate_submission(&schema(), &json!({"total": 10.5, "currency": "EUR"})).is_ok());
        let error =
            validate_submission(&schema(), &json!({"total": -1, "currency": "GBP"})).unwrap_err();
        assert!(error.contains("not valid"), "{error}");
        assert!(
            validate_submission(&schema(), &json!({"currency": "EUR"})).is_err(),
            "required field missing"
        );
        assert!(validate_submission(&schema(), &json!([1])).is_err());
    }

    #[test]
    fn the_diff_lists_only_what_the_reviewer_changed() {
        let initial = json!({"total": 100, "currency": "EUR", "vat": 21});
        let data = json!({"total": 120, "currency": "EUR", "note": "ok"});
        let changes = diff(Some(&initial), &data);
        assert_eq!(
            changes,
            json!({
                "total": {"from": 100, "to": 120},
                "vat": {"from": 21, "to": null},
                "note": {"from": null, "to": "ok"}
            })
        );
        assert_eq!(diff(Some(&data), &data), json!({}));
        assert_eq!(
            diff(None, &json!({"a": 1})),
            json!({"a": {"from": null, "to": 1}})
        );
    }

    #[test]
    fn fields_keep_the_order_the_author_wrote() {
        let schema = parse_schema(r#"{"type":"object","properties":{"zeta":{"type":"string"},"alpha":{"type":"number"},"mid":{"type":"string"}}}"#).unwrap().unwrap();
        assert_eq!(
            schema["x-order"],
            serde_json::json!(["zeta", "alpha", "mid"])
        );
    }
}
