//! Starts the broker process and the pipe it talks through.

use super::*;

pub(in crate::tools::commands) fn run_pipe_diagnostic(nonce: &str, parent_pid: u32) -> i32 {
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
    // SAFETY: `name` is a NUL-terminated UTF-16 pipe name that outlives the call; the security
    // attributes and template file are null.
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
    // SAFETY: `raw` is a valid file handle (INVALID_HANDLE_VALUE was ruled out above) that
    // nothing else owns, so OwnedHandle closes it exactly once.
    let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut server_pid = 0;
    // SAFETY: `pipe` is a live handle and `server_pid` is a valid out-pointer.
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
            if length > super::super::broker_workspace::MAX_LIFECYCLE_BYTES {
                return Err(io::Error::other("Oversized lifecycle manifest"));
            }
            let mut manifest = vec![0u8; length];
            pipe.read_exact(&mut manifest)?;
            let snapshot = super::super::broker_workspace::LifecycleSnapshot::decode(&manifest)?;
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
        if length > super::super::broker_workspace::MAX_WIRE_BYTES {
            return 2;
        }
        let mut manifest = vec![0u8; length];
        if pipe.read_exact(&mut manifest).is_err() {
            return 2;
        }
        super::super::broker_workspace::decode_wire(&manifest).and_then(|snapshot| {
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

pub(in crate::tools::commands) fn launch_pipe_broker(
    nonce: &str,
) -> io::Result<(super::super::WindowsJob, OwnedHandle, OwnedHandle)> {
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
    // SAFETY: `name` is a NUL-terminated UTF-16 pipe name that outlives the call and the
    // security attributes are null (default, non-inheritable).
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
    // SAFETY: `raw` is a valid pipe handle (INVALID_HANDLE_VALUE was ruled out above) that
    // nothing else owns, so OwnedHandle closes it exactly once.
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
    let job = super::super::WindowsJob::new_broker_supervisor()?;
    // No handle-list attribute at all. The only process attribute is
    // JOB_LIST; bInheritHandles is false for the bootstrap.
    struct JobAttribute {
        _storage: Vec<usize>,
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
    }
    impl Drop for JobAttribute {
        fn drop(&mut self) {
            // SAFETY: `self.list` was initialised by InitializeProcThreadAttributeList over
            // `_storage` and is deleted exactly once, on drop, before the storage is freed.
            unsafe {
                DeleteProcThreadAttributeList(self.list);
            }
        }
    }
    let mut bytes = 0usize;
    // SAFETY: a null list with a valid `bytes` out-pointer is the documented way to query the
    // required size; the expected ERROR_INSUFFICIENT_BUFFER result is ignored and `bytes` is
    // validated right after.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
    }
    if bytes == 0 || bytes > 64 * 1024 {
        return Err(io::Error::other("Invalid broker attribute size"));
    }
    let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    // SAFETY: `list` points to `storage`, which is zero-initialised, pointer-aligned and at
    // least `bytes` long (the size the API reported), and the count of 1 matches the single
    // attribute added below.
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let attrs = JobAttribute {
        _storage: storage,
        list,
    };
    let jobs = [job.0.as_raw_handle()];
    // SAFETY: `attrs.list` is initialised; `jobs` is a local array that outlives the call and
    // its exact size is passed.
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
    // SAFETY: STARTUPINFOEXW is a plain C struct of integers and pointers for which the
    // all-zero bit pattern is valid.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attrs.list;
    // SAFETY: PROCESS_INFORMATION is a plain C struct of handles and integers for which the
    // all-zero bit pattern is valid.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `app` and `line` are NUL-terminated UTF-16 buffers that outlive the call;
    // `startup` is initialised and `attrs.list` stays alive until the call returns; `info` is a
    // valid out-pointer.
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
    // SAFETY: CreateProcessW succeeded, so `info.hProcess` is a valid process handle that
    // nothing else owns; OwnedHandle closes it exactly once.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    // SAFETY: CreateProcessW succeeded, so `info.hThread` is a valid thread handle that nothing
    // else owns; OwnedHandle closes it exactly once.
    let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
    let mut member = 0;
    // SAFETY: both handles are live and owned by this function, and `member` is a valid
    // out-pointer.
    if unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) } == 0
        || member == 0
        // SAFETY: `thread` is the live primary-thread handle of the suspended broker owned by
        // this function.
        || unsafe { ResumeThread(thread.as_raw_handle()) } != 1
    {
        // SAFETY: `process` is a live handle owned by this function; terminating the unverified
        // broker is the intended outcome.
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
        return Err(io::Error::other("Unverified diagnostic broker launch"));
    }
    Ok((job, process, pipe))
}

pub(in crate::tools::commands) fn launch_job_process(
    executable: &std::path::Path,
    launch: ShellLaunch,
    job: super::super::WindowsJob,
) -> io::Result<(super::super::WindowsJob, OwnedHandle, CapturedStdio)> {
    let (stdio, capture) = ChildStdio::create()?;
    launch_job_process_with_stdio(executable, launch, job, stdio, capture)
}

pub(in crate::tools::commands) fn launch_job_process_with_stdio(
    executable: &std::path::Path,
    launch: ShellLaunch,
    job: super::super::WindowsJob,
    child_stdio: ChildStdio,
    capture: CapturedStdio,
) -> io::Result<(super::super::WindowsJob, OwnedHandle, CapturedStdio)> {
    let ShellLaunch {
        directory,
        line: mut command,
        environment,
        token,
    } = launch;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CreateProcessW, ResumeThread, TerminateProcess, CREATE_NO_WINDOW,
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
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
        // SAFETY: STARTUPINFOEXW is a plain C struct of integers and pointers for which the
        // all-zero bit pattern is valid.
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attrs.as_ptr();
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = stdio.stdin.as_raw_handle();
        startup.StartupInfo.hStdOutput = stdio.stdout.as_raw_handle();
        startup.StartupInfo.hStdError = stdio.stderr.as_raw_handle();
        // SAFETY: PROCESS_INFORMATION is a plain C struct of handles and integers for which the
        // all-zero bit pattern is valid.
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `app`, `command` and `cwd` are NUL-terminated UTF-16 buffers that outlive the
        // call; `startup` is initialised, its attribute list and standard handles stay alive
        // until the call returns, and `info` is a valid out-pointer. The token, if any, is live.
        let ok = unsafe {
            let flags = CREATE_SUSPENDED
                | CREATE_NO_WINDOW
                | CREATE_UNICODE_ENVIRONMENT
                | EXTENDED_STARTUPINFO_PRESENT;
            let (app, line, cwd) = (app.as_ptr(), command.as_mut_ptr(), cwd.as_ptr());
            let env = environment.as_ptr().cast();
            let start = &startup.StartupInfo;
            match token.as_ref().map(|token| token.as_raw_handle()) {
                Some(token) => CreateProcessAsUserW(
                    token,
                    app,
                    line,
                    null(),
                    null(),
                    1,
                    flags,
                    env,
                    cwd,
                    start,
                    &mut info,
                ),
                None => CreateProcessW(
                    app,
                    line,
                    null(),
                    null(),
                    1,
                    flags,
                    env,
                    cwd,
                    start,
                    &mut info,
                ),
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateProcessW succeeded, so `info.hProcess` and `info.hThread` are valid
        // handles that nothing else owns; OwnedHandle closes each exactly once.
        Ok(unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        })
    })?;
    let mut member = 0;
    let verified =
        // SAFETY: both handles are live and owned by this function, and `member` is a valid
        // out-pointer.
        unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) };
    if verified == 0 || member == 0 {
        // SAFETY: `process` is a live handle owned by this function; terminating the unverified
        // child is the intended outcome.
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
        return Err(io::Error::other("Process missing verified job membership"));
    }
    // SAFETY: `thread` is the live primary-thread handle of the suspended child owned by this
    // function.
    if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
        // SAFETY: `process` is a live handle owned by this function; terminating the child
        // after a failed resume is the intended outcome.
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
        return Err(io::Error::other(
            "Unexpected native process suspension state",
        ));
    }
    Ok((job, process, capture))
}
