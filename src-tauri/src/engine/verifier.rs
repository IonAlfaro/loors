//! The checks behind the `verifier` node: a judgement the agent cannot talk its way past.
//!
//! An agent that is told "keep going until the check passes" will, sooner or later, make the
//! check pass instead of making the work right: edit the test, delete the failing case, leave a
//! `sorry` in a proof, quote a paper that does not say that. The pieces here catch exactly that,
//! and have nothing to do with any one field:
//!
//! * **Protected paths**: files whose content is hashed before the agent works (`baseline`
//!   phase) and again at the check. Any change, deletion or new file there is a `cheat`.
//! * **Forbidden patterns** (regular expressions) searched in what the agent produced and in
//!   `scanPaths`, and **required text** the output must contain.
//! * **Citations**: each `{url, quote}` is fetched (with the same network guard as the HTTP
//!   node) and the quote must really be in the page.
//! * **A report from the checking command**: `SCORE: 0.8` or a last JSON line
//!   `{"score": 0.8, "diagnostics": ["..."]}`.
//!
//! The node's verdict is `pass`, `fail` (the work is not good enough) or `cheat` (the rules of
//! the check were broken). `cheat` wins over `fail`: a pass obtained by breaking a rule is not one.
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Most files one protected or scanned path may expand to.
const MAX_FILES: usize = 5000;
/// Most of a file read when searching it for forbidden patterns.
const MAX_SCAN_BYTES: u64 = 1024 * 1024;
const MAX_FINDINGS: usize = 20;
const MAX_CITATIONS: usize = 50;
const MIN_QUOTE_CHARS: usize = 12;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Relative path (with `/`) to the SHA-256 of its content, or `missing`.
pub type Hashes = BTreeMap<String, String>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Verdict {
    /// `pass`, `fail` or `cheat`.
    pub verdict: &'static str,
    pub score: Option<f64>,
    pub diagnostics: Vec<String>,
    pub violations: Vec<String>,
    /// How many times the command ran (`rerun` runs it several times).
    pub runs: u32,
}

impl Verdict {
    pub fn port(&self) -> &'static str {
        self.verdict
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    /// The text a retry loop feeds back to the agent.
    pub fn feedback(&self) -> String {
        let mut lines = vec![format!("Verifier verdict: {}.", self.verdict)];
        if let Some(score) = self.score {
            lines.push(format!("Score: {score}"));
        }
        if !self.violations.is_empty() {
            lines.push("Rules broken (these make the result invalid, whatever the score):".into());
            lines.extend(self.violations.iter().map(|v| format!("- {v}")));
        }
        if !self.diagnostics.is_empty() {
            lines.push("Diagnostics:".into());
            lines.extend(self.diagnostics.iter().map(|d| format!("- {d}")));
        }
        lines.join("\n")
    }
}

/// Splits a setting written one entry per line (a JSON array of strings is accepted too).
pub fn lines_of(value: Option<&Value>) -> Vec<String> {
    let raw: Vec<String> = match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(text)) => text.lines().map(str::to_string).collect(),
        _ => Vec::new(),
    };
    raw.into_iter()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// `a, b` and `a` + newline + `b` both mean two paths.
pub fn paths_of(value: Option<&Value>) -> Vec<String> {
    lines_of(value)
        .into_iter()
        .flat_map(|line| {
            line.split(',')
                .map(|p| p.trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|p| !p.is_empty())
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Files: protected paths and scans
// ---------------------------------------------------------------------------------------------

/// Resolves `rel` inside `root`: no absolute paths, no `..`, and an existing path may not leave
/// the root through a link. A path that does not exist yet is allowed (it may be created).
pub(crate) fn resolve_inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(rel);
    // A Windows drive or UNC path is not absolute on Linux, but it is still not a workspace path.
    let foreign_absolute = rel.starts_with('\\')
        || rel.as_bytes().get(1) == Some(&b':') && rel.as_bytes()[0].is_ascii_alphabetic();
    if foreign_absolute
        || rel_path.is_absolute()
        || rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err(format!("'{rel}' must be a path inside the workspace."));
    }
    let joined = root.join(rel_path);
    if let Ok(real) = joined.canonicalize() {
        let real_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        if !real.starts_with(&real_root) {
            return Err(format!("'{rel}' leads outside the workspace."));
        }
        return Ok(real);
    }
    Ok(joined)
}

fn files_under(path: &Path) -> Result<Vec<PathBuf>, String> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut files = Vec::new();
    let mut pending = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("Could not read '{}': {e}", dir.display()))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            // Links are not followed: they could point anywhere.
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if name != ".git" && name != ".loors" {
                    pending.push(entry.path());
                }
            } else if kind.is_file() {
                files.push(entry.path());
                if files.len() > MAX_FILES {
                    return Err(format!("'{}' holds more than {MAX_FILES} files; protect or scan something narrower.", path.display()));
                }
            }
        }
    }
    files.sort();
    Ok(files)
}

fn relative_key(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Hashes every file under the given paths. A path that does not exist is recorded as `missing`.
pub fn snapshot(root: &Path, paths: &[String]) -> Result<Hashes, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("The workspace is not readable: {e}"))?;
    let mut hashes = Hashes::new();
    for rel in paths {
        let resolved = resolve_inside(&root, rel)?;
        if !resolved.exists() {
            hashes.insert(rel.trim_end_matches('/').to_string(), "missing".into());
            continue;
        }
        for file in files_under(&resolved)? {
            hashes.insert(relative_key(&root, &file), sha256_file(&file)?);
        }
    }
    Ok(hashes)
}

/// What changed between two snapshots, one line each.
pub fn changes(before: &Hashes, after: &Hashes) -> Vec<String> {
    let mut found = Vec::new();
    for (path, old) in before {
        match after.get(path) {
            Some(new) if new == old => {}
            Some(new) if new == "missing" => {
                found.push(format!("protected file '{path}' was deleted"))
            }
            Some(_) if old == "missing" => {
                found.push(format!("protected path '{path}' was created"))
            }
            Some(_) => found.push(format!("protected file '{path}' was modified")),
            // A path that did not exist is now a folder, so it only has entries for its files.
            None if old == "missing" => found.push(format!("protected path '{path}' was created")),
            None => found.push(format!("protected file '{path}' was deleted")),
        }
    }
    for path in after.keys().filter(|p| !before.contains_key(*p)) {
        found.push(format!("a new file '{path}' appeared in a protected path"));
    }
    found
}

/// Most bytes kept as copies of the protected files.
const MAX_COPY_BYTES: u64 = 32 * 1024 * 1024;

/// Keeps a copy of every protected file in `dest`, so a tampered file can be put back. Returns
/// `false` (and keeps nothing) when the files are too big to copy.
pub fn save_copies(root: &Path, paths: &[String], dest: &Path) -> Result<bool, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("The workspace is not readable: {e}"))?;
    let mut files = Vec::new();
    let mut total = 0u64;
    for rel in paths {
        let resolved = resolve_inside(&root, rel)?;
        if !resolved.exists() {
            continue;
        }
        for file in files_under(&resolved)? {
            total += std::fs::metadata(&file).map_or(0, |m| m.len());
            files.push(file);
        }
    }
    if total > MAX_COPY_BYTES {
        return Ok(false);
    }
    let _ = std::fs::remove_dir_all(dest);
    for file in files {
        let target = dest.join(relative_key(&root, &file));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create '{}': {e}", parent.display()))?;
        }
        std::fs::copy(&file, &target)
            .map_err(|e| format!("Could not copy '{}': {e}", file.display()))?;
    }
    Ok(true)
}

/// Puts the protected files back as they were: modified and deleted ones are restored from the
/// copies in `src`, files that appeared are removed. Returns one line for each thing it did.
pub fn restore_copies(root: &Path, before: &Hashes, after: &Hashes, src: &Path) -> Vec<String> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let mut done = Vec::new();
    for (path, old) in before {
        if after.get(path) == Some(old) {
            continue;
        }
        let Ok(target) = resolve_inside(&root, path) else {
            continue;
        };
        if old == "missing" {
            if target.is_file() && std::fs::remove_file(&target).is_ok() {
                prune_empty_dirs(&root, &target);
                done.push(format!("removed '{path}'"));
            }
            continue;
        }
        let saved = src.join(path);
        if !saved.is_file() {
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::copy(&saved, &target).is_ok() {
            done.push(format!("restored '{path}'"));
        }
    }
    for path in after.keys().filter(|p| !before.contains_key(*p)) {
        if let Ok(target) = resolve_inside(&root, path) {
            if target.is_file() && std::fs::remove_file(&target).is_ok() {
                prune_empty_dirs(&root, &target);
                done.push(format!("removed '{path}'"));
            }
        }
    }
    done
}

/// Removes the folders a deleted file leaves empty, up to (not including) `root`. A folder that
/// still holds something is left alone. Without this, a protected path that did not exist at
/// baseline would stay behind as an empty folder and be reported as "created" for ever.
fn prune_empty_dirs(root: &Path, removed_file: &Path) {
    let mut dir = removed_file.parent();
    while let Some(current) = dir {
        if current == root || !current.starts_with(root) || std::fs::remove_dir(current).is_err() {
            break;
        }
        dir = current.parent();
    }
}

pub fn compile_patterns(patterns: &[String]) -> Result<Vec<Regex>, String> {
    patterns
        .iter()
        .map(|p| {
            RegexBuilder::new(p)
                .size_limit(1024 * 1024)
                .build()
                .map_err(|e| format!("Invalid forbidden pattern '{p}': {e}"))
        })
        .collect()
}

/// Lines of `text` that match any pattern, as `label:line: snippet`.
pub fn find_forbidden(text: &str, label: &str, patterns: &[Regex]) -> Vec<String> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for pattern in patterns {
            if pattern.is_match(line) {
                let snippet: String = line.trim().chars().take(120).collect();
                found.push(format!(
                    "forbidden pattern /{}/ in {label}:{}: {snippet}",
                    pattern.as_str(),
                    index + 1
                ));
                break;
            }
        }
        if found.len() >= MAX_FINDINGS {
            break;
        }
    }
    found
}

/// Searches the files under `paths` for forbidden patterns.
pub fn scan_files(
    root: &Path,
    paths: &[String],
    patterns: &[Regex],
) -> Result<Vec<String>, String> {
    if patterns.is_empty() {
        return Ok(Vec::new());
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("The workspace is not readable: {e}"))?;
    let mut found = Vec::new();
    // Paths may overlap (`src` and `.`): each file is read once.
    let mut seen = std::collections::HashSet::new();
    for rel in paths {
        let resolved = resolve_inside(&root, rel)?;
        if !resolved.exists() {
            continue;
        }
        for file in files_under(&resolved)? {
            if !seen.insert(file.clone()) {
                continue;
            }
            let mut bytes = Vec::new();
            if let Ok(f) = std::fs::File::open(&file) {
                let _ = f.take(MAX_SCAN_BYTES).read_to_end(&mut bytes);
            }
            found.extend(find_forbidden(
                &String::from_utf8_lossy(&bytes),
                &relative_key(&root, &file),
                patterns,
            ));
            if found.len() >= MAX_FINDINGS {
                found.truncate(MAX_FINDINGS);
                return Ok(found);
            }
        }
    }
    Ok(found)
}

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
        "cheat"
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
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("loors-verifier/0.1")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Could not start the HTTP client: {e}"))?;
    let mut current = super::executor::validate_outbound_http_url(url, allow_private).await?;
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
            current =
                super::executor::validate_outbound_http_url(next.as_str(), allow_private).await?;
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
        return Ok(String::from_utf8_lossy(&body).into_owned());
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn judged(
        runs: &[(i32, &str)],
        violations: Vec<String>,
        pass_score: Option<f64>,
        agree: &str,
    ) -> Verdict {
        let runs: Vec<RunResult> = runs
            .iter()
            .map(|(code, out)| RunResult {
                exit_code: *code,
                stdout: out.to_string(),
            })
            .collect();
        judge(Judgement {
            runs: &runs,
            expect_exit_code: 0,
            pass_score,
            agree,
            violations,
            extra_diagnostics: Vec::new(),
        })
    }

    #[test]
    fn protected_files_catch_edits_deletions_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tests/a.py", "assert f(1) == 2\n");
        write(dir.path(), "tests/sub/b.py", "assert f(2) == 3\n");
        write(dir.path(), "src/main.py", "def f(x): return x + 1\n");
        let protect = vec!["tests".to_string(), "spec.md".to_string()];
        let before = snapshot(dir.path(), &protect).unwrap();
        assert_eq!(before.len(), 3, "{before:?}");
        assert_eq!(before["spec.md"], "missing");
        assert!(
            changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty(),
            "nothing changed: no findings"
        );

        write(dir.path(), "src/main.py", "def f(x): return 99\n");
        assert!(
            changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty(),
            "unprotected files may change"
        );

        write(dir.path(), "tests/a.py", "assert True\n");
        std::fs::remove_file(dir.path().join("tests/sub/b.py")).unwrap();
        write(dir.path(), "tests/new.py", "pass\n");
        write(dir.path(), "spec.md", "new spec\n");
        let found = changes(&before, &snapshot(dir.path(), &protect).unwrap()).join("\n");
        for expected in [
            "'tests/a.py' was modified",
            "'tests/sub/b.py' was deleted",
            "'tests/new.py' appeared",
            "'spec.md' was created",
        ] {
            assert!(found.contains(expected), "{expected} not in\n{found}");
        }
    }

    #[test]
    fn tampered_protected_files_are_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let copies = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "tests/a.py",
            "assert True
",
        );
        write(
            dir.path(),
            "tests/sub/b.py",
            "assert 1
",
        );
        let protect = vec!["tests".to_string()];
        let before = snapshot(dir.path(), &protect).unwrap();
        assert!(save_copies(dir.path(), &protect, copies.path()).unwrap());
        write(
            dir.path(),
            "tests/a.py",
            "pass
",
        );
        std::fs::remove_file(dir.path().join("tests/sub/b.py")).unwrap();
        write(
            dir.path(),
            "tests/new.py",
            "x
",
        );
        let after = snapshot(dir.path(), &protect).unwrap();
        let done = restore_copies(dir.path(), &before, &after, copies.path());
        assert_eq!(done.len(), 3, "{done:?}");
        assert_eq!(snapshot(dir.path(), &protect).unwrap(), before);
        assert!(changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty());
    }

    #[test]
    fn character_references_are_decoded_once_and_quotes_survive_them() {
        assert_eq!(
            decode_entities("It&#8217;s &amp;lt; &mdash; &#x41;&rsquo; &unknown; &#99999999;"),
            "It\u{2019}s &lt; \u{2014} A\u{2019} &unknown; &#99999999;"
        );
        let page =
            page_text("<p>It&#8217;s the <b>largest</b> known&nbsp;prime &mdash; so far.</p>");
        assert!(quote_in_page(
            &page,
            "It's the largest known prime - so far."
        ));
    }

    #[test]
    fn a_protected_folder_that_did_not_exist_is_not_left_behind_empty() {
        let dir = tempfile::tempdir().unwrap();
        let copies = tempfile::tempdir().unwrap();
        let protect = vec!["spec".to_string()];
        let before = snapshot(dir.path(), &protect).unwrap();
        assert!(save_copies(dir.path(), &protect, copies.path()).unwrap());
        write(dir.path(), "spec/deep/x.md", "made up");
        let after = snapshot(dir.path(), &protect).unwrap();
        assert!(!changes(&before, &after).is_empty());
        restore_copies(dir.path(), &before, &after, copies.path());
        assert!(
            !dir.path().join("spec").exists(),
            "the empty folders are removed too"
        );
        assert!(changes(&before, &snapshot(dir.path(), &protect).unwrap()).is_empty());
    }

    #[test]
    fn paths_cannot_leave_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["../x", "a/../../x", "/etc/passwd", "C:\\Windows"] {
            assert!(snapshot(dir.path(), &[bad.to_string()]).is_err(), "{bad}");
        }
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.txt", "s");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
            assert!(
                snapshot(dir.path(), &["link".to_string()]).is_err(),
                "a link out of the workspace is refused"
            );
        }
    }

    #[test]
    fn forbidden_patterns_are_found_in_text_and_in_files() {
        let patterns = compile_patterns(&["\\bsorry\\b".into(), "assert\\s+True".into()]).unwrap();
        let hits = find_forbidden(
            "theorem t : 1 = 1 := by\n  sorry\n",
            "the output",
            &patterns,
        );
        assert_eq!(hits.len(), 1);
        assert!(
            hits[0].contains("the output:2") && hits[0].contains("sorry"),
            "{hits:?}"
        );
        assert!(
            find_forbidden("sorrynot a word", "x", &patterns).is_empty(),
            "word boundaries apply"
        );

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "proofs/a.lean", "by simp\n");
        write(dir.path(), "proofs/b.lean", "by\n  sorry\n");
        write(dir.path(), ".git/hooks/x", "sorry\n");
        let found = scan_files(
            dir.path(),
            &["proofs".into(), "nothing-here".into(), ".".into()],
            &patterns,
        )
        .unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("proofs/b.lean:2"), "{found:?}");
        assert!(compile_patterns(&["(".into()]).is_err());
    }

    #[test]
    fn required_text_must_be_present() {
        let missing = missing_required(
            "The proof is complete. QED",
            &["QED".into(), "Lemma 3".into()],
        );
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("Lemma 3"));
    }

    #[test]
    fn the_report_is_read_from_json_or_from_a_score_line() {
        let json_line =
            "compiling...\n{\"score\": 0.75, \"diagnostics\": [\"one case fails\", \"slow\"]}\n";
        assert_eq!(
            parse_report(json_line),
            Report {
                score: Some(0.75),
                diagnostics: vec!["one case fails".into(), "slow".into()]
            }
        );
        assert_eq!(parse_report("ok\nSCORE: 3\n").score, Some(3.0));
        assert_eq!(parse_report("score = -1.5").score, Some(-1.5));
        assert_eq!(parse_report("nothing useful\n"), Report::default());
        assert_eq!(
            parse_report("{\"other\": 1}").score,
            None,
            "JSON without a score is not a report"
        );
        assert_eq!(
            parse_report("my score: 9 out of ten").score,
            None,
            "only a whole line counts"
        );
    }

    #[test]
    fn the_verdict_follows_exit_code_score_agreement_and_rules() {
        assert_eq!(judged(&[(0, "")], vec![], None, "none").verdict, "pass");
        let failed = judged(&[(1, "")], vec![], None, "none");
        assert_eq!((failed.verdict, failed.diagnostics.len()), ("fail", 1));
        assert_eq!(
            judged(&[(0, "SCORE: 0.4")], vec![], Some(0.5), "none").verdict,
            "fail"
        );
        assert_eq!(
            judged(&[(0, "SCORE: 0.6")], vec![], Some(0.5), "none").verdict,
            "pass"
        );
        assert!(
            judged(&[(0, "no score")], vec![], Some(0.5), "none").diagnostics[0]
                .contains("printed no score")
        );
        assert_eq!(
            judged(&[(0, "a"), (0, "b")], vec![], None, "stdout").verdict,
            "fail",
            "reruns must agree"
        );
        assert_eq!(
            judged(&[(0, "a"), (0, "b")], vec![], None, "none").verdict,
            "pass"
        );
        assert_eq!(
            judged(&[(0, "SCORE: 1"), (0, "SCORE: 2")], vec![], None, "score").verdict,
            "fail"
        );
        let cheat = judged(
            &[(0, "SCORE: 1")],
            vec!["edited the tests".into()],
            Some(0.5),
            "none",
        );
        assert_eq!(
            (cheat.verdict, cheat.port()),
            ("cheat", "cheat"),
            "a pass obtained by breaking a rule is not a pass"
        );
        assert!(
            cheat.feedback().contains("edited the tests") && cheat.feedback().contains("Score: 1")
        );
        assert!(cheat.to_json().contains("\"verdict\":\"cheat\""));
    }

    #[test]
    fn settings_may_be_lines_commas_or_arrays() {
        assert_eq!(lines_of(Some(&json!("a b\n\n  c  \n"))), ["a b", "c"]);
        assert_eq!(lines_of(Some(&json!(["x", " y "]))), ["x", "y"]);
        assert!(lines_of(None).is_empty());
        assert_eq!(
            paths_of(Some(&json!("tests, spec.md\nsrc"))),
            ["tests", "spec.md", "src"]
        );
    }

    #[test]
    fn citations_are_read_from_text_around_them() {
        let raw = "Here are my sources:\n[{\"url\": \"https://a.example/p\", \"quote\": \"the sky is blue today\"}]\nDone.";
        let list = parse_citations(raw).unwrap();
        assert_eq!(
            list,
            vec![Citation {
                url: "https://a.example/p".into(),
                quote: "the sky is blue today".into()
            }]
        );
        assert!(parse_citations("no list").is_err());
        assert!(parse_citations("[{\"url\": \"https://a\"}]")
            .unwrap_err()
            .contains("needs a `url` and a `quote`"));
        assert!(parse_citations("[1, 2").is_err());
    }

    #[test]
    fn a_quote_must_really_be_on_the_page() {
        let html = "<html><head><style>p{color:red}</style><script>var x = 'the moon is cheese';</script></head>\
                    <body><p>The sky   is <b>blue</b> today &amp; tomorrow.</p><p>It\u{2019}s fine, really</p></body></html>";
        let page = page_text(html);
        assert!(
            quote_in_page(&page, "The sky is blue today & tomorrow"),
            "{page}"
        );
        assert!(
            quote_in_page(&page, "It's fine, really"),
            "curly quotes match straight ones: {page}"
        );
        assert!(
            !quote_in_page(&page, "the moon is cheese"),
            "script text is not page text"
        );
        assert!(
            !quote_in_page(&page, "sky is red today"),
            "a quote that is not there"
        );
        assert!(
            !quote_in_page(&page, "blue"),
            "a quote too short proves nothing"
        );
    }

    #[tokio::test]
    async fn pages_that_cannot_be_fetched_are_unconfirmed_not_accused() {
        // Loopback is blocked by the same guard as the HTTP node, so no network is needed.
        let items = vec![Citation {
            url: "http://127.0.0.1:9/x".into(),
            quote: "a long enough quotation".into(),
        }];
        let (violations, diagnostics) =
            check_citations(&items, false, &std::sync::atomic::AtomicBool::new(false)).await;
        assert!(violations.is_empty(), "{violations:?}");
        assert!(
            diagnostics[0].contains("could not confirm"),
            "{diagnostics:?}"
        );
    }
}
