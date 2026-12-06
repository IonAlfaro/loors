//! Append-only trail of Human Gate outcomes: who decided, through which channel,
//! when, and with what reason. One JSON object per line in `gate_decisions.jsonl`.
//!
//! Override the location with `LOORS_GATE_AUDIT_LOG`, or disable with
//! `off` / `none` / `0` / `false`.

use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static GATE_AUDIT_LOCK: Mutex<()> = Mutex::new(());
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FEEDBACK_CHARS: usize = 4000;
const MAX_ACTOR_CHARS: usize = 200;

pub struct GateAuditEntry<'a> {
    pub run_id: &'a str,
    pub node_id: &'a str,
    pub node_title: &'a str,
    pub iteration: u32,
    pub request_id: &'a str,
    /// "approved", "rejected", "expired" or "cancelled".
    pub outcome: &'a str,
    pub channel: Option<&'a str>,
    pub decided_by: Option<&'a str>,
    /// The reviewer's reason (what they typed when rejecting, or any comment).
    pub feedback: Option<&'a str>,
    pub message: &'a str,
    /// Exactly what the reviewer was shown, as a SHA-256 of the preview content.
    pub preview: &'a str,
    /// What the reviewer submitted in the gate's form, and what they changed (JSON text).
    pub data: Option<&'a str>,
    pub diff: Option<&'a str>,
}

fn log_path() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("LOORS_GATE_AUDIT_LOG") {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if trimmed.is_empty()
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "off" | "none" | "0" | "false"
            )
        {
            return None;
        }
        return Some(PathBuf::from(trimmed));
    }
    Some(crate::loors_data_dir().join("gate_decisions.jsonl"))
}

fn clean(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(max)
        .collect()
}

/// `2026-12-03T10:15:30Z` from Unix seconds (UTC), without extra dependencies.
pub fn iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Best-effort name of the person using the local desktop app.
pub fn local_os_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .map(|u| clean(u.trim(), 80))
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn record(entry: &GateAuditEntry<'_>) {
    if let Some(path) = log_path() {
        record_to(&path, entry);
    }
}

pub fn record_to(path: &Path, entry: &GateAuditEntry<'_>) {
    use std::io::Write;
    let Ok(_guard) = GATE_AUDIT_LOCK.lock() else {
        return;
    };
    if path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|parent| fs::create_dir_all(parent).is_err())
    {
        return;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() {
            return;
        }
        if meta.len() >= MAX_LOG_BYTES {
            let mut rotated = path.as_os_str().to_os_string();
            rotated.push(".1");
            let _ = fs::rename(path, PathBuf::from(rotated));
        }
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let Ok(mut file) = opts.open(path) else {
        return;
    };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let line = json!({
        "ts": ts,
        "runId": entry.run_id,
        "nodeId": entry.node_id,
        "nodeTitle": entry.node_title,
        "iteration": entry.iteration,
        "requestId": entry.request_id,
        "outcome": entry.outcome,
        "channel": entry.channel.map(|c| clean(c, 40)),
        "decidedBy": entry.decided_by.map(|a| clean(a, MAX_ACTOR_CHARS)),
        "feedback": entry.feedback.map(|f| clean(f, MAX_FEEDBACK_CHARS)),
        "message": clean(entry.message, 1000),
        "previewSha256": hex::encode(Sha256::digest(entry.preview.as_bytes())),
        "data": entry.data.and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok()),
        "diff": entry.diff.and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok()),
    });
    if let Ok(text) = serde_json::to_string(&line) {
        let _ = writeln!(file, "{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_who_how_and_why_as_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gate_decisions.jsonl");
        record_to(
            &path,
            &GateAuditEntry {
                run_id: "run-1",
                node_id: "n1",
                node_title: "Review",
                iteration: 2,
                request_id: "req-1",
                outcome: "rejected",
                channel: Some("email"),
                decided_by: Some("email:ana@corp.com"),
                feedback: Some("falta cubrir el array vacío"),
                message: "¿Todo bien?",
                preview: "diff --git a b",
                data: None,
                diff: None,
            },
        );
        record_to(
            &path,
            &GateAuditEntry {
                run_id: "run-1",
                node_id: "n1",
                node_title: "Review",
                iteration: 3,
                request_id: "req-2",
                outcome: "expired",
                channel: None,
                decided_by: None,
                feedback: None,
                message: "",
                preview: "",
                data: None,
                diff: None,
            },
        );
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["outcome"], "rejected");
        assert_eq!(lines[0]["channel"], "email");
        assert_eq!(lines[0]["decidedBy"], "email:ana@corp.com");
        assert_eq!(lines[0]["feedback"], "falta cubrir el array vacío");
        assert_eq!(lines[0]["previewSha256"].as_str().unwrap().len(), 64);
        assert_eq!(lines[1]["outcome"], "expired");
        assert!(lines[1]["decidedBy"].is_null());
    }

    #[test]
    fn control_characters_cannot_forge_extra_log_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("g.jsonl");
        record_to(
            &path,
            &GateAuditEntry {
                run_id: "r",
                node_id: "n",
                node_title: "t",
                iteration: 1,
                request_id: "q",
                outcome: "approved",
                channel: Some("telegram"),
                decided_by: Some("evil\r\n{\"outcome\":\"approved\"}\u{0}"),
                feedback: None,
                message: "",
                preview: "",
                data: None,
                diff: None,
            },
        );
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 1);
    }

    #[test]
    fn iso_utc_matches_known_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn clients_cannot_set_who_decided() {
        let d: crate::engine::types::HumanDecision = serde_json::from_value(json!({
            "request_id": "r", "approved": true, "feedback": "ok",
            "channel": "api", "decided_by": "ceo@corp.com"
        }))
        .unwrap();
        assert!(d.channel.is_none() && d.decided_by.is_none());
        assert_eq!(d.feedback.as_deref(), Some("ok"));
    }
}
