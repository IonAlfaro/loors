//! The rules a value can be checked against, as written in a workflow.

use super::validators::{valid_ein, valid_ssn};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub field: String,
    pub check: String,
    pub message: String,
}

impl Failure {
    pub(super) fn new(field: &str, check: &str, message: impl Into<String>) -> Self {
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

pub(super) const KNOWN: &[&str] = &[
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

pub(super) fn pattern(re: &str, text: &str) -> bool {
    regex::Regex::new(re).is_ok_and(|r| r.is_match(text))
}

/// Brazilian CPF / CNPJ: two check digits, each `11 - (weighted sum mod 11)` (0 when the remainder is below 2).
pub(super) fn valid_br_tax(digits: &[u32]) -> bool {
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

pub(super) fn valid_luhn_any(raw: &str) -> bool {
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

pub(super) const MAX_PACKS_BYTES: u64 = 256 * 1024;

/// The administrator's own identifier formats: `<data dir>/rule-packs.json`, an object of
/// `name -> {regex, strip, checksum, weights, modulus, message}`.
pub(super) fn load_pack(name: &str) -> Result<Value, String> {
    let path = crate::paths::loors_data_dir().join("rule-packs.json");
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
pub(super) fn lookup<'a>(data: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(data, |cur, part| match cur {
        Value::Object(map) => map.get(part),
        Value::Array(items) => part.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    })
}

pub(super) fn text_of(value: &Value) -> String {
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

pub(super) const NIF_LETTERS: &[u8] = b"TRWAGMYFPDXBNJZSQVHLCKE";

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
    if b.len() != 9 || !matches!(b[0], b'X'..=b'Z') || !b[1..8].iter().all(u8::is_ascii_digit) {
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

pub(super) fn digits_only(raw: &str, separators: &[char]) -> Option<Vec<u32>> {
    raw.trim()
        .chars()
        .filter(|c| !separators.contains(c))
        .map(|c| c.to_digit(10))
        .collect()
}
