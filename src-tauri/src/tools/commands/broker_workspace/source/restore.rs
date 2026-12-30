//! Puts files back, exports them or discards their records.

use super::*;

pub(in crate::tools::commands::broker_workspace) fn restore_any_reserved(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    batch: Option<&mut journal::BatchReservation>,
) -> io::Result<&'static str> {
    let (_directory_path, _directory, _journal, record) =
        open_recovery_record(directory, id, false)?;
    if record.original_absent || record.replacement_absent {
        restore_lifecycle_reserved(directory, id, selected_project, confirm, batch)
    } else {
        restore_replacement_with_review(directory, id, selected_project, confirm, batch)
    }
}

pub(in crate::tools::commands::broker_workspace) fn restore_replacement_with_review(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    batch: Option<&mut journal::BatchReservation>,
) -> io::Result<&'static str> {
    if !selected_project.is_absolute() {
        return Err(invalid());
    }
    let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
    let root = super::super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
        return Ok("project_mismatch");
    }
    if root.starts_with(&recovery) || recovery.starts_with(&root) {
        return Err(invalid());
    }
    if record.version == 1 {
        return Ok("needs_review");
    }
    if record.version != 7 {
        return Ok("unavailable");
    }
    let (pinned, _parents, path) = match pin_recovery_directories(&root, &record) {
        Ok(handles) => handles,
        Err(_) => return Ok("needs_review"),
    };
    if open_checked(&path, false)
        .and_then(|file| recovery_file_identity(&file))
        .ok()
        != record.replacement_identity
    {
        return Ok("needs_review");
    }
    let snapshot = match read_verified_root(&root, &[record.relative.as_str()]) {
        Ok(snapshot) => snapshot,
        Err(_) => return Ok("unavailable"),
    };
    let current = &snapshot.files.first().ok_or_else(invalid)?.1;
    match record.classify(current)? {
        RecoveryState::OriginalIntact => return Ok("original_intact"),
        RecoveryState::NeedsReview => return Ok("needs_review"),
        RecoveryState::ReplacementPresent => (),
    }
    let proposal = ProposedReplacement {
        relative: record.relative.clone(),
        original_sha256: record.replacement_sha256,
        replacement: record.original_bytes()?,
    };
    if !confirm(&path, "replace", Some(current), Some(&proposal.replacement)) {
        return Ok("cancelled");
    }
    // Reuse the exclusive-handle writer. It rechecks the exact
    // pre-confirmation hash and persists a new encrypted undo record
    // before mutation, including for interrupted recovery writes.
    apply_bound_replacement(
        &root,
        Some(&pinned),
        &recovery,
        &snapshot,
        &proposal,
        Some(&record),
        None,
        batch,
        None,
    )?;
    Ok("restored")
}

// Lifecycle recovery is deliberately separate from the legacy IPC
// restore path. A trusted reviewer must approve the exact inverse
// operation, including the bytes to create or remove.
pub(in crate::tools::commands) fn restore_lifecycle_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    restore_lifecycle_reserved(directory, id, selected_project, confirm, None)
}

pub(in crate::tools::commands::broker_workspace) fn restore_lifecycle_reserved(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    batch: Option<&mut journal::BatchReservation>,
) -> io::Result<&'static str> {
    if !selected_project.is_absolute() {
        return Err(invalid());
    }
    let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
    if !matches!(record.version, 2..=6 | 8 | 9) {
        return Ok("unavailable");
    }
    let root = super::super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
        return Ok("project_mismatch");
    }
    if root.starts_with(&recovery) || recovery.starts_with(&root) {
        return Err(invalid());
    }
    // Legacy journals lack a verified directory chain. Keep them
    // available for inspection/export, never automatic mutation.
    if record.replacement_directories.is_none() {
        return Ok("needs_review");
    }
    let (pinned_root, parents, path) = match pin_recovery_directories(&root, &record) {
        Ok(handles) => handles,
        Err(_) => return Ok("needs_review"),
    };
    let snapshot = match read_lifecycle_root(&root, &[record.relative.as_str()], true) {
        Ok(snapshot) => snapshot,
        Err(_) => return Ok("unavailable"),
    };
    let current = snapshot.state(&record.relative).ok_or_else(invalid)?;
    match record.classify_state(current)? {
        RecoveryState::OriginalIntact => return Ok("original_intact"),
        RecoveryState::NeedsReview => return Ok("needs_review"),
        RecoveryState::ReplacementPresent => (),
    }
    // Legacy or interrupted creation records lack proof of object
    // identity. Never authorize a destructive inverse from them.
    if record.original_absent && !creation_identity_matches(&path, &record) {
        return Ok("needs_review");
    }
    let original = record.original_state()?;
    let operation = if record.original_absent {
        "delete"
    } else {
        "create"
    };
    if !confirm(&path, operation, current, original.as_deref()) {
        return Ok("cancelled");
    }
    let change = if record.original_absent {
        LifecycleChange::Delete {
            relative: record.relative.clone(),
            original_sha256: record.replacement_sha256,
        }
    } else {
        LifecycleChange::Create {
            relative: record.relative.clone(),
            bytes: original.ok_or_else(invalid)?,
        }
    };
    // The same writer used for forward operations rechecks the
    // approved snapshot under exclusive handles (or CREATE_NEW),
    // rejects unsupported metadata on deletion, and persists the
    // inverse journal before mutation. Keep the original journal too.
    let security = record
        .original_security
        .as_deref()
        .map(decode_recovery_security)
        .transpose()?;
    apply_lifecycle_with_metadata(
        &root,
        &pinned_root,
        &recovery,
        &snapshot,
        &change,
        record.original_times,
        security.as_deref(),
        record.original_protected_dacl.as_deref(),
        record.created_identity,
        record.replacement_directories.as_deref(),
        None,
        batch,
    )?;
    drop(parents);
    Ok("restored")
}

// Delete only the verified journal object, never a project file.
// The live project file remains open without write/delete sharing
// until deletion is marked on the original journal handle.
pub(in crate::tools::commands) fn discard_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    if !selected_project.is_absolute() {
        return Err(invalid());
    }
    // All discard operations share the same nonblocking journal
    // lock as writers and batch execution. Acquire it before the
    // exclusive journal handle to avoid inverted lock ordering.
    plain_directory(directory)?;
    let recovery_root = directory.canonicalize()?;
    let _recovery_root = open_checked(&recovery_root, true)?;
    let _lock = journal::lock(&recovery_root)?;
    let (recovery, _directory, journal_file, record) =
        open_recovery_record(&recovery_root, id, true)?;
    // A legacy or pending creation contains no original bytes and
    // cannot authorize mutation. It can be explicitly discarded.
    let unbound_creation = record.original_absent && record.replacement_directories.is_none();
    if !unbound_creation && !matches!(record.version, 1 | 7 | 8 | 9) {
        return Ok("unavailable");
    }
    let root = super::super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
        return Ok("project_mismatch");
    }
    if root.starts_with(&recovery) || recovery.starts_with(&root) {
        return Err(invalid());
    }
    let _root = open_checked(&root, true)?;
    if unbound_creation {
        // The shared journal lock is already held. No project
        // file is opened or changed.
        if !confirm(&root.join(&record.relative)) {
            return Ok("cancelled");
        }
        verify_handle(&journal_file, &recovery.join(id), false)?;
        mark_deleted(&journal_file)?;
        drop(journal_file);
        return Ok("discarded");
    }
    let mut path = root.clone();
    let mut parents = Vec::new();
    let mut parts = record.relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            parents.push(open_checked(&path, true)?);
        }
    }
    if record.replacement_directories.is_some()
        && record.replacement_directories.as_deref()
            != Some(directory_identities(&_root, &parents)?.as_slice())
    {
        return Ok("needs_review");
    }
    // Only a missing final component is absence. A dangling
    // reparse point or an inaccessible path must not qualify.
    let absent = || -> io::Result<bool> {
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.raw_os_error() == Some(2) => Ok(true),
            Err(error) => Err(error),
            Ok(_) => Ok(false),
        }
    };
    let mut target = match open_checked(&path, false) {
        Ok(file) => Some(file),
        Err(error) if record.version == 8 && error.raw_os_error() == Some(2) && absent()? => None,
        Err(_) => return Ok("unavailable"),
    };
    let read_current = |file: &mut File| -> io::Result<Vec<u8>> {
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.take((MAX_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(invalid());
        }
        Ok(bytes)
    };
    let check_target = |file: &File| -> io::Result<bool> {
        if let Some(identity) = record.replacement_identity.or(record.created_identity) {
            if recovery_file_identity(file)? != identity {
                return Ok(false);
            }
        }
        if record.version == 9 {
            // A deletion journal may hold the only copy of the
            // original. Require matching access controls and stable
            // timestamps as well as restored content. Last-access
            // time can legitimately change when reading the file.
            let security = record
                .original_security
                .as_deref()
                .ok_or_else(invalid)
                .and_then(decode_recovery_security)?;
            if recovery_security(file)? != security {
                return Ok(false);
            }
            // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the
            // all-zero bit pattern is valid.
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let actual = recovery_times(&info)?;
            let saved = record.original_times.ok_or_else(invalid)?;
            if actual.created != saved.created || actual.modified != saved.modified {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let current = if let Some(file) = target.as_mut() {
        if !check_target(file)? {
            return Ok("needs_review");
        }
        Some(read_current(file)?)
    } else {
        None
    };
    let state = record.classify_state(current.as_deref())?;
    if state == RecoveryState::NeedsReview
        || (record.version == 9 && state != RecoveryState::OriginalIntact)
    {
        return Ok("needs_review");
    }
    if !confirm(&path) {
        return Ok("cancelled");
    }
    if let Some(file) = target.as_mut() {
        verify_handle(file, &path, false)?;
        if Some(read_current(file)?) != current || !check_target(file)? {
            return Ok("needs_review");
        }
    } else if !absent()? {
        // There is no file to pin, so never delete a project object
        // here. An intervening creation keeps the journal instead.
        return Ok("needs_review");
    }
    verify_handle(&journal_file, &recovery.join(id), false)?;
    mark_deleted(&journal_file)?;
    drop(journal_file);
    Ok("discarded")
}

// Export the original bytes into a NEW, inertly named file in a
// directory explicitly selected by the user. Do not open the project,
// alter its files, or delete the recovery record.
pub(in crate::tools::commands) fn export_recovery(
    directory: &Path,
    id: &str,
    selected_destination: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    if !selected_destination.is_absolute() {
        return Err(invalid());
    }
    let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
    plain_directory(selected_destination)?;
    let destination = selected_destination.canonicalize()?;
    if !matches!(destination.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        || destination.starts_with(&recovery)
        || destination.starts_with(Path::new(&record.project))
    {
        return Err(invalid());
    }
    let _destination = open_checked(&destination, true)?;
    let Some(bytes) = record.original_state()? else {
        return Ok("unavailable");
    };
    // No extension or path from the backed-up file is used. Even
    // executable backups are exported with a non-executable suffix.
    let nonce = id
        .strip_prefix("loors-recovery-")
        .and_then(|n| n.strip_suffix(".bin"))
        .ok_or_else(invalid)?;
    let target = destination.join(format!("loors-recovered-{nonce}.bin"));
    if !confirm(&target) {
        return Ok("cancelled");
    }
    verify_handle(&_destination, &destination, true)?;
    // CREATE_NEW is atomic with respect to existence. No overwrite,
    // even if another process creates the name during confirmation.
    let mut file = OpenOptions::new()
        .write(true)
        .access_mode(0x80000000 | 0x40000000 | 0x00010000)
        .share_mode(0)
        .create_new(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&target)?;
    if let Err(error) = write_verified(&mut file, &target, &bytes, MAX_FILE_BYTES) {
        if remove_new_file(&file, &target).is_err() {
            return Err(io::Error::other(
                "Export and cleanup failed; inspect destination and retained journal",
            ));
        }
        return Err(error);
    }
    Ok("exported")
}

pub(in crate::tools::commands) fn read_approved(
    trusted_project: &Path,
    names: &[&str],
) -> io::Result<ApprovedSnapshot> {
    // Bound allocations before constructing the manifest.
    if names.len() > MAX_FILES {
        return Err(invalid());
    }
    // Validate every name and collision before touching the filesystem.
    let manifest: Vec<_> = names
        .iter()
        .map(|&relative| ApprovedFile {
            relative,
            bytes: &[],
        })
        .collect();
    validate(&manifest)?;
    let root = super::super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    read_verified_root(&root, names)
}

// Private sandbox roots do not pass project authorization; this
// entry point accepts only a previously recorded trusted root.
pub(in crate::tools::commands) fn read_verified_root(
    root: &Path,
    names: &[&str],
) -> io::Result<ApprovedSnapshot> {
    let snapshot = read_lifecycle_root(root, names, false)?;
    let files = snapshot
        .entries
        .into_iter()
        .map(|(name, bytes)| bytes.map(|bytes| (name, bytes)).ok_or_else(invalid))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(ApprovedSnapshot { files })
}

// Only a missing final component is a valid absent state. All
// ancestors must exist and remain verified; directory deletion,
// access errors, aliasing and reparse points fail closed.
pub(in crate::tools::commands) fn read_lifecycle_root(
    root: &Path,
    names: &[&str],
    allow_absent: bool,
) -> io::Result<LifecycleSnapshot> {
    if names.len() > MAX_FILES {
        return Err(invalid());
    }
    let manifest: Vec<_> = names
        .iter()
        .map(|&relative| ApprovedFile {
            relative,
            bytes: &[],
        })
        .collect();
    validate(&manifest)?;
    // Require a verbatim DOS drive path; reject UNC/device prefixes.
    // A drive letter alone is not proof of a local physical volume.
    if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    // Keep each directory in the path open without delete sharing
    // while reading. The trusted root must not be a mutable alias.
    let _root_handle = open_checked(root, true)?;
    let mut entries = Vec::with_capacity(names.len());
    let mut bindings = HashMap::with_capacity(names.len());
    let mut remaining = MAX_TOTAL_BYTES;
    for &relative in names {
        let mut path = root.to_path_buf();
        let mut parents = Vec::new();
        let mut parts = relative.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            if parts.peek().is_some() {
                parents.push(open_checked(&path, true)?);
            }
        }
        let directories = directory_identities(&_root_handle, &parents)?;
        let file = match open_checked(&path, false) {
            Ok(file) => file,
            Err(error) if allow_absent && error.raw_os_error() == Some(2) => {
                // ERROR_FILE_NOT_FOUND is distinct from PATH_NOT_FOUND.
                // A second non-following metadata lookup must agree.
                match std::fs::symlink_metadata(&path) {
                    Err(check) if check.raw_os_error() == Some(2) => (),
                    Err(check) => return Err(check),
                    Ok(_) => return Err(invalid()),
                }
                entries.push((relative.to_owned(), None));
                bindings.insert(
                    relative.to_owned(),
                    LifecycleBinding {
                        directories,
                        identity: None,
                    },
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        let identity = recovery_file_identity(&file)?;
        let cap = remaining.min(MAX_FILE_BYTES);
        if file.metadata()?.len() > cap as u64 {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take((cap + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > cap {
            return Err(invalid());
        }
        remaining -= bytes.len();
        entries.push((relative.to_owned(), Some(bytes)));
        bindings.insert(
            relative.to_owned(),
            LifecycleBinding {
                directories,
                identity: Some(identity),
            },
        );
        // Keep ancestor handles alive until the read is complete.
        drop(parents);
    }
    Ok(LifecycleSnapshot { entries, bindings })
}
