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
        Self {
            field: field.to_string(),
            check: check.to_string(),
            message: message.into(),
        }
    }
}

pub const MAX_RULES: usize = 200;

/// Parses a node's `rules` setting (a JSON array). Empty means no rules.
pub fn parse_rules(raw: &str) -> Result<Vec<Value>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let rules: Value =
        serde_json::from_str(raw).map_err(|e| format!("rules is not valid JSON: {e}"))?;
    let list = rules.as_array().ok_or("rules must be a JSON array")?;
    if list.len() > MAX_RULES {
        return Err(format!("rules has more than {MAX_RULES} entries"));
    }
    for (i, rule) in list.iter().enumerate() {
        let check = rule
            .get("check")
            .and_then(Value::as_str)
            .ok_or(format!("rule {} has no \"check\"", i + 1))?;
        if !KNOWN.contains(&check) {
            return Err(format!(
                "rule {}: unknown check \"{check}\" (known: {})",
                i + 1,
                KNOWN.join(", ")
            ));
        }
        if check == "tax_id" {
            let country = rule.get("country").and_then(Value::as_str).unwrap_or("");
            if !TAX_COUNTRIES.contains(&country.to_ascii_uppercase().as_str()) {
                return Err(format!(
                    "rule {}: tax_id needs a \"country\" ({}); use a rule pack for others",
                    i + 1,
                    TAX_COUNTRIES.join(", ")
                ));
            }
        }
        if check == "pack" {
            let name = rule.get("name").and_then(Value::as_str).unwrap_or("");
            load_pack(name).map_err(|e| format!("rule {}: {e}", i + 1))?;
        }
    }
    Ok(list.clone())
}

const KNOWN: &[&str] = &[
    "required",
    "tax_id",
    "pack",
    "spanish_id",
    "nif",
    "nie",
    "cif",
    "ssn",
    "ein",
    "us_routing",
    "us_zip",
    "us_phone",
    "us_state",
    "iban",
    "luhn",
    "date",
    "number",
    "range",
    "regex",
    "enum",
    "email",
    "sum",
];

/// Countries `tax_id` understands.
pub const TAX_COUNTRIES: &[&str] = &["ES", "US", "FR", "DE", "GB", "MX", "BR"];

fn pattern(re: &str, text: &str) -> bool {
    regex::Regex::new(re).is_ok_and(|r| r.is_match(text))
}

/// Brazilian CPF / CNPJ: two check digits, each `11 - (weighted sum mod 11)` (0 when the remainder is below 2).
fn valid_br_tax(digits: &[u32]) -> bool {
    if digits.windows(2).all(|w| w[0] == w[1]) {
        return false;
    }
    let check = |n: usize, weights: &[u32]| {
        let r = digits[..n]
            .iter()
            .zip(weights)
            .map(|(d, w)| d * w)
            .sum::<u32>()
            % 11;
        if r < 2 {
            0
        } else {
            11 - r
        }
    };
    match digits.len() {
        11 => {
            check(9, &[10, 9, 8, 7, 6, 5, 4, 3, 2]) == digits[9]
                && check(10, &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]) == digits[10]
        }
        14 => {
            check(12, &[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]) == digits[12]
                && check(13, &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]) == digits[13]
        }
        _ => false,
    }
}

/// A company tax identifier for `country` (ISO code). `None` when the country is not built in.
pub fn valid_tax_id(country: &str, raw: &str) -> Option<bool> {
    let t: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '.' | '/'))
        .collect();
    let digits = || digits_only(&t, &[]);
    Some(match country.trim().to_ascii_uppercase().as_str() {
        "ES" => valid_nif(&t) || valid_nie(&t) || valid_cif(&t),
        "US" => valid_ssn(raw) || valid_ein(raw),
        // SIREN (9) or SIRET (14) with the Luhn check, or an intra-EU VAT number.
        "FR" => {
            digits().is_some_and(|d| matches!(d.len(), 9 | 14)) && valid_luhn_any(&t)
                || pattern(r"^FR[0-9A-Z]{2}\d{9}$", &t)
        }
        "DE" => pattern(r"^(DE)?\d{9}$", &t),
        "GB" => pattern(r"^(GB)?(\d{9}|\d{12}|GD\d{3}|HA\d{3})$", &t),
        "MX" => pattern(r"^[A-ZÑ&]{3,4}\d{6}[A-Z0-9]{3}$", &t),
        "BR" => digits().is_some_and(|d| valid_br_tax(&d)),
        _ => return None,
    })
}

fn valid_luhn_any(raw: &str) -> bool {
    let digits: Vec<u32> = raw
        .chars()
        .map(|c| c.to_digit(10))
        .collect::<Option<_>>()
        .unwrap_or_default();
    !digits.is_empty()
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

const MAX_PACKS_BYTES: u64 = 256 * 1024;

/// The administrator's own identifier formats: `<data dir>/rule-packs.json`, an object of
/// `name -> {regex, strip, checksum, weights, modulus, message}`.
fn load_pack(name: &str) -> Result<Value, String> {
    let path = crate::loors_data_dir().join("rule-packs.json");
    let meta = std::fs::metadata(&path).map_err(|_| {
        format!("rule pack \"{name}\" not found: create rule-packs.json in the data folder")
    })?;
    if meta.len() > MAX_PACKS_BYTES {
        return Err("rule-packs.json is too large".into());
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("rule-packs.json cannot be read: {e}"))?;
    let packs: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("rule-packs.json is not valid JSON: {e}"))?;
    packs
        .get(name)
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| format!("rule pack \"{name}\" is not defined in rule-packs.json"))
}

/// `Ok` when `text` satisfies the pack. `strip` lists characters to drop first; the text is upper-cased;
/// `regex` must match the rest; `checksum` is `none`, `luhn` or `weighted` (digits times `weights`
/// counted from the right and repeated, summed, divisible by `modulus`, default 10).
pub fn check_pack(spec: &Value, text: &str) -> Result<(), String> {
    let strip: Vec<char> = spec
        .get("strip")
        .and_then(Value::as_str)
        .unwrap_or(" -./")
        .chars()
        .collect();
    let t: String = text
        .trim()
        .to_uppercase()
        .chars()
        .filter(|c| !strip.contains(c))
        .collect();
    let bad = || {
        spec.get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    if let Some(re) = spec.get("regex").and_then(Value::as_str) {
        let built = regex::RegexBuilder::new(re)
            .size_limit(1 << 20)
            .build()
            .map_err(|_| "the pack's regex is not valid".to_string())?;
        if !built.is_match(&t) {
            return Err(bad().unwrap_or_else(|| "does not match the expected format".into()));
        }
    }
    match spec
        .get("checksum")
        .and_then(Value::as_str)
        .unwrap_or("none")
    {
        "none" => Ok(()),
        "luhn" => valid_luhn_any(&t)
            .then_some(())
            .ok_or_else(|| bad().unwrap_or_else(|| "does not pass the Luhn check".into())),
        "weighted" => {
            let weights: Vec<u32> = spec
                .get("weights")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|w| w.as_u64().map(|w| w as u32))
                        .collect()
                })
                .unwrap_or_default();
            let modulus = spec
                .get("modulus")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .clamp(2, 97) as u32;
            let digits = digits_only(&t, &[]).filter(|d| !d.is_empty() && !weights.is_empty());
            let ok = digits.is_some_and(|d| {
                d.iter()
                    .rev()
                    .enumerate()
                    .map(|(i, x)| x * weights[i % weights.len()])
                    .sum::<u32>()
                    % modulus
                    == 0
            });
            ok.then_some(())
                .ok_or_else(|| bad().unwrap_or_else(|| "failed the checksum".into()))
        }
        other => Err(format!(
            "unknown checksum \"{other}\" (none, luhn, weighted)"
        )),
    }
}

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
    let text: String = value
        .as_str()?
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '€' && *c != '$' && *c != '£')
        .collect();
    if text.is_empty() {
        return None;
    }
    let normalised = match (text.rfind(','), text.rfind('.')) {
        (Some(c), Some(d)) if c > d => text.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => text.replace(',', ""),
        (Some(_), None) => {
            // `1,234,567` is grouped thousands; a single comma is a decimal comma (`12,5`, `1234,56`).
            if text.matches(',').count() > 1 {
                text.replace(',', "")
            } else {
                text.replace(',', ".")
            }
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
    if b.len() != 9
        || !matches!(b[0], b'X' | b'Y' | b'Z')
        || !b[1..8].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let prefix = match b[0] {
        b'X' => '0',
        b'Y' => '1',
        _ => '2',
    };
    let n: u32 = format!("{prefix}{}", &id[1..8]).parse().unwrap_or(0);
    NIF_LETTERS[(n % 23) as usize] == b[8]
}

pub fn valid_cif(id: &str) -> bool {
    let id = id.to_ascii_uppercase();
    let b = id.as_bytes();
    if b.len() != 9
        || !b"ABCDEFGHJNPQRSUVW".contains(&b[0])
        || !b[1..8].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let digits: Vec<u32> = b[1..8].iter().map(|c| (c - b'0') as u32).collect();
    let odd: u32 = digits
        .iter()
        .step_by(2)
        .map(|d| {
            let x = d * 2;
            x / 10 + x % 10
        })
        .sum();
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
    let iban: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if !(15..=34).contains(&iban.len()) || !iban.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let b = iban.as_bytes();
    if !b[..2].iter().all(u8::is_ascii_alphabetic) || !b[2..4].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let mut rem: u32 = 0;
    for c in iban[4..].chars().chain(iban[..4].chars()) {
        let value = if c.is_ascii_digit() {
            c as u32 - '0' as u32
        } else {
            c as u32 - 'A' as u32 + 10
        };
        rem = if value >= 10 {
            (rem * 100 + value) % 97
        } else {
            (rem * 10 + value) % 97
        };
    }
    rem == 1
}

fn digits_only(raw: &str, separators: &[char]) -> Option<Vec<u32>> {
    raw.trim()
        .chars()
        .filter(|c| !separators.contains(c))
        .map(|c| c.to_digit(10))
        .collect()
}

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

fn sortable(date: (i32, u32, u32)) -> i64 {
    date.0 as i64 * 10_000 + date.1 as i64 * 100 + date.2 as i64
}

fn check_one(data: &Value, rule: &Value) -> Option<Failure> {
    let check = rule.get("check").and_then(Value::as_str).unwrap_or("");
    let field = rule.get("field").and_then(Value::as_str).unwrap_or("");
    let custom = rule.get("message").and_then(Value::as_str);
    let fail = |default: String| {
        Some(Failure::new(
            field,
            check,
            custom.map(str::to_string).unwrap_or(default),
        ))
    };
    if check == "sum" {
        let fields: Vec<&str> = rule
            .get("fields")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let equals = rule.get("equals").and_then(Value::as_str).unwrap_or("");
        let tolerance = rule
            .get("tolerance")
            .and_then(Value::as_f64)
            .unwrap_or(0.01)
            .abs();
        let label = if equals.is_empty() { "sum" } else { equals };
        let mut total = 0.0;
        for name in &fields {
            match lookup(data, name).and_then(parse_number) {
                Some(n) => total += n,
                None => {
                    return Some(Failure::new(
                        label,
                        check,
                        custom
                            .map(str::to_string)
                            .unwrap_or(format!("{name} is missing or not a number")),
                    ))
                }
            }
        }
        let Some(expected) = lookup(data, equals).and_then(parse_number) else {
            return Some(Failure::new(
                label,
                check,
                custom
                    .map(str::to_string)
                    .unwrap_or(format!("{equals} is missing or not a number")),
            ));
        };
        return ((total - expected).abs() > tolerance + 1e-9).then(|| {
            Failure::new(
                label,
                check,
                custom.map(str::to_string).unwrap_or(format!(
                    "{} adds up to {total:.2}, not {expected:.2}",
                    fields.join(" + ")
                )),
            )
        });
    }
    let value = lookup(data, field);
    let text = value.map(text_of).unwrap_or_default();
    if text.is_empty() {
        let optional = rule.get("optional").and_then(Value::as_bool) == Some(true);
        return (!optional || check == "required").then(|| {
            Failure::new(
                field,
                check,
                custom
                    .map(str::to_string)
                    .unwrap_or(format!("{field} is missing")),
            )
        });
    }
    let value = value.unwrap_or(&Value::Null);
    match check {
        "required" => None,
        "spanish_id" => (!(valid_nif(&text) || valid_nie(&text) || valid_cif(&text)))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid NIF, NIE or CIF"))),
        "nif" => (!valid_nif(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid NIF"))),
        "nie" => (!valid_nie(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid NIE"))),
        "cif" => (!valid_cif(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid CIF"))),
        "tax_id" => {
            let country = rule.get("country").and_then(Value::as_str).unwrap_or("");
            match valid_tax_id(country, &text) {
                Some(true) => None,
                Some(false) => fail(format!(
                    "{field} is not a valid {} tax id",
                    country.to_ascii_uppercase()
                )),
                None => fail(format!(
                    "{field}: tax id checks are not built in for \"{country}\""
                )),
            }
        }
        "pack" => {
            let name = rule.get("name").and_then(Value::as_str).unwrap_or("");
            match load_pack(name).and_then(|spec| check_pack(&spec, &text)) {
                Ok(()) => None,
                Err(why) => fail(format!("{field}: {why}")),
            }
        }
        "ssn" => (!valid_ssn(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid SSN"))),
        "ein" => (!valid_ein(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid EIN"))),
        "us_routing" => (!valid_us_routing(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid ABA routing number"))),
        "us_zip" => (!valid_us_zip(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid ZIP code"))),
        "us_phone" => (!valid_us_phone(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid US phone number"))),
        "us_state" => (!valid_us_state(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a US state code"))),
        "iban" => (!valid_iban(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a valid IBAN"))),
        "luhn" => (!valid_luhn(&text))
            .then_some(())
            .and_then(|_| fail(format!("{field} does not pass the Luhn check"))),
        "number" => parse_number(value)
            .is_none()
            .then_some(())
            .and_then(|_| fail(format!("{field} is not a number"))),
        "range" => match parse_number(value) {
            None => fail(format!("{field} is not a number")),
            Some(n) => {
                let below = rule
                    .get("min")
                    .and_then(Value::as_f64)
                    .is_some_and(|min| n < min);
                let above = rule
                    .get("max")
                    .and_then(Value::as_f64)
                    .is_some_and(|max| n > max);
                (below || above)
                    .then_some(())
                    .and_then(|_| fail(format!("{field} ({n}) is outside the allowed range")))
            }
        },
        "date" => {
            let format = rule.get("format").and_then(Value::as_str).unwrap_or("iso");
            match parse_date(&text, format) {
                None => fail(format!("{field} is not a valid date ({format})")),
                Some(date) => {
                    let bound = |key: &str| {
                        rule.get(key)
                            .and_then(Value::as_str)
                            .and_then(|d| parse_date(d, "iso"))
                            .map(sortable)
                    };
                    let early = bound("min").is_some_and(|min| sortable(date) < min);
                    let late = bound("max").is_some_and(|max| sortable(date) > max);
                    (early || late).then_some(()).and_then(|_| {
                        fail(format!("{field} ({text}) is outside the allowed dates"))
                    })
                }
            }
        }
        "regex" => {
            let pattern = rule.get("pattern").and_then(Value::as_str).unwrap_or("");
            match regex::RegexBuilder::new(pattern)
                .size_limit(1 << 20)
                .build()
            {
                Err(_) => fail(format!(
                    "{field}: the pattern is not a valid regular expression"
                )),
                Ok(re) => (!re.is_match(&text))
                    .then_some(())
                    .and_then(|_| fail(format!("{field} does not match the expected format"))),
            }
        }
        "enum" => {
            let allowed: Vec<String> = rule
                .get("values")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(text_of).collect())
                .unwrap_or_default();
            (!allowed.iter().any(|a| a.eq_ignore_ascii_case(&text)))
                .then_some(())
                .and_then(|_| fail(format!("{field} must be one of: {}", allowed.join(", "))))
        }
        "email" => {
            let ok = text.split_once('@').is_some_and(|(l, d)| {
                !l.is_empty()
                    && d.contains('.')
                    && !d.starts_with('.')
                    && !d.ends_with('.')
                    && !text.contains(char::is_whitespace)
            });
            (!ok)
                .then_some(())
                .and_then(|_| fail(format!("{field} is not an e-mail address")))
        }
        _ => None,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spanish_ids_are_checked_by_their_control_character() {
        assert!(
            valid_nif("12345678Z")
                && valid_nif("12345678z")
                && !valid_nif("12345678A")
                && !valid_nif("1234567Z")
        );
        assert!(
            valid_nie("X1234567L")
                && valid_nie("Y1234567X")
                && !valid_nie("X1234567A")
                && !valid_nie("A1234567L")
        );
        assert!(
            valid_cif("A58818501")
                && valid_cif("B12345674")
                && valid_cif("Q2826000H")
                && !valid_cif("A58818502")
                && !valid_cif("Z58818501")
        );
    }

    #[test]
    fn ibans_cards_and_dates_follow_their_standards() {
        assert!(
            valid_iban("ES91 2100 0418 4502 0005 1332")
                && valid_iban("GB82WEST12345698765432")
                && valid_iban("DE89370400440532013000")
        );
        assert!(
            !valid_iban("ES91 2100 0418 4502 0005 1333")
                && !valid_iban("ES91")
                && !valid_iban("1234567890123456")
        );
        assert!(
            valid_luhn("4539 1488 0343 6467")
                && valid_luhn("79927398713")
                && !valid_luhn("79927398710")
                && !valid_luhn("abc")
        );
        assert_eq!(parse_date("2024-02-29", "iso"), Some((2024, 2, 29)));
        assert_eq!(parse_date("29/02/2023", "dmy"), None);
        assert_eq!(parse_date("31/04/2025", "dmy"), None);
        assert_eq!(parse_date("03/31/2025", "mdy"), Some((2025, 3, 31)));
        assert_eq!(parse_date("25-03-01", "iso"), None);
    }

    #[test]
    fn numbers_are_read_in_spanish_and_english_notation() {
        for (text, expected) in [
            ("1234.56", 1234.56),
            ("1.234,56", 1234.56),
            ("1,234.56", 1234.56),
            ("1234,56", 1234.56),
            ("12,5", 12.5),
            ("€ 1.000,00", 1000.0),
            ("-3", -3.0),
        ] {
            assert_eq!(parse_number(&json!(text)), Some(expected), "{text}");
        }
        assert_eq!(parse_number(&json!(7.5)), Some(7.5));
        assert_eq!(parse_number(&json!("abc")), None);
        assert_eq!(parse_number(&json!(null)), None);
    }

    #[test]
    fn a_whole_invoice_is_checked_and_every_failure_is_reported() {
        let rules = parse_rules(
            r#"[
            {"field":"supplier.nif","check":"spanish_id"},
            {"field":"iban","check":"iban"},
            {"field":"date","check":"date","format":"dmy","max":"2030-01-01"},
            {"check":"sum","fields":["base","iva"],"equals":"total","tolerance":0.01},
            {"field":"total","check":"range","min":0,"max":50000},
            {"field":"currency","check":"enum","values":["EUR","USD"]},
            {"field":"po","check":"regex","pattern":"^PO-\\d{4}$","optional":true}
        ]"#,
        )
        .unwrap();
        let good = json!({"supplier":{"nif":"B12345674"},"iban":"ES9121000418450200051332","date":"31/03/2025","base":"100,00","iva":"21,00","total":"121,00","currency":"eur"});
        assert!(evaluate(&good, &rules).is_empty());
        let bad = json!({"supplier":{"nif":"B12345675"},"iban":"ES9121000418450200051333","date":"31/02/2025","base":100,"iva":21,"total":130,"currency":"GBP","po":"X"});
        let failures = evaluate(&bad, &rules);
        let checks: Vec<&str> = failures.iter().map(|f| f.check.as_str()).collect();
        assert_eq!(
            checks,
            ["spanish_id", "iban", "date", "sum", "enum", "regex"]
        );
        assert!(
            failures[3].message.contains("121.00") && failures[3].message.contains("130.00"),
            "{}",
            failures[3].message
        );
        assert!(describe(&failures).lines().count() == 6);
    }

    #[test]
    fn missing_values_fail_unless_optional_and_bad_rules_are_refused() {
        let data = json!({"a": "", "b": null});
        let rules = parse_rules(r#"[{"field":"a","check":"iban"},{"field":"missing","check":"nif","optional":true},{"field":"b","check":"required","optional":true},{"field":"c","check":"date","message":"Invoice date needed"}]"#).unwrap();
        let failures = evaluate(&data, &rules);
        assert_eq!(
            failures
                .iter()
                .map(|f| f.field.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(failures[2].message, "Invoice date needed");
        assert!(parse_rules("").unwrap().is_empty());
        assert!(
            parse_rules("{}").is_err()
                && parse_rules("[{\"check\":\"nope\"}]")
                    .unwrap_err()
                    .contains("unknown check")
                && parse_rules("[{}]").is_err()
                && parse_rules("[").is_err()
        );
        let nested = json!({"lines":[{"amount":"5"},{"amount":"x"}]});
        let rule = parse_rules(r#"[{"field":"lines.1.amount","check":"number"},{"field":"lines.0.amount","check":"number"}]"#).unwrap();
        assert_eq!(evaluate(&nested, &rule).len(), 1);
    }

    #[test]
    fn us_identifiers_follow_their_published_rules() {
        assert!(valid_ssn("123-45-6789") && valid_ssn("123456789"));
        assert!(
            !valid_ssn("000-12-3456")
                && !valid_ssn("666-12-3456")
                && !valid_ssn("900-12-3456")
                && !valid_ssn("123-00-6789")
                && !valid_ssn("123-45-0000")
                && !valid_ssn("12-345-6789")
        );
        assert!(
            valid_ein("12-3456789")
                && !valid_ein("00-1234567")
                && !valid_ein("07-1234567")
                && !valid_ein("123456-789")
        );
        assert!(
            valid_us_routing("021000021")
                && valid_us_routing("011401533")
                && !valid_us_routing("021000022")
        );
        assert!(
            valid_us_zip("90210")
                && valid_us_zip("90210-1234")
                && !valid_us_zip("9021")
                && !valid_us_zip("90210-12")
        );
        assert!(
            valid_us_phone("(415) 555-2671")
                && valid_us_phone("+1 415-555-2671")
                && !valid_us_phone("(015) 555-2671")
                && !valid_us_phone("555-2671")
        );
        assert!(valid_us_state("ca") && valid_us_state("DC") && !valid_us_state("ZZ"));
    }

    #[test]
    fn a_us_invoice_is_checked_with_us_rules() {
        let rules = parse_rules(r#"[{"field":"ein","check":"ein"},{"field":"routing","check":"us_routing"},{"field":"state","check":"us_state"},{"field":"zip","check":"us_zip"},{"field":"date","check":"date","format":"mdy"}]"#).unwrap();
        assert!(evaluate(&json!({"ein":"12-3456789","routing":"021000021","state":"NY","zip":"10001","date":"11/30/2026"}), &rules).is_empty());
        assert_eq!(evaluate(&json!({"ein":"00-3456789","routing":"021000022","state":"ZZ","zip":"1","date":"30/11/2026"}), &rules).len(), 5);
    }

    #[test]
    fn tax_ids_are_checked_per_country() {
        assert_eq!(valid_tax_id("ES", "12345678Z"), Some(true));
        assert_eq!(valid_tax_id("US", "12-3456789"), Some(true));
        assert_eq!(valid_tax_id("US", "00-3456789"), Some(false));
        assert_eq!(
            valid_tax_id("FR", "732 829 320"),
            Some(true),
            "a SIREN passes Luhn"
        );
        assert_eq!(valid_tax_id("FR", "732 829 321"), Some(false));
        assert_eq!(valid_tax_id("DE", "DE123456789"), Some(true));
        assert_eq!(valid_tax_id("GB", "GB123456789"), Some(true));
        assert_eq!(valid_tax_id("MX", "XAXX010101000"), Some(true));
        assert_eq!(valid_tax_id("BR", "11.222.333/0001-81"), Some(true), "CNPJ");
        assert_eq!(valid_tax_id("BR", "11.222.333/0001-82"), Some(false));
        assert_eq!(valid_tax_id("BR", "529.982.247-25"), Some(true), "CPF");
        assert_eq!(valid_tax_id("BR", "111.111.111-11"), Some(false));
        assert_eq!(valid_tax_id("JP", "x"), None);
    }

    #[test]
    fn a_pack_combines_a_pattern_with_a_checksum() {
        let aba = json!({"regex": r"^\d{9}$", "checksum": "weighted", "weights": [1, 7, 3], "modulus": 10});
        assert!(check_pack(&aba, "021000021").is_ok());
        assert!(check_pack(&aba, "021000022").is_err());
        assert!(check_pack(&aba, "12345").is_err());
        let luhn =
            json!({"regex": r"^\d{16}$", "checksum": "luhn", "strip": " -", "message": "bad card"});
        assert!(check_pack(&luhn, "4539 1488 0343 6467").is_ok());
        assert_eq!(
            check_pack(&luhn, "4539 1488 0343 6468").unwrap_err(),
            "bad card"
        );
        assert!(check_pack(&json!({"checksum": "magic"}), "1").is_err());
    }

    #[test]
    fn rules_naming_an_unsupported_country_or_missing_pack_are_refused_up_front() {
        assert!(parse_rules(r#"[{"field":"a","check":"tax_id","country":"JP"}]"#).is_err());
        assert!(parse_rules(r#"[{"field":"a","check":"tax_id"}]"#).is_err());
        assert!(parse_rules(r#"[{"field":"a","check":"tax_id","country":"de"}]"#).is_ok());
        assert!(
            parse_rules(r#"[{"field":"a","check":"pack","name":"no-such-pack-xyz"}]"#).is_err()
        );
    }
}
