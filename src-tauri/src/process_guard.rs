//! Keeps helper processes (llama-server, the agent's browser) from outliving Loors.
//!
//! A normal exit stops them, but a crash, a forced close or an update installer does not run
//! that cleanup, and an orphaned llama-server keeps the model in RAM and VRAM. On Windows the
//! children are bound to a job object that the OS closes with Loors; at startup any leftover
//! runtime from an earlier run is stopped.

use std::path::Path;

#[cfg(windows)]
mod job {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HANDLE;

    struct AppJob(HANDLE);
    // SAFETY: the handle is only passed to thread-safe Win32 calls and is never closed.
    unsafe impl Send for AppJob {}
    // SAFETY: see above; the handle value itself is immutable.
    unsafe impl Sync for AppJob {}

    static JOB: OnceLock<Option<AppJob>> = OnceLock::new();

    fn create() -> Option<AppJob> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: null security attributes and name create a private unnamed job.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return None;
        }
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `handle` is the live job created above and `info` is a fully initialised
        // structure of the size passed.
        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        // The handle is kept open for the life of the process: when Loors dies for any
        // reason Windows closes it and, with it, every process assigned to the job.
        (ok != 0).then_some(AppJob(handle))
    }

    pub(super) fn bind(child: &tokio::process::Child) {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        let Some(job) = JOB.get_or_init(create) else {
            return;
        };
        let Some(process) = child.raw_handle() else {
            return;
        };
        // SAFETY: both handles are live; the process handle belongs to `child`, which the
        // caller keeps alive for the duration of the call.
        let _ = unsafe { AssignProcessToJobObject(job.0, process) };
    }
}

/// Makes `child` die with Loors, however Loors ends. Best effort; a no-op off Windows.
pub(crate) fn bind_to_app_lifetime(child: &tokio::process::Child) {
    #[cfg(windows)]
    job::bind(child);
    #[cfg(not(windows))]
    let _ = child;
}

/// Stops Loors-managed runtimes left running by an earlier instance that ended abnormally.
/// Only processes started from `runtime_dir` whose parent no longer exists are touched.
/// Returns how many were stopped.
pub(crate) fn reap_orphaned_runtimes(runtime_dir: &Path) -> usize {
    use sysinfo::{ProcessesToUpdate, System};
    if runtime_dir.as_os_str().is_empty() {
        return 0;
    }
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let mut stopped = 0;
    for process in system.processes().values() {
        let Some(exe) = process.exe() else { continue };
        if !exe.starts_with(runtime_dir) {
            continue;
        }
        let orphaned = process
            .parent()
            .is_none_or(|parent| system.process(parent).is_none());
        if orphaned && process.kill() {
            stopped += 1;
        }
    }
    stopped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaping_a_directory_with_no_runtimes_stops_nothing() {
        let dir = std::env::temp_dir().join("loors-no-such-runtime-dir");
        assert_eq!(reap_orphaned_runtimes(&dir), 0);
        assert_eq!(reap_orphaned_runtimes(Path::new("")), 0);
    }
}
