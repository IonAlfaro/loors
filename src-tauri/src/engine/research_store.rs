//! Shared research state for a run (or a longer campaign).
//!
//! A run's `ExecutionContext` is plain text passed from node to node, and each parallel branch
//! gets a context of its own. Research needs memory that every node and branch can read and
//! write, that survives a restart and that a person can open and read. This is it: an
//! append-only log of events (`events.jsonl`) under `<workspace>/.loors/research/<campaign>/`,
//! folded into entries when read.
//!
//! * An entry is identified by its kind and key (`claim` + `c1`). Writing the same key again
//!   updates only the fields that changed; writing nothing new appends nothing, so a node that
//!   a restarted run repeats does not duplicate anything.
//! * The folder is outside any git worktree a branch uses, so branches share one store.
//! * A line cut short by a crash is skipped on read instead of failing the run.
//!
//! Limits: writers in one process are serialised by a lock; two Loors processes writing to the
//! same campaign at once are not (each event is one `write`, so lines do not interleave, but
//! two writers can both decide an entry is new).
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const LOG_FILE: &str = "events.jsonl";
const MAX_KEY_CHARS: usize = 200;
const MAX_EVENT_BYTES: usize = 64 * 1024;
/// Characters a `{{research:digest}}` may use when the template does not say.
pub const DEFAULT_DIGEST_CHARS: usize = 6000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A hypothesis. `status`: `open` (default), `supported` or `refuted`.
    Claim,
    /// Support or counter-evidence. `claim` names the claim, `source` a [`Kind::Source`] key.
    Evidence,
    /// Where something came from: `url` or `path`, `fetched_at`, `sha256`. A verifier also keeps
    /// its `baseline:<group>` here: the hashes of the protected files before the agent worked.
    Source,
    /// An approach that was tried and dropped. `why` says why.
    DeadEnd,
    /// Something still to find out. `status`: `open` (default) or `answered`.
    Question,
    /// What a verifier measured for an attempt. `value` is the number.
    Score,
}

impl Kind {
    pub fn parse(raw: &str) -> Option<Self> {
        Some(
            match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
                "claim" => Self::Claim,
                "evidence" => Self::Evidence,
                "source" => Self::Source,
                "dead_end" | "deadend" => Self::DeadEnd,
                "question" => Self::Question,
                "score" => Self::Score,
                _ => return None,
            },
        )
    }
}

/// One line of the log: what changed, by whom and when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Milliseconds since the Unix epoch.
    pub ts: u64,
    pub kind: Kind,
    pub key: String,
    /// The node or branch that wrote it.
    #[serde(default)]
    pub by: String,
    /// Only the fields that changed (all of them for a new entry).
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub kind: Kind,
    pub key: String,
    pub data: Map<String, Value>,
    pub created: u64,
    pub updated: u64,
    pub by: String,
}

impl Entry {
    fn str_field(&self, name: &str) -> Option<&str> {
        self.data.get(name).and_then(Value::as_str)
    }

    fn status(&self) -> &str {
        self.str_field("status").unwrap_or("open")
    }

    /// The entry's text: its `text` field, or its fields as compact JSON.
    fn text(&self) -> String {
        match self.str_field("text") {
            Some(text) => text.to_string(),
            None => Value::Object(self.data.clone()).to_string(),
        }
    }
}

/// The log folded into entries, oldest first.
#[derive(Debug, Default)]
pub struct State {
    pub entries: Vec<Entry>,
    /// Lines that could not be read (a write cut short, or a line edited by hand).
    pub skipped_lines: usize,
}

impl State {
    pub fn get(&self, kind: Kind, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.kind == kind && e.key == key)
    }

    fn of_kind(&self, kind: Kind) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.kind == kind)
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Serialises writers inside this process, so "read, compare, append" is not interleaved.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    /// The run using this store. A notebook outlives its runs, but what only makes sense inside
    /// one run (a verifier's baseline of the protected files) is tagged with it.
    run: String,
}

impl Store {
    /// A store that belongs to no run (reading a notebook, or tests).
    #[cfg(test)]
    pub fn new(dir: PathBuf) -> Self {
        Self::with_run(dir, "")
    }

    pub fn with_run(dir: PathBuf, run: &str) -> Self {
        Self {
            dir,
            run: run.to_string(),
        }
    }

    /// The id of the run this store was opened for (empty when none).
    pub fn run_id(&self) -> &str {
        &self.run
    }

    /// The folder of this notebook (its event log and the copies of protected files).
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join(LOG_FILE)
    }

    /// Reads the whole log. A store that does not exist yet is empty.
    pub fn state(&self) -> State {
        let text = std::fs::read_to_string(self.log_path()).unwrap_or_default();
        fold(&text)
    }

    /// The notebook as a report in the shape `create_word` and `create_pdf` take as their source:
    /// `{ title, sections: [{ heading, paragraphs, table }] }`. Empty sections are left out.
    pub fn report(&self, title: &str) -> Value {
        let state = self.state();
        let cell = |entry: &Entry, name: &str| entry.str_field(name).unwrap_or("").to_string();
        let table =
            |headers: &[&str], rows: Vec<Vec<String>>| json!({ "headers": headers, "rows": rows });
        let mut sections: Vec<Value> = Vec::new();
        let mut add = |heading: &str, paragraphs: Vec<String>, table: Option<Value>| {
            if paragraphs.is_empty() && table.is_none() {
                return;
            }
            let mut section = json!({ "heading": heading, "paragraphs": paragraphs });
            if let Some(table) = table {
                section["table"] = table;
            }
            sections.push(section);
        };
        let count = |kind: Kind| state.of_kind(kind).count();
        add(
            "Summary",
            vec![format!(
                "{} claim(s), {} piece(s) of evidence, {} source(s), {} dead end(s), {} question(s), {} score(s).",
                count(Kind::Claim), count(Kind::Evidence), count(Kind::Source), count(Kind::DeadEnd), count(Kind::Question), count(Kind::Score)
            )],
            None,
        );
        let claims: Vec<Vec<String>> = state
            .of_kind(Kind::Claim)
            .map(|c| {
                let evidence = state
                    .of_kind(Kind::Evidence)
                    .filter(|e| e.str_field("claim") == Some(c.key.as_str()))
                    .count();
                vec![
                    c.key.clone(),
                    c.status().to_string(),
                    c.text(),
                    evidence.to_string(),
                ]
            })
            .collect();
        add(
            "Claims",
            vec![],
            (!claims.is_empty()).then(|| table(&["Key", "Status", "Claim", "Evidence"], claims)),
        );
        let evidence: Vec<Vec<String>> = state
            .of_kind(Kind::Evidence)
            .map(|e| {
                vec![
                    e.key.clone(),
                    cell(e, "claim"),
                    cell(e, "stance"),
                    e.text(),
                    cell(e, "source"),
                ]
            })
            .collect();
        add(
            "Evidence",
            vec![],
            (!evidence.is_empty())
                .then(|| table(&["Key", "Claim", "Stance", "Finding", "Source"], evidence)),
        );
        let sources: Vec<Vec<String>> = state
            .of_kind(Kind::Source)
            .map(|s| {
                let place = if s.str_field("url").is_some() {
                    cell(s, "url")
                } else {
                    cell(s, "path")
                };
                vec![
                    s.key.clone(),
                    place,
                    cell(s, "saved_as"),
                    cell(s, "sha256").chars().take(12).collect(),
                ]
            })
            .collect();
        add(
            "Sources",
            vec![],
            (!sources.is_empty())
                .then(|| table(&["Key", "Address or file", "Saved as", "Hash"], sources)),
        );
        add(
            "Dead ends",
            state
                .of_kind(Kind::DeadEnd)
                .map(|d| match d.str_field("why") {
                    Some(why) => format!("{} (dropped because: {why})", d.text()),
                    None => d.text(),
                })
                .collect(),
            None,
        );
        add(
            "Open questions",
            state
                .of_kind(Kind::Question)
                .filter(|q| q.status() != "answered")
                .map(|q| q.text())
                .collect(),
            None,
        );
        let scores: Vec<Vec<String>> = state
            .of_kind(Kind::Score)
            .map(|s| {
                vec![
                    s.key.clone(),
                    s.data.get("value").map_or(String::new(), Value::to_string),
                    cell(s, "verdict"),
                ]
            })
            .collect();
        add(
            "Scores",
            vec![],
            (!scores.is_empty()).then(|| table(&["Check", "Score", "Verdict"], scores)),
        );
        json!({ "title": title, "sections": sections })
    }

    /// The best score of each round, oldest first. Parallel attempts of one cycle record their
    /// own scores with the same `iteration`; only the best of them says how far the cycle got.
    /// A score without an `iteration` (older logs) is a round of its own.
    pub fn scores(&self) -> Vec<f64> {
        let state = self.state();
        let mut rounds: Vec<(Option<u64>, f64)> = Vec::new();
        for entry in state.of_kind(Kind::Score) {
            let Some(value) = entry.data.get("value").and_then(Value::as_f64) else {
                continue;
            };
            let iteration = entry.data.get("iteration").and_then(Value::as_u64);
            match rounds.last_mut() {
                Some((last, best)) if iteration.is_some() && *last == iteration => {
                    *best = best.max(value)
                }
                _ => rounds.push((iteration, value)),
            }
        }
        rounds.into_iter().map(|(_, value)| value).collect()
    }

    /// Creates or updates an entry. Returns whether anything changed: `false` means the entry
    /// already held every value given, and nothing was written.
    pub fn upsert(
        &self,
        kind: Kind,
        key: &str,
        by: &str,
        data: Map<String, Value>,
    ) -> Result<bool, String> {
        let _guard = WRITE_LOCK
            .lock()
            .map_err(|_| "The research store lock is poisoned.".to_string())?;
        self.upsert_locked(kind, key, by, data)
    }

    /// [`Store::upsert`] for a caller that already holds `WRITE_LOCK`.
    fn upsert_locked(
        &self,
        kind: Kind,
        key: &str,
        by: &str,
        data: Map<String, Value>,
    ) -> Result<bool, String> {
        let key = key.trim();
        if key.is_empty()
            || key.chars().count() > MAX_KEY_CHARS
            || key.chars().any(char::is_control)
        {
            return Err(format!(
                "A research key must be 1-{MAX_KEY_CHARS} characters without control characters."
            ));
        }
        let state = self.state();
        let delta: Map<String, Value> = match state.get(kind, key) {
            Some(existing) => data
                .into_iter()
                .filter(|(k, v)| existing.data.get(k) != Some(v))
                .collect(),
            None => data,
        };
        if delta.is_empty() && state.get(kind, key).is_some() {
            return Ok(false);
        }
        let event = Event {
            ts: now_ms(),
            kind,
            key: key.to_string(),
            by: by.to_string(),
            data: delta,
        };
        let mut line = serde_json::to_string(&event)
            .map_err(|e| format!("Could not encode the research event: {e}"))?;
        if line.len() > MAX_EVENT_BYTES {
            return Err(format!(
                "A research entry may hold at most {} KiB.",
                MAX_EVENT_BYTES / 1024
            ));
        }
        line.push('\n');
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("Could not create '{}': {e}", self.dir.display()))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
            .map_err(|e| format!("Could not open the research log: {e}"))?;
        // One write per event, so lines from different writers never interleave.
        file.write_all(line.as_bytes())
            .map_err(|e| format!("Could not write the research log: {e}"))?;
        Ok(true)
    }

    /// A short summary of the state for a prompt, at most `max_chars` characters. Open work
    /// comes first (open claims, dead ends, open questions), then recent scores, then what is
    /// settled; whatever does not fit is counted instead of listed.
    pub fn digest(&self, max_chars: usize) -> String {
        render_digest(&self.state(), max_chars)
    }

    pub fn open_claims(&self) -> String {
        let state = self.state();
        let lines: Vec<String> =
            newest_first(state.of_kind(Kind::Claim).filter(|e| e.status() == "open"))
                .map(|e| claim_line(&state, e))
                .collect();
        lines.join("\n")
    }

    pub fn dead_ends(&self) -> String {
        let state = self.state();
        let lines: Vec<String> = newest_first(state.of_kind(Kind::DeadEnd))
            .map(dead_end_line)
            .collect();
        lines.join("\n")
    }
}

/// What [`Store::record`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    pub kind: Kind,
    pub key: String,
    /// `false` when the entry already held every value given.
    pub changed: bool,
}

impl Kind {
    fn key_prefix(self) -> &'static str {
        match self {
            Self::Claim => "c",
            Self::Evidence => "e",
            Self::Source => "s",
            Self::DeadEnd => "d",
            Self::Question => "q",
            Self::Score => "score",
        }
    }
}

/// Keys the engine keeps for itself (a verifier's baseline of the protected files).
const RESERVED_KEY_PREFIX: &str = "baseline:";

impl Store {
    /// The next free key for `kind` (`c1`, `c2`...).
    pub fn next_key(&self, kind: Kind) -> String {
        let state = self.state();
        let mut n = state.of_kind(kind).count() + 1;
        loop {
            let key = format!("{}{n}", kind.key_prefix());
            if state.get(kind, &key).is_none() {
                return key;
            }
            n += 1;
        }
    }

    /// Writes an entry the way an agent or a workflow author asks for it, checking what makes
    /// sense: a claim needs its text, evidence needs a claim that exists, a status must be one
    /// the kind knows. Scores and the engine's reserved keys cannot be written this way: a score
    /// says what a verifier measured, and an agent must not be able to write its own grade.
    /// Without a `key`, the entry gets the next free one.
    pub fn record(
        &self,
        kind: Kind,
        key: Option<&str>,
        by: &str,
        fields: Map<String, Value>,
    ) -> Result<Recorded, String> {
        if kind == Kind::Score {
            return Err("Scores are written by verifiers; they cannot be recorded by hand.".into());
        }
        if key.is_some_and(|k| k.trim().starts_with(RESERVED_KEY_PREFIX)) {
            return Err(format!(
                "Keys starting with '{RESERVED_KEY_PREFIX}' are reserved for the engine."
            ));
        }
        // Choosing a free key and writing it must not be interleaved with another writer, or two
        // parallel branches would get the same `c1` and the second would overwrite the first.
        let _guard = WRITE_LOCK
            .lock()
            .map_err(|_| "The research store lock is poisoned.".to_string())?;
        let state = self.state();
        let key = match key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => k.to_string(),
            None => self.next_key(kind),
        };
        let existing = state.get(kind, &key);
        let mut fields = fields;
        let text = |f: &Map<String, Value>, name: &str| {
            f.get(name)
                .and_then(Value::as_str)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        };
        if let Some(status) = fields.get("status").and_then(Value::as_str) {
            let status = status.trim().to_ascii_lowercase();
            let allowed: &[&str] = match kind {
                Kind::Claim => &["open", "supported", "refuted"],
                Kind::Question => &["open", "answered"],
                _ => &[],
            };
            if !allowed.contains(&status.as_str()) {
                return Err(if allowed.is_empty() {
                    format!("A {} has no status.", kind_name(kind))
                } else {
                    format!(
                        "A {} status must be one of: {}.",
                        kind_name(kind),
                        allowed.join(", ")
                    )
                });
            }
            fields.insert("status".into(), Value::String(status));
        }
        if existing.is_none() {
            let needs = match kind {
                Kind::Claim | Kind::Evidence | Kind::DeadEnd | Kind::Question => {
                    !text(&fields, "text")
                }
                Kind::Source => !text(&fields, "url") && !text(&fields, "path"),
                Kind::Score => true,
            };
            if needs {
                return Err(match kind {
                    Kind::Source => "A source needs a `url` or a `path`.".to_string(),
                    _ => format!("A new {} needs its `text`.", kind_name(kind)),
                });
            }
        }
        if kind == Kind::Evidence {
            let claim = fields
                .get("claim")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .or_else(|| existing.and_then(|e| e.str_field("claim")));
            let Some(claim) = claim.map(str::to_string) else {
                return Err("Evidence must say which claim it is about (`claim`).".into());
            };
            let claim = claim.as_str();
            // Saved as it was looked up, so the evidence is found under its claim.
            fields.insert("claim".into(), Value::String(claim.to_string()));
            if state.get(Kind::Claim, claim).is_none() {
                let known: Vec<&str> = state
                    .of_kind(Kind::Claim)
                    .map(|c| c.key.as_str())
                    .take(20)
                    .collect();
                return Err(format!(
                    "There is no claim '{claim}'. Claims so far: {}.",
                    if known.is_empty() {
                        "none".into()
                    } else {
                        known.join(", ")
                    }
                ));
            }
            if let Some(stance) = fields.get("stance").and_then(Value::as_str) {
                if !["supports", "refutes", "neutral"]
                    .contains(&stance.trim().to_ascii_lowercase().as_str())
                {
                    return Err("Evidence `stance` must be supports, refutes or neutral.".into());
                }
            }
        }
        let changed = self.upsert_locked(kind, &key, by, fields)?;
        Ok(Recorded { kind, key, changed })
    }

    /// Entries whose key or text contains `query` (case-insensitive), newest first, as one line each.
    pub fn search(&self, query: &str, limit: usize) -> Vec<String> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let state = self.state();
        newest_first(state.entries.iter().filter(|e| {
            e.key.to_lowercase().contains(&needle) || e.text().to_lowercase().contains(&needle)
        }))
        .take(limit)
        .map(|e| {
            format!(
                "{} [{}] {}",
                kind_name(e.kind),
                e.key,
                one_line(&e.text(), 300)
            )
        })
        .collect()
    }

    /// One entry with all its fields, as JSON.
    pub fn entry_json(&self, kind: Kind, key: &str) -> Option<Value> {
        let state = self.state();
        let entry = state.get(kind, key.trim())?;
        Some(serde_json::json!({
            "kind": kind_name(kind), "key": entry.key, "by": entry.by,
            "created": entry.created, "updated": entry.updated, "fields": entry.data,
        }))
    }
}

/// Whether the last `window` scores brought no real progress: their best is not higher than the
/// best of all earlier scores by more than `min_improvement`. Needs more than `window` scores
/// (something to compare against); with fewer, or `window` 0, there is no verdict. Returns the
/// reason when stalled. Higher scores are better.
pub fn stagnation(scores: &[f64], window: usize, min_improvement: f64) -> Option<String> {
    if window == 0 || scores.len() <= window {
        return None;
    }
    let (before, recent) = scores.split_at(scores.len() - window);
    let best = |s: &[f64]| s.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (old_best, new_best) = (best(before), best(recent));
    (new_best - old_best <= min_improvement).then(|| {
        format!(
            "No progress in the last {window} scores: their best is {new_best}, the best before them was {old_best} (an improvement of more than {min_improvement} was needed)."
        )
    })
}

pub fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Claim => "claim",
        Kind::Evidence => "evidence",
        Kind::Source => "source",
        Kind::DeadEnd => "dead_end",
        Kind::Question => "question",
        Kind::Score => "score",
    }
}

fn fold(text: &str) -> State {
    let mut state = State::default();
    let mut index: BTreeMap<(Kind, String), usize> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(event) = serde_json::from_str::<Event>(line) else {
            state.skipped_lines += 1;
            continue;
        };
        match index.get(&(event.kind, event.key.clone())) {
            Some(&i) => {
                let entry = &mut state.entries[i];
                entry.data.extend(event.data);
                entry.updated = event.ts;
                if !event.by.is_empty() {
                    entry.by = event.by;
                }
            }
            None => {
                index.insert((event.kind, event.key.clone()), state.entries.len());
                state.entries.push(Entry {
                    kind: event.kind,
                    key: event.key,
                    data: event.data,
                    created: event.ts,
                    updated: event.ts,
                    by: event.by,
                });
            }
        }
    }
    state
}

fn newest_first<'a>(entries: impl Iterator<Item = &'a Entry>) -> impl Iterator<Item = &'a Entry> {
    let mut list: Vec<&Entry> = entries.collect();
    // Stable: entries changed in the same millisecond keep their creation order, newest last.
    list.sort_by_key(|entry| std::cmp::Reverse(entry.updated));
    list.into_iter()
}

fn one_line(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!(
            "{}…",
            flat.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

fn claim_line(state: &State, claim: &Entry) -> String {
    let evidence = state
        .of_kind(Kind::Evidence)
        .filter(|e| e.str_field("claim") == Some(claim.key.as_str()))
        .count();
    format!(
        "- [{}] {} ({}, {} evidence)",
        claim.key,
        one_line(&claim.text(), 300),
        claim.status(),
        evidence
    )
}

fn dead_end_line(entry: &Entry) -> String {
    match entry.str_field("why") {
        Some(why) => format!(
            "- [{}] {} — why: {}",
            entry.key,
            one_line(&entry.text(), 200),
            one_line(why, 200)
        ),
        None => format!("- [{}] {}", entry.key, one_line(&entry.text(), 300)),
    }
}

fn render_digest(state: &State, max_chars: usize) -> String {
    let claims_with = |status: &str| -> Vec<String> {
        newest_first(state.of_kind(Kind::Claim).filter(|e| e.status() == status))
            .map(|e| claim_line(state, e))
            .collect()
    };
    let sections: Vec<(&str, Vec<String>)> = vec![
        ("Open claims", claims_with("open")),
        (
            "Dead ends (do not repeat these)",
            newest_first(state.of_kind(Kind::DeadEnd))
                .map(dead_end_line)
                .collect(),
        ),
        (
            "Open questions",
            newest_first(
                state
                    .of_kind(Kind::Question)
                    .filter(|e| e.status() != "answered"),
            )
            .map(|e| format!("- [{}] {}", e.key, one_line(&e.text(), 300)))
            .collect(),
        ),
        (
            "Recent scores",
            newest_first(state.of_kind(Kind::Score))
                .take(5)
                .map(|e| {
                    let value = e
                        .data
                        .get("value")
                        .map_or_else(|| e.text(), Value::to_string);
                    format!("- {}: {}", e.key, one_line(&value, 120))
                })
                .collect(),
        ),
        ("Supported claims", claims_with("supported")),
        ("Refuted claims", claims_with("refuted")),
    ];

    let mut out = String::new();
    let mut used = 0usize;
    for (title, lines) in sections.into_iter().filter(|(_, l)| !l.is_empty()) {
        let header = format!("## {title}\n");
        // Leave room for a section's header and its first line, or skip the section.
        if used + header.chars().count() + lines[0].chars().count() + 1 > max_chars {
            break;
        }
        out.push_str(&header);
        used += header.chars().count();
        let mut shown = 0;
        for line in &lines {
            let cost = line.chars().count() + 1;
            if used + cost > max_chars.saturating_sub(24) && shown < lines.len() {
                break;
            }
            out.push_str(line);
            out.push('\n');
            used += cost;
            shown += 1;
        }
        if shown < lines.len() {
            let more = format!("(+{} more)\n", lines.len() - shown);
            if used + more.chars().count() <= max_chars {
                out.push_str(&more);
            }
        }
    }
    if state.skipped_lines > 0 {
        let note = format!("(the log has {} unreadable line(s))\n", state.skipped_lines);
        if out.chars().count() + note.chars().count() <= max_chars {
            out.push_str(&note);
        }
    }
    out.trim_end().chars().take(max_chars).collect()
}

tokio::task_local! {
    static CURRENT: Arc<Store>;
}

/// The store of the run this code is part of, when the run set one up. Parallel branches and
/// sub-harnesses run inside the same task, so they see their parent's.
pub fn current() -> Option<Arc<Store>> {
    CURRENT.try_with(Arc::clone).ok()
}

/// Runs `future` with `store` as the current one.
pub fn scope<F: Future>(store: Arc<Store>, future: F) -> impl Future<Output = F::Output> {
    CURRENT.scope(store, future)
}

/// Where a run keeps its store: `<workspace>/.loors/research/<campaign>`. The campaign is the
/// entry node's `researchCampaign`, else the harness name (so every run of a harness builds on the
/// same store); the run id is only the last resort for a harness without a name.
/// The path is absolute, because a branch working in a temporary worktree must reach the same folder.
pub fn campaign_dir(workspace: &str, campaign: &str, run_id: &str) -> PathBuf {
    let clean = |raw: &str| -> String {
        raw.trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(64)
            .collect::<String>()
            .trim_matches('.')
            .to_string()
    };
    let name = Some(clean(campaign))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| clean(run_id));
    let root = std::fs::canonicalize(workspace)
        .or_else(|_| std::env::current_dir().map(|cwd| cwd.join(workspace)))
        .unwrap_or_else(|_| PathBuf::from(workspace));
    root.join(".loors")
        .join("research")
        .join(if name.is_empty() { "run".into() } else { name })
}

#[cfg(test)]
mod report_tests {
    use super::*;

    fn data(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn writers_at_the_same_time_get_different_keys_and_keep_each_others_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("r"));
        std::thread::scope(|scope| {
            for n in 0..8 {
                let store = &store;
                scope.spawn(move || {
                    store
                        .record(
                            Kind::Claim,
                            None,
                            "agent",
                            data(json!({"text": format!("claim {n}")})),
                        )
                        .unwrap();
                });
            }
        });
        assert_eq!(store.state().of_kind(Kind::Claim).count(), 8);
    }

    #[test]
    fn evidence_is_saved_under_the_claim_it_was_looked_up_by() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("r"));
        store
            .record(Kind::Claim, Some("c1"), "a", data(json!({"text": "t"})))
            .unwrap();
        store
            .record(
                Kind::Evidence,
                None,
                "a",
                data(json!({"claim": " c1 ", "text": "found"})),
            )
            .unwrap();
        assert!(store.digest(2000).contains("(open, 1 evidence)"));
    }

    #[test]
    fn parallel_attempts_count_as_one_round_scored_by_the_best() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("r"));
        for (key, iteration, value) in [
            ("check#1.1", 1, 0.2),
            ("check#1.2", 1, 0.6),
            ("check#1.3", 1, 0.4),
            ("check#2.1", 2, 0.5),
            ("check#2.2", 2, 0.3),
        ] {
            store
                .upsert(
                    Kind::Score,
                    key,
                    "check",
                    data(json!({"value": value, "iteration": iteration})),
                )
                .unwrap();
        }
        // An older log without `iteration`: each score is a round of its own.
        store
            .upsert(Kind::Score, "old#1", "check", data(json!({"value": 0.1})))
            .unwrap();
        store
            .upsert(Kind::Score, "old#2", "check", data(json!({"value": 0.2})))
            .unwrap();
        assert_eq!(store.scores(), vec![0.6, 0.5, 0.1, 0.2]);
    }

    #[test]
    fn the_notebook_becomes_a_report_with_a_section_for_what_there_is() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("r"));
        assert_eq!(
            store.report("Empty")["sections"].as_array().unwrap().len(),
            1,
            "only the summary when nothing is recorded"
        );
        store
            .record(
                Kind::Claim,
                Some("c1"),
                "t",
                data(json!({"text": "n is prime"})),
            )
            .unwrap();
        store
            .record(
                Kind::Evidence,
                None,
                "t",
                data(json!({"claim": "c1", "text": "checked to 1e6", "stance": "supports"})),
            )
            .unwrap();
        store
            .record(
                Kind::DeadEnd,
                None,
                "t",
                data(json!({"text": "trial division", "why": "too slow"})),
            )
            .unwrap();
        store
            .record(
                Kind::Source,
                Some("s1"),
                "t",
                data(json!({"url": "https://a.org/x"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::Score,
                "check#1",
                "v",
                data(json!({"value": 0.5, "verdict": "pass"})),
            )
            .unwrap();
        let report = store.report("Primes");
        assert_eq!(report["title"], "Primes");
        let headings: Vec<&str> = report["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["heading"].as_str().unwrap())
            .collect();
        assert_eq!(
            headings,
            [
                "Summary",
                "Claims",
                "Evidence",
                "Sources",
                "Dead ends",
                "Scores"
            ]
        );
        let claims = &report["sections"][1]["table"];
        assert_eq!(claims["rows"][0], json!(["c1", "open", "n is prime", "1"]));
        assert_eq!(
            report["sections"][4]["paragraphs"][0],
            "trial division (dropped because: too slow)"
        );
        assert_eq!(
            report["sections"][5]["table"]["rows"][0],
            json!(["check#1", "0.5", "pass"])
        );
    }
}

#[cfg(test)]
mod stagnation_tests {
    use super::stagnation;

    #[test]
    fn progress_resets_the_clock_and_a_plateau_is_caught() {
        assert!(
            stagnation(&[0.1, 0.4, 0.4, 0.3], 2, 0.0).is_some(),
            "best of the last two (0.4) does not beat the earlier 0.4"
        );
        assert!(
            stagnation(&[0.1, 0.4, 0.4, 0.5], 2, 0.0).is_none(),
            "0.5 is better than anything before"
        );
        assert!(
            stagnation(&[0.1, 0.4, 0.45], 1, 0.1).is_some(),
            "an improvement of 0.05 is below the 0.1 asked for"
        );
        assert!(stagnation(&[0.1, 0.4, 0.55], 1, 0.1).is_none());
    }

    #[test]
    fn too_few_scores_or_no_window_give_no_verdict() {
        assert!(stagnation(&[], 3, 0.0).is_none());
        assert!(
            stagnation(&[0.5, 0.5, 0.5], 3, 0.0).is_none(),
            "nothing to compare with yet"
        );
        assert!(
            stagnation(&[0.5, 0.5, 0.5, 0.5], 0, 0.0).is_none(),
            "window 0 turns it off"
        );
        assert!(stagnation(&[0.5, 0.5, 0.5, 0.5], 3, 0.0).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("research"));
        (dir, store)
    }

    #[test]
    fn an_empty_store_reads_as_empty() {
        let (_dir, store) = store();
        assert!(store.state().entries.is_empty());
        assert_eq!(store.digest(500), "");
    }

    #[test]
    fn writing_the_same_values_again_changes_nothing() {
        let (_dir, store) = store();
        assert!(store
            .upsert(
                Kind::Claim,
                "c1",
                "n1",
                data(json!({"text": "A", "status": "open"}))
            )
            .unwrap());
        assert!(
            !store
                .upsert(Kind::Claim, "c1", "n1", data(json!({"text": "A"})))
                .unwrap(),
            "a repeated node adds nothing"
        );
        assert!(store
            .upsert(
                Kind::Claim,
                "c1",
                "n2",
                data(json!({"status": "supported"}))
            )
            .unwrap());
        let log = std::fs::read_to_string(store.log_path()).unwrap();
        assert_eq!(log.lines().count(), 2, "{log}");
        assert!(
            log.lines().nth(1).unwrap().contains("supported")
                && !log.lines().nth(1).unwrap().contains("\"A\""),
            "only the delta is logged"
        );
        let state = store.state();
        let claim = state.get(Kind::Claim, "c1").unwrap();
        assert_eq!(
            (claim.str_field("text"), claim.status(), claim.by.as_str()),
            (Some("A"), "supported", "n2")
        );
    }

    #[test]
    fn a_line_cut_short_is_skipped_and_reported() {
        let (_dir, store) = store();
        store
            .upsert(Kind::Question, "q1", "n", data(json!({"text": "Why?"})))
            .unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(store.log_path())
            .unwrap();
        file.write_all(b"{\"ts\":1,\"kind\":\"cla").unwrap();
        let state = store.state();
        assert_eq!((state.entries.len(), state.skipped_lines), (1, 1));
        assert!(store.digest(500).contains("1 unreadable"));
    }

    #[test]
    fn keys_and_sizes_are_checked() {
        let (_dir, store) = store();
        assert!(store.upsert(Kind::Claim, "  ", "n", Map::new()).is_err());
        assert!(store.upsert(Kind::Claim, "a\nb", "n", Map::new()).is_err());
        assert!(store
            .upsert(Kind::Claim, &"k".repeat(201), "n", Map::new())
            .is_err());
        let huge = data(json!({"text": "x".repeat(MAX_EVENT_BYTES)}));
        assert!(store
            .upsert(Kind::Claim, "big", "n", huge)
            .unwrap_err()
            .contains("at most"));
    }

    #[test]
    fn the_digest_puts_open_work_first_and_respects_its_limit() {
        let (_dir, store) = store();
        store
            .upsert(
                Kind::Claim,
                "done",
                "n",
                data(json!({"text": "settled thing", "status": "supported"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::Claim,
                "c1",
                "n",
                data(json!({"text": "the open claim"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::Evidence,
                "e1",
                "n",
                data(json!({"claim": "c1", "text": "a measurement"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::DeadEnd,
                "d1",
                "n",
                data(json!({"text": "brute force", "why": "too slow"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::Question,
                "q1",
                "n",
                data(json!({"text": "what is n?"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::Question,
                "q2",
                "n",
                data(json!({"text": "known", "status": "answered"})),
            )
            .unwrap();
        store
            .upsert(Kind::Score, "attempt-1", "n", data(json!({"value": 0.5})))
            .unwrap();
        let full = store.digest(4000);
        let pos = |needle: &str| {
            full.find(needle)
                .unwrap_or_else(|| panic!("{needle} missing in\n{full}"))
        };
        assert!(
            pos("the open claim") < pos("brute force") && pos("brute force") < pos("what is n?")
        );
        assert!(pos("what is n?") < pos("attempt-1") && pos("attempt-1") < pos("settled thing"));
        assert!(
            full.contains("(open, 1 evidence)")
                && full.contains("why: too slow")
                && !full.contains("known")
        );
        for limit in [0, 10, 60, 120, 200] {
            let small = store.digest(limit);
            assert!(small.chars().count() <= limit, "{limit}: {small}");
        }
        assert!(
            store.digest(80).contains("the open claim"),
            "the most useful part survives a small limit"
        );
    }

    #[test]
    fn many_items_are_counted_when_they_do_not_fit() {
        let (_dir, store) = store();
        for i in 0..40 {
            store
                .upsert(
                    Kind::Claim,
                    &format!("c{i}"),
                    "n",
                    data(json!({"text": format!("claim number {i}")})),
                )
                .unwrap();
        }
        let digest = store.digest(400);
        assert!(
            digest.chars().count() <= 400 && digest.contains("more)"),
            "{digest}"
        );
        assert_eq!(store.open_claims().lines().count(), 40);
    }

    #[test]
    fn writers_in_several_threads_never_lose_or_duplicate_an_entry() {
        let (_dir, store) = store();
        let store = Arc::new(store);
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let store = store.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        store
                            .upsert(
                                Kind::Claim,
                                &format!("c{}", i % 10 + t * 10),
                                "t",
                                data(json!({"text": format!("v{i}")})),
                            )
                            .unwrap();
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        let state = store.state();
        assert_eq!((state.entries.len(), state.skipped_lines), (80, 0));
    }

    #[test]
    fn campaign_dir_is_absolute_safe_and_falls_back_to_the_run_id() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        let named = campaign_dir(ws, "../../etc/passwd", "run-1");
        assert!(named.is_absolute(), "{named:?}");
        assert!(
            named.parent().unwrap().ends_with(".loors/research"),
            "a hostile name stays one folder: {named:?}"
        );
        assert!(
            named
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("etc_passwd"),
            "{named:?}"
        );
        assert!(campaign_dir(ws, "  ", "run-1").ends_with("run-1"));
        assert!(campaign_dir(ws, "", "").ends_with("run"));
    }

    #[tokio::test]
    async fn the_current_store_is_visible_inside_its_scope_only() {
        let (_dir, store) = store();
        assert!(current().is_none());
        scope(Arc::new(store), async {
            let inner = current().expect("set");
            // A future joined from the same task sees it too, like a parallel branch does.
            let (a, b) = tokio::join!(async { current().is_some() }, async { current().is_some() });
            assert!(a && b);
            inner
                .upsert(Kind::Claim, "c", "n", data(json!({"text": "x"})))
                .unwrap();
        })
        .await;
        assert!(current().is_none());
    }

    #[test]
    fn kind_names_parse_in_the_forms_people_write() {
        assert_eq!(Kind::parse("dead-end"), Some(Kind::DeadEnd));
        assert_eq!(Kind::parse(" Claim "), Some(Kind::Claim));
        assert_eq!(Kind::parse("nope"), None);
    }
}
