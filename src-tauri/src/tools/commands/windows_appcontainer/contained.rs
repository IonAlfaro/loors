//! A process inside the container, from its launch to its end.

use super::*;

// Streaming shell uses the same atomic creation path as bounded
// commands. The job handle is owned by this object until cancellation.
pub(crate) struct NativeBackgroundShell {
    _job: super::super::WindowsJob,
    process: OwnedHandle,
    capture: CapturedStdio,
}

impl NativeBackgroundShell {
    pub(crate) fn start(command: &tokio::process::Command) -> io::Result<Self> {
        let launch = shell_launch_spec(command)?;
        let (job, process, capture) = launch_job_process(
            &native_powershell()?,
            launch,
            super::super::WindowsJob::new()?,
        )?;
        Ok(Self {
            _job: job,
            process,
            capture,
        })
    }

    pub(crate) fn id(&self) -> u32 {
        // SAFETY: `self.process` is a live handle owned by `self`.
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(self.process.as_raw_handle()) }
    }

    #[cfg(test)]
    pub(crate) fn contains_process(&self, process: HANDLE) -> bool {
        let mut member = 0;
        // SAFETY: `process` is a handle supplied by the test and `self._job` holds a live job
        // handle; `member` is a valid out-pointer.
        (unsafe {
            windows_sys::Win32::System::JobObjects::IsProcessInJob(
                process,
                self._job.0.as_raw_handle(),
                &mut member,
            )
        }) != 0
            && member != 0
    }

    /// Whether nothing that it started can print any more.
    pub(crate) fn output_closed(&self) -> bool {
        self.capture.stdout.closed && self.capture.stderr.closed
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
        // SAFETY: `self.process` is a live handle owned by `self`; a zero timeout makes the
        // wait a non-blocking poll.
        let status = match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => None,
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                // SAFETY: `self.process` is a live handle owned by `self` and `code` is a valid
                // out-pointer.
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
pub(in crate::tools::commands) struct ContainedProcess {
    pub(super) job: Option<super::super::WindowsJob>,
    pub(super) process: OwnedHandle,
    // Drop the pinned directory before Profile removes its workspace.
    pub(super) pinned_workspace: Option<std::fs::File>,
    pub(super) _profile: Profile,
    pub(super) workspace: Option<std::path::PathBuf>,
    pub(super) stdio: CapturedStdio,
}

impl ContainedProcess {
    pub(in crate::tools::commands) fn launch(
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

    pub(in crate::tools::commands) fn launch_in_private_workspace(
        executable: &std::path::Path,
        command_line: &str,
    ) -> io::Result<Self> {
        Self::launch_with_staged_files(executable, command_line, &[])
    }

    // No real project ACL changes. Failure to stage any approved input
    // aborts the launch and lets Profile clean up the private directory.
    pub(in crate::tools::commands) fn launch_with_staged_files(
        executable: &std::path::Path,
        command_line: &str,
        files: &[super::super::broker_workspace::ApprovedFile<'_>],
    ) -> io::Result<Self> {
        let profile = Profile::create()?;
        let workspace = profile.private_workspace()?;
        super::super::broker_workspace::stage(&workspace, files)?;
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
    pub(in crate::tools::commands) fn launch_with_lifecycle(
        executable: &std::path::Path,
        command_line: &str,
        snapshot: &super::super::broker_workspace::LifecycleSnapshot,
    ) -> io::Result<Self> {
        let profile = Profile::create()?;
        let workspace = profile.private_workspace()?;
        super::super::broker_workspace::stage_lifecycle(&workspace, snapshot)?;
        let verified_root = workspace.canonicalize()?;
        Self::launch_with_profile(
            profile,
            executable,
            command_line,
            &workspace,
            Some(verified_root),
        )
    }

    pub(in crate::tools::commands) fn workspace(&self) -> Option<&std::path::Path> {
        self.workspace.as_deref()
    }

    pub(in crate::tools::commands) fn launch_with_profile(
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
            .map(super::super::broker_workspace::open_native_directory)
            .transpose()?;
        let job = super::super::WindowsJob::new()?;
        let (child_stdio, stdio) = ChildStdio::create()?;
        // Persist uncertainty BEFORE creation. Even with atomic job
        // membership, a crash is not proof that termination has finished.
        profile.lease.mark(false)?;
        profile.cleanup_safe = false;
        let launch = child_stdio.with_inheritance(|child_stdio| {
            let attrs = profile.attributes(child_stdio, &job)?;
            // SAFETY: STARTUPINFOEXW is a plain C struct of integers and pointers for which the
            // all-zero bit pattern is valid.
            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attrs.as_ptr();
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = child_stdio.stdin.as_raw_handle();
            startup.StartupInfo.hStdOutput = child_stdio.stdout.as_raw_handle();
            startup.StartupInfo.hStdError = child_stdio.stderr.as_raw_handle();
            // SAFETY: PROCESS_INFORMATION is a plain C struct of handles and integers for which
            // the all-zero bit pattern is valid.
            let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // An explicit Unicode environment prevents inheriting secrets.
            let environment = container_environment_block();
            // SAFETY: `app`, `line`, `cwd` and `environment` are NUL-terminated UTF-16 buffers
            // that outlive the call; `startup` is fully initialised, its attribute list and
            // standard handles stay alive until the call returns, and `info` is a valid
            // out-pointer.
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
            // SAFETY: CreateProcessW succeeded, so `info.hProcess` is a valid process handle
            // that nothing else owns; OwnedHandle closes it exactly once.
            let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
            // SAFETY: CreateProcessW succeeded, so `info.hThread` is a valid thread handle that
            // nothing else owns; OwnedHandle closes it exactly once.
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
            // SAFETY: both handles are live and owned by this function, and `member` is a valid
            // out-pointer.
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
            // SAFETY: `process` is a live handle owned by this function; terminating the
            // unverified child is the intended outcome.
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
            let exited = process_has_exited(&process, 5000);
            let drained = terminate_and_drain_job(&job);
            profile.cleanup_safe = exited && drained;
            return Err(error);
        }
        // SAFETY: `thread` is the live primary-thread handle of the suspended child owned by
        // this function.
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
    pub(in crate::tools::commands) fn capture(
        mut self,
        timeout: std::time::Duration,
    ) -> io::Result<CapturedOutput> {
        self.capture_inner(timeout)
    }

    // Export only after every process in the job is confirmed dead.
    // Keep the profile alive until the verified reads are complete.
    pub(in crate::tools::commands) fn capture_with_proposals(
        mut self,
        timeout: std::time::Duration,
        original: &super::super::broker_workspace::ApprovedSnapshot,
    ) -> io::Result<(
        CapturedOutput,
        Vec<super::super::broker_workspace::ProposedReplacement>,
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
        super::super::broker_workspace::verify_native_handle(pinned, root, true)?;
        let approved = original.files();
        let names: Vec<_> = approved.iter().map(|file| file.relative).collect();
        let modified = super::super::broker_workspace::read_verified_root(root, &names)?;
        let proposals = super::super::broker_workspace::propose(original, modified)?;
        Ok((output, proposals))
    }

    pub(in crate::tools::commands) fn capture_lifecycle_changes(
        self,
        timeout: std::time::Duration,
        original: &super::super::broker_workspace::LifecycleSnapshot,
    ) -> io::Result<(
        CapturedOutput,
        Vec<super::super::broker_workspace::LifecycleChange>,
    )> {
        let (output, modified) = self.capture_lifecycle_snapshot(timeout, original)?;
        Ok((output, original.changes(modified)?))
    }

    pub(in crate::tools::commands) fn capture_lifecycle_snapshot(
        mut self,
        timeout: std::time::Duration,
        original: &super::super::broker_workspace::LifecycleSnapshot,
    ) -> io::Result<(
        CapturedOutput,
        super::super::broker_workspace::LifecycleSnapshot,
    )> {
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
        super::super::broker_workspace::verify_native_handle(pinned, root, true)?;
        let modified =
            super::super::broker_workspace::read_lifecycle_root(root, &original.paths(), true)?;
        Ok((output, modified))
    }

    pub(in crate::tools::commands) fn capture_inner(
        &mut self,
        timeout: std::time::Duration,
    ) -> io::Result<CapturedOutput> {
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

    pub(in crate::tools::commands) fn wait(&self, milliseconds: u32) -> io::Result<Option<u32>> {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        // SAFETY: `self.process` is a live handle owned by `self`.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), milliseconds) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                // SAFETY: `self.process` is a live handle owned by `self` and `code` is a valid
                // out-pointer.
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

pub(in crate::tools::commands) fn process_has_exited(
    process: &OwnedHandle,
    timeout_ms: u32,
) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: `process` is a live handle owned by the caller.
    (unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) }) == WAIT_OBJECT_0
}

pub(in crate::tools::commands) fn job_is_empty(job: &super::super::WindowsJob) -> io::Result<bool> {
    use windows_sys::Win32::System::JobObjects::{
        JobObjectBasicAccountingInformation, QueryInformationJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    };
    // SAFETY: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION is a plain C struct of integers for which
    // the all-zero bit pattern is valid.
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the job handle is live and owned by the caller; `info` is a valid, writable
    // struct whose exact size is passed, and the return-length pointer is null, which the API
    // allows.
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
pub(in crate::tools::commands) fn terminate_and_drain_job(job: &super::super::WindowsJob) -> bool {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    // Even if termination reports an error, an already empty job is safe.
    // SAFETY: `job` holds a live job handle owned by the caller; terminating it is the intended
    // cleanup.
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

/// Double-NUL terminated Unicode environment for the AppContainer child.
///
/// It is not empty on purpose: recent Windows builds make `CreateProcessW` fail with
/// `ERROR_ENVVAR_NOT_FOUND` (203) for an AppContainer token unless `LOCALAPPDATA` is present
/// (measured on Windows 11 build 26300; `SystemRoot` alone, or `USERPROFILE`, `APPDATA`,
/// `TEMP` and `TMP`, are not enough). Both values are plain paths, not secrets, and the
/// container has no access to them. Nothing else is inherited.
pub(in crate::tools::commands) fn container_environment_block() -> Vec<u16> {
    let mut block = Vec::new();
    for name in ["SystemRoot", "LOCALAPPDATA"] {
        if let Some(value) = std::env::var_os(name) {
            use std::os::windows::ffi::OsStrExt;
            block.extend(name.encode_utf16());
            block.push(u16::from(b'='));
            block.extend(value.encode_wide().filter(|unit| *unit != 0));
            block.push(0);
        }
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}
