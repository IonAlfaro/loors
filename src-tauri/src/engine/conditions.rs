//! Conditions over data: `{{reference}} <operator> <value>`.
//!
//! A value that cannot be compared is an error, never a silent `false`: a flow that routes money
//! must not take a branch because a field was missing or was not a number.

use super::types::ExecutionContext;

/// Longest first, so `>=` is not read as `>`.
const OPERATORS: [&str; 7] = ["==", "!=", ">=", "<=", ">", "<", "contains"];

pub(crate) struct Condition<'a> {
    reference: &'a str,
    operator: &'a str,
    value: &'a str,
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|v| v.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

fn number(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

/// `None` when `expr` is not a condition over data or is malformed.
pub(crate) fn parse(expr: &str) -> Option<Condition<'_>> {
    let (reference, rest) = expr.trim().strip_prefix("{{")?.split_once("}}")?;
    let rest = rest.trim();
    if reference.trim().is_empty() || reference.contains('{') {
        return None;
    }
    if rest == "is empty" || rest == "is not empty" {
        return Some(Condition {
            reference,
            operator: rest,
            value: "",
        });
    }
    let operator = OPERATORS.into_iter().find(|op| rest.starts_with(op))?;
    let value = rest[operator.len()..].trim();
    if value.is_empty() {
        return None;
    }
    let ordering = matches!(operator, ">" | ">=" | "<" | "<=");
    if ordering && !value.contains("{{") && number(unquote(value)).is_none() {
        return None;
    }
    Some(Condition {
        reference,
        operator,
        value,
    })
}

pub(crate) fn evaluate(condition: &Condition<'_>, ctx: &ExecutionContext) -> Result<bool, String> {
    let name = condition.reference;
    let left = ctx
        .lookup(name)
        .ok_or_else(|| format!("The condition needs {{{{{name}}}}}, which has no value."))?;
    let left = left.trim();
    match condition.operator {
        "is empty" => return Ok(left.is_empty()),
        "is not empty" => return Ok(!left.is_empty()),
        _ => {}
    }
    let right = ctx.render_template(unquote(condition.value));
    let right = right.trim();
    let numbers = number(left).zip(number(right));
    Ok(match condition.operator {
        "contains" => left.contains(right),
        "==" => numbers.map_or(left == right, |(a, b)| a == b),
        "!=" => numbers.map_or(left != right, |(a, b)| a != b),
        operator => {
            let (a, b) = numbers.ok_or_else(|| {
                let shorten = |v: &str| v.chars().take(60).collect::<String>();
                format!(
                    "{{{{{name}}}}} {operator} needs two numbers, but got '{}' and '{}'.",
                    shorten(left),
                    shorten(right)
                )
            })?;
            match operator {
                ">" => a > b,
                ">=" => a >= b,
                "<" => a < b,
                _ => a <= b,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(expr: &str, output: &str) -> Result<bool, String> {
        let mut ctx = ExecutionContext::default();
        ctx.node_outputs.insert("inv".into(), output.into());
        evaluate(&parse(expr).expect("parses"), &ctx)
    }

    #[test]
    fn an_amount_field_routes_on_either_side_of_the_limit() {
        let expr = "{{node:inv.total}} > 1000";
        assert!(!run(expr, r#"{"total": 999.99}"#).unwrap());
        assert!(run(expr, "```json\n{\"total\": 1000.01}\n```").unwrap());
        assert!(run(
            "{{node:inv.lines.0.sku}} == A1",
            r#"{"lines":[{"sku":"A1"}]}"#
        )
        .unwrap());
        assert!(run("{{node:inv.note}} is empty", r#"{"note": ""}"#).unwrap());
    }

    #[test]
    fn missing_and_non_numeric_values_are_errors() {
        let expr = "{{node:inv.total}} > 1000";
        assert!(run(expr, r#"{"amount": 5}"#)
            .unwrap_err()
            .contains("no value"));
        assert!(run(expr, r#"{"total": "1.234,50 €"}"#)
            .unwrap_err()
            .contains("two numbers"));
    }

    #[test]
    fn studio_and_engine_agree_on_what_a_condition_is() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../src/types/condition-cases.json")).unwrap();
        for (key, expected) in [("valid", true), ("invalid", false)] {
            for case in cases[key].as_array().unwrap() {
                let expr = case.as_str().unwrap();
                assert_eq!(
                    crate::engine::control_flow_nodes::is_valid_condition(expr),
                    expected,
                    "{expr}"
                );
            }
        }
    }
}
