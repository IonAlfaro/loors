use super::*;

pub(super) async fn execute_file_tool(workspace: &str, name: &str, args: &Value) -> ToolResult {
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
        "list_files" => {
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
                    Ok((names, partial)) => {
                        ToolResult::success(isolated_listing_output(names, partial))
                    }
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            match resolve_safe_path(workspace, rel) {
                Ok(dir) => {
                    if recursive {
                        let mut out = Vec::new();
                        walk_files(&dir, &dir, &mut out, 0, 250);
                        out.sort();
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
                                names.truncate(200);
                                ToolResult::success(names.join("\n"))
                            }
                            Err(e) => ToolResult::failed(format!("Error listando '{}': {e}", rel)),
                        }
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "find_files" => {
            let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'pattern'.");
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
                        return ToolResult::failed(format!("Error listando el workspace: {error}"));
                    }
                    walk_files(&root, &root, &mut all, 0, 1500);
                    let matches: Vec<String> = all
                        .into_iter()
                        .filter(|p| p.to_lowercase().contains(&needle))
                        .take(100)
                        .collect();
                    if matches.is_empty() {
                        ToolResult::success(format!(
                            "No se encontraron archivos que coincidan con '{pattern}'."
                        ))
                    } else {
                        ToolResult::success(matches.join("\n"))
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "grep_search" => {
            let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'pattern'.");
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
                return match tokio::task::spawn_blocking(move || {
                    isolated_grep(&root, &path, &pattern)
                })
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
                    let file_pairs: Vec<(String, PathBuf)> = if target_path.is_file() {
                        vec![(rel.to_string(), target_path)]
                    } else {
                        let mut files = Vec::new();
                        walk_files(&target_path, &target_path, &mut files, 0, 1500);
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
                        if hits.len() >= 80 {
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
                            if rich_docs_scanned >= 40 || meta.len() > docs::MAX_DOCUMENT_FILE_SIZE
                            {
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
                                && (trimmed.starts_with("--- [Página ")
                                    || trimmed.starts_with("## Slide "))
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
                                if hits.len() >= 80 {
                                    break;
                                }
                            }
                        }
                    }
                    if hits.is_empty() {
                        ToolResult::success(format!("Sin coincidencias para '{pattern}'."))
                    } else {
                        ToolResult::success(hits.join("\n"))
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "edit_file" => {
            let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            let Some(old_text) = args.get("old_text").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'old_text'.");
            };
            let Some(new_text) = args.get("new_text").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'new_text'.");
            };

            #[cfg(target_os = "linux")]
            if commands::isolated_tools_required() {
                return match isolated_mutate_text(workspace, rel, "edit", old_text, new_text).await
                {
                    Ok(_) => ToolResult::success(format!("Archivo '{rel}' editado correctamente.")),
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
                        let Some((updated, match_line)) =
                            apply_fuzzy_edit(&content, old_text, new_text)
                        else {
                            return ToolResult::failed(format!(
                                "No se encontró el bloque 'old_text' en '{rel}' (ni con normalización CRLF ni por líneas). Lee el archivo primero con read_file."
                            ));
                        };
                        match atomic_write_workspace_file_checked(&path, &updated, Some(&content)) {
                            Ok(_) => {
                                let lines: Vec<&str> = updated.lines().collect();
                                let new_line_count = new_text.lines().count().max(1);
                                let snippet_start = match_line.saturating_sub(4);
                                let snippet_end =
                                    (match_line + new_line_count + 5).min(lines.len());
                                let snippet: String = lines[snippet_start..snippet_end]
                                    .iter()
                                    .enumerate()
                                    .map(|(i, l)| format!("{:>4} | {l}", snippet_start + i + 1))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                ToolResult::success(format!(
                                    "Archivo '{rel}' editado correctamente.\nLíneas actualizadas ({}..{}):\n{snippet}",
                                    snippet_start + 1,
                                    snippet_end
                                ))
                            }
                            Err(e) => ToolResult::failed(format!("Error guardando '{rel}': {e}")),
                        }
                    }
                    Err(e) => ToolResult::failed(format!("Error leyendo '{}': {e}", rel)),
                },
                Err(e) => typed_read(Err(e)),
            }
        }

        "write_file" => {
            let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'content'.");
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
                    Ok(()) => ToolResult::success(format!(
                        "Archivo '{rel}' creado ({} bytes).",
                        content.len()
                    )),
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            match resolve_safe_path(workspace, rel) {
                Ok(path) => match atomic_write_workspace_file(&path, content) {
                    Ok(_) => ToolResult::success(format!(
                        "Archivo '{}' escrito ({} bytes).",
                        rel,
                        content.len()
                    )),
                    Err(e) => ToolResult::failed(format!("Error escribiendo '{}': {e}", rel)),
                },
                Err(e) => typed_read(Err(e)),
            }
        }

        "delete_file" => {
            let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            #[cfg(target_os = "linux")]
            if commands::isolated_tools_required() {
                return match isolated_mutate_text(workspace, rel, "delete", "", "").await {
                    Ok(_) => ToolResult::success(format!("Archivo '{rel}' eliminado.")),
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            let _mutation = match WORKSPACE_MUTATIONS.lock() {
                Ok(guard) => guard,
                Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
            };
            match resolve_safe_path(workspace, rel) {
                Ok(path) if path.is_file() => match fs::remove_file(&path) {
                    Ok(_) => ToolResult::success(format!("Archivo '{rel}' eliminado.")),
                    Err(e) => ToolResult::failed(format!("Error eliminando '{rel}': {e}")),
                },
                Ok(_) => ToolResult::failed("Error: deletion requires a regular file"),
                Err(e) => typed_read(Err(e)),
            }
        }

        _ => ToolResult::failed("Unknown file tool"),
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
fn isolated_listing_output(mut names: Vec<String>, partial: bool) -> String {
    if partial {
        names.push("[Partial listing: traversal limit or inaccessible entries]".into());
    }
    names.join("\n")
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_listing_skips_symlinks_and_hardlinks() {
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
fn isolated_read_text(root: &Path, requested: &Path) -> Result<String, String> {
    isolated_read_text_with_limit(root, requested, docs::MAX_FILE_SIZE)
}

#[cfg(target_os = "linux")]
pub(crate) fn isolated_read_text_with_limit(
    root: &Path,
    requested: &Path,
    limit: u64,
) -> Result<String, String> {
    use rustix::fs::{open, openat2, Mode, OFlags, ResolveFlags};
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let relative = if requested.is_absolute() {
        requested
            .strip_prefix(root)
            .map_err(|_| "File outside workspace")?
    } else {
        requested
    };
    if relative.as_os_str().is_empty()
        || relative.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("Invalid isolated file path".into());
    }
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let system_root = open(
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let root_relative = root
        .strip_prefix("/")
        .map_err(|_| "Expected absolute workspace")?;
    let directory = openat2(
        &system_root,
        root_relative,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        flags,
    )
    .map_err(|e| format!("Cannot securely open workspace: {e}"))?;
    let fd = openat2(
        &directory,
        relative,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        flags | ResolveFlags::NO_XDEV,
    )
    .map_err(|e| format!("Cannot securely open workspace file: {e}"))?;
    // Inspect with O_PATH first: do not perform I/O on a device or FIFO.
    let pinned = fs::File::from(fd);
    let metadata = pinned.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > limit {
        return Err(
            "Isolated reads require a regular, singly linked file within the byte limit".into(),
        );
    }
    // Reopen only the inode already pinned by our descriptor, not the workspace path.
    let file = fs::File::from(
        open(
            format!("/proc/self/fd/{}", pinned.as_raw_fd()),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
        )
        .map_err(|e| e.to_string())?,
    );
    let opened = file.metadata().map_err(|e| e.to_string())?;
    if !opened.is_file()
        || opened.dev() != metadata.dev()
        || opened.ino() != metadata.ino()
        || opened.nlink() != 1
        || opened.len() > limit
    {
        return Err("File changed during isolated open".into());
    }
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > limit {
        return Err("File exceeds read limit".into());
    }
    Ok(text)
}

#[cfg(any(target_os = "linux", windows))]
fn isolated_grep(root: &Path, requested: &Path, pattern: &str) -> Result<String, String> {
    const MAX_FILES: usize = 256;
    const MAX_ATTEMPTED_BYTES: u64 = 32 * 1024 * 1024;
    const MAX_FILE_BYTES: u64 = 1024 * 1024;
    const MAX_HITS: usize = 80;
    if pattern.is_empty() || pattern.len() > 4096 {
        return Err("Search pattern must contain 1 to 4096 bytes".into());
    }
    if requested.is_absolute()
        || requested.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("Invalid isolated search path".into());
    }
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(1024 * 1024)
        .dfa_size_limit(1024 * 1024)
        .nest_limit(64)
        .build()
        .map_err(|_| "Invalid or overly complex search regex")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (files, mut partial) = match isolated_list_paths(root, requested, true, MAX_FILES) {
        Ok((names, partial)) => (
            names
                .into_iter()
                .map(|name| requested.join(name))
                .collect::<Vec<_>>(),
            partial,
        ),
        Err(_) => (vec![requested.to_owned()], false),
    };
    let mut attempted = 0u64;
    let mut hits = Vec::new();
    for path in files {
        if attempted >= MAX_ATTEMPTED_BYTES
            || hits.len() >= MAX_HITS
            || std::time::Instant::now() >= deadline
        {
            partial = true;
            break;
        }
        // Charge the full read allowance even on errors (e.g. invalid UTF-8).
        attempted += MAX_FILE_BYTES;
        let content = match isolated_read_text_with_limit(root, &path, MAX_FILE_BYTES - 1) {
            Ok(text) => text,
            Err(_) => {
                partial = true;
                continue;
            }
        };
        if content.contains('\0') {
            partial = true;
            continue;
        }
        for (i, line) in content.lines().enumerate() {
            if std::time::Instant::now() >= deadline {
                partial = true;
                break;
            }
            if re.is_match(line) {
                let display: String = path
                    .to_string_lossy()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(1024)
                    .collect();
                let preview: String = line
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(1024)
                    .collect();
                hits.push(format!("{display}:{}: {preview}", i + 1));
                if hits.len() >= MAX_HITS {
                    partial = true;
                    break;
                }
            }
        }
    }
    if hits.is_empty() {
        hits.push("No matches in scanned files.".into());
    }
    if partial {
        hits.push("[Partial search: resource limit or inaccessible/unsupported files]".into());
    }
    Ok(hits.join("\n"))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_grep_matches_nested_text_but_not_linked_external_content() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/local.txt"), "needle visible").unwrap();
    fs::write(outside.path().join("secret.txt"), "needle external").unwrap();
    symlink(outside.path().join("secret.txt"), root.join("escape.txt")).unwrap();
    let output = isolated_grep(&root, Path::new("."), "NEEDLE").unwrap();
    assert!(output.contains("needle visible"));
    assert!(!output.contains("needle external"));
    assert!(
        isolated_grep(&root, Path::new("nested/local.txt"), "visible")
            .unwrap()
            .contains("needle visible")
    );
    assert!(isolated_grep(&root, Path::new(".."), "needle").is_err());
    assert!(isolated_grep(&root, Path::new("."), "[").is_err());
}

// Mutations of existing files run inside the Linux sandbox, not the host.
// Fixed code receives untrusted data over bounded stdin, never shell interpolation.
#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
pub(crate) struct IsolatedMutationSnapshot {
    pub previous: Option<String>,
    pub expected: Option<String>,
}

#[cfg(target_os = "linux")]
pub(crate) async fn isolated_mutate_text(
    workspace: &str,
    rel: &str,
    operation: &str,
    old: &str,
    new: &str,
) -> Result<IsolatedMutationSnapshot, String> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let root = workspace_root(workspace)?;
    let path = Path::new(rel);
    if path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || rel.chars().any(char::is_control)
    {
        return Err("Invalid isolated mutation path".into());
    }
    if operation == "edit" && old.is_empty() {
        return Err("old_text must not be empty".into());
    }
    let payload =
        serde_json::to_vec(&json!({"path": rel, "operation": operation, "old": old, "new": new}))
            .map_err(|e| e.to_string())?;
    const HELPER: &str = r#"
import json, os, stat, sys, secrets, hashlib
MAX = 2 * 1024 * 1024
data = json.loads(sys.stdin.buffer.read(4 * 1024 * 1024 + 1))
parts = data["path"].split("/")
if not parts or any(p in ("", ".", "..") for p in parts):
    raise ValueError("invalid path")
flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
parent = os.open("/workspace", flags)
device = os.fstat(parent).st_dev
temp = None
try:
    for part in parts[:-1]:
        child = os.open(part, flags, dir_fd=parent)
        os.close(parent)
        parent = child
        if os.fstat(parent).st_dev != device:
            raise ValueError("mount crossing")
    name = parts[-1]
    def snapshot():
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=parent)
        with os.fdopen(fd, "rb") as f:
            before = os.fstat(f.fileno())
            if not stat.S_ISREG(before.st_mode) or before.st_nlink != 1 or before.st_dev != device or before.st_size > MAX:
                raise ValueError("unsupported file")
            content = f.read(MAX + 1)
            after = os.fstat(f.fileno())
            if len(content) > MAX or identity(before) != identity(after):
                raise ValueError("file changed while reading")
        return after, content
    def identity(s):
        return (s.st_dev, s.st_ino, s.st_mode, s.st_nlink, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
    def digest(content):
        return "sha256:" + hashlib.sha256(content).hexdigest()
    def emit_snapshot(previous, expected):
        # Bound JSON expansion below the runner's 1 MiB output cap.
        if len(previous) > 128 * 1024:
            print('{"previous":null,"expected":null}')
            return
        try:
            record = json.dumps({"previous": previous.decode("utf-8"), "expected": expected}, ensure_ascii=False)
        except UnicodeDecodeError:
            print('{"previous":null,"expected":null}')
            return
        if len(record.encode("utf-8")) > 900000:
            print('{"previous":null,"expected":null}')
        else:
            print(record)
    if data["operation"] == "undo_delete":
        updated = data["new"].encode("utf-8")
        if len(updated) > MAX:
            raise ValueError("restoration exceeds limit")
        temp = ".loors-restore-" + secrets.token_hex(16)
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600, dir_fd=parent)
        with os.fdopen(fd, "wb") as f:
            f.write(updated)
            f.flush()
            os.fsync(f.fileno())
            # Publish the pinned inode only if the original filename is absent.
            os.link("/proc/self/fd/" + str(f.fileno()), name, dst_dir_fd=parent, follow_symlinks=True)
        os.unlink(temp, dir_fd=parent)
        temp = None
        print('{"previous":null,"expected":null}')
    else:
        original, content = snapshot()
    if data["operation"] in ("edit", "undo_edit"):
        text = content.decode("utf-8")
        old, new = data["old"], data["new"]
        if data["operation"] == "undo_edit":
            if not secrets.compare_digest(digest(content), old):
                raise ValueError("file changed after editing")
            updated = new.encode("utf-8")
        else:
            if not old or text.count(old) != 1:
                raise ValueError("old_text must match exactly once")
            updated = text.replace(old, new, 1).encode("utf-8")
        if len(updated) > MAX:
            raise ValueError("replacement exceeds limit")
        temp = ".loors-edit-" + secrets.token_hex(16)
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600, dir_fd=parent)
        with os.fdopen(fd, "wb") as f:
            f.write(updated)
            f.flush()
            os.fchmod(f.fileno(), stat.S_IMODE(original.st_mode) & 0o777)
            os.fsync(f.fileno())
            staged = os.fstat(f.fileno())
        current, current_bytes = snapshot()
        if identity(original) != identity(current) or content != current_bytes:
            raise ValueError("file changed before replacement")
        if identity(staged) != identity(os.stat(temp, dir_fd=parent, follow_symlinks=False)):
            raise ValueError("temporary file changed")
        os.replace(temp, name, src_dir_fd=parent, dst_dir_fd=parent)
        temp = None
        if data["operation"] == "edit":
            emit_snapshot(content, digest(updated))
        else:
            print('{"previous":null,"expected":null}')
    elif data["operation"] in ("delete", "undo_create"):
        if data["operation"] == "undo_create":
            expected = "sha256:" + hashlib.sha256(content).hexdigest()
            if not secrets.compare_digest(expected, data["old"]):
                raise ValueError("file changed after creation")
        current, current_bytes = snapshot()
        if identity(original) != identity(current) or content != current_bytes:
            raise ValueError("file changed before removal")
        os.unlink(name, dir_fd=parent)
        if data["operation"] == "delete":
            emit_snapshot(content, "missing")
        else:
            print('{"previous":null,"expected":null}')
    elif data["operation"] != "undo_delete":
        raise ValueError("unsupported operation")
finally:
    if temp is not None:
        try:
            os.unlink(temp, dir_fd=parent)
        except FileNotFoundError:
            pass
    os.close(parent)
"#;
    let _guard = LOCK.lock().await;
    // Only a fixed trusted script is quoted into the shell invocation.
    let script = format!(
        "exec /usr/bin/python3 -I -S -c '{}'",
        HELPER.replace('\'', "'\\''")
    );
    let mut cmd = commands::shell_command(&root, &script)?;
    let output = commands::bounded_output_with_input(&mut cmd, 20, Some(&payload))
        .await
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Isolated mutation failed: file unavailable, changed, ambiguous, or sandbox dependency missing".into());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Invalid isolated mutation receipt".into())
}

// The existing desktop/headless Undo APIs are synchronous. Run the bounded
// asynchronous sandbox command on its own runtime, not on the caller runtime.
#[cfg(target_os = "linux")]
pub(crate) fn undo_isolated_mutation(
    workspace: &str,
    rel: &str,
    expected: &str,
    previous: Option<&str>,
) -> Result<(), String> {
    if !commands::isolated_tools_required() {
        return Err("Isolated undo requires the restrictive policy".into());
    }
    let operation = if expected == "missing" && previous.is_some() {
        "undo_delete"
    } else {
        let digest = expected
            .strip_prefix("sha256:")
            .ok_or("Invalid undo fingerprint")?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid undo fingerprint".into());
        }
        if previous.is_some() {
            "undo_edit"
        } else {
            "undo_create"
        }
    };
    let previous = previous.unwrap_or("").to_owned();
    let workspace = workspace.to_owned();
    let rel = rel.to_owned();
    let expected = expected.to_owned();
    std::thread::Builder::new()
        .name("loors-isolated-undo".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            runtime
                .block_on(isolated_mutate_text(
                    &workspace, &rel, operation, &expected, &previous,
                ))
                .map(|_| ())
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "Isolated undo worker failed".to_string())?
}

// Publish a new file atomically without following an existing destination.
// Existing-file mutations use the sandboxed helper above.
#[cfg(target_os = "linux")]
fn isolated_create_text(root: &Path, requested: &Path, content: &str) -> Result<(), String> {
    use rustix::fs::{linkat, open, openat, openat2, AtFlags, Mode, OFlags, ResolveFlags, CWD};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    if content.len() > MAX_EDIT_BYTES {
        return Err("Content exceeds 2 MiB limit".into());
    }
    if requested.is_absolute()
        || requested.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("Invalid isolated destination".into());
    }
    let name = requested.file_name().ok_or("Expected a file name")?;
    let parent = requested
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let system_root = open(
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let root_relative = root
        .strip_prefix("/")
        .map_err(|_| "Expected absolute workspace")?;
    let directory = openat2(
        &system_root,
        root_relative,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        flags,
    )
    .map_err(|e| format!("Cannot securely open workspace: {e}"))?;
    let parent_fd = openat2(
        &directory,
        parent,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        flags | ResolveFlags::NO_XDEV,
    )
    .map_err(|e| format!("Cannot securely open destination directory: {e}"))?;
    // O_TMPFILE has no name that another process can exchange for a symlink.
    let fd = openat(
        &parent_fd,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|e| format!("Filesystem does not permit anonymous temporary file: {e}"))?;
    let mut file = fs::File::from(fd);
    file.write_all(content.as_bytes())
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    // Linking through our own live descriptor works without CAP_DAC_READ_SEARCH.
    // The destination is a single filename relative to the already-open parent.
    // linkat refuses existing entries, including symlinks, without overwriting.
    let source = format!("/proc/self/fd/{}", file.as_raw_fd());
    linkat(
        CWD,
        source.as_str(),
        &parent_fd,
        name,
        AtFlags::SYMLINK_FOLLOW,
    )
    .map_err(|e| format!("Cannot publish new file (overwriting is disabled): {e}"))?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_create_never_overwrites_existing_files_or_follows_symlinks() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(outside.path().join("secret"), "original").unwrap();
    symlink(outside.path(), root.join("escape")).unwrap();
    symlink(outside.path().join("secret"), root.join("alias")).unwrap();
    isolated_create_text(&root, Path::new("nested/new.txt"), "created").unwrap();
    assert_eq!(
        fs::read_to_string(root.join("nested/new.txt")).unwrap(),
        "created"
    );
    assert!(isolated_create_text(&root, Path::new("nested/new.txt"), "overwrite").is_err());
    assert!(isolated_create_text(&root, Path::new("escape/new.txt"), "escape").is_err());
    assert!(isolated_create_text(&root, Path::new("alias"), "overwrite").is_err());
    assert!(isolated_create_text(&root, Path::new("../new.txt"), "escape").is_err());
    assert_eq!(
        fs::read_to_string(root.join("nested/new.txt")).unwrap(),
        "created"
    );
    assert_eq!(
        fs::read_to_string(outside.path().join("secret")).unwrap(),
        "original"
    );
    assert!(!outside.path().join("new.txt").exists());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_read_rejects_symlinks_hardlinks_and_parent_paths() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::write(root.join("safe.txt"), "safe").unwrap();
    fs::write(other.path().join("secret.txt"), "secret").unwrap();
    symlink(other.path(), root.join("escape")).unwrap();
    symlink(root.join("safe.txt"), root.join("internal")).unwrap();
    assert_eq!(
        isolated_read_text(&root, Path::new("safe.txt")).unwrap(),
        "safe"
    );
    assert!(isolated_read_text(&root, Path::new("escape/secret.txt")).is_err());
    assert!(isolated_read_text(&root, Path::new("internal")).is_err());
    assert!(isolated_read_text(&root, Path::new("../secret.txt")).is_err());
    fs::hard_link(root.join("safe.txt"), root.join("alias")).unwrap();
    assert!(isolated_read_text(&root, Path::new("alias")).is_err());
}

pub(super) async fn read_file_result(workspace: &str, args: &Value) -> Result<String, String> {
    let rel = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or("Falta el parámetro obligatorio 'path'.")?;
    let start = args
        .get("start_line")
        .and_then(Value::as_u64)
        .map(|line| line.max(1) as usize);
    let end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|line| line as usize);
    let start_page = args
        .get("start_page")
        .and_then(Value::as_u64)
        .map(|p| p.max(1) as usize);
    let end_page = args
        .get("end_page")
        .and_then(Value::as_u64)
        .map(|p| p.max(1) as usize);
    let candidate = Path::new(rel);
    let root = workspace_root(workspace)?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let content = if commands::isolated_tools_required() {
        #[cfg(any(target_os = "linux", windows))]
        {
            isolated_read_text(&root, candidate)?
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            return Err(
                "Secure direct file reads are unavailable on this platform; use an isolated shell"
                    .into(),
            );
        }
    } else {
        let path = if candidate.is_absolute() {
            candidate.canonicalize().map_err(|e| e.to_string())?
        } else {
            resolve_safe_path(workspace, rel)?
                .canonicalize()
                .map_err(|e| e.to_string())?
        };
        if !path.starts_with(&root) || !path.is_file() {
            return Err(
                "Ruta rechazada: read_file requires a regular file inside the workspace.".into(),
            );
        }
        docs::read_document_or_text(&path)
            .await
            .map_err(|error| format!("Error leyendo '{rel}': {error}"))?
    };
    let content = docs::slice_document_pages(&content, start_page, end_page);
    let lines: Vec<_> = content.lines().collect();
    let total = lines.len();
    let start = start.unwrap_or(1).saturating_sub(1).min(total);
    let end = end
        .unwrap_or_else(|| (start + 200).min(total))
        .min(total)
        .max(start);
    let mut output = lines[start..end]
        .iter()
        .enumerate()
        .map(|(index, line)| format!("{:>4} | {line}", start + index + 1))
        .collect::<Vec<_>>()
        .join("\n");
    if end < total {
        output.push_str(&format!(
            "\n... [Mostrando líneas {}..{} de {} totales; usa start_line/end_line para leer más]",
            start + 1,
            end,
            total,
        ));
    }
    if output.len() > 18_000 {
        output.truncate(output.floor_char_boundary(18_000));
        output.push_str("\n... [truncado a 18KB; usa start_line/end_line]");
    }
    Ok(output)
}
