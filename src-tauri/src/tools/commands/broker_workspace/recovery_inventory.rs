//! What is waiting to be recovered, and doing it in batches.

use super::*;
use std::io::{self, Write};
use std::path::Path;

// Startup exposes counts only, never decrypted bytes or project paths.
// Incomplete inventory is explicit; it is not evidence of no records.
#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct RecoveryInventory {
    pub(crate) valid: usize,
    pub(crate) unreadable: usize,
    pub(crate) unbound: usize,
    pub(crate) creation_without_identity: usize,
    pub(crate) stored_bytes: u64,
    pub(crate) capacity_reached: bool,
    pub(crate) incomplete: bool,
}

// Detailed listing is requested explicitly, not broadcast at startup.
// The record ID is the validated journal filename, never a project path.
#[derive(Debug, serde::Serialize)]
pub(crate) struct RecoveryEntry {
    pub(super) id: String,
    pub(super) relative: Option<String>,
    pub(super) status: &'static str,
    pub(super) operation: Option<&'static str>,
    pub(super) identity_bound: bool,
    pub(super) has_original: bool,
    pub(super) group: Option<RecoveryGroup>,
    pub(super) inverse_of: Option<String>,
}

#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct RecoveryListing {
    pub(super) inventory: RecoveryInventory,
    pub(super) entries: Vec<RecoveryEntry>,
}

// Preflight is informational, never a capability or authorization.
// The writer must repeat all checks against live handles.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RecoveryBatchStep {
    pub(crate) id: String,
    pub(crate) relative: String,
    pub(crate) ordinal: usize,
    pub(crate) inverse: &'static str,
    pub(crate) status: &'static str,
    pub(crate) current_sha256: Option<String>,
    pub(crate) restored_sha256: Option<String>,
    pub(super) inverse_record: Option<String>,
    // Bind review to all validated journal metadata, not just hashes
    // of the file endpoints displayed to the user.
    pub(super) record_digest: String,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RecoveryBatchPlan {
    pub(crate) group_id: String,
    pub(crate) proposed: usize,
    pub(crate) status: &'static str,
    pub(crate) steps: Vec<RecoveryBatchStep>,
}

impl RecoveryBatchPlan {
    pub(in super::super) fn fingerprint(&self) -> io::Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        Ok(hex::encode(digest(&bytes)))
    }
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct RecoveryBatchResult {
    pub(super) status: &'static str,
    pub(super) steps: Vec<RecoveryBatchStep>,
}

#[cfg(windows)]
pub(crate) fn list_recovery(directory: &Path) -> RecoveryListing {
    source::recovery_listing(directory).unwrap_or_else(|_| RecoveryListing {
        inventory: RecoveryInventory {
            incomplete: true,
            ..RecoveryInventory::default()
        },
        entries: Vec::new(),
    })
}

#[cfg(windows)]
pub(crate) fn scan_recovery(directory: &Path) -> RecoveryInventory {
    list_recovery(directory).inventory
}

#[cfg(windows)]
pub(crate) fn inspect(directory: &Path, id: &str, project: &Path) -> io::Result<&'static str> {
    source::inspect_recovery(directory, id, project)
}

#[cfg(windows)]
pub(crate) fn valid_id(id: &str) -> bool {
    recovery_filename(id)
}

#[cfg(windows)]
pub(in super::super) fn verify_native_handle(
    file: &std::fs::File,
    path: &Path,
    directory: bool,
) -> io::Result<()> {
    source::verify_handle(file, path, directory)
}

#[cfg(windows)]
pub(in super::super) fn open_native_directory(path: &Path) -> io::Result<std::fs::File> {
    plain_directory(path)?;
    source::open_checked(path, true)
}

// Native read-only operations use the same manifest and handle checks
// as the AppContainer broker. No script is interpreted or executed.
#[cfg(windows)]
pub(super) fn readonly_root(project: &Path) -> io::Result<std::path::PathBuf> {
    use std::path::{Component, Prefix};
    let root = super::super::authorize_workspace(project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    if !matches!(root.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    Ok(root)
}

#[cfg(windows)]
pub(super) fn readonly_relative(requested: &Path, allow_root: bool) -> io::Result<String> {
    use std::path::Component;
    let mut parts = Vec::new();
    for part in requested.components() {
        match part {
            Component::CurDir => (),
            Component::Normal(name) => parts.push(name.to_str().ok_or_else(invalid)?),
            _ => return Err(invalid()),
        }
    }
    let relative = parts.join("/");
    if relative.is_empty() && allow_root {
        return Ok(relative);
    }
    validate_path(&relative)?;
    Ok(relative)
}

#[cfg(windows)]
pub(in super::super) fn readonly_text(
    project: &Path,
    requested: &Path,
    limit: u64,
) -> io::Result<String> {
    use std::io::Read;
    let root = readonly_root(project)?;
    let relative = readonly_relative(requested, false)?;
    let mut handles = vec![open_native_directory(&root)?];
    let mut target = root.clone();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        target.push(part);
        if parts.peek().is_some() {
            handles.push(source::open_checked(&target, true)?);
        }
    }
    let file = source::open_checked(&target, false)?;
    let limit = limit.min(MAX_FILE_BYTES as u64);
    if file.metadata()?.len() > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || bytes.contains(&0) {
        return Err(invalid());
    }
    String::from_utf8(bytes).map_err(|_| invalid())
}

#[cfg(windows)]
pub(in super::super) fn readonly_list(
    project: &Path,
    requested: &Path,
    recursive: bool,
    limit: usize,
) -> io::Result<(Vec<String>, bool)> {
    let root = readonly_root(project)?;
    let relative = readonly_relative(requested, true)?;
    let mut handles = vec![open_native_directory(&root)?];
    let mut directory = root.clone();
    if !relative.is_empty() {
        for part in relative.split('/') {
            directory.push(part);
            handles.push(source::open_checked(&directory, true)?);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn walk(
        directory: &Path,
        prefix: &str,
        relative: &str,
        recursive: bool,
        depth: usize,
        limit: usize,
        scanned: &mut usize,
        names: &mut Vec<String>,
        partial: &mut bool,
    ) -> io::Result<()> {
        let pinned = source::open_checked(directory, true)?;
        for entry in std::fs::read_dir(directory)? {
            if *scanned >= 8192 || names.len() >= limit {
                *partial = true;
                break;
            }
            *scanned += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    *partial = true;
                    continue;
                }
            };
            let filename = entry.file_name();
            let Some(name) = filename.to_str() else {
                *partial = true;
                continue;
            };
            let full = if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            };
            if validate_path(&full).is_err() {
                continue;
            }
            let display = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let target = directory.join(name);
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => {
                    *partial = true;
                    continue;
                }
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                let Ok(_child) = source::open_checked(&target, true) else {
                    *partial = true;
                    continue;
                };
                if recursive {
                    if super::super::super::IGNORED_DIRS
                        .iter()
                        .any(|ignored| name.eq_ignore_ascii_case(ignored))
                    {
                        continue;
                    }
                    if depth >= 8 {
                        *partial = true;
                        continue;
                    }
                    if walk(
                        &target,
                        &display,
                        &full,
                        recursive,
                        depth + 1,
                        limit,
                        scanned,
                        names,
                        partial,
                    )
                    .is_err()
                    {
                        *partial = true;
                    }
                } else {
                    names.push(format!("{display}/"));
                }
            } else if kind.is_file() {
                // Verify the exact opened path and reject hard links.
                if source::open_checked(&target, false).is_ok() {
                    names.push(display);
                } else {
                    *partial = true;
                }
            }
        }
        source::verify_handle(&pinned, directory, true)?;
        Ok(())
    }
    let mut names = Vec::new();
    let mut scanned = 0;
    let mut partial = false;
    walk(
        &directory,
        "",
        &relative,
        recursive,
        0,
        limit.min(1500),
        &mut scanned,
        &mut names,
        &mut partial,
    )?;
    names.sort();
    Ok((names, partial))
}

/// Opens a folder of Loors, which it makes if it is missing. Windows ignores the case of names, and
/// the installer writes `Loors` where this code says `loors`: the path returned has the real one,
/// which is what the checks compare.
#[cfg(windows)]
pub(in super::super) fn application_folder(
    parent: &Path,
    name: &str,
    create: bool,
) -> io::Result<(std::path::PathBuf, std::fs::File)> {
    let asked = parent.join(name);
    if create {
        match std::fs::create_dir(&asked) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => (),
        }
    }
    plain_directory(&asked)?;
    let path = asked.canonicalize()?;
    let same = |real: &std::ffi::OsStr| real.eq_ignore_ascii_case(name);
    if path.parent() != Some(parent) || !path.file_name().is_some_and(same) {
        return Err(invalid());
    }
    let folder = open_native_directory(&path)?;
    Ok((path, folder))
}

// Only the fixed application recovery directory is created. Keep the
// verified ancestors open until journaling and the file write finish.
#[cfg(windows)]
pub(in super::super) fn prepare_recovery_directory(
    base: &Path,
    project: &Path,
) -> io::Result<(std::path::PathBuf, Vec<std::fs::File>)> {
    use std::path::{Component, Prefix};
    let base = base.canonicalize()?;
    if !matches!(base.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    let desired = base.join("loors").join("appcontainer-recovery");
    if base.starts_with(project) || desired.starts_with(project) || project.starts_with(&desired) {
        return Err(invalid());
    }
    let mut handles = vec![open_native_directory(&base)?];
    let mut path = base;
    for component in ["loors", "appcontainer-recovery"] {
        if path.join(component).starts_with(project) {
            return Err(invalid());
        }
        let (real, folder) = application_folder(&path, component, true)?;
        path = real;
        handles.push(folder);
    }
    if path.starts_with(project) || project.starts_with(&path) {
        return Err(invalid());
    }
    Ok((path, handles))
}

#[cfg(windows)]
pub(crate) fn restore(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    source::restore_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
pub(crate) fn preflight_batch(
    directory: &Path,
    group_id: &str,
    project: &Path,
) -> io::Result<RecoveryBatchPlan> {
    source::preflight_recovery_batch(directory, group_id, project)
}

#[cfg(windows)]
pub(crate) fn execute_batch(
    directory: &Path,
    group_id: &str,
    project: &Path,
    confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
) -> io::Result<RecoveryBatchResult> {
    source::execute_recovery_batch(directory, group_id, project, None, confirm)
}

#[cfg(windows)]
pub(crate) fn execute_reviewed_batch(
    directory: &Path,
    group_id: &str,
    project: &Path,
    expected_fingerprint: &str,
    confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
) -> io::Result<RecoveryBatchResult> {
    source::execute_recovery_batch(
        directory,
        group_id,
        project,
        Some(expected_fingerprint),
        confirm,
    )
}

#[cfg(windows)]
pub(crate) fn restore_any(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    source::restore_any_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
pub(crate) fn restore_lifecycle(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    source::restore_lifecycle_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
pub(crate) fn discard(
    directory: &Path,
    id: &str,
    project: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    source::discard_recovery(directory, id, project, confirm)
}

#[cfg(windows)]
pub(crate) fn export(
    directory: &Path,
    id: &str,
    destination: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    source::export_recovery(directory, id, destination, confirm)
}

// The root must be a fresh, private, OS-provisioned directory owned by
// this launch, before any sandbox child starts. Do not use this routine
// on a live or attacker-writable directory.
pub(in super::super) fn stage(root: &Path, files: &[ApprovedFile<'_>]) -> io::Result<()> {
    validate(files)?;
    plain_directory(root)?;
    if std::fs::read_dir(root)?.next().is_some() {
        return Err(invalid());
    }
    for file in files {
        let mut components = file.relative.split('/').peekable();
        let mut target = root.to_path_buf();
        while let Some(component) = components.next() {
            target.push(component);
            if components.peek().is_some() {
                match std::fs::create_dir(&target) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
                plain_directory(&target)?;
            } else {
                // Never overwrite or follow a pre-existing target.
                let mut output = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)?;
                output.write_all(file.bytes)?;
            }
        }
    }
    Ok(())
}

// Prepare parent directories in the PRIVATE workspace only. A path
// approved as absent must remain absent at launch; never create a
// placeholder file that changes its lifecycle semantics.
pub(in super::super) fn stage_lifecycle(
    root: &Path,
    snapshot: &LifecycleSnapshot,
) -> io::Result<()> {
    snapshot.validate()?;
    let present: Vec<_> = snapshot
        .entries
        .iter()
        .filter_map(|(relative, bytes)| {
            bytes.as_ref().map(|bytes| ApprovedFile { relative, bytes })
        })
        .collect();
    stage(root, &present)?;
    for (relative, state) in &snapshot.entries {
        if state.is_some() {
            continue;
        }
        let mut path = root.to_path_buf();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                match std::fs::create_dir(&path) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
                plain_directory(&path)?;
            } else {
                match std::fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                    Ok(_) => return Err(invalid()),
                }
            }
        }
    }
    Ok(())
}
