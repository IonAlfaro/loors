//! The file tools on a normal workspace.

#[cfg(target_os = "linux")]
use super::super::status::IGNORED_DIRS;
use super::*;

pub(in super::super) async fn execute_file_tool(
    workspace: &str,
    name: &str,
    args: &Value,
) -> ToolResult {
    // The research store holds verifier baselines and scores; an agent must not rewrite them.
    if matches!(name, "edit_file" | "write_file" | "delete_file")
        && args
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(research::is_store_path)
    {
        return ToolResult::denied(
            "The research store (.loors/research) is kept by the engine; use research_record to add to it.",
        );
    }
    match name {
        "list_files" => tool_list_files(workspace, args),
        "find_files" => tool_find_files(workspace, args),
        "grep_search" => tool_grep_search(workspace, args).await,
        "edit_file" => tool_edit_file(workspace, args).await,
        "write_file" => tool_write_file(workspace, args),
        "delete_file" => tool_delete_file(workspace, args).await,
        _ => ToolResult::failed("Unknown file tool"),
    }
}

const MAX_LISTED_FILES: usize = 250;
const MAX_LISTED_ENTRIES: usize = 200;
const MAX_FOUND_FILES: usize = 100;
const MAX_GREP_HITS: usize = 80;

/// A list that was cut must not pass for a complete one.
fn partial_list(shown: usize) -> String {
    format!("[Partial: only the first {shown} are shown. Narrow it down to see the rest.]")
}

/// Lists a directory, or the whole tree when `recursive` is set.
pub(super) fn tool_list_files(workspace: &str, args: &Value) -> ToolResult {
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let recursive = args
        .get("recursive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    #[cfg(any(target_os = "linux", windows))]
    if commands::isolated_tools_required() {
        return match workspace_root(workspace).and_then(|root| {
            isolated_list_paths(
                &root,
                Path::new(rel),
                recursive,
                if recursive { 250 } else { 200 },
            )
        }) {
            Ok((names, partial)) => ToolResult::success(isolated_listing_output(names, partial)),
            Err(e) => ToolResult::failed(format!("Error: {e}")),
        };
    }
    match resolve_safe_path(workspace, rel) {
        Ok(dir) => {
            if recursive {
                let mut out = Vec::new();
                walk_files(&dir, &dir, &mut out, 0, MAX_LISTED_FILES);
                let partial = out.len() >= MAX_LISTED_FILES;
                out.sort();
                if partial {
                    out.push(partial_list(MAX_LISTED_FILES));
                }
                ToolResult::success(out.join("\n"))
            } else {
                match fs::read_dir(&dir) {
                    Ok(entries) => {
                        let mut names: Vec<String> = entries
                            .flatten()
                            .map(|e| {
                                let suffix = if e.path().is_dir() { "/" } else { "" };
                                format!("{}{}", e.file_name().to_string_lossy(), suffix)
                            })
                            .collect();
                        names.sort();
                        if names.len() > MAX_LISTED_ENTRIES {
                            names.truncate(MAX_LISTED_ENTRIES);
                            names.push(partial_list(MAX_LISTED_ENTRIES));
                        }
                        ToolResult::success(names.join("\n"))
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        ToolResult::failed(match workspace_root(workspace) {
                            Ok(root) => missing_path(&root, rel),
                            Err(_) => format!("Could not list '{rel}': {e}"),
                        })
                    }
                    Err(e) => ToolResult::failed(format!("Could not list '{}': {e}", rel)),
                }
            }
        }
        Err(e) => typed_read(Err(e)),
    }
}

/// A search that did not see everything must not pass for one that found nothing.
fn partial_search() -> String {
    format!("[Partial: only the first {PROJECT_SCAN_MAX_FILES} files were searched. Search inside a folder to cover the rest.]")
}

/// Finds files whose path contains the pattern, case-insensitively.
pub(super) fn tool_find_files(workspace: &str, args: &Value) -> ToolResult {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'pattern'.");
    };
    let needle = pattern.to_lowercase();
    #[cfg(any(target_os = "linux", windows))]
    if commands::isolated_tools_required() {
        return match workspace_root(workspace)
            .and_then(|root| isolated_list_paths(&root, Path::new("."), true, 1500))
        {
            Ok((names, partial)) => {
                let mut matches: Vec<_> = names
                    .into_iter()
                    .filter(|name| name.to_lowercase().contains(&needle))
                    .collect();
                let partial = partial || matches.len() > 100;
                matches.truncate(100);
                ToolResult::success(isolated_listing_output(matches, partial))
            }
            Err(e) => ToolResult::failed(format!("Error: {e}")),
        };
    }
    match workspace_root(workspace) {
        Ok(root) => {
            let mut all = Vec::new();
            if let Err(error) = fs::read_dir(&root) {
                return ToolResult::failed(format!("Could not list the workspace: {error}"));
            }
            walk_files(&root, &root, &mut all, 0, PROJECT_SCAN_MAX_FILES);
            let partial = all.len() >= PROJECT_SCAN_MAX_FILES;
            let mut matches: Vec<String> = all
                .into_iter()
                .filter(|p| p.to_lowercase().contains(&needle))
                .take(MAX_FOUND_FILES + 1)
                .collect();
            if matches.is_empty() {
                matches.push(format!("No files found matching '{pattern}'."));
            }
            if matches.len() > MAX_FOUND_FILES {
                matches.truncate(MAX_FOUND_FILES);
                matches.push(partial_list(MAX_FOUND_FILES));
            }
            if partial {
                matches.push(partial_search());
            }
            ToolResult::success(matches.join("\n"))
        }
        Err(e) => typed_read(Err(e)),
    }
}

/// Searches file contents and rich documents for a pattern (a regex, or plain text if it does not compile).
pub(super) async fn tool_grep_search(workspace: &str, args: &Value) -> ToolResult {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'pattern'.");
    };
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    #[cfg(any(target_os = "linux", windows))]
    if commands::isolated_tools_required() {
        let root = match workspace_root(workspace) {
            Ok(root) => root,
            Err(e) => return ToolResult::failed(format!("Error: {e}")),
        };
        let path = PathBuf::from(rel);
        let pattern = pattern.to_owned();
        return match tokio::task::spawn_blocking(move || isolated_grep(&root, &path, &pattern))
            .await
        {
            Ok(Ok(output)) => ToolResult::success(output),
            Ok(Err(e)) => ToolResult::failed(format!("Error: {e}")),
            Err(_) => ToolResult::failed("Error: isolated search worker failed"),
        };
    }
    let compiled_re = regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .ok();
    let needle_lower = pattern.to_lowercase();

    match resolve_safe_path(workspace, rel) {
        Ok(target_path) => {
            let mut partial = false;
            let file_pairs: Vec<(String, PathBuf)> = if target_path.is_file() {
                vec![(rel.to_string(), target_path)]
            } else {
                let mut files = Vec::new();
                walk_files(
                    &target_path,
                    &target_path,
                    &mut files,
                    0,
                    PROJECT_SCAN_MAX_FILES,
                );
                partial = files.len() >= PROJECT_SCAN_MAX_FILES;
                files
                    .into_iter()
                    .map(|f| {
                        let full = target_path.join(&f);
                        (f, full)
                    })
                    .collect()
            };

            let mut hits = Vec::new();
            let mut rich_docs_scanned = 0usize;
            for (display_name, full) in file_pairs {
                if hits.len() > MAX_GREP_HITS {
                    break;
                }
                let Ok(meta) = fs::metadata(&full) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let ext = full
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default();
                let is_rich = docs::is_rich_document_ext(&ext);
                let content = if is_rich {
                    if rich_docs_scanned >= 40 || meta.len() > docs::MAX_DOCUMENT_FILE_SIZE {
                        continue;
                    }
                    rich_docs_scanned += 1;
                    let Ok(extracted) = docs::read_document_or_text(&full).await else {
                        continue;
                    };
                    extracted
                } else {
                    if meta.len() > 1024 * 1024 {
                        continue;
                    }
                    let Ok(raw) = fs::read_to_string(&full) else {
                        continue;
                    };
                    raw
                };
                let mut current_page_tag: Option<String> = None;
                for (idx, line) in content.lines().enumerate() {
                    let trimmed = line.trim();
                    if is_rich
                        && (trimmed.starts_with("--- [Page ") || trimmed.starts_with("## Slide "))
                    {
                        current_page_tag = Some(
                            trimmed
                                .trim_start_matches("---")
                                .trim_end_matches("---")
                                .trim()
                                .to_string(),
                        );
                    }
                    let matched = match &compiled_re {
                        Some(re) => re.is_match(line),
                        None => line.to_lowercase().contains(&needle_lower),
                    };
                    if matched {
                        let preview: String = trimmed.chars().take(2048).collect();
                        if let Some(ref ptag) = current_page_tag {
                            hits.push(format!(
                                "{}:{}: {} {}",
                                display_name,
                                idx + 1,
                                ptag,
                                preview
                            ));
                        } else {
                            hits.push(format!("{}:{}: {}", display_name, idx + 1, preview));
                        }
                        if hits.len() > MAX_GREP_HITS {
                            break;
                        }
                    }
                }
            }
            if hits.is_empty() {
                hits.push(format!("No matches for '{pattern}'."));
            }
            if hits.len() > MAX_GREP_HITS {
                hits.truncate(MAX_GREP_HITS);
                hits.push(partial_list(MAX_GREP_HITS));
            }
            if partial {
                hits.push(partial_search());
            }
            ToolResult::success(hits.join("\n"))
        }
        Err(e) => typed_read(Err(e)),
    }
}

/// Replaces one block of text in a file, tolerating line-ending and whitespace differences.
pub(super) async fn tool_edit_file(workspace: &str, args: &Value) -> ToolResult {
    let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'path'.");
    };
    let Some(old_text) = args.get("old_text").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'old_text'.");
    };
    let Some(new_text) = args.get("new_text").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'new_text'.");
    };

    #[cfg(target_os = "linux")]
    if commands::isolated_tools_required() {
        return match isolated_mutate_text(workspace, rel, "edit", old_text, new_text).await {
            Ok(_) => ToolResult::success(format!("File '{rel}' edited successfully.")),
            Err(e) => ToolResult::failed(format!("Error: {e}")),
        };
    }
    let _mutation = match WORKSPACE_MUTATIONS.lock() {
        Ok(guard) => guard,
        Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
    };
    if old_text.is_empty() {
        return ToolResult::failed("Error: old_text must not be empty");
    }
    match resolve_safe_path(workspace, rel) {
        Ok(path) => match read_editable_file(&path) {
            Ok(content) => {
                let Some((updated, match_line)) = apply_fuzzy_edit(&content, old_text, new_text)
                else {
                    return ToolResult::failed(format!(
                        "The 'old_text' block was not found in '{rel}' (neither with CRLF normalisation nor line by line). Read the file first with read_file."
                    ));
                };
                match atomic_write_workspace_file_checked(&path, &updated, Some(&content)) {
                    Ok(_) => {
                        let lines: Vec<&str> = updated.lines().collect();
                        let new_line_count = new_text.lines().count().max(1);
                        let snippet_start = match_line.saturating_sub(4);
                        let snippet_end = (match_line + new_line_count + 5).min(lines.len());
                        let snippet: String = lines[snippet_start..snippet_end]
                            .iter()
                            .enumerate()
                            .map(|(i, l)| format!("{:>4} | {l}", snippet_start + i + 1))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ToolResult::success(format!(
                            "File '{rel}' edited successfully.\nUpdated lines ({}..{}):\n{snippet}",
                            snippet_start + 1,
                            snippet_end
                        ))
                    }
                    Err(e) => ToolResult::failed(format!("Could not save '{rel}': {e}")),
                }
            }
            Err(e) => ToolResult::failed(format!("Could not read '{}': {e}", rel)),
        },
        Err(e) => typed_read(Err(e)),
    }
}

/// Creates or overwrites a file atomically.
pub(super) fn tool_write_file(workspace: &str, args: &Value) -> ToolResult {
    let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'path'.");
    };
    let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'content'.");
    };
    let _mutation = match WORKSPACE_MUTATIONS.lock() {
        Ok(guard) => guard,
        Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
    };
    #[cfg(target_os = "linux")]
    if commands::isolated_tools_required() {
        let result = workspace_root(workspace)
            .and_then(|root| isolated_create_text(&root, Path::new(rel), content));
        return match result {
            Ok(()) => {
                ToolResult::success(format!("File '{rel}' created ({} bytes).", content.len()))
            }
            Err(e) => ToolResult::failed(format!("Error: {e}")),
        };
    }
    match resolve_safe_path(workspace, rel) {
        Ok(path) => match atomic_write_workspace_file(&path, content) {
            Ok(_) => {
                ToolResult::success(format!("File '{}' written ({} bytes).", rel, content.len()))
            }
            Err(e) => ToolResult::failed(format!("Could not write '{}': {e}", rel)),
        },
        Err(e) => typed_read(Err(e)),
    }
}

/// Deletes one regular file.
pub(super) async fn tool_delete_file(workspace: &str, args: &Value) -> ToolResult {
    let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'path'.");
    };
    #[cfg(target_os = "linux")]
    if commands::isolated_tools_required() {
        return match isolated_mutate_text(workspace, rel, "delete", "", "").await {
            Ok(_) => ToolResult::success(format!("File '{rel}' deleted.")),
            Err(e) => ToolResult::failed(format!("Error: {e}")),
        };
    }
    let _mutation = match WORKSPACE_MUTATIONS.lock() {
        Ok(guard) => guard,
        Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
    };
    match resolve_safe_path(workspace, rel) {
        Ok(path) if path.is_file() => match fs::remove_file(&path) {
            Ok(_) => ToolResult::success(format!("File '{rel}' deleted.")),
            Err(e) => ToolResult::failed(format!("Could not delete '{rel}': {e}")),
        },
        Ok(_) => ToolResult::failed("Error: deletion requires a regular file"),
        Err(e) => typed_read(Err(e)),
    }
}

#[cfg(windows)]
pub(crate) fn isolated_list_paths(
    root: &Path,
    requested: &Path,
    recursive: bool,
    limit: usize,
) -> Result<(Vec<String>, bool), String> {
    commands::windows_readonly_list(root, requested, recursive, limit)
}

#[cfg(windows)]
pub(crate) fn isolated_read_text_with_limit(
    root: &Path,
    requested: &Path,
    limit: u64,
) -> Result<String, String> {
    commands::windows_readonly_text(root, requested, limit)
}

// All descendants are reopened relative to the workspace descriptor, never
// relative to a process current directory or a previously listed absolute path.
#[cfg(target_os = "linux")]
pub(crate) fn isolated_list_paths(
    root: &Path,
    requested: &Path,
    recursive: bool,
    limit: usize,
) -> Result<(Vec<String>, bool), String> {
    use rustix::fs::{open, openat2, Dir, FileType, Mode, OFlags, ResolveFlags};
    if requested.is_absolute()
        || requested.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("Invalid isolated directory path".into());
    }
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let sys = open(
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let root_relative = root
        .strip_prefix("/")
        .map_err(|_| "Expected absolute workspace")?;
    let directory = openat2(
        &sys,
        root_relative,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        flags,
    )
    .map_err(|e| format!("Cannot securely open workspace: {e}"))?;
    let flags = flags | ResolveFlags::NO_XDEV;
    let start = if requested.as_os_str().is_empty() {
        Path::new(".")
    } else {
        requested
    };
    let mut pending = vec![(PathBuf::from("."), 0usize)];
    let mut names = Vec::new();
    let mut scanned = 0usize;
    let mut partial = false;
    'walk: while let Some((sub, depth)) = pending.pop() {
        let path = start.join(&sub);
        let fd = match openat2(
            &directory,
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            flags,
        ) {
            Ok(fd) => fd,
            Err(e) if depth == 0 => return Err(format!("Cannot list isolated directory: {e}")),
            Err(_) => {
                partial = true;
                continue;
            }
        };
        let dir = Dir::read_from(&fd).map_err(|e| e.to_string())?;
        for entry in dir {
            scanned += 1;
            if scanned > 8192 || names.len() >= limit {
                partial = true;
                break 'walk;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    partial = true;
                    break;
                }
            };
            let Ok(name) = entry.file_name().to_str() else {
                partial = true;
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            if name.chars().any(char::is_control) {
                partial = true;
                continue;
            }
            let relative = if sub == Path::new(".") {
                PathBuf::from(name)
            } else {
                sub.join(name)
            };
            match entry.file_type() {
                FileType::Directory => {
                    // Check the directory itself before advertising it.
                    if openat2(
                        &directory,
                        start.join(&relative),
                        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                        Mode::empty(),
                        flags,
                    )
                    .is_err()
                    {
                        partial = true;
                        continue;
                    }
                    if recursive {
                        if IGNORED_DIRS.contains(&name) {
                            continue;
                        }
                        if depth < 8 {
                            pending.push((relative, depth + 1));
                        } else {
                            partial = true;
                        }
                    } else {
                        names.push(format!("{name}/"));
                    }
                }
                FileType::RegularFile => {
                    // O_PATH does not open a device or FIFO for I/O.
                    let Ok(file) = openat2(
                        &directory,
                        start.join(&relative),
                        OFlags::PATH | OFlags::CLOEXEC,
                        Mode::empty(),
                        flags,
                    ) else {
                        partial = true;
                        continue;
                    };
                    use std::os::unix::fs::MetadataExt;
                    let Ok(meta) = fs::File::from(file).metadata() else {
                        partial = true;
                        continue;
                    };
                    if meta.is_file() && meta.nlink() == 1 {
                        names.push(relative.to_string_lossy().into_owned());
                    }
                }
                _ => {}
            }
        }
    }
    names.sort();
    Ok((names, partial))
}

#[cfg(any(target_os = "linux", windows))]
pub(super) fn isolated_listing_output(mut names: Vec<String>, partial: bool) -> String {
    if partial {
        names.push("[Partial listing: traversal limit or inaccessible entries]".into());
    }
    names.join("\n")
}

#[cfg(all(test, target_os = "linux"))]
#[test]
pub(super) fn isolated_listing_skips_symlinks_and_hardlinks() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/visible.txt"), "visible").unwrap();
    fs::write(outside.path().join("secret.txt"), "secret").unwrap();
    symlink(outside.path(), root.join("escape")).unwrap();
    fs::hard_link(outside.path().join("secret.txt"), root.join("alias")).unwrap();
    let (names, _) = isolated_list_paths(&root, Path::new("."), true, 250).unwrap();
    assert_eq!(names, vec!["nested/visible.txt".to_string()]);
    assert!(isolated_list_paths(&root, Path::new("escape"), true, 250).is_err());
    assert!(isolated_list_paths(&root, Path::new(".."), true, 250).is_err());
    let (names, _) = isolated_list_paths(&root, Path::new("."), false, 250).unwrap();
    assert_eq!(names, vec!["nested/".to_string()]);
}

// Read the already-open descriptor. No second path lookup by a document parser.
#[cfg(any(target_os = "linux", windows))]
pub(super) fn isolated_read_text(root: &Path, requested: &Path) -> Result<String, String> {
    isolated_read_text_with_limit(root, requested, docs::MAX_FILE_SIZE)
}
