//! Windows job objects: limits for a command, and an end for everything it started.

// The owned, non-inheritable handle terminates the assigned process tree on drop.
#[cfg(windows)]
pub(in crate::tools) struct WindowsJob(pub(in crate::tools) std::os::windows::io::OwnedHandle);

#[cfg(windows)]
pub(in crate::tools) fn windows_job_memory_limit(value: Option<&str>) -> std::io::Result<usize> {
    // JobMemoryLimit is aggregate committed memory, not working-set size.
    // Keep the default large enough for normal builds and allow operator tuning.
    let mib = match value {
        None => 4096usize,
        Some(value) => value
            .parse::<usize>()
            .ok()
            .filter(|n| (256..=32768).contains(n))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "LOORS_WINDOWS_JOB_MEMORY_MIB must be between 256 and 32768",
                )
            })?,
    };
    mib.checked_mul(1024 * 1024).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Windows job memory limit overflows platform size",
        )
    })
}

#[cfg(windows)]
pub(in crate::tools) fn windows_job_cpu_rate(value: Option<&str>) -> std::io::Result<u32> {
    let percent = match value {
        None => 50,
        Some(value) => value
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "LOORS_WINDOWS_JOB_CPU_PERCENT must be between 1 and 100",
                )
            })?,
    };
    Ok(percent * 100)
}

#[cfg(windows)]
impl WindowsJob {
    // A separate outer job prevents orphaned broker descendants without
    // competing with the nested AppContainer resource-control job.
    pub(in crate::tools) fn new_broker_supervisor() -> std::io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: both arguments are null (no security attributes, unnamed job); the call has no other preconditions.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `raw` is a non-null handle just returned by CreateJobObjectW that nothing else owns, so OwnedHandle takes sole ownership and closes it exactly once.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the handle is the live job owned by `job`; `info` is a fully initialised JOBOBJECT_EXTENDED_LIMIT_INFORMATION and the length passed is its exact size.
        if unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(in crate::tools) fn new() -> std::io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: null security attributes and name create a private unnamed job.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a uniquely owned handle.
        let job = Self(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) });
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        use windows_sys::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        };
        let memory_setting = match std::env::var("LOORS_WINDOWS_JOB_MEMORY_MIB") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Invalid Windows job memory configuration",
                ))
            }
        };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.BasicLimitInformation.ActiveProcessLimit = 128;
        info.JobMemoryLimit = windows_job_memory_limit(memory_setting.as_deref())?;
        // SAFETY: info points to a valid structure for this information class.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        use windows_sys::Win32::System::JobObjects::{
            JobObjectCpuRateControlInformation, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
            JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        };
        let cpu_setting = match std::env::var("LOORS_WINDOWS_JOB_CPU_PERCENT") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Invalid Windows job CPU configuration",
                ))
            }
        };
        let cpu = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous:
                windows_sys::Win32::System::JobObjects::JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
                    CpuRate: windows_job_cpu_rate(cpu_setting.as_deref())?,
                },
        };
        // SAFETY: cpu contains the rate-control structure for this information class.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectCpuRateControlInformation,
                (&cpu as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

/// Closing the job ends the processes in it. Windows starts the programs of the Microsoft Store
/// (Python among them) outside the job of whoever launches them, so those are ended here by
/// descent; otherwise a server started by a command would outlive its timeout.
#[cfg(windows)]
impl Drop for WindowsJob {
    fn drop(&mut self) {
        let members = self.member_ids();
        if members.is_empty() {
            return;
        }
        let escaped = escaped_descendants(&members, &process_table());
        for pid in escaped {
            terminate_process(pid);
        }
    }
}

#[cfg(windows)]
impl WindowsJob {
    /// The processes in the job, at most 1024.
    fn member_ids(&self) -> Vec<u32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject,
        };
        // JOBOBJECT_BASIC_PROCESS_ID_LIST: two u32 counts and then one usize for each process.
        const HEADER: usize = 8 / std::mem::size_of::<usize>();
        let mut buffer = [0usize; HEADER + 1024];
        // SAFETY: the job handle is live and owned by `self`; `buffer` is writable, aligned for
        // the structure, and its exact size in bytes is passed.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&buffer) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Vec::new();
        }
        // SAFETY: the buffer starts with two initialised u32 values.
        let listed = unsafe { *buffer.as_ptr().cast::<u32>().add(1) } as usize;
        buffer[HEADER..]
            .iter()
            .take(listed)
            .map(|pid| *pid as u32)
            .collect()
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::tools) struct ProcessEntry {
    pub(in crate::tools) pid: u32,
    pub(in crate::tools) parent: u32,
    /// When it started; `None` when Windows does not let us see it.
    pub(in crate::tools) created: Option<u64>,
}

/// The descendants of the job's members that are not in the job. Windows reuses process ids, so a
/// child counts only if it started after its parent.
#[cfg(windows)]
pub(in crate::tools) fn escaped_descendants(members: &[u32], table: &[ProcessEntry]) -> Vec<u32> {
    let own = std::process::id();
    let created = |pid: u32| table.iter().find(|p| p.pid == pid).and_then(|p| p.created);
    let mut family = members.to_vec();
    let mut escaped = Vec::new();
    let mut next = 0;
    while next < family.len() {
        let parent = family[next];
        next += 1;
        let Some(parent_created) = created(parent) else {
            continue;
        };
        for child in table.iter().filter(|p| p.parent == parent) {
            if child.pid != own
                && !family.contains(&child.pid)
                && child.created.is_some_and(|at| at >= parent_created)
            {
                family.push(child.pid);
                escaped.push(child.pid);
            }
        }
    }
    escaped
}

#[cfg(windows)]
fn process_table() -> Vec<ProcessEntry> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: the call takes plain integers; the result is checked right after.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    // SAFETY: `raw` is a valid handle that nothing else owns.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut table = Vec::new();
    // SAFETY: the snapshot is live and `entry` is writable with its size set, as the API asks.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    while more {
        table.push(ProcessEntry {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            created: process_created(entry.th32ProcessID),
        });
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    table
}

#[cfg(windows)]
fn open_process(pid: u32, access: u32) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    // SAFETY: OpenProcess takes plain integers; the returned handle is checked for null.
    let raw = unsafe { windows_sys::Win32::System::Threading::OpenProcess(access, 0, pid) };
    // SAFETY: `raw` is a non-null handle that nothing else owns.
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}

#[cfg(windows)]
fn process_created(pid: u32) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut created = FILETIME::default();
    let (mut exited, mut kernel, mut user) = (created, created, created);
    // SAFETY: the handle is live and the four out-pointers are valid locals.
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[cfg(windows)]
fn terminate_process(pid: u32) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{TerminateProcess, PROCESS_TERMINATE};
    if let Some(process) = open_process(pid, PROCESS_TERMINATE) {
        // SAFETY: the handle is live and was opened with the right to terminate.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    }
}
