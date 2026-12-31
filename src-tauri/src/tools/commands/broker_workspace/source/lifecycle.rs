//! Creating, deleting and moving files, keeping their times and permissions.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(in crate::tools::commands::broker_workspace) fn apply_lifecycle_with_metadata(
    trusted_project: &Path,
    pinned_root: &File,
    recovery_directory: &Path,
    original: &LifecycleSnapshot,
    change: &LifecycleChange,
    times: Option<RecoveryTimes>,
    security: Option<&[u8]>,
    protected_dacl: Option<&str>,
    expected_identity: Option<RecoveryFileIdentity>,
    expected_directories: Option<&[RecoveryFileIdentity]>,
    group: Option<&RecoveryGroup>,
    batch: Option<&mut journal::BatchReservation>,
) -> io::Result<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::{FileStreamInfo, GetFileInformationByHandleEx};
    if let Some(times) = times {
        times.validate()?;
        if !matches!(change, LifecycleChange::Create { .. }) {
            return Err(invalid());
        }
    }
    if security.is_some() && (times.is_none() || !matches!(change, LifecycleChange::Create { .. }))
    {
        return Err(invalid());
    }
    if let Some(dacl) = protected_dacl {
        if security.is_none() {
            return Err(invalid());
        }
        validate_protected_dacl(dacl)?;
    }
    if let Some(identity) = expected_identity {
        identity.validate()?;
        if !matches!(change, LifecycleChange::Delete { .. }) {
            return Err(invalid());
        }
    }
    original.validate()?;
    let relative = match change {
        LifecycleChange::Create { relative, .. }
        | LifecycleChange::Replace { relative, .. }
        | LifecycleChange::Delete { relative, .. } => relative,
    };
    validate_path(relative)?;
    let before = original
        .entries
        .iter()
        .find(|(name, _)| name == relative)
        .ok_or_else(invalid)?
        .1
        .as_deref();
    let binding = original.bindings.get(relative).ok_or_else(invalid)?;
    if binding.identity.is_some() != before.is_some() {
        return Err(invalid());
    }
    if let LifecycleChange::Replace {
        original_sha256,
        bytes,
        ..
    } = change
    {
        let before = before.ok_or_else(invalid)?;
        let snapshot = ApprovedSnapshot {
            files: vec![(relative.clone(), before.to_vec())],
        };
        let replacement = ProposedReplacement {
            relative: relative.clone(),
            original_sha256: *original_sha256,
            replacement: bytes.clone(),
        };
        return apply_bound_replacement(
            trusted_project,
            Some(pinned_root),
            recovery_directory,
            &snapshot,
            &replacement,
            None,
            group,
            batch,
            Some(binding),
        )?
        .ok_or_else(invalid);
    }

    let root = super::super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    let recovery = recovery_directory.canonicalize()?;
    let local = |path: &Path| {
        matches!(path.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    };
    if !local(&root)
        || !local(&recovery)
        || root.starts_with(&recovery)
        || recovery.starts_with(&root)
    {
        return Err(invalid());
    }
    let _recovery = open_checked(&recovery, true)?;
    let _root = open_checked(&root, true)?;
    verify_handle(pinned_root, &root, true)?;
    let identity = |file: &File| -> io::Result<(u32, u32, u32)> {
        // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the
        // all-zero bit pattern is valid.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    };
    if identity(pinned_root)? != identity(&_root)? {
        return Err(invalid());
    }
    let mut path = root.clone();
    let mut parents = Vec::new();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            parents.push(open_checked(&path, true)?);
        }
    }

    let directories = directory_identities(&_root, &parents)?;
    if binding.directories != directories {
        return Err(io::Error::other("Approved project directories changed"));
    }
    if let Some(expected) = expected_directories {
        if expected != directories.as_slice() {
            return Err(io::Error::other("Recovery directory identity changed"));
        }
    }

    match change {
        LifecycleChange::Create { bytes, .. } => {
            if before.is_some() || bytes.len() > MAX_FILE_BYTES {
                return Err(invalid());
            }
            match std::fs::symlink_metadata(&path) {
                Err(error) if error.raw_os_error() == Some(2) => (),
                Err(error) => return Err(error),
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "Creation destination already exists",
                    ))
                }
            }
            // Journal before creating the final name. If another
            // process wins CREATE_NEW, leave its file untouched.
            let mut record = RecoveryRecord::new_lifecycle(&root, relative, None, Some(bytes))?;
            record.group = group.cloned();
            record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
            let mut reservation =
                journal::CreationReservation::begin_with_batch(&recovery, &record, batch)?;
            let pending_path = reservation.pending.clone();
            let mut file = if let Some(dacl) = protected_dacl {
                create_with_protected_dacl(&path, dacl)?
            } else {
                OpenOptions::new()
                    .write(true)
                    .access_mode(0x80000000 | 0x40000000 | 0x00010000)
                    .share_mode(0)
                    .create_new(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)?
            };
            let result = (|| -> io::Result<PathBuf> {
                verify_handle(&file, &path, false)?;
                // Never write recovered plaintext into an object
                // whose inherited access controls differ. The newly
                // created empty object is removed by handle on error.
                if let Some(expected) = security {
                    verify_recovery_security(&file, expected)?;
                }
                write_verified(&mut file, &path, bytes, MAX_FILE_BYTES)?;
                // Apply timestamps last, after all content verification reads.
                if let Some(times) = times {
                    restore_times(&file, times)?;
                }
                if let Some(expected) = security {
                    verify_recovery_security(&file, expected)?;
                }
                // A pending record cannot authorize deletion. Publish
                // the identity-bound record while the exact file is
                // still open exclusively, only after successful write.
                let mut completed = RecoveryRecord::new_verified_creation(
                    &root,
                    relative,
                    bytes,
                    recovery_file_identity(&file)?,
                    directories.clone(),
                )?;
                completed.group = group.cloned();
                completed.inverse_of = record.inverse_of.clone();
                reservation.complete(&completed)
            })();
            let journal_path = match result {
                Ok(path) => path,
                Err(error) => {
                    // Only delete the newly created object, by handle.
                    // A failed cleanup leaves an encrypted journal.
                    if remove_new_file(&file, &path).is_err() {
                        return Err(io::Error::other(
                            "Creation and cleanup failed; manual review required",
                        ));
                    }
                    return Err(error);
                }
            };
            // Retire only this verified, superseded pending record.
            // A cleanup failure is harmless: it remains non-actionable.
            if let Some(id) = pending_path.file_name().and_then(|name| name.to_str()) {
                if let Ok((_, _directory, pending, stored)) =
                    open_recovery_record(&recovery, id, true)
                {
                    if stored.version == 2
                        && stored.original_absent
                        && stored.project == record.project
                        && stored.relative == record.relative
                        && stored.replacement_sha256 == record.replacement_sha256
                        && stored.group == record.group
                        && stored.inverse_of == record.inverse_of
                    {
                        let _ = mark_deleted(&pending);
                    }
                }
            }
            drop(file);
            drop(reservation);
            Ok(journal_path)
        }
        LifecycleChange::Delete {
            original_sha256, ..
        } => {
            let before = before.ok_or_else(invalid)?;
            if digest(before) != *original_sha256 {
                return Err(invalid());
            }
            let mut file = OpenOptions::new()
                .access_mode(0x80000000 | 0x00010000)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            verify_handle(&file, &path, false)?;
            if recovery_file_identity(&file).ok() != binding.identity {
                return Err(io::Error::other("Approved project file identity changed"));
            }
            if let Some(identity) = expected_identity {
                verify_creation_identity(&file, identity)?;
            }
            // Content-only recovery cannot restore alternate data
            // streams or special file attributes. Reject these
            // instead of silently deleting unbacked-up data.
            // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the
            // all-zero bit pattern is valid.
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.dwFileAttributes & !(0x20 | 0x80) != 0 {
                return Err(invalid());
            }
            // FILE_STREAM_INFO: NextEntryOffset, StreamNameLength,
            // two LARGE_INTEGERs, followed by a UTF-16 stream name.
            // Accept exactly the unnamed data stream. A failed
            // query, unsupported filesystem or larger list is denied.
            let mut streams = [0u64; 8192];
            // SAFETY: `file` is a live handle; `streams` is a zero-initialised, 8-byte aligned
            // buffer and its exact size in bytes is passed.
            if unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileStreamInfo,
                    streams.as_mut_ptr().cast(),
                    std::mem::size_of_val(&streams) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `streams` is a fully initialised local array, so viewing all of its bytes
            // as `u8` stays within one allocation and reads only initialised memory.
            let raw = unsafe {
                std::slice::from_raw_parts(
                    streams.as_ptr().cast::<u8>(),
                    std::mem::size_of_val(&streams),
                )
            };
            let next = u32::from_le_bytes(raw[..4].try_into().expect("slice has a fixed length"));
            let name_len =
                u32::from_le_bytes(raw[4..8].try_into().expect("slice has a fixed length"))
                    as usize;
            let default_name: Vec<u8> = "::$DATA"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            if next != 0
                || name_len != default_name.len()
                || raw[24..24 + default_name.len()] != default_name
            {
                return Err(invalid());
            }
            if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
                return Err(invalid());
            }
            let mut current = Vec::new();
            (&mut file)
                .take((MAX_FILE_BYTES + 1) as u64)
                .read_to_end(&mut current)?;
            if current != before {
                return Err(io::Error::other("Original file changed since approval"));
            }
            let (security, protected_dacl) = recovery_security_with_dacl(&file, true)?;
            let mut record = RecoveryRecord::new_protected_deletion(
                &root,
                relative,
                &current,
                recovery_times(&info)?,
                &security,
                protected_dacl,
                directories,
            )?;
            record.group = group.cloned();
            record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
            let journal_path = journal::persist_with_batch(&recovery, &record, batch)?;
            verify_handle(&file, &path, false)?;
            verify_recovery_security(&file, &security)?;
            if let Some(identity) = expected_identity {
                verify_creation_identity(&file, identity)?;
            }
            mark_deleted(&file)?;
            drop(file);
            Ok(journal_path)
        }
        LifecycleChange::Replace { .. } => Err(invalid()),
    }
}

pub(in crate::tools::commands) fn recovery_listing(
    directory: &Path,
) -> io::Result<RecoveryListing> {
    const MAX_ENTRIES: usize = 2048;
    const MAX_SCAN_BYTES: u64 = 128 * 1024 * 1024;
    let root = match directory.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A dangling junction is not the same as a missing folder.
            return match std::fs::symlink_metadata(directory) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    Ok(RecoveryListing::default())
                }
                _ => Err(invalid()),
            };
        }
        Err(error) => return Err(error),
    };
    plain_directory(directory)?;
    if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    let _root = open_checked(&root, true)?;
    let mut inventory = RecoveryInventory::default();
    let mut entries = Vec::new();
    let mut remaining = MAX_SCAN_BYTES;
    for (index, entry) in std::fs::read_dir(&root)?.enumerate() {
        if index >= MAX_ENTRIES {
            inventory.incomplete = true;
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                inventory.incomplete = true;
                continue;
            }
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !recovery_filename(name) {
            continue;
        }
        match std::fs::symlink_metadata(entry.path()) {
            Ok(metadata) => {
                inventory.stored_bytes = inventory.stored_bytes.saturating_add(metadata.len())
            }
            Err(_) => inventory.incomplete = true,
        }
        let result = (|| -> io::Result<RecoveryRecord> {
            // Reparse points, hard links and conflicting opens are
            // rejected by the same handle checks as project files.
            let file = open_checked(&root.join(name), false)?;
            let length = file.metadata()?.len();
            if length == 0 || length > journal::MAX_JOURNAL_BYTES as u64 {
                return Err(invalid());
            }
            if length > remaining {
                inventory.incomplete = true;
                return Err(invalid());
            }
            // Charge the budget before reading or decrypting.
            remaining -= length;
            let mut encrypted = Vec::new();
            file.take(length + 1).read_to_end(&mut encrypted)?;
            if encrypted.len() as u64 != length {
                return Err(invalid());
            }
            journal::decode(&encrypted)
        })();
        match result {
            Ok(record) => {
                inventory.valid += 1;
                let identity_bound = record.replacement_directories.is_some();
                if !identity_bound {
                    inventory.unbound += 1;
                }
                if record.original_absent && record.created_identity.is_none() {
                    inventory.creation_without_identity += 1;
                }
                let operation = if record.original_absent {
                    "create"
                } else if record.replacement_absent {
                    "delete"
                } else {
                    "replace"
                };
                entries.push(RecoveryEntry {
                    id: name.to_owned(),
                    relative: Some(record.relative),
                    status: "unverified",
                    operation: Some(operation),
                    identity_bound,
                    has_original: !record.original_absent,
                    group: record.group,
                    inverse_of: record.inverse_of,
                });
            }
            Err(_) => {
                inventory.unreadable += 1;
                entries.push(RecoveryEntry {
                    id: name.to_owned(),
                    relative: None,
                    status: "unreadable",
                    operation: None,
                    identity_bound: false,
                    has_original: false,
                    group: None,
                    inverse_of: None,
                });
            }
        }
        if remaining == 0 {
            inventory.incomplete = true;
            break;
        }
    }
    inventory.capacity_reached = entries.len() >= journal::MAX_RETAINED_RECORDS
        || inventory.stored_bytes >= journal::MAX_RETAINED_BYTES;
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(RecoveryListing { inventory, entries })
}
