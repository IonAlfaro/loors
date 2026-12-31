//! Deterministic detection of personal data, to keep it away from cloud models.
//!
//! Only formats that can be *checked* are detected, so false positives stay rare: Spanish DNI/NIF
//! and NIE (control letter), IBAN (mod 97), payment cards (Luhn), email addresses and phone
//! numbers. Names, addresses and free text cannot be recognised this way and are **not**
//! covered: this is a best-effort filter, not a guarantee, and it must not be presented as GDPR
//! compliance. Images cannot be filtered at all.
//!
//! Policy (`LOORS_PII_POLICY`):
//! - `off` (default): nothing changes.
//! - `tokenize`: each value is replaced by a placeholder such as `<IBAN_1>` before the request
//!   leaves the machine, and the placeholders in the model's answer (including tool arguments) are
//!   put back, so the rest of the workflow sees the real values. The same value always gets the
//!   same placeholder within a request.
//! - `mask`: values are replaced by `<IBAN>` and not restored.
//! - `block`: a request that contains personal data is refused.
//!
//! `LOORS_PII_CATEGORIES` limits the categories (`iban,card,email,phone,es_dni,es_nie`; default all).
//! `LOORS_PII_ALLOW_PROVIDERS` lists cloud provider ids that may receive the data as it is (for
//! example one with a data-processing agreement). Providers on this machine (loopback URLs) are
//! always allowed.

use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Iban,
    Card,
    EsNie,
    EsDni,
    Email,
    Phone,
}

impl Category {
    const ALL: [Category; 6] = [
        Category::Iban,
        Category::Card,
        Category::EsNie,
        Category::EsDni,
        Category::Email,
        Category::Phone,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Iban => "IBAN",
            Self::Card => "CARD",
            Self::EsNie => "ES_NIE",
            Self::EsDni => "ES_DNI",
            Self::Email => "EMAIL",
            Self::Phone => "PHONE",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|c| c.name().eq_ignore_ascii_case(raw.trim()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Tokenize,
    Mask,
    Block,
}

#[derive(Debug, Clone)]
pub struct PiiPolicy {
    pub mode: Mode,
    categories: HashSet<Category>,
    allowed_providers: HashSet<String>,
}

impl PiiPolicy {
    pub fn parse(mode: &str, categories: &str, allowed_providers: &str) -> Result<Self, String> {
        let mode = match mode.trim().to_ascii_lowercase().as_str() {
            "" | "off" | "0" | "false" => Mode::Off,
            "tokenize" | "redact" => Mode::Tokenize,
            "mask" => Mode::Mask,
            "block" => Mode::Block,
            other => {
                return Err(format!(
                    "Invalid LOORS_PII_POLICY '{other}' (off, tokenize, mask or block)"
                ))
            }
        };
        let categories = if categories.trim().is_empty() {
            Category::ALL.into_iter().collect()
        } else {
            categories
                .split(',')
                .map(|c| {
                    Category::parse(c).ok_or_else(|| {
                        format!(
                            "Unknown PII category '{}' in LOORS_PII_CATEGORIES",
                            c.trim()
                        )
                    })
                })
                .collect::<Result<_, _>>()?
        };
        let allowed_providers = allowed_providers
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        Ok(Self {
            mode,
            categories,
            allowed_providers,
        })
    }

    pub fn from_env() -> Self {
        let read = |key: &str| std::env::var(key).unwrap_or_default();
        Self::parse(
            &read("LOORS_PII_POLICY"),
            &read("LOORS_PII_CATEGORIES"),
            &read("LOORS_PII_ALLOW_PROVIDERS"),
        )
        .unwrap_or_else(|err| {
            // A broken policy must not silently turn the protection off.
            log::warn!("{err}. Personal data will be blocked from cloud models until it is fixed.");
            Self {
                mode: Mode::Block,
                categories: Category::ALL.into_iter().collect(),
                allowed_providers: HashSet::new(),
            }
        })
    }

    /// Whether a request to this provider has to be filtered.
    pub fn categories(&self) -> &HashSet<Category> {
        &self.categories
    }

    pub fn applies_to(&self, provider_id: &str, is_local_provider: bool) -> bool {
        self.mode != Mode::Off
            && !is_local_provider
            && !self.allowed_providers.contains(provider_id)
    }
}

/// One personal-data value found in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub category: Category,
    pub start: usize,
    pub end: usize,
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid PII pattern"))
}

fn luhn_ok(digits: &str) -> bool {
    let mut sum = 0;
    for (i, ch) in digits.chars().rev().enumerate() {
        let Some(mut d) = ch.to_digit(10) else {
            return false;
        };
        if i % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    sum % 10 == 0
}

fn iban_ok(compact: &str) -> bool {
    if !(15..=34).contains(&compact.len()) || !compact.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let rearranged = format!("{}{}", &compact[4..], &compact[..4]);
    let mut remainder: u32 = 0;
    for ch in rearranged.chars() {
        let value = match ch {
            '0'..='9' => ch.to_digit(10).expect("char is an ASCII digit"),
            'A'..='Z' => ch as u32 - 'A' as u32 + 10,
            'a'..='z' => ch as u32 - 'a' as u32 + 10,
            _ => return false,
        };
        // Letters are two digits long (A=10..Z=35).
        remainder = if value >= 10 {
            (remainder * 100 + value) % 97
        } else {
            (remainder * 10 + value) % 97
        };
    }
    remainder == 1
}

fn dni_letter(number: u32) -> char {
    b"TRWAGMYFPDXBNJZSQVHLCKE"[(number % 23) as usize] as char
}

fn dni_ok(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if compact.len() != 9 {
        return false;
    }
    let (digits, letter) = compact.split_at(8);
    digits
        .parse::<u32>()
        .is_ok_and(|n| dni_letter(n).eq_ignore_ascii_case(&letter.chars().next().unwrap_or(' ')))
}

fn nie_ok(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if compact.len() != 9 {
        return false;
    }
    let prefix = match compact.as_bytes()[0].to_ascii_uppercase() {
        b'X' => '0',
        b'Y' => '1',
        b'Z' => '2',
        _ => return false,
    };
    let number = format!("{prefix}{}", &compact[1..8]);
    number
        .parse::<u32>()
        .is_ok_and(|n| dni_letter(n).eq_ignore_ascii_case(&compact.chars().last().unwrap_or(' ')))
}

/// Finds personal data in `text`, without overlaps (the first category in the order IBAN, card,
/// NIE, DNI, email, phone wins).
pub fn detect(text: &str, categories: &HashSet<Category>) -> Vec<Finding> {
    static IBAN: OnceLock<Regex> = OnceLock::new();
    static CARD: OnceLock<Regex> = OnceLock::new();
    static NIE: OnceLock<Regex> = OnceLock::new();
    static DNI: OnceLock<Regex> = OnceLock::new();
    static EMAIL: OnceLock<Regex> = OnceLock::new();
    static PHONE: OnceLock<Regex> = OnceLock::new();
    let mut found: Vec<(usize, Finding)> = Vec::new();
    fn add(
        found: &mut Vec<(usize, Finding)>,
        priority: usize,
        category: Category,
        m: regex::Match,
    ) {
        found.push((
            priority,
            Finding {
                category,
                start: m.start(),
                end: m.end(),
            },
        ));
    }
    if categories.contains(&Category::Iban) {
        for m in re(
            &IBAN,
            r"\b[A-Za-z]{2}\d{2}(?:[ ]?[A-Za-z0-9]{4}){2,7}(?:[ ]?[A-Za-z0-9]{1,3})?\b",
        )
        .find_iter(text)
        {
            // The pattern can swallow the first letters of the next word ("ES91 ... 1332 y"):
            // try the match, then shorter ones that end at a space.
            let text_match = m.as_str();
            let mut end = text_match.len();
            loop {
                let compact: String = text_match[..end]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if iban_ok(&compact) {
                    found.push((
                        0,
                        Finding {
                            category: Category::Iban,
                            start: m.start(),
                            end: m.start() + end,
                        },
                    ));
                    break;
                }
                match text_match[..end].rfind(' ') {
                    Some(space) => end = space,
                    None => break,
                }
            }
        }
    }
    if categories.contains(&Category::Card) {
        for m in re(&CARD, r"\b[2-6]\d{3}(?:[ -]?\d{4}){2,3}(?:[ -]?\d{1,3})?\b").find_iter(text) {
            let digits: String = m.as_str().chars().filter(char::is_ascii_digit).collect();
            if (13..=19).contains(&digits.len()) && luhn_ok(&digits) {
                add(&mut found, 1, Category::Card, m);
            }
        }
    }
    if categories.contains(&Category::EsNie) {
        for m in re(&NIE, r"\b[XYZxyz][- ]?\d{7}[- ]?[A-Za-z]\b").find_iter(text) {
            if nie_ok(m.as_str()) {
                add(&mut found, 2, Category::EsNie, m);
            }
        }
    }
    if categories.contains(&Category::EsDni) {
        for m in re(&DNI, r"\b\d{8}[- ]?[A-Za-z]\b").find_iter(text) {
            if dni_ok(m.as_str()) {
                add(&mut found, 3, Category::EsDni, m);
            }
        }
    }
    if categories.contains(&Category::Email) {
        for m in re(
            &EMAIL,
            r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}",
        )
        .find_iter(text)
        {
            add(&mut found, 4, Category::Email, m);
        }
    }
    if categories.contains(&Category::Phone) {
        for m in re(&PHONE, r"(?:(?:\+|00)\d{1,3}[ .-]?)?\b[6-9]\d{2}[ .-]?\d{2}[ .-]?\d{2}[ .-]?\d{2}\b|(?:\+|00)\d{1,3}(?:[ .-]?\d){8,12}\b").find_iter(text) {
            let digits = m.as_str().chars().filter(char::is_ascii_digit).count();
            if (9..=15).contains(&digits) {
                add(&mut found, 5, Category::Phone, m);
            }
        }
    }
    found.sort_by_key(|(priority, f)| (f.start, *priority));
    let mut out: Vec<Finding> = Vec::new();
    for (_, finding) in found {
        if out.last().is_none_or(|last| finding.start >= last.end) {
            out.push(finding);
        }
    }
    out
}

/// Placeholders handed out in one request and the values they stand for.
#[derive(Debug, Default, Clone)]
pub struct TokenMap {
    entries: Vec<(String, String)>,
}

impl TokenMap {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn token_for(&mut self, category: Category, value: &str) -> String {
        if let Some((token, _)) = self.entries.iter().find(|(token, original)| {
            original == value && token.starts_with(&format!("<{}_", category.name()))
        }) {
            return token.clone();
        }
        let n = self
            .entries
            .iter()
            .filter(|(token, _)| token.starts_with(&format!("<{}_", category.name())))
            .count()
            + 1;
        let token = format!("<{}_{n}>", category.name());
        self.entries.push((token.clone(), value.to_string()));
        token
    }

    /// Puts the original values back in place of the placeholders.
    pub fn restore(&self, text: &str) -> String {
        if self.entries.is_empty() || !text.contains('<') {
            return text.to_string();
        }
        let mut out = text.to_string();
        for (token, original) in &self.entries {
            out = out.replace(token, original);
        }
        out
    }
}

/// Replaces personal data in `text`. With `map` the placeholders are numbered and can be
/// restored; without it they are plain `<IBAN>`. Returns the new text and how many values were replaced.
pub fn redact(
    text: &str,
    categories: &HashSet<Category>,
    map: Option<&mut TokenMap>,
) -> (String, usize) {
    let findings = detect(text, categories);
    if findings.is_empty() {
        return (text.to_string(), 0);
    }
    let mut map = map;
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for finding in &findings {
        out.push_str(&text[cursor..finding.start]);
        let value = &text[finding.start..finding.end];
        match map.as_deref_mut() {
            Some(map) => out.push_str(&map.token_for(finding.category, value)),
            None => out.push_str(&format!("<{}>", finding.category.name())),
        }
        cursor = finding.end;
    }
    out.push_str(&text[cursor..]);
    (out, findings.len())
}

/// Restores placeholders in a streamed answer. A placeholder can arrive split across chunks, so
/// an unfinished `<...` at the end of a chunk is held back until it is complete.
#[derive(Debug, Default)]
pub struct StreamRestorer {
    held: String,
}

impl StreamRestorer {
    const MAX_HELD: usize = 32;

    pub fn push(&mut self, map: &TokenMap, chunk: &str) -> String {
        if map.is_empty() {
            return chunk.to_string();
        }
        let mut text = std::mem::take(&mut self.held);
        text.push_str(chunk);
        if let Some(open) = text.rfind('<') {
            if !text[open..].contains('>') && text.len() - open <= Self::MAX_HELD {
                self.held = text.split_off(open);
            }
        }
        map.restore(&text)
    }

    /// Whatever is still held when the stream ends.
    pub fn finish(&mut self, map: &TokenMap) -> String {
        map.restore(&std::mem::take(&mut self.held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> HashSet<Category> {
        Category::ALL.into_iter().collect()
    }

    fn kinds(text: &str) -> Vec<(&'static str, String)> {
        detect(text, &all())
            .iter()
            .map(|f| (f.category.name(), text[f.start..f.end].to_string()))
            .collect()
    }

    #[test]
    fn valid_identifiers_are_detected_and_look_alikes_are_not() {
        assert_eq!(
            kinds("DNI 12345678Z y NIE X1234567L"),
            [
                ("ES_DNI", "12345678Z".into()),
                ("ES_NIE", "X1234567L".into())
            ]
        );
        assert!(kinds("DNI 12345678A").is_empty(), "wrong control letter");
        assert_eq!(
            kinds("IBAN ES91 2100 0418 4502 0005 1332."),
            [("IBAN", "ES91 2100 0418 4502 0005 1332".into())]
        );
        assert!(
            kinds("ES91 2100 0418 4502 0005 1333").is_empty(),
            "wrong IBAN checksum"
        );
        assert_eq!(
            kinds("tarjeta 4539 1488 0343 6467"),
            [("CARD", "4539 1488 0343 6467".into())]
        );
        assert!(kinds("pedido 4539 1488 0343 6468").is_empty(), "fails Luhn");
        assert_eq!(
            kinds("escribe a ana.lopez@empresa.es ya"),
            [("EMAIL", "ana.lopez@empresa.es".into())]
        );
        assert_eq!(
            kinds("llama al 612 34 56 78 o al +34 912 345 678"),
            [
                ("PHONE", "612 34 56 78".into()),
                ("PHONE", "+34 912 345 678".into())
            ]
        );
    }

    #[test]
    fn plain_numbers_and_codes_are_left_alone() {
        assert!(kinds("Factura 2024-001234, total 1.234,56 EUR, ref ABC123456").is_empty());
        assert!(kinds("12345678").is_empty());
        assert!(kinds("versión 3.14.15 build 20240131").is_empty());
    }

    #[test]
    fn an_iban_is_not_also_reported_as_a_card_or_phone() {
        let found = kinds("ES9121000418450200051332");
        assert_eq!(found, [("IBAN", "ES9121000418450200051332".into())]);
    }

    #[test]
    fn tokenizing_gives_the_same_placeholder_to_the_same_value_and_restores_it() {
        let text = "Paga a ES9121000418450200051332 (aviso: ana@empresa.es). Repite ES9121000418450200051332 y escribe a luis@empresa.es";
        let mut map = TokenMap::default();
        let (redacted, count) = redact(text, &all(), Some(&mut map));
        assert_eq!(count, 4);
        assert_eq!(
            redacted,
            "Paga a <IBAN_1> (aviso: <EMAIL_1>). Repite <IBAN_1> y escribe a <EMAIL_2>"
        );
        assert_eq!(map.restore(&redacted), text);
        // Masking is one-way.
        assert_eq!(redact("ana@empresa.es", &all(), None).0, "<EMAIL>");
    }

    #[test]
    fn a_placeholder_split_across_stream_chunks_is_restored_whole() {
        let mut map = TokenMap::default();
        redact("ES9121000418450200051332", &all(), Some(&mut map));
        let mut restorer = StreamRestorer::default();
        let mut out = String::new();
        for chunk in [
            "El IBAN es <IB",
            "AN_",
            "1> y fin",
            " con < suelto y <IBAN_9",
        ] {
            out.push_str(&restorer.push(&map, chunk));
        }
        out.push_str(&restorer.finish(&map));
        assert_eq!(
            out,
            "El IBAN es ES9121000418450200051332 y fin con < suelto y <IBAN_9"
        );
        // Without placeholders nothing is ever held back.
        assert_eq!(
            StreamRestorer::default().push(&TokenMap::default(), "a <b"),
            "a <b"
        );
    }

    #[test]
    fn the_policy_reads_its_settings_and_exempts_local_and_allowed_providers() {
        let policy = PiiPolicy::parse("tokenize", "iban, email", "contrato-es").unwrap();
        assert_eq!(policy.mode, Mode::Tokenize);
        assert!(policy.applies_to("openai", false));
        assert!(
            !policy.applies_to("openai", true),
            "providers on this machine may see everything"
        );
        assert!(!policy.applies_to("contrato-es", false));
        assert!(!PiiPolicy::parse("", "", "")
            .unwrap()
            .applies_to("openai", false));
        assert!(PiiPolicy::parse("sometimes", "", "").is_err());
        assert!(PiiPolicy::parse("mask", "passport", "").is_err());
        let only_iban = PiiPolicy::parse("mask", "iban", "").unwrap();
        assert_eq!(
            redact(
                "ana@empresa.es ES9121000418450200051332",
                &only_iban.categories,
                None
            )
            .0,
            "ana@empresa.es <IBAN>"
        );
    }
}
