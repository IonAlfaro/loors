//! Keeps helper processes (llama-server, the agent's browser) from outliving Loors.
//!
//! A normal exit stops them, but a crash, a forced close or an update installer does not run
//! that cleanup, and an orphaned llama-server keeps the model in RAM and VRAM. On Windows the
//! children are bound to a job object that the OS closes with Loors; on Linux the kernel kills
//! them when Loors dies (parent-death signal); at startup any leftover runtime from an earlier
//! run is stopped.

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

/// Arranges, before `cmd` is spawned, for the child to die with Loors. On Linux the kernel
/// sends SIGKILL to the child when the thread that spawned it ends, which covers crashes,
/// `kill -9` and test processes that exit without dropping the child. Call it from a thread
/// that lives as long as the child should (a tokio worker, not a `spawn_blocking` thread).
/// Elsewhere it does nothing; pair it with [`bind_to_app_lifetime`] after the spawn.
pub(crate) fn die_with_app(cmd: &mut tokio::process::Command) {
    #[cfg(target_os = "linux")]
    {
        let parent = std::process::id();
        // SAFETY: the closure runs in the forked child before exec and only makes
        // async-signal-safe syscalls (prctl, getppid, kill), allocating nothing.
        unsafe {
            cmd.pre_exec(move || {
                use rustix::process::{
                    getppid, kill_process, set_parent_process_death_signal, Signal,
                };
                set_parent_process_death_signal(Some(Signal::KILL))?;
                // Loors may have died between fork and prctl; then nobody would signal us.
                if getppid().map(|pid| pid.as_raw_pid() as u32) != Some(parent) {
                    if let Some(me) = rustix::process::Pid::from_raw(std::process::id() as i32) {
                        let _ = kill_process(me, Signal::KILL);
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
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

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_bound_with_die_with_app_dies_when_its_spawner_ends() {
        // The spawner thread plays Loors: when it ends, the kernel must kill the child.
        let pid = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut cmd = tokio::process::Command::new("sleep");
                cmd.arg("30");
                die_with_app(&mut cmd);
                let child = cmd.spawn().expect("spawn sleep");
                let pid = child.id().expect("pid");
                std::mem::forget(child); // no kill_on_drop, no reaping: only the kernel acts
                pid
            })
        })
        .join()
        .unwrap();
        let alive = |pid: u32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .map(|stat| {
                    !stat
                        .rsplit(')')
                        .next()
                        .unwrap_or("")
                        .trim_start()
                        .starts_with('Z')
                })
                .unwrap_or(false)
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while alive(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            !alive(pid),
            "sleep {pid} outlived the thread that spawned it"
        );
    }

    #[test]
    fn reaping_a_directory_with_no_runtimes_stops_nothing() {
        let dir = std::env::temp_dir().join("loors-no-such-runtime-dir");
        assert_eq!(reap_orphaned_runtimes(&dir), 0);
        assert_eq!(reap_orphaned_runtimes(Path::new("")), 0);
    }
}
