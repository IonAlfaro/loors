
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};
use windows_sys::Win32::Security::{
    EqualSid, FreeSid, GetTokenInformation, TokenAppContainerSid, TokenIsAppContainer, PSID,
    SECURITY_CAPABILITIES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, OpenProcessToken,
    UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
};

// This Userenv export returns a COM-allocated path. Bind it explicitly
// because its generated module location varies across Windows SDK bindings.
#[link(name = "userenv")]
extern "system" {
    fn GetAppContainerFolderPath(sid: *const u16, path: *mut *mut u16) -> i32;
}

// The exclusive lease belongs to the broker process, not the sandbox.
// Only an explicitly persisted idle marker authorizes retrying deletion.
// Missing, corrupt or uncertain markers are deliberately retained.
mod profile_lease {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Component, Path, PathBuf, Prefix};
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT,
    };

    const MAX_ENTRIES: usize = 256;

    fn nonce_valid(nonce: &str) -> bool {
        nonce.len() == 32
            && nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn name_from_marker(name: &str) -> Option<String> {
        let nonce = name.strip_prefix("profile-")?.strip_suffix(".lease")?;
        nonce_valid(nonce).then(|| format!("Loors.Sandbox.{nonce}"))
    }

    fn directory(create: bool) -> io::Result<Option<PathBuf>> {
        let base = dirs::data_local_dir()
            .ok_or_else(|| io::Error::other("Local application data unavailable"))?;
        let base = base.canonicalize()?;
        if !matches!(base.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
        {
            return Err(io::Error::other(
                "Unsupported AppContainer registry location",
            ));
        }
        let mut path = base;
        for component in ["loors", "appcontainer-profiles"] {
            path.push(component);
            if create {
                match std::fs::create_dir(&path) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
            }
            match std::fs::symlink_metadata(&path) {
                Err(error) if !create && error.kind() == io::ErrorKind::NotFound => {
                    return Ok(None)
                }
                Err(error) => return Err(error),
                Ok(_) => (),
            }
            super::super::broker_workspace::open_native_directory(&path)?;
        }
        Ok(Some(path))
    }

    fn open_marker(path: &Path, create: bool) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .access_mode(0x80000000 | 0x40000000 | 0x00010000)
            .share_mode(0)
            .create_new(create)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        super::super::broker_workspace::verify_native_handle(&file, path, false)?;
        Ok(file)
    }

    fn remove_marker(file: &File) -> io::Result<()> {
        let mut info = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&mut info as *mut FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) struct Lease {
        file: File,
        _directory: File,
        name: String,
    }

    impl Lease {
        pub(super) fn create(nonce: &str) -> io::Result<Self> {
            if !nonce_valid(nonce) {
                return Err(io::Error::other("Invalid profile identity"));
            }
            let directory =
                directory(true)?.ok_or_else(|| io::Error::other("Profile registry unavailable"))?;
            let directory_handle =
                super::super::broker_workspace::open_native_directory(&directory)?;
            let file = open_marker(&directory.join(format!("profile-{nonce}.lease")), true)?;
            let mut lease = Self {
                file,
                _directory: directory_handle,
                name: format!("Loors.Sandbox.{nonce}"),
            };
            lease.mark(false)?;
            Ok(lease)
        }

        pub(super) fn mark(&mut self, idle: bool) -> io::Result<()> {
            // Invalidate the previous state before writing the new one.
            // Any interrupted marker update must fail closed.
            self.file.set_len(0)?;
            self.file.sync_all()?;
            self.file.seek(SeekFrom::Start(0))?;
            let state = if idle { "idle" } else { "uncertain" };
            self.file
                .write_all(format!("loors-profile-v1:{state}:{}", self.name).as_bytes())?;
            self.file.sync_all()
        }

        pub(super) fn remove(&self) -> io::Result<()> {
            remove_marker(&self.file)
        }
    }

    pub(super) fn cleanup() -> io::Result<usize> {
        let Some(directory) = directory(false)? else {
            return Ok(0);
        };
        let _directory = super::super::broker_workspace::open_native_directory(&directory)?;
        cleanup_directory(&directory)
    }

    fn cleanup_directory(directory: &Path) -> io::Result<usize> {
        cleanup_directory_with(directory, |name| {
            let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let hr = unsafe { DeleteAppContainerProfile(wide.as_ptr()) };
            hr >= 0 || hr as u32 == 0x80070490
        })
    }

    fn cleanup_directory_with(
        directory: &Path,
        mut delete: impl FnMut(&str) -> bool,
    ) -> io::Result<usize> {
        let mut removed = 0usize;
        for entry in std::fs::read_dir(directory)?.take(MAX_ENTRIES) {
            let Ok(entry) = entry else {
                continue;
            };
            let filename = entry.file_name();
            let Some(name) = filename.to_str().and_then(name_from_marker) else {
                continue;
            };
            // Active brokers hold the marker exclusively. Never wait for
            // them, and do not infer safety from a PID or timestamp.
            let Ok(mut file) = open_marker(&entry.path(), false) else {
                continue;
            };
            let mut bytes = Vec::new();
            if (&mut file).take(128).read_to_end(&mut bytes).is_err()
                || bytes != format!("loors-profile-v1:idle:{name}").as_bytes()
            {
                continue;
            }
            if delete(&name) && remove_marker(&file).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn marker_identity_is_exact() {
            assert_eq!(
                name_from_marker("profile-0123456789abcdef0123456789abcdef.lease").as_deref(),
                Some("Loors.Sandbox.0123456789abcdef0123456789abcdef")
            );
            for name in [
                "profile-../other.lease",
                "profile-abc.lease",
                "profile-0123456789abcdef0123456789abcdeF.lease",
                "profile-0123456789abcdef0123456789abcdef.lease:stream",
            ] {
                assert!(name_from_marker(name).is_none());
            }
        }

        #[test]
        fn cleanup_retains_active_corrupt_and_uncertain_markers() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let nonce = "0123456789abcdef0123456789abcdef";
            let path = root.join(format!("profile-{nonce}.lease"));
            let mut lease = Lease {
                file: open_marker(&path, true).unwrap(),
                _directory: super::super::super::broker_workspace::open_native_directory(&root)
                    .unwrap(),
                name: format!("Loors.Sandbox.{nonce}"),
            };
            lease.mark(true).unwrap();
            assert_eq!(cleanup_directory(&root).unwrap(), 0);
            lease.mark(false).unwrap();
            drop(lease);
            assert_eq!(cleanup_directory(&root).unwrap(), 0);
            std::fs::write(&path, b"corrupt").unwrap();
            assert_eq!(cleanup_directory(&root).unwrap(), 0);
            assert!(path.exists());
        }

        #[test]
        fn cleanup_retries_only_verified_idle_marker() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let nonce = "fedcba9876543210fedcba9876543210";
            let path = root.join(format!("profile-{nonce}.lease"));
            let mut lease = Lease {
                file: open_marker(&path, true).unwrap(),
                _directory: super::super::super::broker_workspace::open_native_directory(&root)
                    .unwrap(),
                name: format!("Loors.Sandbox.{nonce}"),
            };
            lease.mark(true).unwrap();
            drop(lease);
            std::fs::write(root.join("other.lease"), b"loors-profile-v1:idle:unrelated").unwrap();
            assert_eq!(cleanup_directory_with(&root, |_| false).unwrap(), 0);
            assert!(path.exists());
            let mut calls = Vec::new();
            assert_eq!(
                cleanup_directory_with(&root, |name| {
                    calls.push(name.to_owned());
                    true
                })
                .unwrap(),
                1
            );
            assert_eq!(calls, vec![format!("Loors.Sandbox.{nonce}")]);
            assert!(!path.exists());
            assert!(root.join("other.lease").exists());
        }
    }
}

pub(super) fn cleanup_idle_profiles() -> io::Result<usize> {
    profile_lease::cleanup()
}

pub(super) struct Profile {
    name: Vec<u16>,
    sid: PSID,
    cleanup_safe: bool,
    lease: profile_lease::Lease,
}

fn read_native_wide(ptr: *const u16) -> io::Result<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    if ptr.is_null() {
        return Err(io::Error::other("Missing native string"));
    }
    // Windows owns this NUL-terminated allocation until the caller frees it.
    let mut len = 0;
    while len < 32767 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    if len == 32767 {
        return Err(io::Error::other("Oversized native string"));
    }
    Ok(std::ffi::OsString::from_wide(unsafe {
        std::slice::from_raw_parts(ptr, len)
    }))
}

impl Profile {
    pub(super) fn create() -> io::Result<Self> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("Cannot generate AppContainer identity"))?;
        let nonce = hex::encode(nonce);
        let name: Vec<u16> = format!("Loors.Sandbox.{nonce}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // The marker starts uncertain, including through profile creation.
        let mut lease = profile_lease::Lease::create(&nonce)?;
        let display: Vec<u16> = "Loors isolated process"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sid: PSID = null_mut();
        // No network or other optional capabilities are granted.
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                display.as_ptr(),
                display.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if hr < 0 {
            // No ownership of a pre-existing profile is assumed.
            let _ = lease.remove();
            return Err(io::Error::other(format!(
                "AppContainer profile creation failed (HRESULT {hr:#x})"
            )));
        }
        if sid.is_null() {
            if unsafe { DeleteAppContainerProfile(name.as_ptr()) } >= 0 {
                let _ = lease.remove();
            }
            return Err(io::Error::other("AppContainer profile returned no SID"));
        }
        if let Err(error) = lease.mark(true) {
            unsafe {
                FreeSid(sid);
            }
            if unsafe { DeleteAppContainerProfile(name.as_ptr()) } >= 0 {
                let _ = lease.remove();
            }
            return Err(error);
        }
        Ok(Self {
            name,
            sid,
            cleanup_safe: true,
            lease,
        })
    }

    // Use the OS-provisioned AppContainer data directory and inherited
    // access control instead of granting access to the real project.
    fn private_workspace(&self) -> io::Result<std::path::PathBuf> {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        let mut sid_text = null_mut();
        if unsafe { ConvertSidToStringSidW(self.sid, &mut sid_text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid = read_native_wide(sid_text);
        unsafe {
            LocalFree(sid_text.cast());
        }
        let sid: Vec<u16> = sid?.encode_wide().chain(Some(0)).collect();
        let mut raw_path = null_mut();
        let hr = unsafe { GetAppContainerFolderPath(sid.as_ptr(), &mut raw_path) };
        if hr < 0 || raw_path.is_null() {
            if !raw_path.is_null() {
                unsafe {
                    CoTaskMemFree(raw_path.cast());
                }
            }
            return Err(io::Error::other(
                "Cannot locate AppContainer data directory",
            ));
        }
        let path = read_native_wide(raw_path);
        unsafe {
            CoTaskMemFree(raw_path.cast());
        }
        let path = std::path::PathBuf::from(path?);
        let meta = std::fs::symlink_metadata(&path)?;
        if !path.is_absolute() || !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Invalid AppContainer data directory"));
        }
        // Fresh directory, no reuse, no ACL changes to external files.
        let workspace = path.join("loors-workspace");
        std::fs::create_dir(&workspace)?;
        Ok(workspace)
    }

    fn attributes<'a>(
        &'a self,
        stdio: &'a ChildStdio,
        job: &'a super::WindowsJob,
    ) -> io::Result<Attributes<'a>> {
        Attributes::new(Some(self), stdio, job)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // The eventual launcher must terminate and reap all contained
        // processes before dropping the profile.
        unsafe {
            FreeSid(self.sid);
            if !self.cleanup_safe {
                eprintln!("Loors: AppContainer profile retained because process termination was not verified");
            } else {
                // Persist verified inactivity before attempting deletion.
                // If deletion fails, startup can retry while holding the lease.
                let _ = self.lease.mark(true);
                let hr = DeleteAppContainerProfile(self.name.as_ptr());
                if hr >= 0 || hr as u32 == 0x80070490 {
                    let _ = self.lease.remove();
                } else {
                    eprintln!("Loors: AppContainer profile cleanup failed");
                }
            }
        }
    }
}

pub(super) struct Attributes<'a> {
    // Aligned allocation and boxed capabilities remain stable for the
    // entire lifetime of the native attribute list.
    storage: Vec<usize>,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _capabilities: Option<Box<SECURITY_CAPABILITIES>>,
    _profile: Option<&'a Profile>,
    _stdio: &'a ChildStdio,
    _job: &'a super::WindowsJob,
    handles: Box<[HANDLE; 3]>,
    jobs: Box<[HANDLE; 1]>,
}

impl<'a> Attributes<'a> {
    fn new(
        profile: Option<&'a Profile>,
        stdio: &'a ChildStdio,
        job: &'a super::WindowsJob,
    ) -> io::Result<Self> {
        let count = if profile.is_some() { 3 } else { 2 };
        let mut bytes = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
        }
        if bytes == 0 || bytes > 64 * 1024 {
            return Err(io::Error::other(
                "Invalid AppContainer attribute allocation size",
            ));
        }
        let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        let list: LPPROC_THREAD_ATTRIBUTE_LIST = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let capabilities = profile.map(|profile| {
            Box::new(SECURITY_CAPABILITIES {
                AppContainerSid: profile.sid,
                Capabilities: null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            })
        });
        let attributes = Self {
            storage,
            list,
            _capabilities: capabilities,
            _profile: profile,
            _stdio: stdio,
            _job: job,
            handles: Box::new(stdio.handles()),
            jobs: Box::new([job.0.as_raw_handle()]),
        };
        if let Some(capabilities) = &attributes._capabilities {
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    attributes.list,
                    0,
                    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                    (&**capabilities as *const SECURITY_CAPABILITIES).cast(),
                    std::mem::size_of::<SECURITY_CAPABILITIES>(),
                    null_mut(),
                    null(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let ok = unsafe {
            UpdateProcThreadAttribute(
                attributes.list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                attributes.handles.as_ptr().cast(),
                std::mem::size_of::<[HANDLE; 3]>(),
                null_mut(),
                null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // ProcThreadAttributeValue(13, FALSE, TRUE, FALSE) from the SDK:
        // JOB_LIST associates the process with the job during creation.
        // No fallback to a post-creation assignment on older systems.
        const PROC_THREAD_ATTRIBUTE_JOB_LIST: usize = 0x0002_000d;
        let ok = unsafe {
            UpdateProcThreadAttribute(
                attributes.list,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                attributes.jobs.as_ptr().cast(),
                std::mem::size_of::<[HANDLE; 1]>(),
                null_mut(),
                null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(attributes)
    }

    pub(super) fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.list);
        }
    }
}

// Call on a suspended child before permitting the primary thread to run.
fn verify_appcontainer_token(process: &OwnedHandle, profile: &Profile) -> io::Result<()> {
    let mut raw: HANDLE = null_mut();
    if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if raw.is_null() {
        return Err(io::Error::other("Missing process token"));
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut enabled = 0u32;
    let mut returned = 0u32;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIsAppContainer,
            (&mut enabled as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
            &mut returned,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if enabled != 1 || returned != std::mem::size_of::<u32>() as u32 {
        return Err(io::Error::other(
            "Process is not running under an AppContainer token",
        ));
    }
    let mut bytes = 0u32;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenAppContainerSid,
            null_mut(),
            0,
            &mut bytes,
        );
    }
    if bytes < std::mem::size_of::<TOKEN_APPCONTAINER_INFORMATION>() as u32 || bytes > 65536 {
        return Err(io::Error::other("Invalid AppContainer SID buffer size"));
    }
    let mut storage = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenAppContainerSid,
            storage.as_mut_ptr().cast(),
            bytes,
            &mut returned,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { &*storage.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
    if info.TokenAppContainer.is_null()
        || unsafe { EqualSid(info.TokenAppContainer, profile.sid) } == 0
    {
        return Err(io::Error::other("Unexpected AppContainer identity"));
    }
    Ok(())
}

// All pipe ends start non-inheritable. Mark the three child ends only
// at the launch boundary, never while preparing the pipes.
fn pipe_pair() -> io::Result<(OwnedHandle, OwnedHandle)> {
    use windows_sys::Win32::System::Pipes::CreatePipe;
    let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let read = unsafe { OwnedHandle::from_raw_handle(read) };
    let write = unsafe { OwnedHandle::from_raw_handle(write) };
    Ok((read, write))
}

struct ChildStdio {
    stdin: OwnedHandle,
    stdout: OwnedHandle,
    stderr: OwnedHandle,
}

impl ChildStdio {
    fn create() -> io::Result<(Self, CapturedStdio)> {
        let (stdin, stdin_writer) = pipe_pair()?;
        // No input: the child observes EOF immediately.
        drop(stdin_writer);
        Self::with_stdin(stdin)
    }

    fn with_stdin(stdin: OwnedHandle) -> io::Result<(Self, CapturedStdio)> {
        let (stdout_reader, stdout) = pipe_pair()?;
        let (stderr_reader, stderr) = pipe_pair()?;
        Ok((
            Self {
                stdin,
                stdout,
                stderr,
            },
            CapturedStdio {
                stdout: OutputPipe::new(stdout_reader),
                stderr: OutputPipe::new(stderr_reader),
            },
        ))
    }

    fn handles(&self) -> [HANDLE; 3] {
        [
            self.stdin.as_raw_handle(),
            self.stdout.as_raw_handle(),
            self.stderr.as_raw_handle(),
        ]
    }

    // Consume the child ends so they are closed even when marking or
    // CreateProcessW fails. Callers cannot retain an inheritable pipe.
    fn with_inheritance<T>(self, launch: impl FnOnce(&Self) -> io::Result<T>) -> io::Result<T> {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        // Serializes only this backend, not Rust std, WebView or other
        // libraries. A dedicated launcher is still required before
        // enabling this backend in a multithreaded production process.
        static LAUNCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LAUNCH_LOCK
            .lock()
            .map_err(|_| io::Error::other("AppContainer launch lock poisoned"))?;
        let child = self;
        let result = (|| {
            for handle in child.handles() {
                if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                    == 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
            launch(&child)
        })();
        // Close every child end before releasing the launch lock, on
        // both success and ordinary error. Parent ends stay private.
        drop(child);
        result
    }
}

const CAPTURE_LIMIT: usize = 64 * 1024;

struct OutputPipe {
    reader: std::fs::File,
    bytes: Vec<u8>,
    truncated: bool,
    closed: bool,
}

impl OutputPipe {
    fn new(handle: OwnedHandle) -> Self {
        Self {
            reader: std::fs::File::from(handle),
            bytes: Vec::new(),
            truncated: false,
            closed: false,
        }
    }

    // Only read bytes already available. One consumer owns each pipe,
    // so a hostile child cannot block us by withholding further output.
    fn drain_chunk(&mut self) -> io::Result<bool> {
        self.drain_with_limit(CAPTURE_LIMIT)
    }

    fn drain_with_limit(&mut self, limit: usize) -> io::Result<bool> {
        use std::io::Read;
        use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        if self.closed {
            return Ok(false);
        }
        let mut available = 0u32;
        if unsafe {
            PeekNamedPipe(
                self.reader.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(code) if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_NO_DATA as i32)
            {
                self.closed = true;
                return Ok(false);
            }
            return Err(error);
        }
        if available == 0 {
            return Ok(false);
        }
        let mut buffer = [0u8; 8192];
        let count = (available as usize).min(buffer.len());
        let count = self.reader.read(&mut buffer[..count])?;
        if count == 0 {
            self.closed = true;
            return Ok(false);
        }
        let keep = count.min(limit.saturating_sub(self.bytes.len()));
        self.bytes.extend_from_slice(&buffer[..keep]);
        self.truncated |= keep < count;
        Ok(true)
    }
}

struct CapturedStdio {
    stdout: OutputPipe,
    stderr: OutputPipe,
}

pub(super) struct CapturedOutput {
    pub(super) exit_code: u32,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
    pub(super) stdout_truncated: bool,
    pub(super) stderr_truncated: bool,
}

// The supervisor is trusted desktop code, not an AppContainer. It
// receives only fixed diagnostic arguments and the allowlisted environment.
const FIXED_BROKER_COMMAND_LINE: &str =
    r#"loors --appcontainer-broker "{\"version\":1,\"operation\":\"self_test\"}""#;

fn broker_environment() -> io::Result<Vec<u16>> {
    broker_environment_from(|key| std::env::var_os(key))
}

fn broker_environment_from(
    mut get: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // Windows environment blocks require case-insensitive sorted names.
    let mut block = Vec::new();
    for key in [
        "APPDATA",
        "LOCALAPPDATA",
        "LOORS_WINDOWS_JOB_CPU_PERCENT",
        "LOORS_WINDOWS_JOB_MEMORY_MIB",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "WINDIR",
    ] {
        if let Some(value) = get(key) {
            let value: Vec<u16> = value.encode_wide().collect();
            if value.contains(&0) {
                return Err(io::Error::other("Invalid broker environment"));
            }
            block.extend(key.encode_utf16());
            block.push(b'=' as u16);
            block.extend(value);
            block.push(0);
            if block.len() >= 32767 {
                return Err(io::Error::other("Oversized broker environment"));
            }
        }
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

// The diagnostic's transport never makes a desktop handle inheritable.
// The broker connects after startup, before executing the fixed test.
fn diagnostic_pipe_name(nonce: &str) -> io::Result<Vec<u16>> {
    if nonce.len() != 32
        || !nonce
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(io::Error::other("Invalid diagnostic pipe identity"));
    }
    Ok(format!(r"\\.\pipe\loors-diagnostic-{nonce}")
        .encode_utf16()
        .chain(Some(0))
        .collect())
}

#[link(name = "kernel32")]
extern "system" {
    fn GetNamedPipeClientProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
    fn GetNamedPipeServerProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
}

// Fixed-size binary request: magic, protocol version, operation, reserved.
// No serialized paths, command lines or caller-supplied executable names.
const REQUEST_BYTES: usize = 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrokerOperation {
    SelfTest,
    StagedReadTest,
    TransferReadTest,
    VerifySnapshot,
    ExecuteSnapshot,
    ExecuteAndPropose,
    ExecuteLifecycle,
}

impl BrokerOperation {
    fn frame(self) -> [u8; REQUEST_BYTES] {
        [
            b'L',
            b'O',
            b'O',
            b'R',
            1,
            match self {
                Self::SelfTest => 1,
                Self::StagedReadTest => 2,
                Self::TransferReadTest => 3,
                Self::VerifySnapshot => 4,
                Self::ExecuteSnapshot => 5,
                Self::ExecuteAndPropose => 6,
                Self::ExecuteLifecycle => 7,
            },
            0,
            0,
        ]
    }

    fn parse(frame: [u8; REQUEST_BYTES]) -> io::Result<Self> {
        match frame {
            [b'L', b'O', b'O', b'R', 1, 1, 0, 0] => Ok(Self::SelfTest),
            [b'L', b'O', b'O', b'R', 1, 2, 0, 0] => Ok(Self::StagedReadTest),
            [b'L', b'O', b'O', b'R', 1, 3, 0, 0] => Ok(Self::TransferReadTest),
            [b'L', b'O', b'O', b'R', 1, 4, 0, 0] => Ok(Self::VerifySnapshot),
            [b'L', b'O', b'O', b'R', 1, 5, 0, 0] => Ok(Self::ExecuteSnapshot),
            [b'L', b'O', b'O', b'R', 1, 6, 0, 0] => Ok(Self::ExecuteAndPropose),
            [b'L', b'O', b'O', b'R', 1, 7, 0, 0] => Ok(Self::ExecuteLifecycle),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unknown broker request",
            )),
        }
    }

    fn requires_manifest(self) -> bool {
        matches!(
            self,
            Self::TransferReadTest
                | Self::VerifySnapshot
                | Self::ExecuteSnapshot
                | Self::ExecuteAndPropose
                | Self::ExecuteLifecycle
        )
    }

    fn requires_script(self) -> bool {
        matches!(
            self,
            Self::ExecuteSnapshot | Self::ExecuteAndPropose | Self::ExecuteLifecycle
        )
    }

    fn run(self) -> io::Result<()> {
        match self {
            Self::SelfTest => super::windows_appcontainer_self_test(),
            Self::StagedReadTest => staged_read_test(),
            Self::TransferReadTest
            | Self::VerifySnapshot
            | Self::ExecuteSnapshot
            | Self::ExecuteAndPropose
            | Self::ExecuteLifecycle => Err(io::Error::other("Missing transferred manifest")),
        }
    }
}

fn staged_read_test() -> io::Result<()> {
    // The entire manifest is trusted, fixed data; no real user file is
    // read by the broker or made accessible to the isolated process.
    let files = [super::broker_workspace::ApprovedFile {
        relative: "fixture.txt",
        bytes: b"loors-staged-read-v1",
    }];
    staged_read_files(&files)
}

fn staged_read_files(files: &[super::broker_workspace::ApprovedFile<'_>]) -> io::Result<()> {
    let executable = native_powershell()?
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .ok_or_else(|| io::Error::other("Missing system directory"))?
        .join("cmd.exe");
    let child = ContainedProcess::launch_with_staged_files(
        &executable,
        "cmd.exe /d /c type fixture.txt",
        files,
    )?;
    let output = child.capture(std::time::Duration::from_secs(15))?;
    if output.exit_code != 0
        || output.stdout_truncated
        || output.stderr_truncated
        || output.stdout != b"loors-staged-read-v1"
        || !output.stderr.is_empty()
    {
        return Err(io::Error::other("Staged read diagnostic failed"));
    }
    Ok(())
}

// Broker-side verification only: no project content is executed.
fn verify_staged_snapshot(snapshot: &super::broker_workspace::ApprovedSnapshot) -> io::Result<()> {
    let files = snapshot.files();
    if files.is_empty() {
        return Err(io::Error::other("Empty approved snapshot"));
    }
    let profile = Profile::create()?;
    let root = profile.private_workspace()?;
    super::broker_workspace::stage(&root, &files)?;
    let names: Vec<_> = files.iter().map(|file| file.relative).collect();
    let reread = super::broker_workspace::read_verified_root(&root.canonicalize()?, &names)?;
    let actual = reread.files();
    if actual.len() != files.len()
        || actual
            .iter()
            .zip(&files)
            .any(|(a, b)| a.relative != b.relative || a.bytes != b.bytes)
    {
        return Err(io::Error::other("Private workspace verification failed"));
    }
    Ok(())
}

const MAX_SCRIPT_BYTES: usize = 8192;
const MAX_EXEC_REPLY: usize = 20 + 2 * CAPTURE_LIMIT;
const MAX_PROPOSAL_REPLY: usize = MAX_EXEC_REPLY + 4 + super::broker_workspace::MAX_WIRE_BYTES;
const MAX_LIFECYCLE_REPLY: usize =
    MAX_EXEC_REPLY + 4 + super::broker_workspace::MAX_LIFECYCLE_BYTES;

pub(super) fn isolated_script_line(script: &str) -> io::Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if script.trim().is_empty() || script.len() > MAX_SCRIPT_BYTES || script.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid isolated script",
        ));
    }
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    Ok(format!(
        "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
        STANDARD.encode(bytes)
    ))
}

fn execute_snapshot(
    snapshot: &super::broker_workspace::ApprovedSnapshot,
    script: &str,
) -> io::Result<CapturedOutput> {
    let files = snapshot.files();
    if files.is_empty() {
        return Err(io::Error::other("Empty execution snapshot"));
    }
    let line = isolated_script_line(script)?;
    // Never run the script in the trusted broker or a host shell.
    // ContainedProcess verifies the AppContainer token and job membership
    // before resuming the child and supplies an empty environment.
    ContainedProcess::launch_with_staged_files(&native_powershell()?, &line, &files)?
        .capture(std::time::Duration::from_secs(15))
}

fn encode_execution_reply(output: &CapturedOutput) -> io::Result<Vec<u8>> {
    if output.stdout.len() > CAPTURE_LIMIT || output.stderr.len() > CAPTURE_LIMIT {
        return Err(io::Error::other("Execution reply exceeds capture limit"));
    }
    let flags = u8::from(output.stdout_truncated) | (u8::from(output.stderr_truncated) << 1);
    let mut reply = vec![b'L', b'O', b'R', b'X', 1, flags, 0, 0];
    reply.extend_from_slice(&output.exit_code.to_le_bytes());
    reply.extend_from_slice(&(output.stdout.len() as u32).to_le_bytes());
    reply.extend_from_slice(&(output.stderr.len() as u32).to_le_bytes());
    reply.extend_from_slice(&output.stdout);
    reply.extend_from_slice(&output.stderr);
    Ok(reply)
}

fn execute_and_propose(
    snapshot: &super::broker_workspace::ApprovedSnapshot,
    script: &str,
) -> io::Result<Vec<u8>> {
    let files = snapshot.files();
    if files.is_empty() {
        return Err(io::Error::other("Empty execution snapshot"));
    }
    let line = isolated_script_line(script)?;
    let (output, proposals) =
        ContainedProcess::launch_with_staged_files(&native_powershell()?, &line, &files)?
            .capture_with_proposals(std::time::Duration::from_secs(15), snapshot)?;
    let changed: Vec<_> = proposals
        .iter()
        .map(|p| super::broker_workspace::ApprovedFile {
            relative: &p.relative,
            bytes: &p.replacement,
        })
        .collect();
    let wire = super::broker_workspace::encode_wire(&changed)?;
    let mut reply = encode_execution_reply(&output)?;
    reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
    reply.extend_from_slice(&wire);
    Ok(reply)
}

fn execute_lifecycle(
    snapshot: &super::broker_workspace::LifecycleSnapshot,
    script: &str,
) -> io::Result<Vec<u8>> {
    if snapshot.paths().is_empty() {
        return Err(io::Error::other("Empty lifecycle snapshot"));
    }
    let line = isolated_script_line(script)?;
    let (output, after) =
        ContainedProcess::launch_with_lifecycle(&native_powershell()?, &line, snapshot)?
            .capture_lifecycle_snapshot(std::time::Duration::from_secs(15), snapshot)?;
    let wire = after.encode()?;
    let mut reply = encode_execution_reply(&output)?;
    reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
    reply.extend_from_slice(&wire);
    Ok(reply)
}

enum BrokerReply {
    Lifecycle(
        super::AppContainerCommandResult,
        Vec<super::broker_workspace::LifecycleChange>,
    ),
    Diagnostic(bool),
    Execution(super::AppContainerCommandResult),
    Proposals(
        super::AppContainerCommandResult,
        Vec<super::broker_workspace::ProposedReplacement>,
    ),
}

// Proposal and lifecycle replies share one bounded execution frame
// followed by exactly one length-prefixed manifest. Validate the
// envelope once, before interpreting either manifest format.
fn decode_change_envelope(
    reply: &[u8],
    max_manifest: usize,
) -> io::Result<(super::AppContainerCommandResult, &[u8])> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid broker change response");
    let maximum = MAX_EXEC_REPLY
        .checked_add(4)
        .and_then(|n| n.checked_add(max_manifest))
        .ok_or_else(invalid)?;
    if reply.len() < 24 || reply.len() > maximum {
        return Err(invalid());
    }
    let out = u32::from_le_bytes(reply[12..16].try_into().map_err(|_| invalid())?) as usize;
    let err = u32::from_le_bytes(reply[16..20].try_into().map_err(|_| invalid())?) as usize;
    if out > CAPTURE_LIMIT || err > CAPTURE_LIMIT {
        return Err(invalid());
    }
    let end = 20 + out + err;
    if reply.len() < end + 4 {
        return Err(invalid());
    }
    let BrokerReply::Execution(output) =
        decode_broker_reply(BrokerOperation::ExecuteSnapshot, &reply[..end])?
    else {
        return Err(invalid());
    };
    if output.exit_code != 0 {
        return Err(invalid());
    }
    let length =
        u32::from_le_bytes(reply[end..end + 4].try_into().map_err(|_| invalid())?) as usize;
    if length == 0 || length > max_manifest || reply.len() - end - 4 != length {
        return Err(invalid());
    }
    Ok((output, &reply[end + 4..]))
}

fn decode_supervised_reply(
    operation: BrokerOperation,
    reply: &[u8],
    original: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
) -> io::Result<BrokerReply> {
    if operation != BrokerOperation::ExecuteAndPropose || reply == b"{\"version\":1,\"ok\":false}\n"
    {
        return decode_broker_reply(operation, reply);
    }
    let (output, manifest) =
        decode_change_envelope(reply, super::broker_workspace::MAX_WIRE_BYTES)?;
    let original = original
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing original manifest"))?;
    let proposals = super::broker_workspace::proposals_from_wire(original, manifest)?;
    Ok(BrokerReply::Proposals(output, proposals))
}

fn decode_lifecycle_reply(
    original: &super::broker_workspace::LifecycleSnapshot,
    reply: &[u8],
) -> io::Result<BrokerReply> {
    if reply == b"{\"version\":1,\"ok\":false}\n" {
        return Ok(BrokerReply::Diagnostic(false));
    }
    let (output, manifest) =
        decode_change_envelope(reply, super::broker_workspace::MAX_LIFECYCLE_BYTES)?;
    let after = super::broker_workspace::LifecycleSnapshot::decode(manifest)?;
    Ok(BrokerReply::Lifecycle(output, original.changes(after)?))
}

fn validate_broker_exit(code: u32, reply: Option<BrokerReply>) -> io::Result<BrokerReply> {
    match (code, reply) {
        (0, Some(reply @ BrokerReply::Diagnostic(true)))
        | (0, Some(reply @ BrokerReply::Execution(_)))
        | (0, Some(reply @ BrokerReply::Proposals(_, _)))
        | (0, Some(reply @ BrokerReply::Lifecycle(_, _))) => Ok(reply),
        (1, Some(BrokerReply::Diagnostic(false))) => {
            Err(io::Error::other("AppContainer broker operation failed"))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Broker exit status does not match reply",
        )),
    }
}

fn decode_broker_reply(operation: BrokerOperation, reply: &[u8]) -> io::Result<BrokerReply> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid broker response");
    if reply == b"{\"version\":1,\"ok\":false}\n" {
        return Ok(BrokerReply::Diagnostic(false));
    }
    if operation != BrokerOperation::ExecuteSnapshot {
        return if reply == b"{\"version\":1,\"ok\":true}\n" {
            Ok(BrokerReply::Diagnostic(true))
        } else {
            Err(invalid())
        };
    }
    if reply.len() < 20
        || reply.len() > MAX_EXEC_REPLY
        || &reply[..5] != b"LORX\x01"
        || reply[5] & !3 != 0
        || reply[6..8] != [0, 0]
    {
        return Err(invalid());
    }
    let code = u32::from_le_bytes(reply[8..12].try_into().map_err(|_| invalid())?);
    let out = u32::from_le_bytes(reply[12..16].try_into().map_err(|_| invalid())?) as usize;
    let err = u32::from_le_bytes(reply[16..20].try_into().map_err(|_| invalid())?) as usize;
    if out > CAPTURE_LIMIT || err > CAPTURE_LIMIT || 20 + out + err != reply.len() {
        return Err(invalid());
    }
    Ok(BrokerReply::Execution(super::AppContainerCommandResult {
        exit_code: code,
        stdout: reply[20..20 + out].to_vec(),
        stderr: reply[20 + out..].to_vec(),
        stdout_truncated: reply[5] & 1 != 0,
        stderr_truncated: reply[5] & 2 != 0,
    }))
}

pub(super) fn run_pipe_diagnostic(nonce: &str, parent_pid: u32) -> i32 {
    use std::io::{Read, Write};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
    let Ok(name) = diagnostic_pipe_name(nonce) else {
        return 2;
    };
    if parent_pid == 0 {
        return 2;
    }
    // GENERIC_READ | GENERIC_WRITE, SECURITY_SQOS_PRESENT |
    // SECURITY_IDENTIFICATION: the server cannot impersonate this client.
    let raw = unsafe {
        CreateFileW(
            name.as_ptr(),
            0xc0000000,
            0,
            null(),
            OPEN_EXISTING,
            0x00110000,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return 1;
    }
    let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut server_pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server_pid) } == 0
        || server_pid != parent_pid
    {
        return 1;
    }
    let mut pipe = std::fs::File::from(pipe);
    let mut request = [0u8; REQUEST_BYTES];
    if pipe.read_exact(&mut request).is_err() {
        return 2;
    }
    let Ok(operation) = BrokerOperation::parse(request) else {
        return 2;
    };
    let result: io::Result<Vec<u8>> = if operation == BrokerOperation::ExecuteLifecycle {
        (|| {
            let mut length = [0u8; 4];
            pipe.read_exact(&mut length)?;
            let length = u32::from_le_bytes(length) as usize;
            if length > super::broker_workspace::MAX_LIFECYCLE_BYTES {
                return Err(io::Error::other("Oversized lifecycle manifest"));
            }
            let mut manifest = vec![0u8; length];
            pipe.read_exact(&mut manifest)?;
            let snapshot = super::broker_workspace::LifecycleSnapshot::decode(&manifest)?;
            let mut size = [0u8; 4];
            pipe.read_exact(&mut size)?;
            let size = u32::from_le_bytes(size) as usize;
            if size == 0 || size > MAX_SCRIPT_BYTES {
                return Err(io::Error::other("Invalid script length"));
            }
            let mut script = vec![0u8; size];
            pipe.read_exact(&mut script)?;
            let script = std::str::from_utf8(&script)
                .map_err(|_| io::Error::other("Invalid script encoding"))?;
            execute_lifecycle(&snapshot, script)
        })()
    } else if operation.requires_manifest() {
        let mut length = [0u8; 4];
        if pipe.read_exact(&mut length).is_err() {
            return 2;
        }
        let length = u32::from_le_bytes(length) as usize;
        if length > super::broker_workspace::MAX_WIRE_BYTES {
            return 2;
        }
        let mut manifest = vec![0u8; length];
        if pipe.read_exact(&mut manifest).is_err() {
            return 2;
        }
        super::broker_workspace::decode_wire(&manifest).and_then(|snapshot| {
            if operation.requires_script() {
                let mut size = [0u8; 4];
                pipe.read_exact(&mut size)?;
                let size = u32::from_le_bytes(size) as usize;
                if size == 0 || size > MAX_SCRIPT_BYTES {
                    return Err(io::Error::other("Invalid execution script length"));
                }
                let mut script = vec![0u8; size];
                pipe.read_exact(&mut script)?;
                let script = std::str::from_utf8(&script)
                    .map_err(|_| io::Error::other("Invalid execution script encoding"))?;
                return if operation == BrokerOperation::ExecuteAndPropose {
                    execute_and_propose(&snapshot, script)
                } else {
                    execute_snapshot(&snapshot, script)
                        .and_then(|output| encode_execution_reply(&output))
                };
            }
            if operation == BrokerOperation::VerifySnapshot {
                return verify_staged_snapshot(&snapshot)
                    .map(|_| b"{\"version\":1,\"ok\":true}\n".to_vec());
            }
            // The original transport test remains fixture-only.
            let files = snapshot.files();
            if files.len() != 1
                || files[0].relative != "fixture.txt"
                || files[0].bytes != b"loors-staged-read-v1"
            {
                return Err(io::Error::other("Unexpected transfer test fixture"));
            }
            staged_read_files(&files).map(|_| b"{\"version\":1,\"ok\":true}\n".to_vec())
        })
    } else {
        operation
            .run()
            .map(|_| b"{\"version\":1,\"ok\":true}\n".to_vec())
    };
    let (status, response) = match result {
        Ok(response) => (0, response),
        Err(_) => (1, b"{\"version\":1,\"ok\":false}\n".to_vec()),
    };
    // Length-prefix all responses, including diagnostics; binary stdout
    // and stderr may contain newlines, NULs or arbitrary byte values.
    if pipe
        .write_all(&(response.len() as u32).to_le_bytes())
        .and_then(|_| pipe.write_all(&response))
        .is_err()
    {
        return 1;
    }
    // Keep the connection alive until the supervisor has verified our PID
    // and consumed the frame. The supervisor's job enforces its deadline.
    let mut ack = [0u8; 1];
    if pipe.read_exact(&mut ack).is_err() || ack != [0x06] {
        return 1;
    }
    status
}

fn launch_pipe_broker(nonce: &str) -> io::Result<(super::WindowsJob, OwnedHandle, OwnedHandle)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
        STARTUPINFOEXW,
    };
    let name = diagnostic_pipe_name(nonce)?;
    let raw = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            65536,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("Missing executable directory"))?;
    if !executable.is_absolute() || !executable.is_file() || !directory.is_dir() {
        return Err(io::Error::other("Invalid broker executable"));
    }
    let app: Vec<u16> = executable
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let cwd: Vec<u16> = directory.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut line: Vec<u16> = format!(
        "loors --appcontainer-broker-pipe {nonce} {}",
        std::process::id()
    )
    .encode_utf16()
    .chain(Some(0))
    .collect();
    let environment = broker_environment()?;
    let job = super::WindowsJob::new_broker_supervisor()?;
    // No handle-list attribute at all. The only process attribute is
    // JOB_LIST; bInheritHandles is false for the bootstrap.
    struct JobAttribute {
        _storage: Vec<usize>,
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
    }
    impl Drop for JobAttribute {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.list);
            }
        }
    }
    let mut bytes = 0usize;
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
    }
    if bytes == 0 || bytes > 64 * 1024 {
        return Err(io::Error::other("Invalid broker attribute size"));
    }
    let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let attrs = JobAttribute {
        _storage: storage,
        list,
    };
    let jobs = [job.0.as_raw_handle()];
    if unsafe {
        UpdateProcThreadAttribute(
            attrs.list,
            0,
            0x0002_000d,
            jobs.as_ptr().cast(),
            std::mem::size_of_val(&jobs),
            null_mut(),
            null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attrs.list;
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe {
        CreateProcessW(
            app.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED
                | CREATE_NO_WINDOW
                | CREATE_UNICODE_ENVIRONMENT
                | EXTENDED_STARTUPINFO_PRESENT,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
    let mut member = 0;
    if unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) } == 0
        || member == 0
        || unsafe { ResumeThread(thread.as_raw_handle()) } != 1
    {
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
        return Err(io::Error::other("Unverified diagnostic broker launch"));
    }
    Ok((job, process, pipe))
}

fn launch_job_process(
    executable: &std::path::Path,
    directory: &std::path::Path,
    command: Vec<u16>,
    environment: Vec<u16>,
    job: super::WindowsJob,
) -> io::Result<(super::WindowsJob, OwnedHandle, CapturedStdio)> {
    let (stdio, capture) = ChildStdio::create()?;
    launch_job_process_with_stdio(
        executable,
        directory,
        command,
        environment,
        job,
        stdio,
        capture,
    )
}

fn launch_job_process_with_stdio(
    executable: &std::path::Path,
    directory: &std::path::Path,
    mut command: Vec<u16>,
    environment: Vec<u16>,
    job: super::WindowsJob,
    child_stdio: ChildStdio,
    capture: CapturedStdio,
) -> io::Result<(super::WindowsJob, OwnedHandle, CapturedStdio)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };
    if !executable.is_absolute()
        || !executable.is_file()
        || !directory.is_absolute()
        || !directory.is_dir()
        || command.len() > 32767
        || command.last() != Some(&0)
        || command[..command.len().saturating_sub(1)].contains(&0)
    {
        return Err(io::Error::other("Invalid native job launch"));
    }
    fn wide(value: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
        let mut result: Vec<u16> = value.encode_wide().collect();
        if result.contains(&0) || result.len() >= 32767 {
            return Err(io::Error::other("Invalid broker launch string"));
        }
        result.push(0);
        Ok(result)
    }
    let app = wide(executable.as_os_str())?;
    let cwd = wide(directory.as_os_str())?;
    let (process, thread) = child_stdio.with_inheritance(|stdio| {
        let attrs = Attributes::new(None, stdio, &job)?;
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attrs.as_ptr();
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdio.stdin.as_raw_handle();
        startup.StartupInfo.hStdOutput = stdio.stdout.as_raw_handle();
        startup.StartupInfo.hStdError = stdio.stderr.as_raw_handle();
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            CreateProcessW(
                app.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED
                    | CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        })
    })?;
    let mut member = 0;
    let verified =
        unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) };
    if verified == 0 || member == 0 {
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
        return Err(io::Error::other("Process missing verified job membership"));
    }
    if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
        return Err(io::Error::other(
            "Unexpected native process suspension state",
        ));
    }
    Ok((job, process, capture))
}

pub(super) async fn supervise_fixed_broker(
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    supervise_broker_operation(BrokerOperation::SelfTest, None, None, cancelled)
        .await
        .map(|_| ())
}

#[allow(dead_code)]
pub(super) async fn supervise_staged_read(
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    supervise_broker_operation(BrokerOperation::StagedReadTest, None, None, cancelled)
        .await
        .map(|_| ())
}

#[allow(dead_code)]
pub(super) async fn supervise_transfer_read(
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    let files = [super::broker_workspace::ApprovedFile {
        relative: "fixture.txt",
        bytes: b"loors-staged-read-v1",
    }];
    supervise_broker_operation(
        BrokerOperation::TransferReadTest,
        Some(&files),
        None,
        cancelled,
    )
    .await
    .map(|_| ())
}

pub(super) async fn supervise_approved_snapshot(
    snapshot: &super::broker_workspace::ApprovedSnapshot,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    let files = snapshot.files();
    supervise_broker_operation(
        BrokerOperation::VerifySnapshot,
        Some(&files),
        None,
        cancelled,
    )
    .await
    .map(|_| ())
}

pub(super) async fn supervise_snapshot_execution(
    snapshot: &super::broker_workspace::ApprovedSnapshot,
    script: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<super::AppContainerCommandResult> {
    let files = snapshot.files();
    match supervise_broker_operation(
        BrokerOperation::ExecuteSnapshot,
        Some(&files),
        Some(script),
        cancelled,
    )
    .await?
    {
        BrokerReply::Execution(output) => Ok(output),
        _ => Err(io::Error::other("Missing isolated execution result")),
    }
}

pub(super) async fn supervise_snapshot_proposals(
    snapshot: &super::broker_workspace::ApprovedSnapshot,
    script: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<(
    super::AppContainerCommandResult,
    Vec<super::broker_workspace::ProposedReplacement>,
)> {
    let files = snapshot.files();
    match supervise_broker_operation(
        BrokerOperation::ExecuteAndPropose,
        Some(&files),
        Some(script),
        cancelled,
    )
    .await?
    {
        BrokerReply::Proposals(output, proposals) => Ok((output, proposals)),
        _ => Err(io::Error::other("Missing isolated proposals")),
    }
}

fn broker_request(
    operation: BrokerOperation,
    files: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
) -> io::Result<Vec<u8>> {
    broker_request_with_script(operation, files, None)
}

fn broker_request_with_script(
    operation: BrokerOperation,
    files: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
    script: Option<&str>,
) -> io::Result<Vec<u8>> {
    if operation == BrokerOperation::ExecuteLifecycle {
        return Err(io::Error::other(
            "Lifecycle requires its own manifest format",
        ));
    }
    if operation.requires_script() != script.is_some() {
        return Err(io::Error::other("Script does not match broker operation"));
    }
    if let Some(script) = script {
        isolated_script_line(script)?;
    }
    if operation.requires_manifest() != files.is_some() {
        return Err(io::Error::other("Broker manifest does not match operation"));
    }
    let mut request = operation.frame().to_vec();
    if let Some(files) = files {
        if files.is_empty() {
            return Err(io::Error::other("Empty broker manifest"));
        }
        let manifest = super::broker_workspace::encode_wire(files)?;
        request.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
        request.extend_from_slice(&manifest);
    }
    if let Some(script) = script {
        request.extend_from_slice(&(script.len() as u32).to_le_bytes());
        request.extend_from_slice(script.as_bytes());
    }
    Ok(request)
}

fn lifecycle_request(
    snapshot: &super::broker_workspace::LifecycleSnapshot,
    script: &str,
) -> io::Result<Vec<u8>> {
    isolated_script_line(script)?;
    if snapshot.paths().is_empty() {
        return Err(io::Error::other("Empty lifecycle manifest"));
    }
    let manifest = snapshot.encode()?;
    let mut request = BrokerOperation::ExecuteLifecycle.frame().to_vec();
    request.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
    request.extend_from_slice(&manifest);
    request.extend_from_slice(&(script.len() as u32).to_le_bytes());
    request.extend_from_slice(script.as_bytes());
    Ok(request)
}

pub(super) async fn supervise_lifecycle(
    snapshot: &super::broker_workspace::LifecycleSnapshot,
    script: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<(
    super::AppContainerCommandResult,
    Vec<super::broker_workspace::LifecycleChange>,
)> {
    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    let request = lifecycle_request(snapshot, script)?;
    match supervise_broker_request(request, MAX_LIFECYCLE_REPLY, cancelled, |reply| {
        decode_lifecycle_reply(snapshot, reply)
    })
    .await?
    {
        BrokerReply::Lifecycle(output, changes) => Ok((output, changes)),
        _ => Err(io::Error::other("Missing lifecycle result")),
    }
}

async fn supervise_broker_operation(
    operation: BrokerOperation,
    files: Option<&[super::broker_workspace::ApprovedFile<'_>]>,
    script: Option<&str>,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<BrokerReply> {
    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    let max_response = match operation {
        BrokerOperation::ExecuteSnapshot => MAX_EXEC_REPLY,
        BrokerOperation::ExecuteAndPropose => MAX_PROPOSAL_REPLY,
        _ => 256,
    };
    let request = broker_request_with_script(operation, files, script)?;
    supervise_broker_request(request, max_response, cancelled, |reply| {
        decode_supervised_reply(operation, reply, files)
    })
    .await
}

async fn supervise_broker_request(
    request: Vec<u8>,
    max_response: usize,
    cancelled: &std::sync::atomic::AtomicBool,
    decode: impl Fn(&[u8]) -> io::Result<BrokerReply>,
) -> io::Result<BrokerReply> {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING};
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, PeekNamedPipe};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessId};
    let start = Instant::now();
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    // The request is already validated and serialized.
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| io::Error::other("Cannot generate diagnostic pipe identity"))?;
    let (job, process, pipe) = launch_pipe_broker(&hex::encode(nonce))?;
    let expected_pid = unsafe { GetProcessId(process.as_raw_handle()) };
    if expected_pid == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut request_offset = 0usize;
    let mut connected = false;
    let mut acknowledged = false;
    let mut response = Vec::new();
    let mut decoded = None;
    // Both the pipe and job are non-inheritable. The broker owns its
    // independent client connection, not a handle inherited at launch.
    let result = loop {
        if cancelled.load(Ordering::Acquire) {
            break Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer broker cancelled",
            ));
        }
        if start.elapsed() >= Duration::from_secs(30) {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "AppContainer broker timed out",
            ));
        }
        if !connected {
            let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
            if ok == 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(code) if code == ERROR_PIPE_LISTENING as i32 => {
                        if process_has_exited(&process, 0) {
                            break Err(io::Error::other("Broker exited before connecting"));
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        continue;
                    }
                    Some(code) if code == ERROR_PIPE_CONNECTED as i32 => (),
                    _ => break Err(error),
                }
            }
            let mut peer = 0;
            if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut peer) } == 0
                || peer != expected_pid
            {
                break Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Unverified diagnostic pipe peer",
                ));
            }
            connected = true;
        }
        if request_offset < request.len() {
            let end = (request_offset + 16384).min(request.len());
            let mut written = 0u32;
            if unsafe {
                WriteFile(
                    pipe.as_raw_handle(),
                    request[request_offset..end].as_ptr(),
                    (end - request_offset) as u32,
                    &mut written,
                    null_mut(),
                )
            } == 0
                || written as usize > end - request_offset
            {
                break Err(io::Error::other("Broker request write failed"));
            }
            request_offset += written as usize;
            if process_has_exited(&process, 0) {
                break Err(io::Error::other("Broker exited during request transfer"));
            }
            if written == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            } else {
                tokio::task::yield_now().await;
            }
            continue;
        }
        let mut receiving_progress = false;
        if !acknowledged {
            let mut available = 0u32;
            if unsafe {
                PeekNamedPipe(
                    pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                break Err(io::Error::last_os_error());
            }
            if available as usize > (max_response + 4).saturating_sub(response.len()) {
                break Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Oversized broker frame",
                ));
            }
            if available != 0 {
                let mut buffer = [0u8; 8192];
                let wanted = available.min(buffer.len() as u32);
                let mut read = 0u32;
                if unsafe {
                    ReadFile(
                        pipe.as_raw_handle(),
                        buffer.as_mut_ptr(),
                        wanted,
                        &mut read,
                        null_mut(),
                    )
                } == 0
                {
                    break Err(io::Error::last_os_error());
                }
                if read == 0 || read > wanted {
                    break Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid broker pipe read",
                    ));
                }
                response.extend_from_slice(&buffer[..read as usize]);
                receiving_progress = true;
            }
            let complete = if response.len() >= 4 {
                let length = u32::from_le_bytes(response[..4].try_into().unwrap()) as usize;
                if length == 0 || length > max_response || response.len() > length + 4 {
                    break Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid broker frame length",
                    ));
                }
                response.len() == length + 4
            } else {
                false
            };
            if complete {
                decoded = match decode(&response[4..]) {
                    Ok(reply) => Some(reply),
                    Err(error) => break Err(error),
                };
                let mut written = 0u32;
                if unsafe {
                    WriteFile(
                        pipe.as_raw_handle(),
                        [0x06u8].as_ptr(),
                        1,
                        &mut written,
                        null_mut(),
                    )
                } == 0
                    || written != 1
                {
                    break Err(io::Error::other("Diagnostic acknowledgement failed"));
                }
                acknowledged = true;
            }
        }
        if process_has_exited(&process, 0) {
            if !acknowledged {
                break Err(io::Error::other("Broker exited without verified response"));
            }
            let mut code = 0u32;
            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                break Err(io::Error::last_os_error());
            }
            break validate_broker_exit(code, decoded.take());
        }
        if receiving_progress {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    // A successful primary exit is not proof that its descendants
    // are gone. Keep the outer job open while querying termination.
    // On cancellation of this future, kill-on-close remains the fallback.
    drop(pipe);
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    unsafe {
        TerminateJobObject(job.0.as_raw_handle(), 1);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let drained = loop {
        match job_is_empty(&job) {
            Ok(true) if process_has_exited(&process, 0) => break true,
            Ok(_) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(25)).await
            }
            _ => break false,
        }
    };
    drop(job);
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    if !drained {
        return Err(io::Error::other(
            "AppContainer broker job termination could not be verified",
        ));
    }
    result
}

// Only the shell_command builder (which explicitly clears the inherited
// environment) may use this adapter. Generic Command does not expose
// whether env_clear or raw_arg was used, so do not generalize it.
fn shell_launch_spec(
    command: &tokio::process::Command,
) -> io::Result<(std::path::PathBuf, Vec<u16>, Vec<u16>)> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::os::windows::ffi::OsStrExt;
    let spec = command.as_std();
    let args: Vec<_> = spec.get_args().collect();
    if spec.get_program() != std::ffi::OsStr::new("powershell")
        || args.len() != 4
        || args[0] != std::ffi::OsStr::new("-NoProfile")
        || args[1] != std::ffi::OsStr::new("-NonInteractive")
        || args[2] != std::ffi::OsStr::new("-Command")
    {
        return Err(io::Error::other("Unexpected host shell specification"));
    }
    let directory = spec
        .get_current_dir()
        .ok_or_else(|| io::Error::other("Missing shell workspace"))?
        .to_path_buf();
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(io::Error::other("Invalid shell workspace"));
    }
    let script: Vec<u16> = args[3].encode_wide().collect();
    if script.contains(&0) || script.len() > 12000 {
        return Err(io::Error::other("Invalid or oversized shell script"));
    }
    // EncodedCommand preserves quotes and newlines without introducing
    // command-line argument ambiguity. It is encoding, not encryption.
    let bytes: Vec<u8> = script.into_iter().flat_map(u16::to_le_bytes).collect();
    let line: Vec<u16> = format!(
        "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
        STANDARD.encode(bytes)
    )
    .encode_utf16()
    .chain(Some(0))
    .collect();
    if line.len() > 32767 {
        return Err(io::Error::other(
            "Encoded shell command exceeds Windows command-line limit",
        ));
    }

    Ok((directory, line, explicit_environment(spec)?))
}

fn explicit_environment(spec: &std::process::Command) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut entries: Vec<_> = spec
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key, value)))
        .collect();
    entries.sort_by_key(|(key, _)| key.to_string_lossy().to_ascii_uppercase());
    let mut environment = Vec::new();
    for (key, value) in entries {
        let key: Vec<u16> = key.encode_wide().collect();
        let value: Vec<u16> = value.encode_wide().collect();
        if key.is_empty() || key.contains(&0) || key.contains(&(b'=' as u16)) || value.contains(&0)
        {
            return Err(io::Error::other("Invalid shell environment"));
        }
        environment.extend(key);
        environment.push(b'=' as u16);
        environment.extend(value);
        environment.push(0);
        if environment.len() >= 32767 {
            return Err(io::Error::other("Oversized shell environment"));
        }
    }
    if environment.is_empty() {
        environment.push(0);
    }
    environment.push(0);
    Ok(environment)
}

fn native_powershell() -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(
        std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]))
            .join(r"WindowsPowerShell\v1.0\powershell.exe"),
    )
}

// Encode an ordinary executable's argv according to Windows CRT
// quoting, not shell grammar. Always quote, including empty arguments.
fn append_quoted_arg(line: &mut Vec<u16>, arg: &std::ffi::OsStr) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    const SLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    line.push(QUOTE);
    let mut slashes = 0usize;
    for ch in arg.encode_wide() {
        if ch == 0 {
            return Err(io::Error::other("NUL in native tool argument"));
        }
        if ch == SLASH {
            slashes += 1;
        } else {
            let count = if ch == QUOTE {
                slashes * 2 + 1
            } else {
                slashes
            };
            line.extend(std::iter::repeat_n(SLASH, count));
            line.push(ch);
            slashes = 0;
        }
        if line.len() + slashes > 32765 {
            return Err(io::Error::other("Native tool argument too long"));
        }
    }
    line.extend(std::iter::repeat_n(SLASH, slashes * 2));
    line.push(QUOTE);
    if line.len() > 32766 {
        return Err(io::Error::other("Native tool command too long"));
    }
    Ok(())
}

fn known_tool_spec(
    command: &tokio::process::Command,
) -> io::Result<(std::path::PathBuf, std::path::PathBuf, Vec<u16>, Vec<u16>)> {
    let spec = command.as_std();
    let executable = match spec.get_program().to_str() {
        Some("psql") => "psql.exe",
        Some("python") => "python.exe",
        Some("docker") => "docker.exe",
        Some("git") => "git.exe",
        Some("llvm-objdump") => "llvm-objdump.exe",
        Some("objdump") => "objdump.exe",
        Some("dumpbin") => "dumpbin.exe",
        _ => return Err(io::Error::other("Unsupported native tool")),
    };
    // Search only explicit absolute PATH entries; never the current
    // project, relative PATH entries, or executable script extensions.
    let path = spec
        .get_envs()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
        .and_then(|(_, value)| value)
        .ok_or_else(|| io::Error::other("Tool PATH unavailable"))?;
    let executable = std::env::split_paths(path)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(executable))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Native tool executable not found on absolute PATH",
            )
        })?;
    let directory = match spec.get_current_dir() {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let mut line = Vec::new();
    append_quoted_arg(&mut line, executable.as_os_str())?;
    for arg in spec.get_args() {
        line.push(b' ' as u16);
        append_quoted_arg(&mut line, arg)?;
    }
    line.push(0);
    Ok((executable, directory, line, explicit_environment(spec)?))
}

pub(super) async fn known_tool_output(
    command: &tokio::process::Command,
    seconds: u64,
    input: Option<&[u8]>,
) -> io::Result<std::process::Output> {
    let (executable, directory, line, environment) = known_tool_spec(command)?;
    native_input_output(
        &executable,
        &directory,
        line,
        environment,
        seconds,
        1_048_576,
        input,
    )
    .await
}

// Child reads a blocking byte pipe. The parent writes with PIPE_NOWAIT
// in small chunks, so no outstanding overlapped write can be lost when
// signalling EOF, and cancellation needs no blocked writer thread.
fn input_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_NOWAIT,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| io::Error::other("Cannot generate stdin pipe identity"))?;
    let name = format!(r"\\.\pipe\loors-stdin-{}", hex::encode(nonce));
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            65536,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let reader = unsafe { OwnedHandle::from_raw_handle(raw) };
    // GENERIC_WRITE, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION.
    // The child's server handle must not be able to impersonate us.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0x40000000,
            0,
            null(),
            OPEN_EXISTING,
            0x00110000,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let writer = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mode = PIPE_NOWAIT;
    if unsafe { SetNamedPipeHandleState(writer.as_raw_handle(), &mode, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // The client is already connected. ConnectNamedPipe therefore
    // returns ERROR_PIPE_CONNECTED rather than waiting for a peer.
    if unsafe { ConnectNamedPipe(reader.as_raw_handle(), null_mut()) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
            return Err(error);
        }
    }
    Ok((reader, writer))
}

async fn native_input_output(
    executable: &std::path::Path,
    directory: &std::path::Path,
    line: Vec<u16>,
    environment: Vec<u16>,
    seconds: u64,
    limit: usize,
    input: Option<&[u8]>,
) -> io::Result<std::process::Output> {
    if input.is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Command input exceeds 4 MiB",
        ));
    }
    let (stdio, capture, writer) = if input.is_some() {
        let (reader, writer) = input_pipe()?;
        let (stdio, capture) = ChildStdio::with_stdin(reader)?;
        (stdio, capture, Some(writer))
    } else {
        let (stdio, capture) = ChildStdio::create()?;
        (stdio, capture, None)
    };
    let (job, process, capture) = launch_job_process_with_stdio(
        executable,
        directory,
        line,
        environment,
        super::WindowsJob::new()?,
        stdio,
        capture,
    )?;
    let send = async move {
        if let (Some(writer), Some(bytes)) = (writer, input) {
            use windows_sys::Win32::Storage::FileSystem::WriteFile;
            let mut offset = 0usize;
            while offset < bytes.len() {
                let end = (offset + 8192).min(bytes.len());
                let mut written = 0u32;
                let ok = unsafe {
                    WriteFile(
                        writer.as_raw_handle(),
                        bytes[offset..end].as_ptr(),
                        (end - offset) as u32,
                        &mut written,
                        null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                if written as usize > end - offset {
                    return Err(io::Error::other("Invalid stdin write count"));
                }
                offset += written as usize;
                if written == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                } else {
                    tokio::task::yield_now().await;
                }
            }
            // Every byte has been accepted by the kernel pipe buffer.
            // Closing the writer signals EOF without a blocking flush.
            drop(writer);
        }
        Ok::<(), io::Error>(())
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
        tokio::try_join!(collect_job_output(process, capture, seconds, limit), send)
    })
    .await;
    // The job remains owned during both I/O operations and is killed on
    // every return, timeout or dropped future.
    drop(job);
    let (output, ()) =
        result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Command timed out"))??;
    Ok(output)
}

pub(super) async fn host_shell_output(
    command: &tokio::process::Command,
    seconds: u64,
    limit: usize,
) -> io::Result<std::process::Output> {
    host_shell_output_with_input(command, seconds, limit, None).await
}

pub(super) async fn host_shell_output_with_input(
    command: &tokio::process::Command,
    seconds: u64,
    limit: usize,
    input: Option<&[u8]>,
) -> io::Result<std::process::Output> {
    let (directory, line, environment) = shell_launch_spec(command)?;
    native_input_output(
        &native_powershell()?,
        &directory,
        line,
        environment,
        seconds,
        limit,
        input,
    )
    .await
}

async fn collect_job_output(
    process: OwnedHandle,
    mut capture: CapturedStdio,
    seconds: u64,
    limit: usize,
) -> io::Result<std::process::Output> {
    use std::os::windows::process::ExitStatusExt;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    let start = Instant::now();
    let limit = limit.clamp(1, 1_048_576);
    let result = loop {
        if start.elapsed() >= Duration::from_secs(seconds) {
            break Err(io::Error::new(io::ErrorKind::TimedOut, "Command timed out"));
        }
        if let Err(error) = capture
            .stdout
            .drain_with_limit(limit)
            .and_then(|_| capture.stderr.drain_with_limit(limit))
        {
            break Err(error);
        }
        if process_has_exited(&process, 0) && capture.stdout.closed && capture.stderr.closed {
            let mut code = 0u32;
            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                break Err(io::Error::last_os_error());
            }
            let output = |pipe: OutputPipe| {
                let mut text = String::from_utf8_lossy(&pipe.bytes).into_owned();
                if pipe.truncated {
                    text.push_str("\n... [truncado]");
                }
                text.into_bytes()
            };
            break Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(code),
                stdout: output(capture.stdout),
                stderr: output(capture.stderr),
            });
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    result
}

// Streaming shell uses the same atomic creation path as bounded
// commands. The job handle is owned by this object until cancellation.
pub(crate) struct NativeBackgroundShell {
    _job: super::WindowsJob,
    process: OwnedHandle,
    capture: CapturedStdio,
}

impl NativeBackgroundShell {
    pub(crate) fn start(command: &tokio::process::Command) -> io::Result<Self> {
        let (directory, line, environment) = shell_launch_spec(command)?;
        let (job, process, capture) = launch_job_process(
            &native_powershell()?,
            &directory,
            line,
            environment,
            super::WindowsJob::new()?,
        )?;
        Ok(Self {
            _job: job,
            process,
            capture,
        })
    }

    pub(crate) fn id(&self) -> u32 {
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(self.process.as_raw_handle()) }
    }

    #[cfg(test)]
    pub(crate) fn contains_process(&self, process: HANDLE) -> bool {
        let mut member = 0;
        (unsafe {
            windows_sys::Win32::System::JobObjects::IsProcessInJob(
                process,
                self._job.0.as_raw_handle(),
                &mut member,
            )
        }) != 0
            && member != 0
    }

    pub(crate) fn poll(&mut self) -> io::Result<(Vec<u8>, Vec<u8>, Option<i32>)> {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        // Each poll consumes at most one chunk from each stream. The
        // caller owns the bounded line ring, not an accumulating buffer.
        self.capture.stdout.drain_chunk()?;
        self.capture.stderr.drain_chunk()?;
        let stdout = std::mem::take(&mut self.capture.stdout.bytes);
        let stderr = std::mem::take(&mut self.capture.stderr.bytes);
        let status = match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => None,
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Some(code as i32)
            }
            _ => return Err(io::Error::last_os_error()),
        };
        // Keep draining buffered data after primary exit, but do not
        // wait for descendants to close inherited output pipes.
        let status = if stdout.is_empty() && stderr.is_empty() {
            status
        } else {
            None
        };
        Ok((stdout, stderr, status))
    }
}

// No inherited environment or project access. This backend remains
// deliberately disconnected from agent commands. Other concurrent
// launch paths must not inherit these temporary child pipe ends.
pub(super) struct ContainedProcess {
    job: Option<super::WindowsJob>,
    process: OwnedHandle,
    // Drop the pinned directory before Profile removes its workspace.
    pinned_workspace: Option<std::fs::File>,
    _profile: Profile,
    workspace: Option<std::path::PathBuf>,
    stdio: CapturedStdio,
}

impl ContainedProcess {
    pub(super) fn launch(
        executable: &std::path::Path,
        command_line: &str,
        directory: &std::path::Path,
    ) -> io::Result<Self> {
        Self::launch_with_profile(
            Profile::create()?,
            executable,
            command_line,
            directory,
            None,
        )
    }

    pub(super) fn launch_in_private_workspace(
        executable: &std::path::Path,
        command_line: &str,
    ) -> io::Result<Self> {
        Self::launch_with_staged_files(executable, command_line, &[])
    }

    // No real project ACL changes. Failure to stage any approved input
    // aborts the launch and lets Profile clean up the private directory.
    pub(super) fn launch_with_staged_files(
        executable: &std::path::Path,
        command_line: &str,
        files: &[super::broker_workspace::ApprovedFile<'_>],
    ) -> io::Result<Self> {
        let profile = Profile::create()?;
        let workspace = profile.private_workspace()?;
        super::broker_workspace::stage(&workspace, files)?;
        // Record the resolved root before untrusted code can run.
        let verified_root = workspace.canonicalize()?;
        Self::launch_with_profile(
            profile,
            executable,
            command_line,
            &workspace,
            Some(verified_root),
        )
    }

    // Lifecycle-aware native execution remains internal until the
    // new operation has its own supervisor and recovery workflow.
    pub(super) fn launch_with_lifecycle(
        executable: &std::path::Path,
        command_line: &str,
        snapshot: &super::broker_workspace::LifecycleSnapshot,
    ) -> io::Result<Self> {
        let profile = Profile::create()?;
        let workspace = profile.private_workspace()?;
        super::broker_workspace::stage_lifecycle(&workspace, snapshot)?;
        let verified_root = workspace.canonicalize()?;
        Self::launch_with_profile(
            profile,
            executable,
            command_line,
            &workspace,
            Some(verified_root),
        )
    }

    pub(super) fn workspace(&self) -> Option<&std::path::Path> {
        self.workspace.as_deref()
    }

    fn launch_with_profile(
        mut profile: Profile,
        executable: &std::path::Path,
        command_line: &str,
        directory: &std::path::Path,
        workspace: Option<std::path::PathBuf>,
    ) -> io::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::{
            CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        };
        fn wide(value: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
            let mut result: Vec<u16> = value.encode_wide().collect();
            if result.contains(&0) || result.len() >= 32767 {
                return Err(io::Error::other("Invalid process launch string"));
            }
            result.push(0);
            Ok(result)
        }
        if !executable.is_absolute()
            || !directory.is_absolute()
            || !executable.is_file()
            || !directory.is_dir()
        {
            return Err(io::Error::other(
                "Expected absolute executable and working directory",
            ));
        }
        let app = wide(executable.as_os_str())?;
        let cwd = wide(directory.as_os_str())?;
        let mut line = wide(std::ffi::OsStr::new(command_line))?;
        let pinned_workspace = workspace
            .as_deref()
            .map(super::broker_workspace::open_native_directory)
            .transpose()?;
        let job = super::WindowsJob::new()?;
        let (child_stdio, stdio) = ChildStdio::create()?;
        // Persist uncertainty BEFORE creation. Even with atomic job
        // membership, a crash is not proof that termination has finished.
        profile.lease.mark(false)?;
        profile.cleanup_safe = false;
        let launch = child_stdio.with_inheritance(|child_stdio| {
            let attrs = profile.attributes(child_stdio, &job)?;
            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attrs.as_ptr();
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = child_stdio.stdin.as_raw_handle();
            startup.StartupInfo.hStdOutput = child_stdio.stdout.as_raw_handle();
            startup.StartupInfo.hStdError = child_stdio.stderr.as_raw_handle();
            let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // An explicit empty Unicode environment prevents inheriting secrets.
            let environment = [0u16; 2];
            let ok = unsafe {
                CreateProcessW(
                    app.as_ptr(),
                    line.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_SUSPENDED
                        | CREATE_NO_WINDOW
                        | CREATE_UNICODE_ENVIRONMENT
                        | EXTENDED_STARTUPINFO_PRESENT,
                    environment.as_ptr().cast(),
                    cwd.as_ptr(),
                    &startup.StartupInfo,
                    &mut info,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
            let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
            Ok((process, thread))
        });
        let (process, thread) = match launch {
            Ok(handles) => handles,
            Err(error) => {
                // with_inheritance can only return Err before a
                // successful CreateProcessW; no child was created.
                profile.cleanup_safe = true;
                return Err(error);
            }
        };
        let prepared = verify_appcontainer_token(&process, &profile).and_then(|_| {
            let mut member = 0;
            if unsafe {
                IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if member == 0 {
                return Err(io::Error::other(
                    "AppContainer process missing required job membership",
                ));
            }
            Ok(())
        });
        if let Err(error) = prepared {
            // Never resume an unverified child. Explicit termination is
            // also required if the membership query itself failed.
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
            let exited = process_has_exited(&process, 5000);
            let drained = terminate_and_drain_job(&job);
            profile.cleanup_safe = exited && drained;
            return Err(error);
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            // A failed resume can leave the entire job in an uncertain state.
            profile.cleanup_safe = terminate_and_drain_job(&job);
            return Err(io::Error::other(
                "Unexpected AppContainer thread suspension state",
            ));
        }
        Ok(Self {
            job: Some(job),
            process,
            pinned_workspace,
            _profile: profile,
            workspace,
            stdio,
        })
    }

    // Drain both streams fairly, even after their individual caps are
    // reached. Always enforce a deadline; never wait for pipe EOF from
    // descendants that may keep a writer open.
    pub(super) fn capture(mut self, timeout: std::time::Duration) -> io::Result<CapturedOutput> {
        self.capture_inner(timeout)
    }

    // Export only after every process in the job is confirmed dead.
    // Keep the profile alive until the verified reads are complete.
    pub(super) fn capture_with_proposals(
        mut self,
        timeout: std::time::Duration,
        original: &super::broker_workspace::ApprovedSnapshot,
    ) -> io::Result<(
        CapturedOutput,
        Vec<super::broker_workspace::ProposedReplacement>,
    )> {
        let output = self.capture_inner(timeout)?;
        if output.exit_code != 0 || !self._profile.cleanup_safe || self.job.is_some() {
            return Err(io::Error::other(
                "Cannot export unsuccessful AppContainer execution",
            ));
        }
        let root = self
            .workspace
            .as_deref()
            .ok_or_else(|| io::Error::other("Missing private workspace"))?;
        let pinned = self
            .pinned_workspace
            .as_ref()
            .ok_or_else(|| io::Error::other("Missing pinned private workspace"))?;
        super::broker_workspace::verify_native_handle(pinned, root, true)?;
        let approved = original.files();
        let names: Vec<_> = approved.iter().map(|file| file.relative).collect();
        let modified = super::broker_workspace::read_verified_root(root, &names)?;
        let proposals = super::broker_workspace::propose(original, modified)?;
        Ok((output, proposals))
    }

    pub(super) fn capture_lifecycle_changes(
        self,
        timeout: std::time::Duration,
        original: &super::broker_workspace::LifecycleSnapshot,
    ) -> io::Result<(
        CapturedOutput,
        Vec<super::broker_workspace::LifecycleChange>,
    )> {
        let (output, modified) = self.capture_lifecycle_snapshot(timeout, original)?;
        Ok((output, original.changes(modified)?))
    }

    fn capture_lifecycle_snapshot(
        mut self,
        timeout: std::time::Duration,
        original: &super::broker_workspace::LifecycleSnapshot,
    ) -> io::Result<(CapturedOutput, super::broker_workspace::LifecycleSnapshot)> {
        let output = self.capture_inner(timeout)?;
        if output.exit_code != 0 || !self._profile.cleanup_safe || self.job.is_some() {
            return Err(io::Error::other(
                "Cannot export unsuccessful lifecycle execution",
            ));
        }
        let root = self
            .workspace
            .as_deref()
            .ok_or_else(|| io::Error::other("Missing private workspace"))?;
        let pinned = self
            .pinned_workspace
            .as_ref()
            .ok_or_else(|| io::Error::other("Missing pinned private workspace"))?;
        super::broker_workspace::verify_native_handle(pinned, root, true)?;
        let modified = super::broker_workspace::read_lifecycle_root(root, &original.paths(), true)?;
        Ok((output, modified))
    }

    fn capture_inner(&mut self, timeout: std::time::Duration) -> io::Result<CapturedOutput> {
        use std::time::{Duration, Instant};
        let started = Instant::now();
        let exit_code = loop {
            let stdout = self.stdio.stdout.drain_chunk()?;
            let stderr = self.stdio.stderr.drain_chunk()?;
            if let Some(code) = self.wait(0)? {
                break code;
            }
            if started.elapsed() >= timeout {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AppContainer process timed out",
                ));
            }
            if !stdout && !stderr {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // No descendant may indefinitely keep producing output after
        // the primary process exits.
        if let Some(job) = self.job.take() {
            self._profile.cleanup_safe = terminate_and_drain_job(&job);
            drop(job);
            if !self._profile.cleanup_safe {
                return Err(io::Error::other(
                    "AppContainer job termination could not be verified",
                ));
            }
        }
        let drain_started = Instant::now();
        loop {
            let stdout = self.stdio.stdout.drain_chunk()?;
            let stderr = self.stdio.stderr.drain_chunk()?;
            if !stdout && !stderr {
                break;
            }
            if drain_started.elapsed() >= Duration::from_secs(1) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AppContainer output drain timed out",
                ));
            }
        }
        Ok(CapturedOutput {
            exit_code,
            stdout: std::mem::take(&mut self.stdio.stdout.bytes),
            stderr: std::mem::take(&mut self.stdio.stderr.bytes),
            stdout_truncated: self.stdio.stdout.truncated,
            stderr_truncated: self.stdio.stderr.truncated,
        })
    }

    pub(super) fn wait(&self, milliseconds: u32) -> io::Result<Option<u32>> {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), milliseconds) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(Some(code))
                }
            }
            _ => Err(io::Error::last_os_error()),
        }
    }
}

fn process_has_exited(process: &OwnedHandle, timeout_ms: u32) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    (unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) }) == WAIT_OBJECT_0
}

fn job_is_empty(job: &super::WindowsJob) -> io::Result<bool> {
    use windows_sys::Win32::System::JobObjects::{
        JobObjectBasicAccountingInformation, QueryInformationJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    };
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe {
        QueryInformationJobObject(
            job.0.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ActiveProcesses == 0)
}

// Waiting for the primary process alone is insufficient: descendants
// can still hold profile resources after their parent has exited.
fn terminate_and_drain_job(job: &super::WindowsJob) -> bool {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    // Even if termination reports an error, an already empty job is safe.
    unsafe {
        TerminateJobObject(job.0.as_raw_handle(), 1);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match job_is_empty(job) {
            Ok(true) => return true,
            Ok(false) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => return false,
        }
    }
}

impl Drop for ContainedProcess {
    fn drop(&mut self) {
        // Confirm every assigned process has exited before deleting its
        // profile. Kill-on-close remains a fallback if querying fails.
        if let Some(job) = self.job.take() {
            self._profile.cleanup_safe = terminate_and_drain_job(&job);
            drop(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn native_lifecycle_execution_exports_only_explicitly_selected_paths() {
        use super::super::broker_workspace::{read_lifecycle_root, LifecycleChange};
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        std::fs::write(root.join("remove.txt"), b"keep original").unwrap();
        std::fs::write(root.join("replace.txt"), b"old").unwrap();
        let original =
            read_lifecycle_root(&root, &["remove.txt", "replace.txt", "create.txt"], true).unwrap();
        let cmd = native_powershell()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("cmd.exe");
        let child = ContainedProcess::launch_with_lifecycle(&cmd,
                "cmd.exe /d /c del remove.txt && echo updated>replace.txt && type nul>create.txt && echo ignored>unapproved.txt",
                &original).unwrap();
        let (output, changes) = child
            .capture_lifecycle_changes(std::time::Duration::from_secs(15), &original)
            .unwrap();
        assert_eq!(output.exit_code, 0);
        assert_eq!(changes.len(), 3);
        assert!(
            matches!(&changes[0], LifecycleChange::Delete { relative, .. } if relative == "remove.txt")
        );
        assert!(
            matches!(&changes[1], LifecycleChange::Replace { relative, bytes, .. } if relative == "replace.txt" && bytes == b"updated\r\n")
        );
        assert!(
            matches!(&changes[2], LifecycleChange::Create { relative, bytes } if relative == "create.txt" && bytes.is_empty())
        );
        assert_eq!(
            std::fs::read(root.join("remove.txt")).unwrap(),
            b"keep original"
        );
        assert_eq!(std::fs::read(root.join("replace.txt")).unwrap(), b"old");
        assert!(!root.join("create.txt").exists());
        assert!(!root.join("unapproved.txt").exists());
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn contained_process_runs_with_verified_token_and_job() {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch(&cmd, "cmd.exe /d /c exit 37", &system)
            .expect("launch AppContainer");
        assert_eq!(child.wait(15000).unwrap(), Some(37));
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn private_workspace_can_be_written_without_touching_original_project() {
        let outside = tempfile::tempdir().unwrap();
        let original = outside.path().join("result.txt");
        std::fs::write(&original, "original").unwrap();
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch_in_private_workspace(
            &cmd,
            "cmd.exe /d /c echo isolated>result.txt",
        )
        .expect("launch private workspace");
        assert_eq!(child.wait(15000).unwrap(), Some(0));
        let result = child.workspace().unwrap().join("result.txt");
        assert_eq!(std::fs::read_to_string(result).unwrap().trim(), "isolated");
        assert_eq!(std::fs::read_to_string(original).unwrap(), "original");
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn contained_process_reads_only_staged_input_and_changes_private_copy() {
        let original = tempfile::tempdir().unwrap();
        let source = original.path().join("input.txt");
        std::fs::write(&source, b"approved-input").unwrap();
        let bytes = std::fs::read(&source).unwrap();
        let files = [super::super::broker_workspace::ApprovedFile {
            relative: "src/input.txt",
            bytes: &bytes,
        }];
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch_with_staged_files(
            &cmd,
            r#"cmd.exe /d /c "type src\input.txt&&echo changed>src\input.txt""#,
            &files,
        )
        .unwrap();
        let output = child.capture(std::time::Duration::from_secs(15)).unwrap();
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stdout, b"approved-input");
        assert_eq!(std::fs::read(source).unwrap(), b"approved-input");
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn exports_replacements_without_touching_original_project() {
        use super::super::broker_workspace::{read_approved, verify_originals};
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let source = root.join("input.txt");
        std::fs::write(&source, b"before").unwrap();
        let original = read_approved(&root, &["input.txt"]).unwrap();
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch_with_staged_files(
            &cmd,
            r#"cmd.exe /d /c "echo after>input.txt&echo ignored>new.txt""#,
            &original.files(),
        )
        .unwrap();
        let (output, proposals) = child
            .capture_with_proposals(std::time::Duration::from_secs(15), &original)
            .unwrap();
        assert_eq!(output.exit_code, 0);
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].relative, "input.txt");
        assert_eq!(
            String::from_utf8_lossy(&proposals[0].replacement).trim(),
            "after"
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"before");
        assert!(!root.join("new.txt").exists());
        assert!(
            verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap()).is_ok()
        );
        std::fs::write(&source, b"user edit").unwrap();
        assert!(
            verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap()).is_err()
        );
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn job_is_empty_after_termination() {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch(&cmd, "cmd.exe /d /c exit 0", &system)
            .expect("launch AppContainer");
        assert_eq!(child.wait(15000).unwrap(), Some(0));
        assert!(terminate_and_drain_job(child.job.as_ref().unwrap()));
    }

    #[test]
    fn only_child_pipe_ends_are_inheritable_during_launch() {
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
        fn inheritable(handle: HANDLE) -> bool {
            let mut flags = 0;
            assert_ne!(unsafe { GetHandleInformation(handle, &mut flags) }, 0);
            flags & HANDLE_FLAG_INHERIT != 0
        }
        let (child, mut capture) = ChildStdio::create().unwrap();
        let parents = [
            capture.stdout.reader.as_raw_handle(),
            capture.stderr.reader.as_raw_handle(),
        ];
        assert!(child
            .handles()
            .into_iter()
            .all(|handle| !inheritable(handle)));
        assert!(parents.into_iter().all(|handle| !inheritable(handle)));
        child
            .with_inheritance(|child| {
                assert!(child.handles().into_iter().all(inheritable));
                assert!(parents.into_iter().all(|handle| !inheritable(handle)));
                Ok(())
            })
            .unwrap();
        assert!(!capture.stdout.drain_chunk().unwrap());
        assert!(!capture.stderr.drain_chunk().unwrap());
        assert!(capture.stdout.closed && capture.stderr.closed);
    }

    #[test]
    fn launch_failure_closes_both_child_output_handles() {
        let (child, mut capture) = ChildStdio::create().unwrap();
        let failure =
            child.with_inheritance::<()>(|_| Err(io::Error::other("simulated launch failure")));
        assert!(failure.is_err());
        assert!(!capture.stdout.drain_chunk().unwrap());
        assert!(!capture.stderr.drain_chunk().unwrap());
        assert!(capture.stdout.closed && capture.stderr.closed);
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn captures_separate_output_and_exit_status() {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch(
            &cmd,
            r#"cmd.exe /d /c "echo stdout-marker&echo stderr-marker 1>&2&exit 19""#,
            &system,
        )
        .unwrap();
        let output = child.capture(std::time::Duration::from_secs(15)).unwrap();
        assert_eq!(output.exit_code, 19);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "stdout-marker"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim(),
            "stderr-marker"
        );
        assert!(!output.stdout_truncated && !output.stderr_truncated);
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn capture_drains_output_after_limit() {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32");
        let cmd = system.join("cmd.exe");
        let child = ContainedProcess::launch(
            &cmd,
            r#"cmd.exe /d /c "for /l %i in (1,1,10000) do @echo 01234567890123456789""#,
            &system,
        )
        .unwrap();
        let output = child.capture(std::time::Duration::from_secs(30)).unwrap();
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stdout.len(), CAPTURE_LIMIT);
        assert!(output.stdout_truncated);
    }

    #[tokio::test]
    async fn generic_windows_launcher_refuses_unmigrated_programs() {
        let mut command = tokio::process::Command::new("not-a-supported-loors-tool");
        let error = super::super::bounded_output(&mut command, 1)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }

    #[test]
    fn native_tool_argv_preserves_quotes_and_trailing_backslashes() {
        use windows_sys::Win32::Foundation::LocalFree;
        #[link(name = "shell32")]
        extern "system" {
            fn CommandLineToArgvW(command: *const u16, count: *mut i32) -> *mut *mut u16;
        }
        let values = ["tool.exe", "", "a b", "a\"b", "C:\\a b\\", "a\\\"b", "ñ"];
        let mut line = Vec::new();
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                line.push(b' ' as u16);
            }
            append_quoted_arg(&mut line, std::ffi::OsStr::new(value)).unwrap();
        }
        line.push(0);
        let mut count = 0;
        let raw = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
        assert!(!raw.is_null());
        let actual: Vec<_> = (0..count as usize)
            .map(|index| read_native_wide(unsafe { *raw.add(index) }).unwrap())
            .collect();
        unsafe {
            LocalFree(raw.cast());
        }
        assert_eq!(
            actual,
            values
                .iter()
                .map(|value| std::ffi::OsString::from(*value))
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    #[ignore = "requires Windows PowerShell and native job-list support"]
    async fn native_input_is_delivered_and_eof_is_observed() {
        let root = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new("powershell");
        command.args(["-NoProfile", "-NonInteractive", "-Command",
                "$s=[Console]::OpenStandardInput(); $m=New-Object IO.MemoryStream; $s.CopyTo($m); [Console]::Write($m.Length)"])
                .current_dir(root.path());
        super::super::restrict_shell_environment(&mut command);
        let (directory, line, environment) = shell_launch_spec(&command).unwrap();
        let bytes = vec![b'x'; 256 * 1024];
        let out = native_input_output(
            &native_powershell().unwrap(),
            &directory,
            line,
            environment,
            15,
            1024,
            Some(&bytes),
        )
        .await
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"262144");
    }

    #[tokio::test]
    #[ignore = "requires Windows PowerShell and native job-list support"]
    async fn native_input_cannot_block_timeout_when_child_does_not_read() {
        let root = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new("powershell");
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .current_dir(root.path());
        super::super::restrict_shell_environment(&mut command);
        let (directory, line, environment) = shell_launch_spec(&command).unwrap();
        let bytes = vec![0u8; 4 * 1024 * 1024];
        let error = native_input_output(
            &native_powershell().unwrap(),
            &directory,
            line,
            environment,
            1,
            1024,
            Some(&bytes),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn native_shell_preserves_script_and_explicit_environment() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let root = tempfile::tempdir().unwrap();
        let script = "Write-Output 'a \"quote\"';\nWrite-Output 'ñ'";
        let mut command = tokio::process::Command::new("powershell");
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .current_dir(root.path())
            .env_clear()
            .env("PATH", "test-path")
            .env("ASAN_OPTIONS", "test-options");
        let (directory, line, environment) = shell_launch_spec(&command).unwrap();
        assert_eq!(directory, root.path());
        let text = String::from_utf16(&line[..line.len() - 1]).unwrap();
        let encoded = text.split_whitespace().last().unwrap();
        let bytes = STANDARD.decode(encoded).unwrap();
        let decoded = String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(decoded, script);
        assert_eq!(
            String::from_utf16(&environment).unwrap(),
            "ASAN_OPTIONS=test-options\0PATH=test-path\0\0"
        );
        let mut wrong = tokio::process::Command::new("cmd.exe");
        wrong.current_dir(root.path());
        assert!(shell_launch_spec(&wrong).is_err());
    }

    #[tokio::test]
    #[ignore = "requires Windows PowerShell and native job-list support"]
    async fn native_host_shell_preserves_output_exit_status_and_bounds() {
        let root = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new("powershell");
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::Write('0123456789'); [Console]::Error.Write('stderr'); exit 17",
            ])
            .current_dir(root.path());
        super::super::restrict_shell_environment(&mut command);
        let output = host_shell_output(&command, 15, 5).await.unwrap();
        assert_eq!(output.status.code(), Some(17));
        assert_eq!(output.stdout, b"01234\n... [truncado]");
        assert_eq!(output.stderr, b"stder\n... [truncado]");
    }

    #[tokio::test]
    #[ignore = "requires Windows PowerShell and native job-list support"]
    async fn native_host_shell_times_out() {
        let root = tempfile::tempdir().unwrap();
        let mut command = tokio::process::Command::new("powershell");
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .current_dir(root.path());
        super::super::restrict_shell_environment(&mut command);
        let start = std::time::Instant::now();
        let error = host_shell_output(&command, 1, 1024).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn lifecycle_reply_requires_complete_authorized_path_set_and_success() {
        use super::super::broker_workspace::{read_lifecycle_root, LifecycleChange};
        let before = tempfile::tempdir().unwrap();
        let after = tempfile::tempdir().unwrap();
        let before_root = before.path().canonicalize().unwrap();
        let after_root = after.path().canonicalize().unwrap();
        std::fs::write(before_root.join("delete.txt"), b"before").unwrap();
        std::fs::write(after_root.join("create.txt"), b"").unwrap();
        let original =
            read_lifecycle_root(&before_root, &["delete.txt", "create.txt"], true).unwrap();
        let modified =
            read_lifecycle_root(&after_root, &["delete.txt", "create.txt"], true).unwrap();
        let request = lifecycle_request(&original, "exit 0").unwrap();
        assert_eq!(&request[..8], &BrokerOperation::ExecuteLifecycle.frame());
        assert!(broker_request_with_script(
            BrokerOperation::ExecuteLifecycle,
            None,
            Some("exit 0")
        )
        .is_err());
        assert!(lifecycle_request(&original, "").is_err());
        let output = CapturedOutput {
            exit_code: 0,
            stdout: b"done".to_vec(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        };
        let make_reply = |wire: Vec<u8>| {
            let mut reply = encode_execution_reply(&output).unwrap();
            reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
            reply.extend_from_slice(&wire);
            reply
        };
        let valid = make_reply(modified.encode().unwrap());
        match decode_lifecycle_reply(&original, &valid).unwrap() {
            BrokerReply::Lifecycle(result, changes) => {
                assert_eq!(result.stdout, b"done");
                assert_eq!(changes.len(), 2);
                assert!(
                    matches!(&changes[0], LifecycleChange::Delete { relative, .. } if relative == "delete.txt")
                );
                assert!(
                    matches!(&changes[1], LifecycleChange::Create { relative, bytes } if relative == "create.txt" && bytes.is_empty())
                );
            }
            _ => panic!("missing lifecycle changes"),
        }
        for len in 0..valid.len() {
            assert!(decode_lifecycle_reply(&original, &valid[..len]).is_err());
        }
        for names in [&["create.txt"][..], &["delete.txt", "new.txt"][..]] {
            let invalid = read_lifecycle_root(&after_root, names, true).unwrap();
            assert!(
                decode_lifecycle_reply(&original, &make_reply(invalid.encode().unwrap())).is_err()
            );
        }
        let mut failed = valid.clone();
        failed[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert!(decode_lifecycle_reply(&original, &failed).is_err());
        let mut trailing = valid;
        trailing.push(0);
        assert!(decode_lifecycle_reply(&original, &trailing).is_err());
    }

    #[test]
    fn proposal_response_requires_success_and_rejects_unapproved_files() {
        let original = [super::super::broker_workspace::ApprovedFile {
            relative: "a.txt",
            bytes: b"before",
        }];
        let output = CapturedOutput {
            exit_code: 0,
            stdout: b"done".to_vec(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        };
        let make_reply = |path: &str| {
            let wire = super::super::broker_workspace::encode_wire(&[
                super::super::broker_workspace::ApprovedFile {
                    relative: path,
                    bytes: b"after",
                },
            ])
            .unwrap();
            let mut reply = encode_execution_reply(&output).unwrap();
            reply.extend_from_slice(&(wire.len() as u32).to_le_bytes());
            reply.extend_from_slice(&wire);
            reply
        };
        let valid = make_reply("a.txt");
        match decode_supervised_reply(BrokerOperation::ExecuteAndPropose, &valid, Some(&original))
            .unwrap()
        {
            BrokerReply::Proposals(result, proposals) => {
                assert_eq!(result.stdout, b"done");
                assert_eq!(proposals.len(), 1);
                assert_eq!(proposals[0].replacement, b"after");
            }
            _ => panic!("missing replacement proposals"),
        }
        assert!(decode_supervised_reply(BrokerOperation::ExecuteAndPropose, &valid, None).is_err());
        assert!(decode_supervised_reply(
            BrokerOperation::ExecuteAndPropose,
            &make_reply("new.txt"),
            Some(&original)
        )
        .is_err());
        for len in 0..valid.len() {
            assert!(decode_supervised_reply(
                BrokerOperation::ExecuteAndPropose,
                &valid[..len],
                Some(&original)
            )
            .is_err());
        }
        let mut failed = valid.clone();
        failed[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert!(decode_supervised_reply(
            BrokerOperation::ExecuteAndPropose,
            &failed,
            Some(&original)
        )
        .is_err());
        let mut trailing = valid;
        trailing.push(0);
        assert!(decode_supervised_reply(
            BrokerOperation::ExecuteAndPropose,
            &trailing,
            Some(&original)
        )
        .is_err());
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer and PowerShell support"]
    fn isolated_proposal_execution_never_applies_changes_to_project() {
        let root = tempfile::tempdir().unwrap();
        let original_path = root.path().join("input.txt");
        std::fs::write(&original_path, b"before").unwrap();
        let snapshot =
            super::super::broker_workspace::read_approved(root.path(), &["input.txt"]).unwrap();
        let reply = execute_and_propose(&snapshot,
                "[IO.File]::WriteAllText('input.txt','after'); [IO.File]::WriteAllText('new.txt','new'); exit 0").unwrap();
        match decode_supervised_reply(
            BrokerOperation::ExecuteAndPropose,
            &reply,
            Some(&snapshot.files()),
        )
        .unwrap()
        {
            BrokerReply::Proposals(_, proposals) => {
                assert_eq!(proposals.len(), 1);
                assert_eq!(proposals[0].relative, "input.txt");
                assert_eq!(proposals[0].replacement, b"after");
            }
            _ => panic!("missing proposals"),
        }
        assert_eq!(std::fs::read(original_path).unwrap(), b"before");
        assert!(!root.path().join("new.txt").exists());
    }

    #[test]
    fn execution_request_requires_script_and_manifest_and_preserves_exact_bytes() {
        let files = [super::super::broker_workspace::ApprovedFile {
            relative: "src/a.txt",
            bytes: b"original",
        }];
        let script = "Write-Output 'ñ';\nexit 7";
        let request = broker_request_with_script(
            BrokerOperation::ExecuteSnapshot,
            Some(&files),
            Some(script),
        )
        .unwrap();
        let manifest_len = u32::from_le_bytes(request[8..12].try_into().unwrap()) as usize;
        let offset = 12 + manifest_len;
        let script_len =
            u32::from_le_bytes(request[offset..offset + 4].try_into().unwrap()) as usize;
        assert_eq!(script_len, script.len());
        assert_eq!(&request[offset + 4..], script.as_bytes());
        assert!(
            broker_request_with_script(BrokerOperation::ExecuteSnapshot, None, Some(script))
                .is_err()
        );
        assert!(
            broker_request_with_script(BrokerOperation::ExecuteSnapshot, Some(&files), None)
                .is_err()
        );
        assert!(broker_request_with_script(
            BrokerOperation::VerifySnapshot,
            Some(&files),
            Some(script)
        )
        .is_err());
        for bad in ["", " ", "echo\0x"] {
            assert!(isolated_script_line(bad).is_err());
        }
        assert!(isolated_script_line(&"x".repeat(MAX_SCRIPT_BYTES + 1)).is_err());
    }

    #[test]
    fn change_envelope_requires_exact_nonempty_manifest_and_successful_exit() {
        let output = CapturedOutput {
            exit_code: 0,
            stdout: b"out".to_vec(),
            stderr: b"err".to_vec(),
            stdout_truncated: false,
            stderr_truncated: false,
        };
        let mut reply = encode_execution_reply(&output).unwrap();
        let offset = reply.len();
        reply.extend_from_slice(&3u32.to_le_bytes());
        reply.extend_from_slice(b"abc");
        assert_eq!(decode_change_envelope(&reply, 3).unwrap().1, b"abc");
        assert!(decode_change_envelope(&reply, 2).is_err());
        for n in 0..reply.len() {
            assert!(decode_change_envelope(&reply[..n], 3).is_err());
        }
        let mut trailing = reply.clone();
        trailing.push(0);
        assert!(decode_change_envelope(&trailing, 4).is_err());
        let mut failed = reply.clone();
        failed[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(decode_change_envelope(&failed, 3).is_err());
        reply.truncate(offset);
        reply.extend_from_slice(&0u32.to_le_bytes());
        assert!(decode_change_envelope(&reply, 3).is_err());
    }

    #[test]
    fn empty_outer_job_is_verified_before_release() {
        let job = super::super::WindowsJob::new_broker_supervisor().unwrap();
        assert!(job_is_empty(&job).unwrap());
        assert!(terminate_and_drain_job(&job));
    }

    #[test]
    fn execution_reply_preserves_binary_streams_and_rejects_malformed_frames() {
        let output = CapturedOutput {
            exit_code: 7,
            stdout: b"\0\xff\n".to_vec(),
            stderr: b"error\n".to_vec(),
            stdout_truncated: true,
            stderr_truncated: false,
        };
        let encoded = encode_execution_reply(&output).unwrap();
        match decode_broker_reply(BrokerOperation::ExecuteSnapshot, &encoded).unwrap() {
            BrokerReply::Execution(result) => {
                assert_eq!(result.exit_code, 7);
                assert_eq!(result.stdout, output.stdout);
                assert_eq!(result.stderr, output.stderr);
                assert!(result.stdout_truncated && !result.stderr_truncated);
            }
            _ => panic!("missing execution result"),
        }
        for len in 0..encoded.len() {
            assert!(
                decode_broker_reply(BrokerOperation::ExecuteSnapshot, &encoded[..len]).is_err()
            );
        }
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &trailing).is_err());
        let mut flags = encoded.clone();
        flags[5] = 4;
        assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &flags).is_err());
        let mut oversized = encoded.clone();
        oversized[12..16].copy_from_slice(&((CAPTURE_LIMIT + 1) as u32).to_le_bytes());
        assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &oversized).is_err());
        assert!(decode_broker_reply(BrokerOperation::VerifySnapshot, &encoded).is_err());
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer and PowerShell support"]
    fn isolated_execution_reads_and_changes_only_private_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("input.txt");
        std::fs::write(&path, b"original").unwrap();
        let snapshot =
            super::super::broker_workspace::read_approved(root.path(), &["input.txt"]).unwrap();
        let output = execute_snapshot(&snapshot,
                "$x = [IO.File]::ReadAllText('input.txt'); [Console]::Write($x); [IO.File]::WriteAllText('input.txt','changed'); exit 7")
                .unwrap();
        assert_eq!(output.exit_code, 7);
        assert_eq!(output.stdout, b"original");
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }

    #[test]
    fn snapshot_request_requires_valid_nonempty_manifest_and_no_other_payload() {
        let files = [super::super::broker_workspace::ApprovedFile {
            relative: "src/a.txt",
            bytes: b"test\0bytes",
        }];
        let request = broker_request(BrokerOperation::VerifySnapshot, Some(&files)).unwrap();
        assert_eq!(
            &request[..REQUEST_BYTES],
            &BrokerOperation::VerifySnapshot.frame()
        );
        let manifest_len = u32::from_le_bytes(request[8..12].try_into().unwrap()) as usize;
        assert_eq!(manifest_len, request.len() - 12);
        let decoded = super::super::broker_workspace::decode_wire(&request[12..]).unwrap();
        assert_eq!(decoded.files()[0].relative, "src/a.txt");
        assert_eq!(decoded.files()[0].bytes, b"test\0bytes");
        assert!(broker_request(BrokerOperation::VerifySnapshot, None).is_err());
        assert!(broker_request(BrokerOperation::VerifySnapshot, Some(&[])).is_err());
        assert!(broker_request(BrokerOperation::SelfTest, Some(&files)).is_err());
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn verified_snapshot_staging_preserves_binary_data() {
        let input = [
            super::super::broker_workspace::ApprovedFile {
                relative: "src/a.bin",
                bytes: b"\0\xff",
            },
            super::super::broker_workspace::ApprovedFile {
                relative: "src/b.txt",
                bytes: b"",
            },
        ];
        let wire = super::super::broker_workspace::encode_wire(&input).unwrap();
        let snapshot = super::super::broker_workspace::decode_wire(&wire).unwrap();
        verify_staged_snapshot(&snapshot).unwrap();
    }

    #[test]
    fn broker_success_requires_matching_status_and_exact_frame() {
        let decode = |bytes: &[u8]| decode_broker_reply(BrokerOperation::SelfTest, bytes);
        let good = b"{\"version\":1,\"ok\":true}\n";
        let failed = b"{\"version\":1,\"ok\":false}\n";
        assert!(validate_broker_exit(0, Some(decode(good).unwrap())).is_ok());
        assert!(
            matches!(validate_broker_exit(1, Some(decode(failed).unwrap())),
                Err(ref error) if error.kind() == io::ErrorKind::Other)
        );
        for (code, bytes) in [
            (1, good.as_slice()),
            (0, failed.as_slice()),
            (2, good.as_slice()),
        ] {
            assert!(
                matches!(validate_broker_exit(code, Some(decode(bytes).unwrap())),
                    Err(ref error) if error.kind() == io::ErrorKind::InvalidData)
            );
        }
        assert!(matches!(validate_broker_exit(0, None),
                Err(ref error) if error.kind() == io::ErrorKind::InvalidData));
        for bytes in [
            b"".as_slice(),
            b"{\"version\":2,\"ok\":true}\n".as_slice(),
            b"{\"version\":1,\"ok\":true}\nextra".as_slice(),
        ] {
            assert!(
                matches!(decode(bytes), Err(ref error) if error.kind() == io::ErrorKind::InvalidData)
            );
        }
    }

    #[test]
    fn typed_broker_frames_reject_unknown_version_operation_and_flags() {
        for op in [
            BrokerOperation::SelfTest,
            BrokerOperation::StagedReadTest,
            BrokerOperation::TransferReadTest,
            BrokerOperation::VerifySnapshot,
            BrokerOperation::ExecuteSnapshot,
            BrokerOperation::ExecuteAndPropose,
            BrokerOperation::ExecuteLifecycle,
        ] {
            assert_eq!(BrokerOperation::parse(op.frame()).unwrap(), op);
        }
        let valid = BrokerOperation::SelfTest.frame();
        for index in 0..REQUEST_BYTES {
            let mut invalid = valid;
            invalid[index] = 255;
            assert!(BrokerOperation::parse(invalid).is_err());
        }
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn staged_read_fixture_is_visible_only_inside_private_workspace() {
        staged_read_test().unwrap();
    }

    #[test]
    fn diagnostic_pipe_name_accepts_only_fixed_local_namespace_and_hex_nonce() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let name = diagnostic_pipe_name(nonce).unwrap();
        assert_eq!(
            String::from_utf16(&name[..name.len() - 1]).unwrap(),
            format!(r"\\.\pipe\loors-diagnostic-{nonce}")
        );
        for bad in [
            "",
            "remote",
            "../test",
            "0123456789abcdef0123456789abcdeF",
            "0123456789abcdef0123456789abcdef\\",
            "0123456789abcdef0123456789abcdef\0",
        ] {
            assert!(diagnostic_pipe_name(bad).is_err());
        }
    }

    #[test]
    fn broker_environment_is_sorted_and_only_requests_allowed_names() {
        let mut keys = Vec::new();
        let block = broker_environment_from(|key| {
            keys.push(key.to_owned());
            match key {
                "APPDATA" => Some("C:\\Users\\Test\\AppData\\Roaming".into()),
                "LOORS_WINDOWS_JOB_CPU_PERCENT" => Some("50".into()),
                "SystemRoot" => Some("C:\\Windows".into()),
                _ => None,
            }
        })
        .unwrap();
        assert!(keys
            .windows(2)
            .all(|pair| pair[0].to_ascii_lowercase() < pair[1].to_ascii_lowercase()));
        assert!(!keys
            .iter()
            .any(|key| key == "OPENAI_API_KEY" || key == "PATH"));
        let expected: Vec<u16> = "APPDATA=C:\\Users\\Test\\AppData\\Roaming\0LOORS_WINDOWS_JOB_CPU_PERCENT=50\0SystemRoot=C:\\Windows\0\0"
                .encode_utf16().collect();
        assert_eq!(block, expected);
        assert_eq!(broker_environment_from(|_| None).unwrap(), vec![0, 0]);
    }

    #[test]
    fn fixed_broker_command_line_parses_as_single_json_argument() {
        use windows_sys::Win32::Foundation::LocalFree;
        #[link(name = "shell32")]
        extern "system" {
            fn CommandLineToArgvW(command: *const u16, count: *mut i32) -> *mut *mut u16;
        }
        let command: Vec<u16> = FIXED_BROKER_COMMAND_LINE
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut count = 0;
        let raw = unsafe { CommandLineToArgvW(command.as_ptr(), &mut count) };
        assert!(!raw.is_null());
        let args = (|| -> io::Result<Vec<std::ffi::OsString>> {
            if count != 3 {
                return Err(io::Error::other("Unexpected broker argument count"));
            }
            (0..count as usize)
                .map(|index| read_native_wide(unsafe { *raw.add(index) }))
                .collect()
        })();
        unsafe {
            LocalFree(raw.cast());
        }
        let args = args.unwrap();
        assert_eq!(args[1], std::ffi::OsStr::new("--appcontainer-broker"));
        assert_eq!(
            args[2],
            std::ffi::OsStr::new(r#"{"version":1,"operation":"self_test"}"#)
        );
    }

    // Exercise the actual native creation path without ever resuming the
    // primary thread. Closing the job must terminate the suspended child.
    #[test]
    #[ignore = "requires Windows 10+ with AppContainer and job-list support"]
    fn job_membership_exists_before_resume_and_closing_job_kills_child() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::{
            CreateProcessW, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        };
        let mut profile = Profile::create().unwrap();
        let workspace = profile.private_workspace().unwrap();
        let job = super::super::WindowsJob::new().unwrap();
        let (stdio, _capture) = ChildStdio::create().unwrap();
        let system =
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let app: Vec<u16> = system
            .join("cmd.exe")
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let cwd: Vec<u16> = workspace.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut command: Vec<u16> = "cmd.exe /d /c exit 0"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let environment = [0u16; 2];
        profile.lease.mark(false).unwrap();
        profile.cleanup_safe = false;
        let (process, _thread) = stdio
            .with_inheritance(|stdio| {
                let attrs = profile.attributes(stdio, &job)?;
                let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
                startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
                startup.lpAttributeList = attrs.as_ptr();
                startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                startup.StartupInfo.hStdInput = stdio.stdin.as_raw_handle();
                startup.StartupInfo.hStdOutput = stdio.stdout.as_raw_handle();
                startup.StartupInfo.hStdError = stdio.stderr.as_raw_handle();
                let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe {
                    CreateProcessW(
                        app.as_ptr(),
                        command.as_mut_ptr(),
                        null(),
                        null(),
                        1,
                        CREATE_SUSPENDED
                            | CREATE_NO_WINDOW
                            | CREATE_UNICODE_ENVIRONMENT
                            | EXTENDED_STARTUPINFO_PRESENT,
                        environment.as_ptr().cast(),
                        cwd.as_ptr(),
                        &startup.StartupInfo,
                        &mut info,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(unsafe {
                    (
                        OwnedHandle::from_raw_handle(info.hProcess),
                        OwnedHandle::from_raw_handle(info.hThread),
                    )
                })
            })
            .unwrap();
        let mut member = 0;
        let verified =
            unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) }
                != 0
                && member != 0;
        let was_suspended = !process_has_exited(&process, 0);
        drop(job);
        let killed_by_job = process_has_exited(&process, 5000);
        if !killed_by_job {
            // Even a regression in the test must not leave a suspended process.
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
        }
        profile.cleanup_safe = process_has_exited(&process, 5000);
        assert!(verified && was_suspended && killed_by_job);
    }

    #[test]
    #[ignore = "requires a Windows user profile with AppContainer support"]
    fn profile_and_security_attributes_can_be_created() {
        let profile = Profile::create().expect("create isolated profile");
        let (stdio, _capture) = ChildStdio::create().expect("create pipes");
        stdio
            .with_inheritance(|stdio| {
                let job = super::super::WindowsJob::new()?;
                let attrs = profile.attributes(stdio, &job)?;
                assert!(!attrs.as_ptr().is_null());
                Ok(())
            })
            .expect("initialize security capabilities");
        drop(profile);
    }
}
