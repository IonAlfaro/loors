//! Deterministic checks on extracted data (invoice totals, tax ids, IBANs...). A language model
//! can read a document wrongly with full confidence, so what must be right is checked by code
//! and whatever fails goes to a person. The checks are heuristics about format and arithmetic;
//! they do not prove that a tax id or a bank account exists.
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub field: String,
    pub check: String,
    pub message: String,
}

impl Failure {
    fn new(field: &str, check: &str, message: impl Into<String>) -> Self {
        Self { field: field.to_string(), check: check.to_string(), message: message.into() }
    }
}

pub const MAX_RULES: usize = 200;

/// Parses a node's `rules` setting (a JSON array). Empty means no rules.
pub fn parse_rules(raw: &str) -> Result<Vec<Value>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let rules: Value = serde_json::from_str(raw).map_err(|e| format!("rules is not valid JSON: {e}"))?;
    let list = rules.as_array().ok_or("rules must be a JSON array")?;
    if list.len() > MAX_RULES {
        return Err(format!("rules has more than {MAX_RULES} entries"));
    }
    for (i, rule) in list.iter().enumerate() {
        let check = rule.get("check").and_then(Value::as_str).ok_or(format!("rule {} has no \"check\"", i + 1))?;
        if !KNOWN.contains(&check) {
            return Err(format!("rule {}: unknown check \"{check}\" (known: {})", i + 1, KNOWN.join(", ")));
        }
    }
    Ok(list.clone())
}

const KNOWN: &[&str] = &[
    "required", "spanish_id", "nif", "nie", "cif", "ssn", "ein", "us_routing", "us_zip", "us_phone", "us_state", "iban", "luhn", "date", "number", "range", "regex", "enum", "email", "sum",
];

/// Value at a dotted path (`customer.nif`, `lines.0.amount`).
fn lookup<'a>(data: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(data, |cur, part| match cur {
        Value::Object(map) => map.get(part),
        Value::Array(items) => part.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    })
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A number written as `1234.56`, `1.234,56`, `1,234.56` or `1234,56`.
pub fn parse_number(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return Some(n);
    }
    let text: String = value.as_str()?.chars().filter(|c| !c.is_whitespace() && *c != '€' && *c != '$' && *c != '£').collect();
    if text.is_empty() {
        return None;
    }
    let normalised = match (text.rfind(','), text.rfind('.')) {
        (Some(c), Some(d)) if c > d => text.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => text.replace(',', ""),
        (Some(_), None) => {
            // `1,234,567` is grouped thousands; a single comma is a decimal comma (`12,5`, `1234,56`).
            if text.matches(',').count() > 1 { text.replace(',', "") } else { text.replace(',', ".") }
        }
        _ => text,
    };
    normalised.parse::<f64>().ok().filter(|n| n.is_finite())
}

const NIF_LETTERS: &[u8] = b"TRWAGMYFPDXBNJZSQVHLCKE";

pub fn valid_nif(id: &str) -> bool {
    let id = id.to_ascii_uppercase();
    let b = id.as_bytes();
    b.len() == 9 && b[..8].iter().all(u8::is_ascii_digit) && {
        let n: u32 = id[..8].parse().unwrap_or(0);
        NIF_LETTERS[(n % 23) as usize] == b[8]
    }
}

pub fn valid_nie(id: &str) -> bool {
    let id = id.to_ascii_uppercase();
    let b = id.as_bytes();
    if b.len() != 9 || !matches!(b[0], b'X' | b'Y' | b'Z') || !b[1..8].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let prefix = match b[0] { b'X' => '0', b'Y' => '1', _ => '2' };
    let n: u32 = format!("{prefix}{}", &id[1..8]).parse().unwrap_or(0);
    NIF_LETTERS[(n % 23) as usize] == b[8]
}

pub fn valid_cif(id: &str) -> bool {
    let id = id.to_ascii_uppercase();
    let b = id.as_bytes();
    if b.len() != 9 || !b"ABCDEFGHJNPQRSUVW".contains(&b[0]) || !b[1..8].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let digits: Vec<u32> = b[1..8].iter().map(|c| (c - b'0') as u32).collect();
    let odd: u32 = digits.iter().step_by(2).map(|d| { let x = d * 2; x / 10 + x % 10 }).sum();
    let even: u32 = digits.iter().skip(1).step_by(2).sum();
    let control = (10 - (odd + even) % 10) % 10;
    let letter = b"JABCDEFGHI"[control as usize];
    let last = b[8];
    match b[0] {
        b'P' | b'Q' | b'R' | b'S' | b'N' | b'W' => last == letter,
        b'A' | b'B' | b'E' | b'H' => last == b'0' + control as u8,
        _ => last == letter || last == b'0' + control as u8,
    }
}

pub fn valid_iban(raw: &str) -> bool {
    let iban: String = raw.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    if !(15..=34).contains(&iban.len()) || !iban.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let b = iban.as_bytes();
    if !b[..2].iter().all(u8::is_ascii_alphabetic) || !b[2..4].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let mut rem: u32 = 0;
    for c in iban[4..].chars().chain(iban[..4].chars()) {
        let value = if c.is_ascii_digit() { c as u32 - '0' as u32 } else { c as u32 - 'A' as u32 + 10 };
        rem = if value >= 10 { (rem * 100 + value) % 97 } else { (rem * 10 + value) % 97 };
    }
    rem == 1
}

fn digits_only(raw: &str, separators: &[char]) -> Option<Vec<u32>> {
    raw.trim().chars().filter(|c| !separators.contains(c)).map(|c| c.to_digit(10)).collect()
}

/// US Social Security Number: `123-45-6789` or nine digits; no 000, 666 or 9xx area, no 00 group, no 0000 serial.
pub fn valid_ssn(raw: &str) -> bool {
    let t = raw.trim();
    let shaped = t.len() == 9 || (t.len() == 11 && t.as_bytes()[3] == b'-' && t.as_bytes()[6] == b'-');
    let Some(d) = digits_only(t, &['-']).filter(|d| shaped && d.len() == 9) else { return false };
    let area = d[0] * 100 + d[1] * 10 + d[2];
    let group = d[3] * 10 + d[4];
    let serial = d[5] * 1000 + d[6] * 100 + d[7] * 10 + d[8];
    area != 0 && area != 666 && area < 900 && group != 0 && serial != 0
}

/// US Employer Identification Number: `12-3456789` or nine digits with an assigned prefix.
pub fn valid_ein(raw: &str) -> bool {
    let t = raw.trim();
    let shaped = t.len() == 9 || (t.len() == 10 && t.as_bytes()[2] == b'-');
    let Some(d) = digits_only(t, &['-']).filter(|d| shaped && d.len() == 9) else { return false };
    let prefix = d[0] * 10 + d[1];
    !matches!(prefix, 0 | 7 | 8 | 9 | 17 | 18 | 19 | 28 | 29 | 49 | 69 | 70 | 78 | 79 | 89 | 96 | 97)
}

/// ABA routing number: nine digits whose weighted sum (3,7,1) is a multiple of 10.
pub fn valid_us_routing(raw: &str) -> bool {
    let Some(d) = digits_only(raw, &[' ', '-']).filter(|d| d.len() == 9) else { return false };
    (3 * (d[0] + d[3] + d[6]) + 7 * (d[1] + d[4] + d[7]) + (d[2] + d[5] + d[8])) % 10 == 0
}

/// ZIP code: `12345` or ZIP+4 `12345-6789`.
pub fn valid_us_zip(raw: &str) -> bool {
    let t = raw.trim();
    match t.len() {
        5 => t.bytes().all(|b| b.is_ascii_digit()),
        10 => t.as_bytes()[5] == b'-' && t.bytes().enumerate().all(|(i, b)| i == 5 || b.is_ascii_digit()),
        _ => false,
    }
}

/// North American number: ten digits (optional leading `+1`/`1`), area code and exchange not starting with 0 or 1.
pub fn valid_us_phone(raw: &str) -> bool {
    let t = raw.trim();
    if !t.chars().all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+')) {
        return false;
    }
    let mut d: Vec<u32> = t.chars().filter_map(|c| c.to_digit(10)).collect();
    if d.len() == 11 && d[0] == 1 { d.remove(0); }
    d.len() == 10 && d[0] >= 2 && d[3] >= 2
}

/// Two-letter USPS code of a state, DC or a territory (case-insensitive).
pub fn valid_us_state(raw: &str) -> bool {
    const CODES: &[&str] = &[
        "AL","AK","AZ","AR","CA","CO","CT","DE","FL","GA","HI","ID","IL","IN","IA","KS","KY","LA","ME","MD","MA","MI","MN","MS","MO",
        "MT","NE","NV","NH","NJ","NM","NY","NC","ND","OH","OK","OR","PA","RI","SC","SD","TN","TX","UT","VT","VA","WA","WV","WI","WY",
        "DC","PR","GU","VI","AS","MP",
    ];
    CODES.contains(&raw.trim().to_ascii_uppercase().as_str())
}

pub fn valid_luhn(raw: &str) -> bool {
    let digits: Vec<u32> = raw.chars().filter(|c| !matches!(c, ' ' | '-')).map(|c| c.to_digit(10)).collect::<Option<_>>().unwrap_or_default();
    digits.len() >= 8
        && digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 1 { let x = d * 2; if x > 9 { x - 9 } else { x } } else { *d }).sum::<u32>() % 10 == 0
}

/// `(year, month, day)` of a real calendar date written as `iso` (`2025-03-31`), `dmy`
/// (`31/03/2025`) or `mdy` (`03/31/2025`).
pub fn parse_date(raw: &str, format: &str) -> Option<(i32, u32, u32)> {
    let raw = raw.trim();
    let sep = if format == "iso" { '-' } else { '/' };
    let parts: Vec<&str> = raw.split(|c| c == sep || (format != "iso" && (c == '-' || c == '.'))).collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n: Vec<i32> = parts.iter().map(|p| p.parse().ok()).collect::<Option<_>>()?;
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
    let days = match m { 1 | 3 | 5 | 7 | 8 | 10 | 12 => 31, 4 | 6 | 9 | 11 => 30, 2 => if leap { 29 } else { 28 }, _ => return None };
    ((1..=days).contains(&d) && (1000..=9999).contains(&y)).then_some((y, m as u32, d as u32))
}

fn sortable(date: (i32, u32, u32)) -> i64 {
    date.0 as i64 * 10_000 + date.1 as i64 * 100 + date.2 as i64
}

fn check_one(data: &Value, rule: &Value) -> Option<Failure> {
    let check = rule.get("check").and_then(Value::as_str).unwrap_or("");
    let field = rule.get("field").and_then(Value::as_str).unwrap_or("");
    let custom = rule.get("message").and_then(Value::as_str);
    let fail = |default: String| Some(Failure::new(field, check, custom.map(str::to_string).unwrap_or(default)));
    if check == "sum" {
        let fields: Vec<&str> = rule.get("fields").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let equals = rule.get("equals").and_then(Value::as_str).unwrap_or("");
        let tolerance = rule.get("tolerance").and_then(Value::as_f64).unwrap_or(0.01).abs();
        let label = if equals.is_empty() { "sum" } else { equals };
        let mut total = 0.0;
        for name in &fields {
            match lookup(data, name).and_then(parse_number) {
                Some(n) => total += n,
                None => return Some(Failure::new(label, check, custom.map(str::to_string).unwrap_or(format!("{name} is missing or not a number")))),
            }
        }
        let Some(expected) = lookup(data, equals).and_then(parse_number) else {
            return Some(Failure::new(label, check, custom.map(str::to_string).unwrap_or(format!("{equals} is missing or not a number"))));
        };
        return ((total - expected).abs() > tolerance + 1e-9).then(|| {
            Failure::new(label, check, custom.map(str::to_string).unwrap_or(format!("{} adds up to {total:.2}, not {expected:.2}", fields.join(" + "))))
        });
    }
    let value = lookup(data, field);
    let text = value.map(text_of).unwrap_or_default();
    if text.is_empty() {
        let optional = rule.get("optional").and_then(Value::as_bool) == Some(true);
        return (!optional || check == "required").then(|| Failure::new(field, check, custom.map(str::to_string).unwrap_or(format!("{field} is missing"))));
    }
    let value = value.unwrap_or(&Value::Null);
    match check {
        "required" => None,
        "spanish_id" => (!(valid_nif(&text) || valid_nie(&text) || valid_cif(&text))).then(|| ()).and_then(|_| fail(format!("{field} is not a valid NIF, NIE or CIF"))),
        "nif" => (!valid_nif(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid NIF"))),
        "nie" => (!valid_nie(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid NIE"))),
        "cif" => (!valid_cif(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid CIF"))),
        "ssn" => (!valid_ssn(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid SSN"))),
        "ein" => (!valid_ein(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid EIN"))),
        "us_routing" => (!valid_us_routing(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid ABA routing number"))),
        "us_zip" => (!valid_us_zip(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid ZIP code"))),
        "us_phone" => (!valid_us_phone(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid US phone number"))),
        "us_state" => (!valid_us_state(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a US state code"))),
        "iban" => (!valid_iban(&text)).then(|| ()).and_then(|_| fail(format!("{field} is not a valid IBAN"))),
        "luhn" => (!valid_luhn(&text)).then(|| ()).and_then(|_| fail(format!("{field} does not pass the Luhn check"))),
        "number" => parse_number(value).is_none().then(|| ()).and_then(|_| fail(format!("{field} is not a number"))),
        "range" => match parse_number(value) {
            None => fail(format!("{field} is not a number")),
            Some(n) => {
                let below = rule.get("min").and_then(Value::as_f64).is_some_and(|min| n < min);
                let above = rule.get("max").and_then(Value::as_f64).is_some_and(|max| n > max);
                (below || above).then(|| ()).and_then(|_| fail(format!("{field} ({n}) is outside the allowed range")))
            }
        },
        "date" => {
            let format = rule.get("format").and_then(Value::as_str).unwrap_or("iso");
            match parse_date(&text, format) {
                None => fail(format!("{field} is not a valid date ({format})")),
                Some(date) => {
                    let bound = |key: &str| rule.get(key).and_then(Value::as_str).and_then(|d| parse_date(d, "iso")).map(sortable);
                    let early = bound("min").is_some_and(|min| sortable(date) < min);
                    let late = bound("max").is_some_and(|max| sortable(date) > max);
                    (early || late).then(|| ()).and_then(|_| fail(format!("{field} ({text}) is outside the allowed dates")))
                }
            }
        }
        "regex" => {
            let pattern = rule.get("pattern").and_then(Value::as_str).unwrap_or("");
            match regex::RegexBuilder::new(pattern).size_limit(1 << 20).build() {
                Err(_) => fail(format!("{field}: the pattern is not a valid regular expression")),
                Ok(re) => (!re.is_match(&text)).then(|| ()).and_then(|_| fail(format!("{field} does not match the expected format"))),
            }
        }
        "enum" => {
            let allowed: Vec<String> = rule.get("values").and_then(Value::as_array).map(|a| a.iter().map(text_of).collect()).unwrap_or_default();
            (!allowed.iter().any(|a| a.eq_ignore_ascii_case(&text))).then(|| ()).and_then(|_| fail(format!("{field} must be one of: {}", allowed.join(", "))))
        }
        "email" => {
            let ok = text.split_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.') && !text.contains(char::is_whitespace));
            (!ok).then(|| ()).and_then(|_| fail(format!("{field} is not an e-mail address")))
        }
        _ => None,
    }
}

/// Every rule that `data` breaks, in rule order.
pub fn evaluate(data: &Value, rules: &[Value]) -> Vec<Failure> {
    rules.iter().filter_map(|rule| check_one(data, rule)).collect()
}

/// One line per failure, for the log, the reviewer and `{{judge_reason}}`.
pub fn describe(failures: &[Failure]) -> String {
    failures.iter().map(|f| format!("- {}", f.message)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spanish_ids_are_checked_by_their_control_character() {
        assert!(valid_nif("12345678Z") && valid_nif("12345678z") && !valid_nif("12345678A") && !valid_nif("1234567Z"));
        assert!(valid_nie("X1234567L") && valid_nie("Y1234567X") && !valid_nie("X1234567A") && !valid_nie("A1234567L"));
        assert!(valid_cif("A58818501") && valid_cif("B12345674") && valid_cif("Q2826000H") && !valid_cif("A58818502") && !valid_cif("Z58818501"));
    }

    #[test]
    fn ibans_cards_and_dates_follow_their_standards() {
        assert!(valid_iban("ES91 2100 0418 4502 0005 1332") && valid_iban("GB82WEST12345698765432") && valid_iban("DE89370400440532013000"));
        assert!(!valid_iban("ES91 2100 0418 4502 0005 1333") && !valid_iban("ES91") && !valid_iban("1234567890123456"));
        assert!(valid_luhn("4539 1488 0343 6467") && valid_luhn("79927398713") && !valid_luhn("79927398710") && !valid_luhn("abc"));
        assert_eq!(parse_date("2024-02-29", "iso"), Some((2024, 2, 29)));
        assert_eq!(parse_date("29/02/2023", "dmy"), None);
        assert_eq!(parse_date("31/04/2025", "dmy"), None);
        assert_eq!(parse_date("03/31/2025", "mdy"), Some((2025, 3, 31)));
        assert_eq!(parse_date("25-03-01", "iso"), None);
    }

    #[test]
    fn numbers_are_read_in_spanish_and_english_notation() {
        for (text, expected) in [("1234.56", 1234.56), ("1.234,56", 1234.56), ("1,234.56", 1234.56), ("1234,56", 1234.56), ("12,5", 12.5), ("€ 1.000,00", 1000.0), ("-3", -3.0)] {
            assert_eq!(parse_number(&json!(text)), Some(expected), "{text}");
        }
        assert_eq!(parse_number(&json!(7.5)), Some(7.5));
        assert_eq!(parse_number(&json!("abc")), None);
        assert_eq!(parse_number(&json!(null)), None);
    }

    #[test]
    fn a_whole_invoice_is_checked_and_every_failure_is_reported() {
        let rules = parse_rules(r#"[
            {"field":"supplier.nif","check":"spanish_id"},
            {"field":"iban","check":"iban"},
            {"field":"date","check":"date","format":"dmy","max":"2030-01-01"},
            {"check":"sum","fields":["base","iva"],"equals":"total","tolerance":0.01},
            {"field":"total","check":"range","min":0,"max":50000},
            {"field":"currency","check":"enum","values":["EUR","USD"]},
            {"field":"po","check":"regex","pattern":"^PO-\\d{4}$","optional":true}
        ]"#).unwrap();
        let good = json!({"supplier":{"nif":"B12345674"},"iban":"ES9121000418450200051332","date":"31/03/2025","base":"100,00","iva":"21,00","total":"121,00","currency":"eur"});
        assert!(evaluate(&good, &rules).is_empty());
        let bad = json!({"supplier":{"nif":"B12345675"},"iban":"ES9121000418450200051333","date":"31/02/2025","base":100,"iva":21,"total":130,"currency":"GBP","po":"X"});
        let failures = evaluate(&bad, &rules);
        let checks: Vec<&str> = failures.iter().map(|f| f.check.as_str()).collect();
        assert_eq!(checks, ["spanish_id", "iban", "date", "sum", "enum", "regex"]);
        assert!(failures[3].message.contains("121.00") && failures[3].message.contains("130.00"), "{}", failures[3].message);
        assert!(describe(&failures).lines().count() == 6);
    }

    #[test]
    fn missing_values_fail_unless_optional_and_bad_rules_are_refused() {
        let data = json!({"a": "", "b": null});
        let rules = parse_rules(r#"[{"field":"a","check":"iban"},{"field":"missing","check":"nif","optional":true},{"field":"b","check":"required","optional":true},{"field":"c","check":"date","message":"Invoice date needed"}]"#).unwrap();
        let failures = evaluate(&data, &rules);
        assert_eq!(failures.iter().map(|f| f.field.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(failures[2].message, "Invoice date needed");
        assert!(parse_rules("").unwrap().is_empty());
        assert!(parse_rules("{}").is_err() && parse_rules("[{\"check\":\"nope\"}]").unwrap_err().contains("unknown check") && parse_rules("[{}]").is_err() && parse_rules("[").is_err());
        let nested = json!({"lines":[{"amount":"5"},{"amount":"x"}]});
        let rule = parse_rules(r#"[{"field":"lines.1.amount","check":"number"},{"field":"lines.0.amount","check":"number"}]"#).unwrap();
        assert_eq!(evaluate(&nested, &rule).len(), 1);
    }

    #[test]
    fn us_identifiers_follow_their_published_rules() {
        assert!(valid_ssn("123-45-6789") && valid_ssn("123456789"));
        assert!(!valid_ssn("000-12-3456") && !valid_ssn("666-12-3456") && !valid_ssn("900-12-3456") && !valid_ssn("123-00-6789") && !valid_ssn("123-45-0000") && !valid_ssn("12-345-6789"));
        assert!(valid_ein("12-3456789") && !valid_ein("00-1234567") && !valid_ein("07-1234567") && !valid_ein("123456-789"));
        assert!(valid_us_routing("021000021") && valid_us_routing("011401533") && !valid_us_routing("021000022"));
        assert!(valid_us_zip("90210") && valid_us_zip("90210-1234") && !valid_us_zip("9021") && !valid_us_zip("90210-12"));
        assert!(valid_us_phone("(415) 555-2671") && valid_us_phone("+1 415-555-2671") && !valid_us_phone("(015) 555-2671") && !valid_us_phone("555-2671"));
        assert!(valid_us_state("ca") && valid_us_state("DC") && !valid_us_state("ZZ"));
    }

    #[test]
    fn a_us_invoice_is_checked_with_us_rules() {
        let rules = parse_rules(r#"[{"field":"ein","check":"ein"},{"field":"routing","check":"us_routing"},{"field":"state","check":"us_state"},{"field":"zip","check":"us_zip"},{"field":"date","check":"date","format":"mdy"}]"#).unwrap();
        assert!(evaluate(&json!({"ein":"12-3456789","routing":"021000021","state":"NY","zip":"10001","date":"11/30/2026"}), &rules).is_empty());
        assert_eq!(evaluate(&json!({"ein":"00-3456789","routing":"021000022","state":"ZZ","zip":"1","date":"30/11/2026"}), &rules).len(), 5);
    }
}
