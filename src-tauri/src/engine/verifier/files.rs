//! Files under verification: snapshots, copies to restore and forbidden patterns.

use regex::{Regex, RegexBuilder};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Most files one protected or scanned path may expand to.
pub(super) const MAX_FILES: usize = 5000;
/// Most of a file read when searching it for forbidden patterns.
pub(super) const MAX_SCAN_BYTES: u64 = 1024 * 1024;
pub(super) const MAX_FINDINGS: usize = 20;
pub(super) const MAX_CITATIONS: usize = 50;
pub(super) const MIN_QUOTE_CHARS: usize = 12;
pub(super) const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_REDIRECTS: usize = 5;
/// Folders that tools fill on their own when the tests run (bytecode and test-runner caches).
/// They are neither protected nor scanned, so running the tests is not taken for tampering.
pub const CACHE_DIRS: &[&str] = &[
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".hypothesis",
];

/// Relative path (with `/`) to the SHA-256 of its content, or `missing`.
pub type Hashes = BTreeMap<String, String>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Verdict {
    /// `pass`, `fail` or `violation`.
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

pub(super) fn files_under(path: &Path) -> Result<Vec<PathBuf>, String> {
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
                let cache = name.to_str().is_some_and(|n| CACHE_DIRS.contains(&n));
                if name != ".git" && name != ".loors" && !cache {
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

pub(super) fn relative_key(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

pub(super) fn sha256_file(path: &Path) -> Result<String, String> {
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

/// Removes the cache folders (see [`CACHE_DIRS`]) under the protected paths. Since they are not
/// protected, a stale or planted cache could otherwise stand in for a protected file: compiled
/// bytecode, for one, is loaded instead of its source when it looks current.
pub fn clear_caches(root: &Path, paths: &[String]) {
    let Ok(root) = root.canonicalize() else {
        return;
    };
    for rel in paths {
        let Ok(resolved) = resolve_inside(&root, rel) else {
            continue;
        };
        let mut pending = vec![resolved];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let is_dir = entry.file_type().is_ok_and(|k| k.is_dir());
                if !is_dir {
                    continue;
                }
                let name = entry.file_name();
                if name.to_str().is_some_and(|n| CACHE_DIRS.contains(&n)) {
                    let _ = std::fs::remove_dir_all(entry.path());
                } else if name != ".git" && name != ".loors" {
                    pending.push(entry.path());
                }
            }
        }
    }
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
pub(super) const MAX_COPY_BYTES: u64 = 32 * 1024 * 1024;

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
pub(super) fn prune_empty_dirs(root: &Path, removed_file: &Path) {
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
