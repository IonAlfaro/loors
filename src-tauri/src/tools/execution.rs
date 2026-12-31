//! Runs a tool with its checks: valid input, isolation, cancellation and a typed result.

use super::search;

use super::status::{workspace_root, ToolResult, IGNORED_DIRS};
use super::{commands, dispatch};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub fn compute_compact_diff(
    old: Option<&str>,
    new: Option<&str>,
    rel_path: &str,
) -> (String, usize, usize) {
    let old_lines: Vec<&str> = old.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = new.map(|s| s.lines().collect()).unwrap_or_default();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix + prefix < old_lines.len()
        && suffix + prefix < new_lines.len()
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid_end = old_lines.len().saturating_sub(suffix);
    let new_mid_end = new_lines.len().saturating_sub(suffix);
    let removed = old_mid_end.saturating_sub(prefix);
    let added = new_mid_end.saturating_sub(prefix);

    let ctx_start = prefix.saturating_sub(2);
    let ctx_old_end = (old_mid_end + 2).min(old_lines.len());
    let ctx_new_end = (new_mid_end + 2).min(new_lines.len());

    let mut diff = format!("--- a/{rel_path}\n+++ b/{rel_path}\n");
    for l in &old_lines[ctx_start..prefix] {
        diff.push_str(&format!("  {l}\n"));
    }
    for l in old_lines[prefix..old_mid_end].iter().take(40) {
        diff.push_str(&format!("- {l}\n"));
    }
    if removed > 40 {
        diff.push_str(&format!("- ... (+{} lines removed)\n", removed - 40));
    }
    for l in new_lines[prefix..new_mid_end].iter().take(40) {
        diff.push_str(&format!("+ {l}\n"));
    }
    if added > 40 {
        diff.push_str(&format!("+ ... (+{} lines added)\n", added - 40));
    }
    for l in &new_lines[new_mid_end..ctx_new_end] {
        if ctx_old_end > old_mid_end || !l.is_empty() {
            diff.push_str(&format!("  {l}\n"));
        }
    }

    if diff.len() > 4000 {
        let end = diff.floor_char_boundary(4000);
        diff = format!("{}\n... [diff truncated]", &diff[..end]);
    }

    (diff.trim_end().to_string(), added, removed)
}

pub async fn execute_tool_cancellable(
    workspace: &str,
    name: &str,
    args: &Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> String {
    execute_tool_result_cancellable(workspace, name, args, cancel)
        .await
        .into_message()
}

pub(super) fn validate_tool_input(name: &str, args: &Value) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 256
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("Invalid tool name".into());
    }
    if !args.is_object() {
        return Err("Tool arguments must be a JSON object".into());
    }
    let mut pending = vec![(args, 0usize)];
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if depth > 32 || nodes > 16384 {
            return Err("Tool argument complexity exceeds limit".into());
        }
        match value {
            Value::String(s) => bytes = bytes.saturating_add(s.len()),
            Value::Object(map) => {
                if map.len() > 16384usize.saturating_sub(pending.len()) {
                    return Err("Too many tool arguments".into());
                }
                for (key, child) in map {
                    bytes = bytes.saturating_add(key.len());
                    pending.push((child, depth + 1));
                }
            }
            Value::Array(items) => {
                if items.len() > 16384usize.saturating_sub(pending.len()) {
                    return Err("Too many tool arguments".into());
                }
                pending.extend(items.iter().map(|child| (child, depth + 1)));
            }
            _ => {}
        }
        if bytes > 1024 * 1024 {
            return Err("Tool argument size exceeds limit".into());
        }
    }
    Ok(())
}

pub(crate) fn isolated_dispatch_allowed(name: &str) -> bool {
    // Windows host Job Objects are not a filesystem sandbox. Its broker is
    // exposed separately by the desktop agent and never by generic dispatch.
    (cfg!(any(target_os = "linux", target_os = "macos"))
        && matches!(name, "run_cmd" | "debug_crash" | "differential_test"))
        || (cfg!(target_os = "linux")
            && matches!(
                name,
                "read_file"
                    | "write_file"
                    | "list_files"
                    | "find_files"
                    | "grep_search"
                    | "edit_file"
                    | "delete_file"
            ))
        || (cfg!(windows)
            && matches!(
                name,
                "read_file" | "list_files" | "find_files" | "grep_search"
            ))
}

pub(super) fn enforce_isolated_dispatch(name: &str) -> Result<(), String> {
    if commands::isolated_tools_required() && !isolated_dispatch_allowed(name) {
        return Err("Tool disabled by isolated tools policy".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
pub(super) fn isolated_dispatch_rejects_alternative_host_tools() {
    for name in [
        "sql_query",
        "docker_exec",
        "browser_action",
        "binary_inspect",
        "git_diff",
        "git_log",
        "fetch_url",
        "web_search",
        "unknown",
    ] {
        assert!(!isolated_dispatch_allowed(name));
    }
    assert_eq!(
        isolated_dispatch_allowed("run_cmd"),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    assert!(!isolated_dispatch_allowed("run_isolated_cmd"));
    assert_eq!(
        isolated_dispatch_allowed("debug_crash"),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    assert_eq!(
        isolated_dispatch_allowed("differential_test"),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    assert_eq!(
        isolated_dispatch_allowed("read_file"),
        cfg!(any(target_os = "linux", windows))
    );
    for name in ["list_files", "find_files", "grep_search"] {
        assert_eq!(
            isolated_dispatch_allowed(name),
            cfg!(any(target_os = "linux", windows))
        );
    }
    assert_eq!(
        isolated_dispatch_allowed("write_file"),
        cfg!(target_os = "linux")
    );
    assert_eq!(
        isolated_dispatch_allowed("edit_file"),
        cfg!(target_os = "linux")
    );
    assert_eq!(
        isolated_dispatch_allowed("delete_file"),
        cfg!(target_os = "linux")
    );
}

pub(crate) async fn execute_tool_result_cancellable(
    workspace: &str,
    name: &str,
    args: &Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> ToolResult {
    let start = Instant::now();
    if let Err(error) = enforce_isolated_dispatch(name) {
        return ToolResult::denied(format!("Error: {error}")).elapsed(start);
    }
    if commands::isolated_tools_required() {
        if let Err(error) = workspace_root(workspace) {
            return ToolResult::denied(format!("Error: {error}")).elapsed(start);
        }
    }
    if let Err(error) = validate_tool_input(name, args) {
        return ToolResult::failed(format!("Error: {error}")).elapsed(start);
    }
    let execute = dispatch::execute_tool_typed(workspace, name, args);
    let result = if let Some(flag) = cancel {
        if flag.load(Ordering::SeqCst) {
            return ToolResult::cancelled(format!("Tool '{name}' cancelled by the user."))
                .elapsed(start);
        }
        tokio::select! {
            biased;
            res = execute => res,
            _ = async {
                while !flag.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(90)).await;
                }
            } => ToolResult::cancelled(format!("Tool '{name}' cancelled; check the state before retrying.")),
        }
    } else {
        execute.await
    };
    result.elapsed(start)
}

pub(super) fn typed_read(result: Result<String, String>) -> ToolResult {
    match result {
        Ok(output) => ToolResult::success(output),
        Err(error) if error.starts_with(super::status::PATH_REJECTED) => ToolResult::denied(error),
        Err(error) => ToolResult::failed(error),
    }
}

pub(super) fn typed_json_result(output: String, success_key: &str) -> ToolResult {
    let success = serde_json::from_str::<Value>(&output)
        .ok()
        .is_some_and(|value| {
            if success_key == "ok" {
                value.get("ok").and_then(Value::as_bool) == Some(true)
            } else {
                value
                    .get(success_key)
                    .and_then(Value::as_str)
                    .is_some_and(|path| !path.is_empty())
            }
        });
    if success {
        ToolResult::success(output)
    } else {
        ToolResult::failed(output)
    }
}

pub async fn execute_tool(workspace: &str, name: &str, args: &Value) -> String {
    execute_tool_result_cancellable(workspace, name, args, None)
        .await
        .into_message()
}

/// Most files the Files panel lists for one project.
pub const PROJECT_SCAN_MAX_FILES: usize = 5000;
/// Most directory entries one scan reads before it stops (a guard for huge trees).
const PROJECT_SCAN_MAX_ENTRIES: usize = 60_000;

/// Hidden folders the Files panel leaves out: version control, Loors's own folders and the
/// caches tools rebuild by themselves. Every other hidden folder is listed, so files left
/// behind in a project (by a run, a script, a person) are never invisible.
pub(super) const SCAN_SKIPPED_HIDDEN_DIRS: &[&str] = &[
    ".hg",
    ".svn",
    ".loors",
    ".work",
    ".gradle",
    ".venv",
    ".cache",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".tox",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
];

/// Lists a project's files for the Files panel, breadth first, so the top levels are always
/// present however large a subfolder is. Version control, dependency, build and cache folders
/// and symbolic links are skipped. `query` keeps the paths that contain it.
pub fn scan_project_files(workspace: &str, query: &str) -> Result<Vec<String>, String> {
    let root = workspace_root(workspace)?;
    let needle = query.trim().to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut queue = std::collections::VecDeque::from([(root.clone(), 0usize)]);
    let mut entries_read = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            entries_read += 1;
            if entries_read > PROJECT_SCAN_MAX_ENTRIES {
                return Ok(finish_scan(out));
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if kind.is_dir() {
                if IGNORED_DIRS.iter().any(|d| *d == name)
                    || SCAN_SKIPPED_HIDDEN_DIRS.iter().any(|d| *d == name)
                {
                    continue;
                }
                if depth < 12 {
                    subdirs.push(path);
                }
            } else if let Ok(rel) = path.strip_prefix(&root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if needle.is_empty() || rel.to_lowercase().contains(&needle) {
                    out.push(rel);
                    if out.len() >= PROJECT_SCAN_MAX_FILES {
                        return Ok(finish_scan(out));
                    }
                }
            }
        }
        subdirs.sort();
        queue.extend(subdirs.into_iter().map(|d| (d, depth + 1)));
    }
    Ok(finish_scan(out))
}

/// Said when a path does not exist: where a file or folder of that name is, or that there is none,
/// so that the model neither guesses again nor keeps asking for something that was removed.
pub(super) fn missing_path(root: &Path, rel: &str) -> String {
    let wanted = rel.replace('\\', "/").to_lowercase();
    let wanted = wanted.trim_matches('/').trim_start_matches("./");
    let name = wanted.rsplit('/').next().unwrap_or_default();
    let search::Walked { files, partial } = search::walk_project(root, search::Scope::WithIgnored);
    let mut found = std::collections::BTreeSet::new();
    for file in &files {
        // The file itself and each of the folders it is in.
        let mut path = file.as_str();
        loop {
            if !name.is_empty()
                && path.rsplit('/').next().unwrap_or_default().to_lowercase() == name
            {
                found.insert(path.to_owned());
            }
            match path.rsplit_once('/') {
                Some((parent, _)) => path = parent,
                None => break,
            }
        }
    }
    let mut found: Vec<_> = found.into_iter().collect();
    // First the ones that end like what was asked for: usually only the beginning is missing.
    found.sort_by_key(|path| !path.to_lowercase().ends_with(wanted));
    found.truncate(5);
    if !found.is_empty() {
        format!(
            "'{rel}' does not exist in the workspace. With that name there is: {}",
            found.join(", ")
        )
    } else if partial {
        format!("'{rel}' does not exist in the workspace. Do not guess paths: use list_files or find_files to see what is there.")
    } else {
        format!("'{rel}' does not exist in the workspace, and nothing with that name does. If a document or an import mentions it, it was probably moved or removed: do not ask for it again.")
    }
}

fn finish_scan(mut out: Vec<String>) -> Vec<String> {
    out.sort();
    out
}

/// Why an edit was not applied. Nothing is written in either case.
#[derive(Debug, PartialEq)]
pub(crate) enum EditMismatch {
    NotFound,
    /// The text is in more than one place: the 1-based line where each one starts.
    Ambiguous(Vec<usize>),
}

/// An edit worked out in memory, ready to be saved.
#[derive(Debug, PartialEq)]
pub(crate) struct AppliedEdit {
    pub text: String,
    /// 0-based line of the first replacement.
    pub first_line: usize,
    pub replacements: usize,
}

/// 1-based lines where `needle` starts. Overlapping matches count too: in `}\n}\n}` the block
/// `}\n}` is in two places, and which one was meant cannot be known.
fn match_lines(haystack: &str, needle: &str) -> Vec<usize> {
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut lines = Vec::new();
    let (mut from, mut line, mut counted) = (0, 1, 0);
    while let Some(found) = haystack[from..].find(needle) {
        let pos = from + found;
        line += haystack[counted..pos].matches('\n').count();
        counted = pos;
        lines.push(line);
        from = pos + step;
    }
    lines
}

fn replace_matches(
    content: &str,
    old_text: &str,
    new_text: &str,
    replace_all: bool,
) -> Option<Result<AppliedEdit, EditMismatch>> {
    let lines = match_lines(content, old_text);
    let first_line = lines.first()? - 1;
    if lines.len() > 1 && !replace_all {
        return Some(Err(EditMismatch::Ambiguous(lines)));
    }
    Some(Ok(AppliedEdit {
        text: content.replace(old_text, new_text),
        first_line,
        replacements: content.matches(old_text).count(),
    }))
}

/// Replaces `old_text` where it is the only match, or every match with `replace_all`. When the
/// exact text is not there it ignores line endings, then the indentation of each line.
pub(crate) fn apply_fuzzy_edit(
    content: &str,
    old_text: &str,
    new_text: &str,
    replace_all: bool,
) -> Result<AppliedEdit, EditMismatch> {
    if old_text.is_empty() {
        return Err(EditMismatch::NotFound);
    }
    if let Some(result) = replace_matches(content, old_text, new_text, replace_all) {
        return result;
    }

    let uses_crlf = content.contains("\r\n");
    let restore_endings = |text: String| {
        if uses_crlf {
            text.replace('\n', "\r\n")
        } else {
            text
        }
    };
    let norm_content = content.replace("\r\n", "\n");
    let norm_old = old_text.replace("\r\n", "\n");
    let norm_new = new_text.replace("\r\n", "\n");

    if let Some(result) = replace_matches(&norm_content, &norm_old, &norm_new, replace_all) {
        return result.map(|edit| AppliedEdit {
            text: restore_endings(edit.text),
            ..edit
        });
    }

    // Fallback: unique line-trimmed block match
    let file_lines: Vec<&str> = norm_content.lines().collect();
    let old_lines: Vec<&str> = norm_old.lines().collect();
    if old_lines.is_empty() || old_lines.len() > file_lines.len() {
        return Err(EditMismatch::NotFound);
    }
    let matched_starts: Vec<usize> = (0..=file_lines.len() - old_lines.len())
        .filter(|&start| {
            old_lines
                .iter()
                .zip(&file_lines[start..])
                .all(|(old, line)| line.trim() == old.trim())
        })
        .collect();
    // Indentation differs here, so even `replace_all` changes nothing until the text is exact.
    let start_idx = match matched_starts[..] {
        [] => return Err(EditMismatch::NotFound),
        [only] => only,
        _ => {
            return Err(EditMismatch::Ambiguous(
                matched_starts.iter().map(|start| start + 1).collect(),
            ))
        }
    };

    let mut result_lines: Vec<&str> = file_lines[..start_idx].to_vec();
    result_lines.extend(norm_new.lines());
    result_lines.extend(&file_lines[start_idx + old_lines.len()..]);
    let mut joined = result_lines.join("\n");
    if norm_content.ends_with('\n') {
        joined.push('\n');
    }
    Ok(AppliedEdit {
        text: restore_endings(joined),
        first_line: start_idx,
        replacements: 1,
    })
}
