//! Verdicts from reports, repeated runs and citations.

use super::files::{Verdict, MAX_CITATIONS, MAX_PAGE_BYTES, MAX_REDIRECTS, MIN_QUOTE_CHARS};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;

pub fn missing_required(text: &str, required: &[String]) -> Vec<String> {
    required
        .iter()
        .filter(|needle| !text.contains(needle.as_str()))
        .map(|needle| format!("the output does not contain the required text '{needle}'"))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The checking command's report
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub score: Option<f64>,
    pub diagnostics: Vec<String>,
}

/// Reads a score from the command's output: a last line of JSON with `score` and optional
/// `diagnostics`, or a line `SCORE: 0.8`.
pub fn parse_report(stdout: &str) -> Report {
    if let Some(Value::Object(map)) = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| serde_json::from_str::<Value>(l.trim()).ok())
    {
        let score = map.get("score").and_then(Value::as_f64);
        let diagnostics = match map.get("diagnostics") {
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                .collect(),
            Some(Value::String(text)) => vec![text.clone()],
            _ => Vec::new(),
        };
        if score.is_some() || !diagnostics.is_empty() {
            return Report { score, diagnostics };
        }
    }
    let line =
        Regex::new(r"(?im)^\s*score\s*[:=]\s*(-?\d+(?:\.\d+)?)\s*$").expect("static pattern");
    let score = line
        .captures_iter(stdout)
        .last()
        .and_then(|c| c[1].parse().ok());
    Report {
        score,
        diagnostics: Vec::new(),
    }
}

/// One run of the checking command, as far as the verdict cares.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub exit_code: i32,
    pub stdout: String,
}

/// Compares the runs of a `rerun` verifier. `agree` is `stdout` (identical output), `score`
/// (same score) or `none`. Returns what disagrees.
pub fn runs_disagree(runs: &[RunResult], agree: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(first) = runs.first() else {
        return problems;
    };
    for (index, run) in runs.iter().enumerate().skip(1) {
        let same = match agree {
            "none" => true,
            "score" => parse_report(&run.stdout).score == parse_report(&first.stdout).score,
            _ => run.stdout.trim() == first.stdout.trim(),
        };
        if !same {
            problems.push(format!(
                "run {} gave a different {} than run 1",
                index + 1,
                if agree == "score" { "score" } else { "output" }
            ));
        }
    }
    problems
}

pub struct Judgement<'a> {
    pub runs: &'a [RunResult],
    pub expect_exit_code: i32,
    pub pass_score: Option<f64>,
    pub agree: &'a str,
    pub violations: Vec<String>,
    /// Failures that are not rule-breaking (a citation that could not be fetched, for instance).
    pub extra_diagnostics: Vec<String>,
}

/// Turns what was observed into the verdict. Rule-breaking beats everything else.
pub fn judge(input: Judgement<'_>) -> Verdict {
    let mut diagnostics = input.extra_diagnostics;
    let mut failed = !diagnostics.is_empty();
    let mut score = None;
    for (index, run) in input.runs.iter().enumerate() {
        let report = parse_report(&run.stdout);
        if index == 0 {
            score = report.score;
        }
        diagnostics.extend(report.diagnostics);
        if run.exit_code != input.expect_exit_code {
            failed = true;
            diagnostics.push(format!(
                "run {} exited with {} (expected {})",
                index + 1,
                run.exit_code,
                input.expect_exit_code
            ));
        }
        if let Some(minimum) = input.pass_score {
            match report.score {
                Some(value) if value >= minimum => {}
                Some(value) => {
                    failed = true;
                    diagnostics.push(format!(
                        "run {} scored {value}, below the required {minimum}",
                        index + 1
                    ));
                }
                None => {
                    failed = true;
                    diagnostics.push(format!("run {} printed no score (print `SCORE: <number>` or a last JSON line with `score`)", index + 1));
                }
            }
        }
    }
    let disagreement = runs_disagree(input.runs, input.agree);
    failed |= !disagreement.is_empty();
    diagnostics.extend(disagreement);
    diagnostics.dedup();
    let verdict = if !input.violations.is_empty() {
        "violation"
    } else if failed {
        "fail"
    } else {
        "pass"
    };
    Verdict {
        verdict,
        score,
        diagnostics,
        violations: input.violations,
        runs: input.runs.len() as u32,
    }
}

// ---------------------------------------------------------------------------------------------
// Citations
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Citation {
    pub url: String,
    pub quote: String,
}

/// Reads `[{"url": "...", "quote": "..."}]` from the agent's output (it may sit inside other text).
pub fn parse_citations(raw: &str) -> Result<Vec<Citation>, String> {
    let start = raw.find('[').ok_or("No JSON list of citations found.")?;
    let end = raw.rfind(']').ok_or("No JSON list of citations found.")?;
    let list: Vec<Value> = serde_json::from_str(
        raw.get(start..=end)
            .ok_or("No JSON list of citations found.")?,
    )
    .map_err(|e| format!("The citations are not valid JSON: {e}"))?;
    if list.len() > MAX_CITATIONS {
        return Err(format!(
            "At most {MAX_CITATIONS} citations can be checked at once."
        ));
    }
    list.iter()
        .enumerate()
        .map(|(i, item)| {
            let field = |name: &str| {
                item.get(name)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            match (field("url"), field("quote")) {
                (Some(url), Some(quote)) => Ok(Citation {
                    url: url.to_string(),
                    quote: quote.to_string(),
                }),
                _ => Err(format!("Citation {} needs a `url` and a `quote`.", i + 1)),
            }
        })
        .collect()
}

/// The readable text of an HTML page, lower-cased with single spaces.
pub fn page_text(html: &str) -> String {
    let drop_blocks = [
        Regex::new(r"(?is)<script\b.*?</script>"),
        Regex::new(r"(?is)<style\b.*?</style>"),
    ];
    let mut text = html.to_string();
    for pattern in drop_blocks.into_iter().flatten() {
        text = pattern.replace_all(&text, " ").into_owned();
    }
    let tags = Regex::new(r"(?s)<[^>]*>").expect("static pattern");
    text = tags.replace_all(&text, " ").into_owned();
    normalize(&text)
}

/// Replaces HTML character references (`&amp;`, `&rsquo;`, `&#8217;`, `&#x2019;`) by the
/// characters they stand for, in one pass (so `&amp;lt;` becomes `&lt;`, not `<`). References it
/// does not know are left as they are.
pub fn decode_entities(text: &str) -> String {
    static REFERENCE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let reference = REFERENCE.get_or_init(|| {
        Regex::new(r"&(#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6}|[a-zA-Z][a-zA-Z0-9]{1,10});")
            .expect("static pattern")
    });
    reference
        .replace_all(text, |caps: &regex::Captures| {
            let name = &caps[1];
            let decoded = if let Some(number) = name.strip_prefix('#') {
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse::<u32>().ok(),
                };
                code.and_then(char::from_u32)
            } else {
                match name {
                    "nbsp" => Some(' '),
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "lsquo" => Some('\u{2018}'),
                    "rsquo" => Some('\u{2019}'),
                    "ldquo" => Some('\u{201c}'),
                    "rdquo" => Some('\u{201d}'),
                    "ndash" => Some('\u{2013}'),
                    "mdash" => Some('\u{2014}'),
                    "hellip" => Some('\u{2026}'),
                    "copy" => Some('\u{a9}'),
                    "reg" => Some('\u{ae}'),
                    "trade" => Some('\u{2122}'),
                    "laquo" => Some('\u{ab}'),
                    "raquo" => Some('\u{bb}'),
                    "middot" => Some('\u{b7}'),
                    "bull" => Some('\u{2022}'),
                    "times" => Some('\u{d7}'),
                    "minus" => Some('\u{2212}'),
                    "deg" => Some('\u{b0}'),
                    "shy" => Some('\u{ad}'),
                    _ => None,
                }
            };
            decoded.map_or_else(|| caps[0].to_string(), |c| c.to_string())
        })
        .into_owned()
}

pub fn normalize(text: &str) -> String {
    let text = decode_entities(text);
    let text: String = text
        .chars()
        .filter(|c| *c != '\u{ad}')
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2010}'..='\u{2015}' => '-',
            c => c,
        })
        .collect();
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether a quote really is in a page's text.
pub fn quote_in_page(page: &str, quote: &str) -> bool {
    let wanted = normalize(quote);
    wanted.chars().count() >= MIN_QUOTE_CHARS && page.contains(&wanted)
}

pub(crate) async fn fetch_page(url: &str, allow_private: bool) -> Result<String, String> {
    fetch_bytes(url, allow_private)
        .await
        .map(|body| String::from_utf8_lossy(&body).into_owned())
}

/// Fetches a page or file with the outbound guard (private addresses refused unless allowed,
/// every redirect re-checked, 8 MiB limit) and returns it as it came.
pub(crate) async fn fetch_bytes(url: &str, allow_private: bool) -> Result<Vec<u8>, String> {
    let outbound = crate::outbound::Outbound::new(allow_private);
    let client = outbound
        .client(
            reqwest::Client::builder()
                .user_agent("loors-verifier/0.1")
                .timeout(std::time::Duration::from_secs(30)),
        )
        .map_err(|e| format!("Could not start the HTTP client: {e}"))?;
    let mut current = outbound.check(url).await?;
    for _ in 0..=MAX_REDIRECTS {
        let mut response = client
            .get(current.clone())
            .send()
            .await
            .map_err(|e| format!("could not fetch it: {e}"))?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("it redirects without saying where")?;
            // Every hop is checked again: a public page must not be able to bounce us inside.
            let next = current
                .join(location)
                .map_err(|e| format!("bad redirect: {e}"))?;
            current = outbound.check(next.as_str()).await?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("could not read it: {e}"))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_PAGE_BYTES {
                return Err("the page is larger than 8 MiB".into());
            }
        }
        return Ok(body);
    }
    Err("too many redirects".into())
}

/// [`fetch_page`] that gives up as soon as the run is stopped, instead of after its timeouts.
pub(crate) async fn fetch_page_unless_stopped(
    url: &str,
    allow_private: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    let fetch = fetch_page(url, allow_private);
    tokio::pin!(fetch);
    loop {
        tokio::select! {
            result = &mut fetch => return result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("stopped".into());
                }
            }
        }
    }
}

/// [`fetch_bytes`] that gives up as soon as the run is stopped.
pub(crate) async fn fetch_bytes_unless_stopped(
    url: &str,
    allow_private: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<u8>, String> {
    let fetch = fetch_bytes(url, allow_private);
    tokio::pin!(fetch);
    loop {
        tokio::select! {
            result = &mut fetch => return result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("stopped".into());
                }
            }
        }
    }
}

/// Fetches each cited page and checks the quote. Returns `(violations, diagnostics)`: a quote
/// that is not on the page is a rule broken (a made-up citation); a page that cannot be reached
/// only means the citation could not be confirmed.
pub async fn check_citations(
    items: &[Citation],
    allow_private: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> (Vec<String>, Vec<String>) {
    let mut violations = Vec::new();
    let mut diagnostics = Vec::new();
    let mut pages: HashMap<String, Result<String, String>> = HashMap::new();
    for item in items {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        if !pages.contains_key(&item.url) {
            let fetched = fetch_page_unless_stopped(&item.url, allow_private, cancel)
                .await
                .map(|html| page_text(&html));
            pages.insert(item.url.clone(), fetched);
        }
        match &pages[&item.url] {
            Ok(text) if quote_in_page(text, &item.quote) => {}
            Ok(_) if normalize(&item.quote).chars().count() < MIN_QUOTE_CHARS => {
                diagnostics.push(format!("the quote cited from {} is too short to prove anything (under {MIN_QUOTE_CHARS} characters)", item.url));
            }
            Ok(_) => {
                let shown: String = item.quote.chars().take(80).collect();
                violations.push(format!(
                    "{} does not contain the quote \"{shown}\"",
                    item.url
                ));
            }
            Err(why) => diagnostics.push(format!("could not confirm {}: {why}", item.url)),
        }
    }
    (violations, diagnostics)
}
