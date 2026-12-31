//! The research notebook on disk: an append-only log of findings, evidence and scores.

use super::digest::{claim_line, dead_end_line, fold, newest_first, render_digest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const LOG_FILE: &str = "events.jsonl";
pub(super) const MAX_KEY_CHARS: usize = 200;
pub(super) const MAX_EVENT_BYTES: usize = 64 * 1024;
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
    pub(super) fn str_field(&self, name: &str) -> Option<&str> {
        self.data.get(name).and_then(Value::as_str)
    }

    pub(super) fn status(&self) -> &str {
        self.str_field("status").unwrap_or("open")
    }

    /// The entry's text: its `text` field, or its fields as compact JSON.
    pub(super) fn text(&self) -> String {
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

    pub(super) fn of_kind(&self, kind: Kind) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.kind == kind)
    }
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Serialises writers inside this process, so "read, compare, append" is not interleaved.
pub(super) static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct Store {
    pub(super) dir: PathBuf,
    /// The run using this store. A notebook outlives its runs, but what only makes sense inside
    /// one run (a verifier's baseline of the protected files) is tagged with it.
    pub(super) run: String,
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

    pub(super) fn log_path(&self) -> PathBuf {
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
    pub(super) fn upsert_locked(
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
