//! Opens files without following links and replaces them only if they are still the ones reviewed.

use super::*;

pub(in crate::tools::commands::broker_workspace) fn final_path(file: &File) -> io::Result<PathBuf> {
    // Fixed bound covers the maximum supported Windows path.
    let mut buffer = vec![0u16; 32768];
    // SAFETY: `file` is a live handle and `buffer` is a writable UTF-16 buffer whose exact
    // length in elements is passed; the result is checked against that length before use.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize >= buffer.len() {
        return Err(invalid());
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..length as usize],
    )))
}

pub(in crate::tools::commands::broker_workspace) fn open_checked(
    path: &Path,
    directory: bool,
) -> io::Result<File> {
    // Do not follow a reparse point at the final component; deny
    // concurrent write/delete opens while these handles are held.
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        )
        .open(path)?;
    verify_handle(&file, path, directory)?;
    Ok(file)
}

pub(in crate::tools::commands::broker_workspace) fn verify_handle(
    file: &File,
    path: &Path,
    directory: bool,
) -> io::Result<()> {
    // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the all-zero
    // bit pattern is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(invalid());
    }
    // Compare the opened object, not a second path lookup. Exact
    // spelling is intentionally conservative on case-sensitive NTFS.
    if final_path(file)?.as_os_str() != path.as_os_str() {
        return Err(invalid());
    }
    Ok(())
}

// Use the same exclusive handle for writing, syncing and readback.
pub(in crate::tools::commands::broker_workspace) fn write_verified(
    file: &mut File,
    path: &Path,
    bytes: &[u8],
    limit: usize,
) -> io::Result<()> {
    if bytes.len() > limit {
        return Err(invalid());
    }
    verify_handle(file, path, false)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()?;
    if file.metadata()?.len() != bytes.len() as u64 {
        return Err(io::Error::other("Written file length did not match"));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut buffer = [0u8; 8192];
    for chunk in bytes.chunks(8192) {
        file.read_exact(&mut buffer[..chunk.len()])?;
        if &buffer[..chunk.len()] != chunk {
            return Err(io::Error::other("Written file content did not match"));
        }
    }
    if file.read(&mut buffer[..1])? != 0 {
        return Err(invalid());
    }
    verify_handle(file, path, false)?;
    Ok(())
}

pub(in crate::tools::commands::broker_workspace) fn mark_deleted(file: &File) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: `file` is a live handle opened with delete access, `disposition` is a valid
    // FILE_DISPOSITION_INFO and its exact size is passed.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&mut disposition as *mut FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(in crate::tools::commands::broker_workspace) fn remove_new_file(
    file: &File,
    path: &Path,
) -> io::Result<()> {
    verify_handle(file, path, false)?;
    mark_deleted(file)
}

// Internal primitive only. The caller must obtain explicit approval
// for this exact replacement. Never expose it as a sandbox operation.
// In-place writes preserve the verified handle and prevent a
// check/rename race, but are NOT crash-atomic. Keep disabled until
// recovery review and the approval workflow are implemented.
// recovery_directory must come from trusted application state, never
// a sandbox request. It must exist outside the project.
pub(in crate::tools::commands) fn apply_approved_replacement(
    trusted_project: &Path,
    recovery_directory: &Path,
    original: &ApprovedSnapshot,
    proposal: &ProposedReplacement,
) -> io::Result<Option<PathBuf>> {
    apply_pinned_replacement(
        trusted_project,
        None,
        recovery_directory,
        original,
        proposal,
    )
}

pub(in crate::tools::commands) fn apply_pinned_replacement(
    trusted_project: &Path,
    pinned_root: Option<&File>,
    recovery_directory: &Path,
    original: &ApprovedSnapshot,
    proposal: &ProposedReplacement,
) -> io::Result<Option<PathBuf>> {
    apply_bound_replacement(
        trusted_project,
        pinned_root,
        recovery_directory,
        original,
        proposal,
        None,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::tools::commands::broker_workspace) fn apply_bound_replacement(
    trusted_project: &Path,
    pinned_root: Option<&File>,
    recovery_directory: &Path,
    original: &ApprovedSnapshot,
    proposal: &ProposedReplacement,
    expected: Option<&RecoveryRecord>,
    group: Option<&RecoveryGroup>,
    batch: Option<&mut journal::BatchReservation>,
    approved: Option<&LifecycleBinding>,
) -> io::Result<Option<PathBuf>> {
    verify_originals(std::slice::from_ref(proposal), original)?;
    let root = super::super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
    super::super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    if !matches!(root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    let recovery = recovery_directory.canonicalize()?;
    if recovery.starts_with(&root)
        || root.starts_with(&recovery)
        || !matches!(recovery.components().next(),
                    Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    // Verify the journal directory before writing into it and
    // retain its handle without delete sharing for the transaction.
    let _recovery = open_checked(&recovery, true)?;
    let _root = open_checked(&root, true)?;
    if let Some(pinned) = pinned_root {
        verify_handle(pinned, &root, true)?;
        fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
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
        }
        if identity(pinned)? != identity(&_root)? {
            return Err(invalid());
        }
    }
    let mut path = root.clone();
    let mut parents = Vec::new();
    let mut parts = proposal.relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            parents.push(open_checked(&path, true)?);
        }
    }

    let directories = directory_identities(&_root, &parents)?;
    if approved.is_some_and(|binding| binding.directories != directories) {
        return Err(io::Error::other("Approved project directories changed"));
    }
    if let Some(record) = expected {
        if record.replacement_directories.as_deref() != Some(directories.as_slice()) {
            return Err(io::Error::other(
                "Recovery project directory identity changed",
            ));
        }
    }

    // Do not truncate on open. Hold a single non-sharing handle
    // throughout verification, writing, syncing and any rollback.
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    verify_handle(&file, &path, false)?;
    let identity = recovery_file_identity(&file)?;
    if approved.is_some_and(|binding| binding.identity != Some(identity)) {
        return Err(io::Error::other("Approved project file identity changed"));
    }
    if let Some(record) = expected {
        if record.replacement_identity != Some(identity) {
            return Err(io::Error::other("Recovery file identity changed"));
        }
    }
    if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
        return Err(invalid());
    }
    let mut before = Vec::new();
    (&mut file)
        .take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut before)?;
    if before.len() > MAX_FILE_BYTES {
        return Err(invalid());
    }
    if digest(&before) != proposal.original_sha256 {
        return Err(io::Error::other(
            "Original project file changed since approval",
        ));
    }
    // Revalidate the live handle just before mutating it.
    verify_handle(&file, &path, false)?;
    if before == proposal.replacement {
        return Ok(None);
    }

    // A recovery record is mandatory and must reach sync_all
    // before the original file can be mutated.
    let mut record =
        RecoveryRecord::new_verified_replacement(&root, proposal, &before, identity, directories)?;
    record.group = group.cloned();
    record.inverse_of = batch.as_ref().and_then(|b| b.source_id.clone());
    let journal_path = journal::persist_with_batch(&recovery, &record, batch)?;
    verify_handle(&file, &path, false)?;

    if let Err(error) = write_verified(&mut file, &path, &proposal.replacement, MAX_FILE_BYTES) {
        if write_verified(&mut file, &path, &before, MAX_FILE_BYTES).is_err() {
            return Err(io::Error::other(
                "Project write and rollback could not be verified; manual recovery required",
            ));
        }
        // Retain the journal even when the original bytes were restored.
        return Err(error);
    }
    Ok(Some(journal_path))
}
