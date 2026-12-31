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
const MAX_GREP_CONTEXT: u64 = 5;
const MAX_SEARCHED_DOCUMENTS: usize = 40;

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
                let mut out = search::walk_project(&dir, search::Scope::Project).files;
                if out.len() > MAX_LISTED_FILES {
                    // The top folders say more about a project than the first deep one.
                    out.sort_by_key(|path| path.matches('/').count());
                    out.truncate(MAX_LISTED_FILES);
                    out.sort();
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
const PARTIAL_SEARCH: &str =
    "[Partial: the project is too large to search whole. Search inside a folder to cover the rest.]";

fn flag(args: &Value, name: &str) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(false)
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
    let root = match workspace_root(workspace) {
        Ok(root) => root,
        Err(e) => return typed_read(Err(e)),
    };
    if let Err(error) = fs::read_dir(&root) {
        return ToolResult::failed(format!("Could not list the workspace: {error}"));
    }
    let names = match pattern.contains(['*', '?', '{']) {
        true => match search::NameFilter::new(pattern) {
            Ok(filter) => Some(filter),
            Err(error) => return ToolResult::failed(error),
        },
        false => None,
    };
    let matching = |walked: search::Walked| -> (Vec<String>, bool) {
        let matches = |path: &String| match &names {
            Some(filter) => filter.matches(path),
            None => path.to_lowercase().contains(&needle),
        };
        let found = walked.files.into_iter().filter(matches).collect();
        (found, walked.partial)
    };
    let (mut found, mut partial) = matching(search::walk_project(&root, search::Scope::Project));
    if found.is_empty() {
        (found, partial) = matching(search::walk_project(&root, search::Scope::WithIgnored));
        if found.is_empty() {
            found.push(format!("No files found matching '{pattern}'."));
        } else {
            found.insert(0, "[These files are left out by .gitignore]".into());
        }
    }
    if found.len() > MAX_FOUND_FILES {
        found.truncate(MAX_FOUND_FILES);
        found.push(partial_list(MAX_FOUND_FILES));
    }
    if partial {
        found.push(PARTIAL_SEARCH.into());
    }
    ToolResult::success(found.join("\n"))
}

/// Searches file contents and rich documents for a pattern (a regex, or plain text if it does not compile).
pub(super) async fn tool_grep_search(workspace: &str, args: &Value) -> ToolResult {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'pattern'.");
    };
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let names = match args.get("glob").and_then(Value::as_str).map(str::trim) {
        Some(glob) if !glob.is_empty() => match search::NameFilter::new(glob) {
            Ok(filter) => Some(filter),
            Err(error) => return ToolResult::failed(error),
        },
        _ => None,
    };
    #[cfg(any(target_os = "linux", windows))]
    if commands::isolated_tools_required() {
        return isolated_grep_search(workspace, rel, pattern, names).await;
    }
    let query = match search_query(pattern, args) {
        Ok(query) => query,
        Err(error) => return ToolResult::failed(error),
    };
    let target = match resolve_safe_path(workspace, rel) {
        Ok(target) => target,
        Err(e) => return typed_read(Err(e)),
    };
    let scope = if flag(args, "include_ignored") {
        search::Scope::WithIgnored
    } else {
        search::Scope::Project
    };
    let rel = rel.to_owned();
    let work = tokio::task::spawn_blocking(move || {
        let (files, partial) = files_to_search(&target, &rel, names.as_ref(), scope);
        let (documents, texts): (Vec<_>, Vec<_>) = files
            .into_iter()
            .partition(|(_, path)| docs::is_rich_document_ext(&extension_of(path)));
        let mut found = search::search_files(&texts, &query);
        found.partial |= partial;
        (documents, query, found)
    });
    let Ok((documents, query, mut found)) = work.await else {
        return ToolResult::failed("The search stopped unexpectedly.");
    };
    search_documents(documents, &query, &mut found).await;
    ToolResult::success(search_report(found, pattern, scope))
}

fn search_query(pattern: &str, args: &Value) -> Result<search::Query, String> {
    let context = args.get("context").and_then(Value::as_u64).unwrap_or(0);
    search::Query::new(
        pattern,
        flag(args, "case_sensitive"),
        context.min(MAX_GREP_CONTEXT) as usize,
        MAX_GREP_HITS,
    )
}

/// The same search in a text that is not a file of the workspace.
pub(in super::super) fn search_text(name: &str, text: &str, args: &Value) -> ToolResult {
    let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'pattern'.");
    };
    match search_query(pattern, args) {
        Ok(query) => {
            let mut found = search::Found::default();
            query.search(name, text, |_| None, &mut found);
            ToolResult::success(search_report(found, pattern, search::Scope::WithIgnored))
        }
        Err(error) => ToolResult::failed(error),
    }
}

/// The files under the searched path, named from the workspace so that they can be read as shown.
fn files_to_search(
    target: &Path,
    rel: &str,
    names: Option<&search::NameFilter>,
    scope: search::Scope,
) -> (Vec<(String, PathBuf)>, bool) {
    if target.is_file() {
        return (vec![(rel.to_owned(), target.to_owned())], false);
    }
    let folder = rel.replace('\\', "/");
    let folder = folder.trim_start_matches("./").trim_matches('/');
    let walked = search::walk_project(target, scope);
    let files = walked.files.into_iter().filter_map(|file| {
        let name = match folder {
            "" | "." => file.clone(),
            folder => format!("{folder}/{file}"),
        };
        names
            .is_none_or(|filter| filter.matches(&name) || filter.matches(&file))
            .then(|| (name, target.join(file)))
    });
    (files.collect(), walked.partial)
}

fn extension_of(path: &Path) -> String {
    let extension = path.extension().and_then(|e| e.to_str());
    extension.unwrap_or_default().to_lowercase()
}

/// Adds the matches in PDF, Office and similar files, whose text has to be extracted first.
async fn search_documents(
    documents: Vec<(String, PathBuf)>,
    query: &search::Query,
    found: &mut search::Found,
) {
    let page = |line: &str| {
        (line.starts_with("--- [Page ") || line.starts_with("## Slide "))
            .then(|| line.trim_matches('-').trim().to_owned())
    };
    for (at, (name, path)) in documents.into_iter().enumerate() {
        if found.cut {
            return;
        }
        if at >= MAX_SEARCHED_DOCUMENTS {
            found.partial = true;
            return;
        }
        if fs::metadata(&path).is_ok_and(|meta| meta.len() > docs::MAX_DOCUMENT_FILE_SIZE) {
            found.too_large += 1;
            continue;
        }
        if let Ok(text) = docs::read_document_or_text(&path).await {
            query.search(&name, &text, page, found);
        }
    }
}

fn search_report(found: search::Found, pattern: &str, scope: search::Scope) -> String {
    let mut lines = found.lines;
    if lines.is_empty() {
        lines.push(format!("No matches for '{pattern}'."));
        if scope == search::Scope::Project {
            lines.push("[Files left out by .gitignore were not searched; set include_ignored to true to search them too.]".into());
        }
    }
    if found.cut {
        lines.push(partial_list(MAX_GREP_HITS));
    }
    if found.partial {
        lines.push(PARTIAL_SEARCH.into());
    }
    if found.too_large > 0 {
        lines.push(format!(
            "[{} files were not searched because they are too large.]",
            found.too_large
        ));
    }
    lines.join("\n")
}

/// The search of the isolated mode, which reads each file through its own checks.
#[cfg(any(target_os = "linux", windows))]
async fn isolated_grep_search(
    workspace: &str,
    rel: &str,
    pattern: &str,
    names: Option<search::NameFilter>,
) -> ToolResult {
    let root = match workspace_root(workspace) {
        Ok(root) => root,
        Err(e) => return ToolResult::failed(format!("Error: {e}")),
    };
    let (path, pattern) = (PathBuf::from(rel), pattern.to_owned());
    match tokio::task::spawn_blocking(move || isolated_grep(&root, &path, &pattern, names.as_ref()))
        .await
    {
        Ok(Ok(output)) => ToolResult::success(output),
        Ok(Err(e)) => ToolResult::failed(format!("Error: {e}")),
        Err(_) => ToolResult::failed("Error: isolated search worker failed"),
    }
}

/// Whether an `edit_file` call asked to change every match instead of a single one.
pub(crate) fn edit_replaces_all(args: &Value) -> bool {
    args.get("replace_all").and_then(Value::as_bool) == Some(true)
}

/// Tells the model why nothing was changed and what to send instead.
fn edit_mismatch_message(
    rel: &str,
    content: &str,
    mismatch: EditMismatch,
    replace_all: bool,
) -> String {
    const SHOWN: usize = 5;
    let lines = match mismatch {
        EditMismatch::NotFound => {
            return format!(
                "The 'old_text' block was not found in '{rel}' (neither with CRLF normalisation nor line by line). Read the file first with read_file."
            )
        }
        EditMismatch::Ambiguous(lines) => lines,
    };
    let file_lines: Vec<&str> = content.lines().collect();
    let mut places: Vec<String> = lines
        .iter()
        .take(SHOWN)
        .map(|&line| {
            let text = file_lines.get(line - 1).copied().unwrap_or_default();
            format!("{line:>4} | {}", text.chars().take(160).collect::<String>())
        })
        .collect();
    if lines.len() > SHOWN {
        places.push(format!("... and {} more", lines.len() - SHOWN));
    }
    let advice = if replace_all {
        "They differ in their indentation: with replace_all, old_text must be the exact text of the file."
    } else {
        "Add the lines around the one you mean to old_text, until only that place matches, or set replace_all to true to change them all."
    };
    format!(
        "Nothing was changed: 'old_text' is in {} places of '{rel}'. {advice} It starts at these lines:\n{}",
        lines.len(),
        places.join("\n")
    )
}

/// Replaces one block of text in a file, or every copy of it with `replace_all`, tolerating
/// line-ending and whitespace differences.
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
    let replace_all = edit_replaces_all(args);

    #[cfg(target_os = "linux")]
    if commands::isolated_tools_required() {
        let operation = if replace_all { "edit_all" } else { "edit" };
        return match isolated_mutate_text(workspace, rel, operation, old_text, new_text).await {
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
                let AppliedEdit {
                    text: updated,
                    first_line: match_line,
                    replacements,
                } = match apply_fuzzy_edit(&content, old_text, new_text, replace_all) {
                    Ok(edit) => edit,
                    Err(mismatch) => {
                        return ToolResult::failed(edit_mismatch_message(
                            rel,
                            &content,
                            mismatch,
                            replace_all,
                        ))
                    }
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
                        let times = if replacements > 1 {
                            format!(" {replacements} matches replaced; the first one is shown.")
                        } else {
                            String::new()
                        };
                        ToolResult::success(format!(
                            "File '{rel}' edited successfully.{times}\nUpdated lines ({}..{}):\n{snippet}",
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
