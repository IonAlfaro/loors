
use super::*;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

fn final_path(file: &File) -> io::Result<PathBuf> {
    // Fixed bound covers the maximum supported Windows path.
    let mut buffer = vec![0u16; 32768];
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

pub(super) fn open_checked(path: &Path, directory: bool) -> io::Result<File> {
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

pub(super) fn verify_handle(file: &File, path: &Path, directory: bool) -> io::Result<()> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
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
pub(super) fn write_verified(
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

fn mark_deleted(file: &File) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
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

pub(super) fn remove_new_file(file: &File, path: &Path) -> io::Result<()> {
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
pub(in super::super) fn apply_approved_replacement(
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

pub(in super::super) fn apply_pinned_replacement(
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
fn apply_bound_replacement(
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
    let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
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

fn recovery_times(info: &BY_HANDLE_FILE_INFORMATION) -> io::Result<RecoveryTimes> {
    use windows_sys::Win32::Foundation::FILETIME;
    let convert = |time: FILETIME| ((time.dwHighDateTime as u64) << 32) | time.dwLowDateTime as u64;
    let times = RecoveryTimes {
        created: convert(info.ftCreationTime),
        accessed: convert(info.ftLastAccessTime),
        modified: convert(info.ftLastWriteTime),
    };
    times.validate()?;
    Ok(times)
}

pub(super) fn restore_times(file: &File, times: RecoveryTimes) -> io::Result<()> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::SetFileTime;
    times.validate()?;
    let convert = |value: u64| FILETIME {
        dwLowDateTime: value as u32,
        dwHighDateTime: (value >> 32) as u32,
    };
    let (created, accessed, modified) = (
        convert(times.created),
        convert(times.accessed),
        convert(times.modified),
    );
    if unsafe { SetFileTime(file.as_raw_handle(), &created, &accessed, &modified) } == 0 {
        return Err(io::Error::last_os_error());
    }
    file.sync_all()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if recovery_times(&info)? != times {
        return Err(io::Error::other(
            "Restored file timestamps could not be verified",
        ));
    }
    Ok(())
}

// Query by handle, not by pathname. The ordinary access-control
// descriptor includes owner, group, DACL, integrity label, resource
// attributes and central access policy. Audit SACLs require a
// separate privilege and are not backed up by this implementation.
pub(super) fn recovery_security(file: &File) -> io::Result<Vec<u8>> {
    recovery_security_with_dacl(file, false).map(|(bytes, _)| bytes)
}

fn recovery_security_with_dacl(
    file: &File,
    capture_dacl: bool,
) -> io::Result<(Vec<u8>, Option<String>)> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Security::{GetKernelObjectSecurity, IsValidSecurityDescriptor};
    const QUERY: u32 = 0x01 | 0x02 | 0x04 | 0x10 | 0x20 | 0x40;
    let mut needed = 0u32;
    let result = unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            QUERY,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if result != 0 {
        return Err(invalid());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(error);
    }
    if needed < 20 || needed as usize > MAX_RECOVERY_SECURITY_BYTES {
        return Err(invalid());
    }
    // Use an aligned, zeroed buffer for the native descriptor.
    let mut buffer = vec![0u32; (needed as usize).div_ceil(4)];
    let capacity = (buffer.len() * 4) as u32;
    if unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            QUERY,
            buffer.as_mut_ptr().cast(),
            capacity,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if needed < 20 || needed > capacity {
        return Err(invalid());
    }
    // Validate only the aligned native output, never a descriptor
    // reconstructed from the encrypted journal.
    if unsafe { IsValidSecurityDescriptor(buffer.as_mut_ptr().cast()) } == 0 {
        return Err(invalid());
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), needed as usize) }
            .to_vec();
    if bytes[0] != 1 || bytes[3] & 0x80 == 0 {
        return Err(invalid());
    }
    let dacl = if capture_dacl && bytes[3] & 0x10 != 0 {
        if bytes[2] & 0x04 == 0 || bytes[16..20] == [0; 4] {
            return Err(invalid());
        }
        // Convert only a live OS-generated descriptor in its
        // aligned buffer; never invoke this API on journal bytes.
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
        let mut raw = std::ptr::null_mut();
        let mut len = 0u32;
        if unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                buffer.as_mut_ptr().cast(),
                1,
                0x04,
                &mut raw,
                &mut len,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let result = if raw.is_null() || len == 0 || len as usize > MAX_RECOVERY_SECURITY_BYTES {
            Err(invalid())
        } else {
            let wide = unsafe { std::slice::from_raw_parts(raw, len as usize) };
            // The reported length may include one or more terminators.
            let wide = &wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())];
            String::from_utf16(wide).map_err(|_| invalid())
        };
        if !raw.is_null() {
            unsafe {
                LocalFree(raw.cast());
            }
        }
        let value = result?;
        validate_protected_dacl(&value)?;
        Some(value)
    } else {
        None
    };
    Ok((bytes, dacl))
}

// Supply the protected DACL at CREATE_NEW, rather than rewriting the
// access controls of an existing path. The native SDDL parser owns
// the descriptor allocation; no raw journal bytes reach native code.
pub(super) fn create_with_protected_dacl(path: &Path, sddl: &str) -> io::Result<File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorLength, IsValidSecurityDescriptor, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES,
    };
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL};
    validate_protected_dacl(sddl)?;
    let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if descriptor.is_null() {
        return Err(invalid());
    }
    // The parser, not the journal's string filter, is authoritative.
    // Only a self-relative, protected, non-null discretionary ACL
    // with no owner, primary group or system ACL may reach CreateFileW.
    let descriptor_valid = unsafe {
        if IsValidSecurityDescriptor(descriptor) == 0 {
            false
        } else {
            let len = GetSecurityDescriptorLength(descriptor) as usize;
            if !(20..=MAX_RECOVERY_SECURITY_BYTES).contains(&len) {
                false
            } else {
                let bytes = std::slice::from_raw_parts(descriptor.cast::<u8>(), len);
                bytes[0] == 1
                    && bytes[3] & 0x90 == 0x90
                    && bytes[2] & 0x14 == 0x04
                    && bytes[4..16] == [0; 12]
                    && bytes[16..20] != [0; 4]
            }
        }
    };
    if !descriptor_valid {
        unsafe {
            LocalFree(descriptor.cast());
        }
        return Err(invalid());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0x80000000 | 0x40000000 | 0x00010000,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    let result = if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_handle(handle) })
    };
    unsafe {
        LocalFree(descriptor.cast());
    }
    result
}

pub(super) fn verify_recovery_security(file: &File, expected: &[u8]) -> io::Result<()> {
    // Byte equality is intentionally conservative. An equivalent
    // descriptor with a different layout may require manual recovery.
    if recovery_security(file)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Restored file access controls differ; manual recovery required",
        ));
    }
    Ok(())
}

fn recovery_file_identity(file: &File) -> io::Result<RecoveryFileIdentity> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut identity: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut identity as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let identity = RecoveryFileIdentity {
        volume: identity.VolumeSerialNumber,
        file_id: identity.FileId.Identifier,
        created: ((info.ftCreationTime.dwHighDateTime as u64) << 32)
            | info.ftCreationTime.dwLowDateTime as u64,
    };
    identity.validate()?;
    Ok(identity)
}

pub(super) fn directory_identities(
    root: &File,
    parents: &[File],
) -> io::Result<Vec<RecoveryFileIdentity>> {
    if parents.len() >= 256 {
        return Err(invalid());
    }
    std::iter::once(root)
        .chain(parents.iter())
        .map(recovery_file_identity)
        .collect()
}

// Pin every approved directory and compare the actual objects,
// not just their path names. Keep the handles through confirmation.
fn pin_recovery_directories(
    root: &Path,
    record: &RecoveryRecord,
) -> io::Result<(File, Vec<File>, PathBuf)> {
    let pinned = open_checked(root, true)?;
    let mut path = root.to_path_buf();
    let mut parents = Vec::new();
    let mut parts = record.relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            parents.push(open_checked(&path, true)?);
        }
    }
    if record.replacement_directories.as_deref()
        != Some(directory_identities(&pinned, &parents)?.as_slice())
    {
        return Err(io::Error::other("Recovery directory identity changed"));
    }
    Ok((pinned, parents, path))
}

fn verify_creation_identity(file: &File, expected: RecoveryFileIdentity) -> io::Result<()> {
    if recovery_file_identity(file)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "File identity changed; refusing to undo creation",
        ));
    }
    Ok(())
}

fn creation_identity_matches(path: &Path, record: &RecoveryRecord) -> bool {
    record.created_identity.is_some_and(|identity| {
        open_checked(path, false)
            .and_then(|file| verify_creation_identity(&file, identity))
            .is_ok()
    })
}

// Internal lifecycle writer. Never expose a filesystem path or
// a caller-provided approval flag over IPC. The caller must present
// the operation and full original/replacement content for approval.
pub(in super::super) fn apply_lifecycle(
    trusted_project: &Path,
    pinned_root: &File,
    recovery_directory: &Path,
    original: &LifecycleSnapshot,
    change: &LifecycleChange,
) -> io::Result<PathBuf> {
    apply_grouped_lifecycle(
        trusted_project,
        pinned_root,
        recovery_directory,
        original,
        change,
        None,
    )
}

pub(in super::super) fn apply_grouped_lifecycle(
    trusted_project: &Path,
    pinned_root: &File,
    recovery_directory: &Path,
    original: &LifecycleSnapshot,
    change: &LifecycleChange,
    group: Option<&RecoveryGroup>,
) -> io::Result<PathBuf> {
    apply_lifecycle_with_metadata(
        trusted_project,
        pinned_root,
        recovery_directory,
        original,
        change,
        None,
        None,
        None,
        None,
        None,
        group,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_lifecycle_with_metadata(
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

    let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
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
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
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
            let raw = unsafe {
                std::slice::from_raw_parts(
                    streams.as_ptr().cast::<u8>(),
                    std::mem::size_of_val(&streams),
                )
            };
            let next = u32::from_le_bytes(raw[..4].try_into().unwrap());
            let name_len = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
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

pub(in super::super) fn recovery_listing(directory: &Path) -> io::Result<RecoveryListing> {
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

// Open a bounded journal by validated ID and keep its handle alive
// throughout the operation. Do not follow paths from its payload.
fn open_recovery_record(
    directory: &Path,
    id: &str,
    for_delete: bool,
) -> io::Result<(PathBuf, File, File, RecoveryRecord)> {
    if !recovery_filename(id) {
        return Err(invalid());
    }
    plain_directory(directory)?;
    let recovery = directory.canonicalize()?;
    if !matches!(recovery.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    let directory_handle = open_checked(&recovery, true)?;
    let path = recovery.join(id);
    let mut file = if for_delete {
        // GENERIC_READ | DELETE; no concurrent opens. Deletion is
        // requested only after explicit native confirmation.
        let file = OpenOptions::new()
            .access_mode(0x80000000 | 0x00010000)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        verify_handle(&file, &path, false)?;
        file
    } else {
        open_checked(&path, false)?
    };
    let length = file.metadata()?.len();
    if length == 0 || length > journal::MAX_JOURNAL_BYTES as u64 {
        return Err(invalid());
    }
    let mut encrypted = Vec::new();
    (&mut file).take(length + 1).read_to_end(&mut encrypted)?;
    if encrypted.len() as u64 != length {
        return Err(invalid());
    }
    let record = journal::decode(&encrypted)?;
    Ok((recovery, directory_handle, file, record))
}

// Only a complete, unambiguous group is eligible for a full
// reversal. Gaps may mean rejected proposals, discarded journals
// or failed writes. Never silently treat them as completed work.
pub(in super::super) fn preflight_recovery_batch(
    directory: &Path,
    group_id: &str,
    selected_project: &Path,
) -> io::Result<RecoveryBatchPlan> {
    if group_id.len() != 32
        || !group_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !selected_project.is_absolute()
    {
        return Err(invalid());
    }
    let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    plain_directory(directory)?;
    let recovery = directory.canonicalize()?;
    if root.starts_with(&recovery) || recovery.starts_with(&root) {
        return Err(invalid());
    }
    let _project = open_checked(&root, true)?;
    let _recovery = open_checked(&recovery, true)?;
    // Serialize against cooperating journal writers during discovery.
    // No project files are created, modified or deleted.
    let _lock = journal::lock(&recovery)?;
    preflight_locked(&recovery, group_id, &root)
}

fn preflight_locked(recovery: &Path, group_id: &str, root: &Path) -> io::Result<RecoveryBatchPlan> {
    let mut plan = RecoveryBatchPlan {
        group_id: group_id.to_owned(),
        proposed: 0,
        status: "unavailable",
        steps: Vec::new(),
    };
    let listing = recovery_listing(recovery)?;
    if listing.inventory.incomplete || listing.inventory.unreadable != 0 {
        plan.status = "incomplete_inventory";
        return Ok(plan);
    }
    let mut inverses: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for entry in &listing.entries {
        if let Some(source) = &entry.inverse_of {
            inverses
                .entry(source.clone())
                .or_default()
                .push(entry.id.clone());
        }
    }
    let mut entries: Vec<_> = listing
        .entries
        .into_iter()
        .filter(|entry| {
            entry
                .group
                .as_ref()
                .is_some_and(|group| group.id == group_id)
        })
        .collect();
    if entries.is_empty() {
        return Ok(plan);
    }
    plan.proposed = entries[0].group.as_ref().ok_or_else(invalid)?.proposed;
    entries.sort_by_key(|entry| {
        std::cmp::Reverse(entry.group.as_ref().map_or(0, |group| group.ordinal))
    });
    let mut ordinals = std::collections::HashSet::new();
    let mut paths = std::collections::HashSet::new();
    let mut journal_handles = Vec::new();
    let mut directory_handles = Vec::new();
    let mut blocked = false;
    for entry in entries {
        let (_, directory_handle, journal_handle, record) =
            open_recovery_record(recovery, &entry.id, false)?;
        let group = record.group.as_ref().ok_or_else(invalid)?;
        if entry.group.as_ref() != Some(group)
            || group.id != group_id
            || group.proposed != plan.proposed
            || !ordinals.insert(group.ordinal)
            || !paths.insert(path_key(&record.relative))
        {
            plan.status = "ambiguous_group";
            plan.steps.clear();
            return Ok(plan);
        }
        // Refuse to inspect any recorded project other than the
        // one explicitly selected by the user.
        if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
            plan.status = "project_mismatch";
            plan.steps.clear();
            return Ok(plan);
        }
        let inverse = if record.original_absent {
            "delete"
        } else if record.replacement_absent {
            "create"
        } else {
            "replace"
        };
        let mut status = match pin_recovery_directories(root, &record) {
            Ok((pinned, parents, _)) => {
                directory_handles.push(pinned);
                directory_handles.extend(parents);
                inspect_recovery(recovery, &entry.id, root)?
            }
            Err(_) => "needs_review",
        };
        let mut inverse_record = None;
        if let Some(ids) = inverses.get(&entry.id) {
            // Duplicate, provisional or inconsistent inverse
            // records are ambiguous; never replay their source.
            if ids.len() == 1
                && status == "original_intact"
                && verify_completed_inverse(recovery, root, &entry.id, &record, &ids[0])?
            {
                status = "already_restored";
                inverse_record = Some(ids[0].clone());
                let (_, directory, journal, _) = open_recovery_record(recovery, &ids[0], false)?;
                journal_handles.push((directory, journal));
            } else {
                status = "needs_review";
            }
        }
        if !matches!(status, "replacement_present" | "already_restored") {
            blocked = true;
        }
        let record_digest =
            hex::encode(digest(&serde_json::to_vec(&record).map_err(|_| invalid())?));
        plan.steps.push(RecoveryBatchStep {
            id: entry.id,
            relative: record.relative,
            ordinal: group.ordinal,
            inverse,
            status,
            current_sha256: (!record.replacement_absent)
                .then(|| hex::encode(record.replacement_sha256)),
            restored_sha256: (!record.original_absent).then(|| hex::encode(record.original_sha256)),
            inverse_record,
            record_digest,
        });
        journal_handles.push((directory_handle, journal_handle));
    }
    plan.status = if ordinals.len() != plan.proposed {
        "incomplete_group"
    } else if blocked {
        "needs_review"
    } else if plan
        .steps
        .iter()
        .all(|step| step.status == "already_restored")
    {
        "already_restored"
    } else {
        "ready_for_recheck"
    };
    Ok(plan)
}

// Require a uniquely linked inverse with reversed endpoints,
// identical project/directory bindings and a verified live result.
// This establishes a safe skip, not proof of who performed a write.
fn verify_completed_inverse(
    recovery: &Path,
    root: &Path,
    source_id: &str,
    source: &RecoveryRecord,
    inverse_id: &str,
) -> io::Result<bool> {
    let (_, _directory, _journal, inverse) = open_recovery_record(recovery, inverse_id, false)?;
    if inverse.inverse_of.as_deref() != Some(source_id)
        || inverse.group.is_some()
        || !matches!((source.version, inverse.version), (7, 7) | (8, 9) | (9, 8))
        || source.project != inverse.project
        || source.relative != inverse.relative
        || source.replacement_directories != inverse.replacement_directories
        || source.original_absent != inverse.replacement_absent
        || source.replacement_absent != inverse.original_absent
        || source.original_sha256 != inverse.replacement_sha256
        || source.replacement_sha256 != inverse.original_sha256
        || (source.version == 7 && source.replacement_identity != inverse.replacement_identity)
    {
        return Ok(false);
    }
    if inspect_recovery(recovery, inverse_id, root)? != "replacement_present" {
        return Ok(false);
    }
    if source.version == 9 {
        let (_pinned, _parents, path) = pin_recovery_directories(root, source)?;
        let file = open_checked(&path, false)?;
        if recovery_file_identity(&file).ok() != inverse.created_identity {
            return Ok(false);
        }
        let security = source
            .original_security
            .as_deref()
            .ok_or_else(invalid)
            .and_then(decode_recovery_security)?;
        if recovery_security(&file)? != security {
            return Ok(false);
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let actual = recovery_times(&info)?;
        let expected = source.original_times.ok_or_else(invalid)?;
        if actual.created != expected.created || actual.modified != expected.modified {
            return Ok(false);
        }
    }
    Ok(true)
}

// Trusted internal entry point only. Approval covers the exact
// ordered plan and its endpoint hashes. No atomicity is promised.
pub(in super::super) fn execute_recovery_batch(
    directory: &Path,
    group_id: &str,
    selected_project: &Path,
    expected_fingerprint: Option<&str>,
    confirm: impl FnOnce(&RecoveryBatchPlan) -> bool,
) -> io::Result<RecoveryBatchResult> {
    let plan = preflight_recovery_batch(directory, group_id, selected_project)?;
    if let Some(expected) = expected_fingerprint {
        if plan.fingerprint()? != expected {
            return Ok(RecoveryBatchResult {
                status: "plan_changed",
                steps: plan.steps,
            });
        }
    }
    if plan.status != "ready_for_recheck" {
        return Ok(RecoveryBatchResult {
            status: plan.status,
            steps: plan.steps,
        });
    }
    if !confirm(&plan) {
        return Ok(RecoveryBatchResult {
            status: "cancelled",
            steps: plan.steps,
        });
    }
    let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    plain_directory(directory)?;
    let recovery = directory.canonicalize()?;
    if root.starts_with(&recovery) || recovery.starts_with(&root) {
        return Err(invalid());
    }
    let _project = open_checked(&root, true)?;
    let _recovery = open_checked(&recovery, true)?;
    let lock = journal::lock(&recovery)?;
    let checked = preflight_locked(&recovery, group_id, &root)?;
    if checked != plan {
        return Ok(RecoveryBatchResult {
            status: "plan_changed",
            steps: checked.steps,
        });
    }
    // Pin all source journals and parent chains before mutation.
    // Reserve a conservative upper allowance based on live sizes;
    // the actual encrypted bytes are charged by the writer.
    let mut journals = Vec::new();
    let mut directories = Vec::new();
    let mut bytes = 0u64;
    let mut slots = 0usize;
    for step in &plan.steps {
        let (_, directory_handle, journal_handle, record) =
            open_recovery_record(&recovery, &step.id, false)?;
        let group = record.group.as_ref().ok_or_else(invalid)?;
        let inverse = if record.original_absent {
            "delete"
        } else if record.replacement_absent {
            "create"
        } else {
            "replace"
        };
        if group.id != group_id
            || group.ordinal != step.ordinal
            || group.proposed != plan.proposed
            || record.relative != step.relative
            || inverse != step.inverse
            || root.as_os_str() != std::ffi::OsStr::new(&record.project)
            || (!record.replacement_absent).then(|| hex::encode(record.replacement_sha256))
                != step.current_sha256
            || (!record.original_absent).then(|| hex::encode(record.original_sha256))
                != step.restored_sha256
            || hex::encode(digest(&serde_json::to_vec(&record).map_err(|_| invalid())?))
                != step.record_digest
        {
            return Err(invalid());
        }
        let (pinned, parents, path) = pin_recovery_directories(&root, &record)?;
        directories.push(pinned);
        directories.extend(parents);
        if step.status == "already_restored" {
            let inverse_id = step.inverse_record.as_deref().ok_or_else(invalid)?;
            let (_, inverse_dir, inverse_file, _) =
                open_recovery_record(&recovery, inverse_id, false)?;
            if !verify_completed_inverse(&recovery, &root, &step.id, &record, inverse_id)? {
                return Ok(RecoveryBatchResult {
                    status: "plan_changed",
                    steps: Vec::new(),
                });
            }
            journals.push((inverse_dir, inverse_file));
            journals.push((directory_handle, journal_handle));
            continue;
        }
        let allowance = if inverse == "create" {
            slots += 2;
            2 * 1024 * 1024
        } else {
            slots += 1;
            let file = open_checked(&path, false)?;
            let length = file.metadata()?.len();
            if length > MAX_FILE_BYTES as u64 {
                return Err(invalid());
            }
            let overhead = 512 * 1024
                + (record.project.len() as u64) * 6
                + if inverse == "delete" { 1024 * 1024 } else { 0 };
            (length.div_ceil(3) * 4 + overhead).min(journal::MAX_JOURNAL_BYTES as u64)
        };
        bytes = bytes.checked_add(allowance).ok_or_else(invalid)?;
        journals.push((directory_handle, journal_handle));
    }
    let mut reservation = match journal::BatchReservation::begin(&recovery, lock, bytes, slots) {
        Ok(reservation) => reservation,
        Err(_) => {
            return Ok(RecoveryBatchResult {
                status: "capacity_unavailable",
                steps: plan.steps,
            })
        }
    };
    // Check every member again immediately before the first write.
    // Each individual writer repeats its own exclusive-handle
    // verification. Later concurrent edits may still stop a batch.
    if preflight_locked(&recovery, group_id, &root)? != plan {
        return Ok(RecoveryBatchResult {
            status: "plan_changed",
            steps: plan.steps,
        });
    }
    let mut steps = plan.steps;
    let mut stopped = false;
    let mut restored = 0usize;
    for step in &mut steps {
        if step.status == "already_restored" {
            restored += 1;
            continue;
        }
        if stopped {
            step.status = "not_attempted";
            continue;
        }
        reservation.source_id = Some(step.id.clone());
        let expected_path = root.join(&step.relative);
        let result = restore_any_reserved(
            &recovery,
            &step.id,
            &root,
            |path, operation, before, after| {
                path == expected_path
                    && operation == step.inverse
                    && before.map(|bytes| hex::encode(digest(bytes))) == step.current_sha256
                    && after.map(|bytes| hex::encode(digest(bytes))) == step.restored_sha256
            },
            Some(&mut reservation),
        );
        step.status = match result {
            Ok("restored") => {
                restored += 1;
                "restored"
            }
            Ok(status) => {
                stopped = true;
                status
            }
            Err(_) => {
                stopped = true;
                "unverified_failure"
            }
        };
    }
    // Never attempt an automatic compensating write: that could
    // overwrite edits made after an earlier inverse completed.
    Ok(RecoveryBatchResult {
        status: if !stopped {
            "restored"
        } else if restored == 0 {
            "stopped"
        } else {
            "partial"
        },
        steps,
    })
}

// Inspect only a single journal and only the explicitly selected
// project. Never resolve a project path supplied by a journal.
pub(in super::super) fn inspect_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
) -> io::Result<&'static str> {
    if !selected_project.is_absolute() {
        return Err(invalid());
    }
    let (recovery, _directory, _journal, record) = open_recovery_record(directory, id, false)?;
    let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    // Exact matching is conservative; a moved project or different
    // spelling requires review rather than guessing its location.
    if root.as_os_str() != std::ffi::OsStr::new(&record.project) {
        return Ok("project_mismatch");
    }
    if root.starts_with(&recovery) || recovery.starts_with(&root) {
        return Err(invalid());
    }
    let snapshot = match read_lifecycle_root(
        &root,
        &[record.relative.as_str()],
        record.original_absent || record.replacement_absent,
    ) {
        Ok(snapshot) => snapshot,
        Err(_) => return Ok("unavailable"),
    };
    let current = snapshot.entries.first().ok_or_else(invalid)?;
    let binding = snapshot
        .bindings
        .get(&record.relative)
        .ok_or_else(invalid)?;
    if let Some(directories) = &record.replacement_directories {
        if binding.directories != *directories {
            return Ok("needs_review");
        }
        if record.version == 7 && binding.identity != record.replacement_identity {
            return Ok("needs_review");
        }
    }
    match record.classify_state(current.1.as_deref())? {
        RecoveryState::OriginalIntact => Ok("original_intact"),
        RecoveryState::ReplacementPresent if record.replacement_directories.is_none() => {
            Ok("needs_review")
        }
        RecoveryState::ReplacementPresent
            if record.original_absent && binding.identity != record.created_identity =>
        {
            Ok("needs_review")
        }
        RecoveryState::ReplacementPresent => Ok("replacement_present"),
        RecoveryState::NeedsReview => Ok("needs_review"),
    }
}

// Only undo a known completed replacement. Unknown current content
// might be a later user edit; never overwrite it via this operation.
pub(in super::super) fn restore_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path) -> bool,
) -> io::Result<&'static str> {
    restore_replacement_with_review(
        directory,
        id,
        selected_project,
        |path, _, _, _| confirm(path),
        None,
    )
}

// Dispatch from the authenticated record, never a renderer-supplied
// operation. Pin the journal throughout dispatch and confirmation.
pub(in super::super) fn restore_any_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    restore_any_reserved(directory, id, selected_project, confirm, None)
}

fn restore_any_reserved(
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

fn restore_replacement_with_review(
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
    let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
pub(in super::super) fn restore_lifecycle_recovery(
    directory: &Path,
    id: &str,
    selected_project: &Path,
    confirm: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
) -> io::Result<&'static str> {
    restore_lifecycle_reserved(directory, id, selected_project, confirm, None)
}

fn restore_lifecycle_reserved(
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
    let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
pub(in super::super) fn discard_recovery(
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
    let root = super::super::authorize_workspace(selected_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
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
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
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
pub(in super::super) fn export_recovery(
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

pub(in super::super) fn read_approved(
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
    let root = super::super::authorize_workspace(trusted_project).map_err(|_| invalid())?;
    super::super::check_workspace_containment(&root, &root).map_err(|_| invalid())?;
    read_verified_root(&root, names)
}

// Private sandbox roots do not pass project authorization; this
// entry point accepts only a previously recorded trusted root.
pub(in super::super) fn read_verified_root(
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
pub(in super::super) fn read_lifecycle_root(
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
