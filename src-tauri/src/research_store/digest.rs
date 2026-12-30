//! Reading the research notebook: searches, summaries for a prompt and detection of a plateau.

use super::events::{Entry, Event, Kind, Recorded, State, Store, WRITE_LOCK};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

impl Kind {
    pub(super) fn key_prefix(self) -> &'static str {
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
pub(super) const RESERVED_KEY_PREFIX: &str = "baseline:";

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

pub(super) fn fold(text: &str) -> State {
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

pub(super) fn newest_first<'a>(
    entries: impl Iterator<Item = &'a Entry>,
) -> impl Iterator<Item = &'a Entry> {
    let mut list: Vec<&Entry> = entries.collect();
    // Stable: entries changed in the same millisecond keep their creation order, newest last.
    list.sort_by_key(|entry| std::cmp::Reverse(entry.updated));
    list.into_iter()
}

pub(super) fn one_line(text: &str, max: usize) -> String {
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

pub(super) fn claim_line(state: &State, claim: &Entry) -> String {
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

pub(super) fn dead_end_line(entry: &Entry) -> String {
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

pub(super) fn render_digest(state: &State, max_chars: usize) -> String {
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
/// sub-workflows run inside the same task, so they see their parent's.
pub fn current() -> Option<Arc<Store>> {
    CURRENT.try_with(Arc::clone).ok()
}

/// Runs `future` with `store` as the current one.
pub fn scope<F: Future>(store: Arc<Store>, future: F) -> impl Future<Output = F::Output> {
    CURRENT.scope(store, future)
}

/// Where a run keeps its store: `<workspace>/.loors/research/<campaign>`. The campaign is the
/// entry node's `researchCampaign`, else the workflow name (so every run of a workflow builds on the
/// same store); the run id is only the last resort for a workflow without a name.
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
