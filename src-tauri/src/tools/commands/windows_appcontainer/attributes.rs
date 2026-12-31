//! Process attributes that put a new process inside its AppContainer.

use super::*;

pub(in crate::tools::commands) struct Attributes<'a> {
    // Aligned allocation and boxed capabilities remain stable for the
    // entire lifetime of the native attribute list.
    pub(super) storage: Vec<usize>,
    pub(super) list: LPPROC_THREAD_ATTRIBUTE_LIST,
    pub(super) _capabilities: Option<Box<SECURITY_CAPABILITIES>>,
    pub(super) _profile: Option<&'a Profile>,
    pub(super) _stdio: &'a ChildStdio,
    pub(super) _job: &'a super::super::WindowsJob,
    pub(super) handles: Box<[HANDLE; 3]>,
    pub(super) jobs: Box<[HANDLE; 1]>,
}

impl<'a> Attributes<'a> {
    pub(in crate::tools::commands) fn new(
        profile: Option<&'a Profile>,
        stdio: &'a ChildStdio,
        job: &'a super::super::WindowsJob,
    ) -> io::Result<Self> {
        let count = if profile.is_some() { 3 } else { 2 };
        let mut bytes = 0usize;
        // SAFETY: a null list with a valid `bytes` out-pointer is the documented way to query
        // the required size; the expected ERROR_INSUFFICIENT_BUFFER result is ignored and
        // `bytes` is validated right after.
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
        // SAFETY: `list` points to `storage`, which is zero-initialised, suitably aligned for a
        // pointer and at least `bytes` long (the size the API reported), and `count` matches
        // the attributes added later.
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
            // SAFETY: `attributes.list` was initialised above; the value points to a boxed
            // SECURITY_CAPABILITIES that is owned by `attributes` and outlives the list, and
            // the size passed is that of the struct.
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
        // SAFETY: `attributes.list` is initialised; the handle array is boxed inside
        // `attributes`, so it outlives the list, and the size passed is the size of that array.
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
        // SAFETY: `attributes.list` is initialised; the one-element job handle array is boxed
        // inside `attributes`, so it outlives the list, and the size passed is the size of that
        // array.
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

    pub(in crate::tools::commands) fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.list` was initialised by InitializeProcThreadAttributeList and is
        // deleted exactly once, on drop, before its storage is freed.
        unsafe {
            DeleteProcThreadAttributeList(self.list);
        }
    }
}

// Call on a suspended child before permitting the primary thread to run.
pub(in crate::tools::commands) fn verify_appcontainer_token(
    process: &OwnedHandle,
    profile: &Profile,
) -> io::Result<()> {
    let mut raw: HANDLE = null_mut();
    // SAFETY: the process handle is valid for the call and `raw` is a valid out-pointer for the
    // returned token handle.
    if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if raw.is_null() {
        return Err(io::Error::other("Missing process token"));
    }
    // SAFETY: `raw` is a non-null token handle just returned by OpenProcessToken that nothing
    // else owns, so OwnedHandle closes it exactly once.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut enabled = 0u32;
    let mut returned = 0u32;
    // SAFETY: the token handle is live and the output buffer is a `u32` whose exact size is
    // passed.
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
    // SAFETY: a null buffer of length 0 is the documented size query; the expected
    // ERROR_INSUFFICIENT_BUFFER result is ignored and `bytes` is validated right after.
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
    // SAFETY: `storage` is zero-initialised, pointer-aligned and at least `bytes` long, which
    // is the size the previous query reported.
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
    // SAFETY: the call above succeeded, so `storage` holds an initialised
    // TOKEN_APPCONTAINER_INFORMATION; it is large enough (checked against `bytes`) and
    // pointer-aligned.
    let info = unsafe { &*storage.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
    if info.TokenAppContainer.is_null()
        // SAFETY: `info.TokenAppContainer` is non-null (checked on the previous line) and
        // points into `storage`; `profile.sid` is a valid SID owned by the profile.
        || unsafe { EqualSid(info.TokenAppContainer, profile.sid) } == 0
    {
        return Err(io::Error::other("Unexpected AppContainer identity"));
    }
    Ok(())
}
