//! The same tools under strict isolation: they never follow links out of the project.

#[cfg(target_os = "linux")]
use super::super::status::MAX_EDIT_BYTES;
use super::*;
#[cfg(any(target_os = "linux", windows))]
use crate::tools::search;
#[cfg(target_os = "linux")]
use serde_json::json;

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
pub(super) fn isolated_grep(
    root: &Path,
    requested: &Path,
    pattern: &str,
    wanted: Option<&search::NameFilter>,
) -> Result<String, String> {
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
                .filter(|path| {
                    let path = path.to_string_lossy().replace('\\', "/");
                    wanted.is_none_or(|filter| filter.matches(path.trim_start_matches("./")))
                })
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
pub(super) fn isolated_grep_matches_nested_text_but_not_linked_external_content() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/local.txt"), "needle visible").unwrap();
    fs::write(outside.path().join("secret.txt"), "needle external").unwrap();
    symlink(outside.path().join("secret.txt"), root.join("escape.txt")).unwrap();
    let output = isolated_grep(&root, Path::new("."), "NEEDLE", None).unwrap();
    assert!(output.contains("needle visible"));
    assert!(!output.contains("needle external"));
    assert!(
        isolated_grep(&root, Path::new("nested/local.txt"), "visible", None)
            .unwrap()
            .contains("needle visible")
    );
    assert!(isolated_grep(&root, Path::new(".."), "needle", None).is_err());
    assert!(isolated_grep(&root, Path::new("."), "[", None).is_err());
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
    if matches!(operation, "edit" | "edit_all") && old.is_empty() {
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
    if data["operation"] in ("edit", "edit_all", "undo_edit"):
        text = content.decode("utf-8")
        old, new = data["old"], data["new"]
        if data["operation"] == "undo_edit":
            if not secrets.compare_digest(digest(content), old):
                raise ValueError("file changed after editing")
            updated = new.encode("utf-8")
        else:
            every = data["operation"] == "edit_all"
            first = text.find(old) if old else -1
            if first < 0 or (not every and text.find(old, first + 1) >= 0):
                raise ValueError("old_text must match exactly once")
            updated = text.replace(old, new).encode("utf-8")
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
        if data["operation"] != "undo_edit":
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
pub(super) fn isolated_create_text(
    root: &Path,
    requested: &Path,
    content: &str,
) -> Result<(), String> {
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
pub(super) fn isolated_create_never_overwrites_existing_files_or_follows_symlinks() {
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
pub(super) fn isolated_read_rejects_symlinks_hardlinks_and_parent_paths() {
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

/// Names the path that could not be opened; a bare OS message gives the model nothing to fix.
fn unreadable_path(root: &Path, rel: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        missing_path(root, rel)
    } else {
        format!("Could not open '{rel}': {error}")
    }
}

pub(in super::super) async fn read_file_result(
    workspace: &str,
    args: &Value,
) -> Result<String, String> {
    let rel = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or("Missing required parameter 'path'.")?;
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
            candidate
                .canonicalize()
                .map_err(|e| unreadable_path(&root, rel, &e))?
        } else {
            resolve_safe_path(workspace, rel)?
                .canonicalize()
                .map_err(|e| unreadable_path(&root, rel, &e))?
        };
        if !path.starts_with(&root) || !path.is_file() {
            return Err(
                "Path rejected: read_file requires a regular file inside the workspace.".into(),
            );
        }
        docs::read_document_or_text(&path)
            .await
            .map_err(|error| format!("Could not read '{rel}': {error}"))?
    };
    let content = docs::slice_document_pages(&content, start_page, end_page);
    Ok(numbered_lines(&content, args))
}

/// The lines asked for with `start_line` and `end_line`, numbered; the first 200 by default.
pub(in super::super) fn numbered_lines(content: &str, args: &Value) -> String {
    let line = |name: &str| args.get(name).and_then(Value::as_u64).map(|n| n as usize);
    let (start, end) = (line("start_line"), line("end_line"));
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
            "\n... [Showing lines {}..{} of {} in total; use start_line/end_line to read more]",
            start + 1,
            end,
            total,
        ));
    }
    if output.len() > 18_000 {
        output.truncate(output.floor_char_boundary(18_000));
        output.push_str("\n... [truncated at 18KB; use start_line/end_line]");
    }
    output
}
