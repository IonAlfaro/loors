//! Files a run produced, kept per run so people can download them later.
//!
//! The entry node lists patterns in `artifacts` (one per line or comma separated), relative to
//! the workflow's folder, e.g. `report.pdf` or `out/*.csv`. A `*` or `?` works in the last part
//! only. When the run ends, matching regular files that the run created or changed are copied to
//! `<data>/runs/<run id>/artifacts/`, where `list` and `open` serve them.
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const MAX_FILES: usize = 100;
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Artifact {
    pub name: String,
    pub size: u64,
}

/// Where every run keeps its files.
pub fn base() -> PathBuf {
    crate::paths::loors_data_dir().join("runs")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn dir_for(base: &Path, run_id: &str) -> Option<PathBuf> {
    valid_id(run_id).then(|| base.join(run_id).join("artifacts"))
}

/// Splits the node's setting into patterns, dropping anything that could leave the folder.
pub fn parse_patterns(raw: &str) -> Vec<String> {
    raw.split(['\n', ','])
        .map(|p| p.trim().replace('\\', "/"))
        .filter(|p| {
            !p.is_empty()
                && !p.starts_with('/')
                && !p.contains(':')
                && p.split('/')
                    .all(|part| !part.is_empty() && part != "." && part != "..")
                && !p
                    .trim_end_matches('/')
                    .rsplit_once('/')
                    .is_some_and(|(dir, _)| dir.contains(['*', '?']))
        })
        .take(32)
        .collect()
}

fn wildcard(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some((c, rest)) => {
                n.first().is_some_and(|x| x.eq_ignore_ascii_case(c)) && go(rest, &n[1..])
            }
        }
    }
    go(&p, &n)
}

/// Regular files (never links) in `workspace` matching one pattern, changed at or after `since`.
fn matches(workspace: &Path, pattern: &str, since: SystemTime) -> Vec<PathBuf> {
    let (dir_part, file_part) = pattern.rsplit_once('/').unwrap_or(("", pattern));
    let dir = if dir_part.is_empty() {
        workspace.to_path_buf()
    } else {
        workspace.join(dir_part)
    };
    // The folder must really be inside the workspace once links are resolved.
    let (Ok(real_dir), Ok(real_ws)) = (dir.canonicalize(), workspace.canonicalize()) else {
        return Vec::new();
    };
    if !real_dir.starts_with(&real_ws) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&real_dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let meta = fs::symlink_metadata(e.path()).ok()?;
            let name = e.file_name().to_string_lossy().to_string();
            let fresh = meta.modified().map_or(true, |m| m >= since);
            (meta.is_file() && fresh && wildcard(file_part, &name)).then(|| e.path())
        })
        .collect();
    found.sort();
    found
}

/// Copies what the run produced. Files over the limits are skipped; the count says how many were.
pub fn collect(
    base: &Path,
    run_id: &str,
    workspace: &str,
    patterns: &[String],
    since: SystemTime,
) -> Result<(Vec<Artifact>, usize), String> {
    let Some(target) = dir_for(base, run_id) else {
        return Err("Invalid run id".into());
    };
    let workspace = Path::new(workspace);
    if patterns.is_empty() || !workspace.is_dir() {
        return Ok((Vec::new(), 0));
    }
    let (mut saved, mut skipped, mut total): (Vec<Artifact>, usize, u64) = (Vec::new(), 0, 0);
    for pattern in patterns {
        for source in matches(workspace, pattern, since) {
            let name = source
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let size = fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
            if saved.iter().any(|a| a.name == name) {
                continue;
            }
            if saved.len() >= MAX_FILES || size > MAX_FILE_BYTES || total + size > MAX_TOTAL_BYTES {
                skipped += 1;
                continue;
            }
            fs::create_dir_all(&target)
                .map_err(|e| format!("Cannot create the artifacts folder: {e}"))?;
            fs::copy(&source, target.join(&name))
                .map_err(|e| format!("Cannot keep {name}: {e}"))?;
            total += size;
            saved.push(Artifact { name, size });
        }
    }
    Ok((saved, skipped))
}

pub fn list(base: &Path, run_id: &str) -> Vec<Artifact> {
    let Some(dir) = dir_for(base, run_id) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Artifact> = entries
        .flatten()
        .filter_map(|e| {
            let meta = fs::symlink_metadata(e.path()).ok()?;
            meta.is_file().then(|| Artifact {
                name: e.file_name().to_string_lossy().to_string(),
                size: meta.len(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The file to send for one artifact; `None` for anything that is not exactly a kept file.
pub fn open(base: &Path, run_id: &str, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return None;
    }
    let path = dir_for(base, run_id)?.join(name);
    fs::symlink_metadata(&path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= MAX_FILE_BYTES)?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn patterns_cannot_leave_the_workspace() {
        let kept = parse_patterns(
            "report.pdf, out/*.csv\n/etc/passwd\n../secret\nC:/x\na/../b\n*/x.txt\n\n",
        );
        assert_eq!(kept, ["report.pdf", "out/*.csv"]);
        assert!(
            wildcard("*.csv", "Data.CSV")
                && wildcard("r?port.*", "report.pdf")
                && !wildcard("*.csv", "a.txt")
        );
    }

    #[test]
    fn only_fresh_regular_files_are_kept_and_served_by_exact_name() {
        let data = tempfile::tempdir().unwrap();
        let base = data.path();
        let ws = tempfile::tempdir().unwrap();
        fs::create_dir(ws.path().join("out")).unwrap();
        fs::write(ws.path().join("out/a.csv"), "1,2").unwrap();
        fs::write(ws.path().join("out/b.txt"), "no").unwrap();
        fs::write(ws.path().join("report.pdf"), "pdf").unwrap();
        let before = SystemTime::now() - Duration::from_secs(60);
        let patterns = parse_patterns("out/*.csv, report.pdf, missing.bin");
        let (saved, skipped) = collect(
            base,
            "run-1",
            ws.path().to_str().unwrap(),
            &patterns,
            before,
        )
        .unwrap();
        assert_eq!(
            (
                saved.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
                skipped
            ),
            (vec!["a.csv", "report.pdf"], 0)
        );
        assert_eq!(list(base, "run-1"), saved);
        assert_eq!(
            fs::read_to_string(open(base, "run-1", "a.csv").unwrap()).unwrap(),
            "1,2"
        );
        // Nothing outside the folder can be asked for, and another run has nothing.
        for bad in ["../a.csv", "..", "sub/a.csv", "a.csv/", "C:a.csv", ""] {
            assert!(open(base, "run-1", bad).is_none(), "{bad}");
        }
        assert!(
            open(base, "../run-1", "a.csv").is_none()
                && list(base, "run-2").is_empty()
                && open(base, "run-2", "a.csv").is_none()
        );
        // Files that were already there before the run started are not claimed by it.
        let later = SystemTime::now() + Duration::from_secs(3600);
        assert!(
            collect(base, "run-3", ws.path().to_str().unwrap(), &patterns, later)
                .unwrap()
                .0
                .is_empty()
        );
    }

    #[test]
    fn the_ids_the_engine_really_generates_are_accepted() {
        // "run-" + 13 digits + "-" + 64 hex characters = 82 characters.
        let id = format!("run-1796413271370-{}", "ab".repeat(32));
        assert_eq!(id.len(), 82);
        assert!(valid_id(&id));
        assert!(!valid_id(&"a".repeat(129)));
    }
}
