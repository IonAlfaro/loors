//! Times, permissions and identity of the files being recovered.

use super::*;

pub(in crate::tools::commands::broker_workspace) fn recovery_times(
    info: &BY_HANDLE_FILE_INFORMATION,
) -> io::Result<RecoveryTimes> {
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

pub(in crate::tools::commands::broker_workspace) fn restore_times(
    file: &File,
    times: RecoveryTimes,
) -> io::Result<()> {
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
    // SAFETY: `file` is a live handle opened with write-attribute access and the three FILETIME
    // pointers refer to locals that outlive the call.
    if unsafe { SetFileTime(file.as_raw_handle(), &created, &accessed, &modified) } == 0 {
        return Err(io::Error::last_os_error());
    }
    file.sync_all()?;
    // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the all-zero
    // bit pattern is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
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
pub(in crate::tools::commands::broker_workspace) fn recovery_security(
    file: &File,
) -> io::Result<Vec<u8>> {
    recovery_security_with_dacl(file, false).map(|(bytes, _)| bytes)
}

pub(in crate::tools::commands::broker_workspace) fn recovery_security_with_dacl(
    file: &File,
    capture_dacl: bool,
) -> io::Result<(Vec<u8>, Option<String>)> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Security::{GetKernelObjectSecurity, IsValidSecurityDescriptor};
    const QUERY: u32 = 0x01 | 0x02 | 0x04 | 0x10 | 0x20 | 0x40;
    let mut needed = 0u32;
    // SAFETY: `file` is a live handle; a null descriptor with length 0 is the documented size
    // query, and `needed` is a valid out-pointer.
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
    // SAFETY: `buffer` is zero-initialised, 4-byte aligned and exactly `capacity` bytes long,
    // `file` is a live handle, and `needed` is a valid out-pointer.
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
    // SAFETY: `buffer` holds the descriptor the call above just wrote (`needed <= capacity` was
    // checked) and is aligned.
    if unsafe { IsValidSecurityDescriptor(buffer.as_mut_ptr().cast()) } == 0 {
        return Err(invalid());
    }
    let bytes =
        // SAFETY: `buffer` is at least `needed` bytes long (`needed <= capacity` was checked)
        // and every byte is initialised, so viewing it as `u8` is sound.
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
        // SAFETY: `buffer` holds a valid self-relative descriptor written by the OS (validated
        // above) and `raw` and `len` are valid out-pointers; the returned string is released
        // with LocalFree below.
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
            // SAFETY: `raw` is non-null (checked above) and the API guarantees it points to a
            // string of at least `len` UTF-16 units, with `len` bounded by
            // MAX_RECOVERY_SECURITY_BYTES.
            let wide = unsafe { std::slice::from_raw_parts(raw, len as usize) };
            // The reported length may include one or more terminators.
            let wide = &wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())];
            String::from_utf16(wide).map_err(|_| invalid())
        };
        if !raw.is_null() {
            // SAFETY: `raw` is non-null and was allocated by the conversion API, which requires
            // LocalFree; it was copied into `result` and is not used afterwards.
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
pub(in crate::tools::commands::broker_workspace) fn create_with_protected_dacl(
    path: &Path,
    sddl: &str,
) -> io::Result<File> {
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
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call, and `descriptor`
    // is a valid out-pointer; a null size pointer is allowed. The result is freed with
    // LocalFree below.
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
    // SAFETY: `descriptor` is non-null (checked above) and was just produced by the conversion
    // API; its length is queried and bounded before the bytes are viewed, so the slice stays
    // within the allocation.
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
        // SAFETY: `descriptor` was allocated by the conversion API, which requires LocalFree;
        // it is not used afterwards on this path.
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
    // SAFETY: `name` is a NUL-terminated UTF-16 path that outlives the call, `attributes`
    // points to the validated descriptor that stays alive until after the call, and the
    // template handle is null.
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
        // SAFETY: `handle` is a valid file handle (INVALID_HANDLE_VALUE was ruled out above)
        // that nothing else owns, so `File` takes ownership and closes it exactly once.
        Ok(unsafe { File::from_raw_handle(handle) })
    };
    // SAFETY: `descriptor` was allocated by the conversion API, which requires LocalFree;
    // CreateFileW has already returned and copied what it needs.
    unsafe {
        LocalFree(descriptor.cast());
    }
    result
}

pub(in crate::tools::commands::broker_workspace) fn verify_recovery_security(
    file: &File,
    expected: &[u8],
) -> io::Result<()> {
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

pub(in crate::tools::commands::broker_workspace) fn recovery_file_identity(
    file: &File,
) -> io::Result<RecoveryFileIdentity> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    // SAFETY: FILE_ID_INFO is a plain C struct of integers and bytes for which the all-zero bit
    // pattern is valid.
    let mut identity: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is a live handle; `identity` is a valid, writable FILE_ID_INFO and its
    // exact size is passed.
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
    // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers for which the all-zero
    // bit pattern is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is a live handle and `info` is a valid, writable struct.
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

pub(in crate::tools::commands::broker_workspace) fn directory_identities(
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
pub(in crate::tools::commands::broker_workspace) fn pin_recovery_directories(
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

pub(in crate::tools::commands::broker_workspace) fn verify_creation_identity(
    file: &File,
    expected: RecoveryFileIdentity,
) -> io::Result<()> {
    if recovery_file_identity(file)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "File identity changed; refusing to undo creation",
        ));
    }
    Ok(())
}

pub(in crate::tools::commands::broker_workspace) fn creation_identity_matches(
    path: &Path,
    record: &RecoveryRecord,
) -> bool {
    record.created_identity.is_some_and(|identity| {
        open_checked(path, false)
            .and_then(|file| verify_creation_identity(&file, identity))
            .is_ok()
    })
}

// Internal lifecycle writer. Never expose a filesystem path or
// a caller-provided approval flag over IPC. The caller must present
// the operation and full original/replacement content for approval.
pub(in crate::tools::commands) fn apply_lifecycle(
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

pub(in crate::tools::commands) fn apply_grouped_lifecycle(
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
