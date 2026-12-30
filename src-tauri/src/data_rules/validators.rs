//! The checks behind the rules: identity numbers, bank codes, dates, cards.

use super::rules::{
    check_pack, digits_only, load_pack, lookup, parse_number, text_of, valid_cif, valid_iban,
    valid_nie, valid_nif, valid_tax_id, Failure,
};
use serde_json::Value;

/// US Social Security Number: `123-45-6789` or nine digits; no 000, 666 or 9xx area, no 00 group, no 0000 serial.
pub fn valid_ssn(raw: &str) -> bool {
    let t = raw.trim();
    let shaped =
        t.len() == 9 || (t.len() == 11 && t.as_bytes()[3] == b'-' && t.as_bytes()[6] == b'-');
    let Some(d) = digits_only(t, &['-']).filter(|d| shaped && d.len() == 9) else {
        return false;
    };
    let area = d[0] * 100 + d[1] * 10 + d[2];
    let group = d[3] * 10 + d[4];
    let serial = d[5] * 1000 + d[6] * 100 + d[7] * 10 + d[8];
    area != 0 && area != 666 && area < 900 && group != 0 && serial != 0
}

/// US Employer Identification Number: `12-3456789` or nine digits with an assigned prefix.
pub fn valid_ein(raw: &str) -> bool {
    let t = raw.trim();
    let shaped = t.len() == 9 || (t.len() == 10 && t.as_bytes()[2] == b'-');
    let Some(d) = digits_only(t, &['-']).filter(|d| shaped && d.len() == 9) else {
        return false;
    };
    let prefix = d[0] * 10 + d[1];
    !matches!(
        prefix,
        0 | 7 | 8 | 9 | 17 | 18 | 19 | 28 | 29 | 49 | 69 | 70 | 78 | 79 | 89 | 96 | 97
    )
}

/// ABA routing number: nine digits whose weighted sum (3,7,1) is a multiple of 10.
pub fn valid_us_routing(raw: &str) -> bool {
    let Some(d) = digits_only(raw, &[' ', '-']).filter(|d| d.len() == 9) else {
        return false;
    };
    (3 * (d[0] + d[3] + d[6]) + 7 * (d[1] + d[4] + d[7]) + (d[2] + d[5] + d[8])) % 10 == 0
}

/// ZIP code: `12345` or ZIP+4 `12345-6789`.
pub fn valid_us_zip(raw: &str) -> bool {
    let t = raw.trim();
    match t.len() {
        5 => t.bytes().all(|b| b.is_ascii_digit()),
        10 => {
            t.as_bytes()[5] == b'-'
                && t.bytes()
                    .enumerate()
                    .all(|(i, b)| i == 5 || b.is_ascii_digit())
        }
        _ => false,
    }
}

/// North American number: ten digits (optional leading `+1`/`1`), area code and exchange not starting with 0 or 1.
pub fn valid_us_phone(raw: &str) -> bool {
    let t = raw.trim();
    if !t
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+'))
    {
        return false;
    }
    let mut d: Vec<u32> = t.chars().filter_map(|c| c.to_digit(10)).collect();
    if d.len() == 11 && d[0] == 1 {
        d.remove(0);
    }
    d.len() == 10 && d[0] >= 2 && d[3] >= 2
}

/// Two-letter USPS code of a state, DC or a territory (case-insensitive).
pub fn valid_us_state(raw: &str) -> bool {
    const CODES: &[&str] = &[
        "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "FL", "GA", "HI", "ID", "IL", "IN", "IA",
        "KS", "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE", "NV", "NH", "NJ",
        "NM", "NY", "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD", "TN", "TX", "UT", "VT",
        "VA", "WA", "WV", "WI", "WY", "DC", "PR", "GU", "VI", "AS", "MP",
    ];
    CODES.contains(&raw.trim().to_ascii_uppercase().as_str())
}

pub fn valid_luhn(raw: &str) -> bool {
    let digits: Vec<u32> = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '-'))
        .map(|c| c.to_digit(10))
        .collect::<Option<_>>()
        .unwrap_or_default();
    digits.len() >= 8
        && digits
            .iter()
            .rev()
            .enumerate()
            .map(|(i, d)| {
                if i % 2 == 1 {
                    let x = d * 2;
                    if x > 9 {
                        x - 9
                    } else {
                        x
                    }
                } else {
                    *d
                }
            })
            .sum::<u32>()
            % 10
            == 0
}

/// `(year, month, day)` of a real calendar date written as `iso` (`2025-03-31`), `dmy`
/// (`31/03/2025`) or `mdy` (`03/31/2025`).
pub fn parse_date(raw: &str, format: &str) -> Option<(i32, u32, u32)> {
    let raw = raw.trim();
    let sep = if format == "iso" { '-' } else { '/' };
    let parts: Vec<&str> = raw
        .split(|c| c == sep || (format != "iso" && (c == '-' || c == '.')))
        .collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let n: Vec<i32> = parts
        .iter()
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let (y, m, d) = match format {
        "dmy" => (n[2], n[1], n[0]),
        "mdy" => (n[2], n[0], n[1]),
        _ => {
            if parts[0].len() != 4 {
                return None;
            }
            (n[0], n[1], n[2])
        }
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    ((1..=days).contains(&d) && (1000..=9999).contains(&y)).then_some((y, m as u32, d as u32))
}

pub(super) fn sortable(date: (i32, u32, u32)) -> i64 {
    date.0 as i64 * 10_000 + date.1 as i64 * 100 + date.2 as i64
}

/// One rule being applied to one record, with the pieces every check shares.
pub(super) struct RuleCheck<'a> {
    pub(super) data: &'a Value,
    pub(super) rule: &'a Value,
    pub(super) check: &'a str,
    pub(super) field: &'a str,
    pub(super) custom: Option<&'a str>,
}

impl RuleCheck<'_> {
    /// A failure on `field`, worded by the rule's own message when it has one.
    pub(super) fn failure_on(&self, field: &str, default: String) -> Failure {
        Failure::new(
            field,
            self.check,
            self.custom.map(str::to_string).unwrap_or(default),
        )
    }

    pub(super) fn fail(&self, default: String) -> Option<Failure> {
        Some(self.failure_on(self.field, default))
    }

    /// Fails with `message` unless the value is `valid`.
    pub(super) fn require(&self, valid: bool, message: String) -> Option<Failure> {
        if valid {
            None
        } else {
            self.fail(message)
        }
    }

    pub(super) fn rule_str(&self, key: &str) -> Option<&str> {
        self.rule.get(key).and_then(Value::as_str)
    }
}

pub(super) fn check_one(data: &Value, rule: &Value) -> Option<Failure> {
    let ctx = RuleCheck {
        data,
        rule,
        check: rule.get("check").and_then(Value::as_str).unwrap_or(""),
        field: rule.get("field").and_then(Value::as_str).unwrap_or(""),
        custom: rule.get("message").and_then(Value::as_str),
    };
    if ctx.check == "sum" {
        return check_sum(&ctx);
    }
    let value = lookup(data, ctx.field);
    let text = value.map(text_of).unwrap_or_default();
    if text.is_empty() {
        let optional = rule.get("optional").and_then(Value::as_bool) == Some(true);
        return (!optional || ctx.check == "required")
            .then(|| ctx.failure_on(ctx.field, format!("{} is missing", ctx.field)));
    }
    check_value(&ctx, value.unwrap_or(&Value::Null), &text)
}

/// The listed fields must add up to the `equals` field, within a tolerance.
pub(super) fn check_sum(ctx: &RuleCheck<'_>) -> Option<Failure> {
    let fields: Vec<&str> = ctx
        .rule
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let equals = ctx.rule_str("equals").unwrap_or("");
    let tolerance = ctx
        .rule
        .get("tolerance")
        .and_then(Value::as_f64)
        .unwrap_or(0.01)
        .abs();
    let label = if equals.is_empty() { "sum" } else { equals };
    let mut total = 0.0;
    for name in &fields {
        match lookup(ctx.data, name).and_then(parse_number) {
            Some(n) => total += n,
            None => {
                return Some(ctx.failure_on(label, format!("{name} is missing or not a number")))
            }
        }
    }
    let Some(expected) = lookup(ctx.data, equals).and_then(parse_number) else {
        return Some(ctx.failure_on(label, format!("{equals} is missing or not a number")));
    };
    ((total - expected).abs() > tolerance + 1e-9).then(|| {
        ctx.failure_on(
            label,
            format!(
                "{} adds up to {total:.2}, not {expected:.2}",
                fields.join(" + ")
            ),
        )
    })
}

/// Applies a non-empty value's check.
pub(super) fn check_value(ctx: &RuleCheck<'_>, value: &Value, text: &str) -> Option<Failure> {
    let field = ctx.field;
    match ctx.check {
        "required" => None,
        "spanish_id" => ctx.require(
            valid_nif(text) || valid_nie(text) || valid_cif(text),
            format!("{field} is not a valid NIF, NIE or CIF"),
        ),
        "nif" => ctx.require(valid_nif(text), format!("{field} is not a valid NIF")),
        "nie" => ctx.require(valid_nie(text), format!("{field} is not a valid NIE")),
        "cif" => ctx.require(valid_cif(text), format!("{field} is not a valid CIF")),
        "tax_id" => check_tax_id(ctx, text),
        "pack" => {
            let name = ctx.rule_str("name").unwrap_or("");
            match load_pack(name).and_then(|spec| check_pack(&spec, text)) {
                Ok(()) => None,
                Err(why) => ctx.fail(format!("{field}: {why}")),
            }
        }
        "ssn" => ctx.require(valid_ssn(text), format!("{field} is not a valid SSN")),
        "ein" => ctx.require(valid_ein(text), format!("{field} is not a valid EIN")),
        "us_routing" => ctx.require(
            valid_us_routing(text),
            format!("{field} is not a valid ABA routing number"),
        ),
        "us_zip" => ctx.require(
            valid_us_zip(text),
            format!("{field} is not a valid ZIP code"),
        ),
        "us_phone" => ctx.require(
            valid_us_phone(text),
            format!("{field} is not a valid US phone number"),
        ),
        "us_state" => ctx.require(
            valid_us_state(text),
            format!("{field} is not a US state code"),
        ),
        "iban" => ctx.require(valid_iban(text), format!("{field} is not a valid IBAN")),
        "luhn" => ctx.require(
            valid_luhn(text),
            format!("{field} does not pass the Luhn check"),
        ),
        "number" => ctx.require(
            parse_number(value).is_some(),
            format!("{field} is not a number"),
        ),
        "range" => check_range(ctx, value),
        "date" => check_date(ctx, text),
        "regex" => check_regex(ctx, text),
        "enum" => check_enum(ctx, text),
        "email" => {
            let ok = text.split_once('@').is_some_and(|(l, d)| {
                !l.is_empty()
                    && d.contains('.')
                    && !d.starts_with('.')
                    && !d.ends_with('.')
                    && !text.contains(char::is_whitespace)
            });
            ctx.require(ok, format!("{field} is not an e-mail address"))
        }
        _ => None,
    }
}

pub(super) fn check_tax_id(ctx: &RuleCheck<'_>, text: &str) -> Option<Failure> {
    let field = ctx.field;
    let country = ctx.rule_str("country").unwrap_or("");
    match valid_tax_id(country, text) {
        Some(true) => None,
        Some(false) => ctx.fail(format!(
            "{field} is not a valid {} tax id",
            country.to_ascii_uppercase()
        )),
        None => ctx.fail(format!(
            "{field}: tax id checks are not built in for \"{country}\""
        )),
    }
}

pub(super) fn check_range(ctx: &RuleCheck<'_>, value: &Value) -> Option<Failure> {
    let field = ctx.field;
    let Some(n) = parse_number(value) else {
        return ctx.fail(format!("{field} is not a number"));
    };
    let below = ctx
        .rule
        .get("min")
        .and_then(Value::as_f64)
        .is_some_and(|min| n < min);
    let above = ctx
        .rule
        .get("max")
        .and_then(Value::as_f64)
        .is_some_and(|max| n > max);
    ctx.require(
        !(below || above),
        format!("{field} ({n}) is outside the allowed range"),
    )
}

pub(super) fn check_date(ctx: &RuleCheck<'_>, text: &str) -> Option<Failure> {
    let field = ctx.field;
    let format = ctx.rule_str("format").unwrap_or("iso");
    let Some(date) = parse_date(text, format) else {
        return ctx.fail(format!("{field} is not a valid date ({format})"));
    };
    let bound = |key: &str| {
        ctx.rule_str(key)
            .and_then(|d| parse_date(d, "iso"))
            .map(sortable)
    };
    let early = bound("min").is_some_and(|min| sortable(date) < min);
    let late = bound("max").is_some_and(|max| sortable(date) > max);
    ctx.require(
        !(early || late),
        format!("{field} ({text}) is outside the allowed dates"),
    )
}

pub(super) fn check_regex(ctx: &RuleCheck<'_>, text: &str) -> Option<Failure> {
    let field = ctx.field;
    let pattern = ctx.rule_str("pattern").unwrap_or("");
    match regex::RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .build()
    {
        Err(_) => ctx.fail(format!(
            "{field}: the pattern is not a valid regular expression"
        )),
        Ok(re) => ctx.require(
            re.is_match(text),
            format!("{field} does not match the expected format"),
        ),
    }
}

pub(super) fn check_enum(ctx: &RuleCheck<'_>, text: &str) -> Option<Failure> {
    let allowed: Vec<String> = ctx
        .rule
        .get("values")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(text_of).collect())
        .unwrap_or_default();
    ctx.require(
        allowed.iter().any(|a| a.eq_ignore_ascii_case(text)),
        format!("{} must be one of: {}", ctx.field, allowed.join(", ")),
    )
}

/// Every rule that `data` breaks, in rule order.
pub fn evaluate(data: &Value, rules: &[Value]) -> Vec<Failure> {
    rules
        .iter()
        .filter_map(|rule| check_one(data, rule))
        .collect()
}

/// One line per failure, for the log, the reviewer and `{{judge_reason}}`.
pub fn describe(failures: &[Failure]) -> String {
    failures
        .iter()
        .map(|f| format!("- {}", f.message))
        .collect::<Vec<_>>()
        .join("\n")
}
