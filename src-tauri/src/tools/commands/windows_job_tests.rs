//! Limits of a job and the end of its processes.

use super::windows_job::{escaped_descendants, ProcessEntry};

use super::windows_job::{windows_job_cpu_rate, windows_job_memory_limit};
use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;
use tokio::process::Command;
use windows_sys::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

#[test]
fn job_cpu_configuration_rejects_invalid_values() {
    assert_eq!(windows_job_cpu_rate(None).unwrap(), 5000);
    assert_eq!(windows_job_cpu_rate(Some("1")).unwrap(), 100);
    assert_eq!(windows_job_cpu_rate(Some("100")).unwrap(), 10000);
    for value in ["0", "101", "-1", "unlimited", ""] {
        assert!(windows_job_cpu_rate(Some(value)).is_err());
    }
}

#[test]
fn job_cpu_hard_cap_is_applied() {
    use windows_sys::Win32::System::JobObjects::{
        JobObjectCpuRateControlInformation, QueryInformationJobObject,
        JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
        JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
    };
    let job = WindowsJob::new().expect("create job");
    let mut info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
    // SAFETY: the job handle is live and owned by `job`; `info` is a valid, writable struct
    // whose exact size is passed, and the return-length pointer is null, which the API allows.
    let ok = unsafe {
        QueryInformationJobObject(
            job.0.as_raw_handle(),
            JobObjectCpuRateControlInformation,
            (&mut info as *mut JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(ok, 0);
    let flags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
    assert_eq!(info.ControlFlags & flags, flags);
    // SAFETY: the CPU-rate union member is initialised by the query above, which enabled rate
    // control (asserted just before).
    let rate = unsafe { info.Anonymous.CpuRate };
    assert!((100..=10000).contains(&rate));
}

#[test]
fn job_memory_configuration_rejects_invalid_values() {
    assert_eq!(
        windows_job_memory_limit(Some("512")).unwrap(),
        512 * 1024 * 1024
    );
    assert!(windows_job_memory_limit(Some("0")).is_err());
    assert!(windows_job_memory_limit(Some("128")).is_err());
    assert!(windows_job_memory_limit(Some("32769")).is_err());
    assert!(windows_job_memory_limit(Some("unlimited")).is_err());
}

#[tokio::test]
async fn atomic_job_child_can_run() {
    let root = tempfile::tempdir().unwrap();
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "[Console]::Write('loors-job-ok')",
    ])
    .current_dir(root.path());
    restrict_shell_environment(&mut cmd);
    let output = bounded_output(&mut cmd, 15)
        .await
        .expect("atomic process output");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"loors-job-ok");
}

#[tokio::test]
async fn closing_job_terminates_child_and_descendant() {
    let root = tempfile::tempdir().unwrap();
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command",
            "$p = Start-Process powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 120' -WindowStyle Hidden -PassThru; [Console]::WriteLine($p.Id); Start-Sleep -Seconds 120"])
            .current_dir(root.path());
    restrict_shell_environment(&mut cmd);
    let mut child = NativeBackgroundShell::start(&cmd).expect("spawn parent");
    fn open(pid: u32) -> OwnedHandle {
        // SAFETY: OpenProcess takes plain integers; the returned handle is checked for null
        // right after.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        assert!(!raw.is_null(), "open process");
        // SAFETY: `raw` is a non-null handle just returned by OpenProcess that nothing else
        // owns, so OwnedHandle closes it exactly once.
        unsafe { OwnedHandle::from_raw_handle(raw) }
    }
    let parent = open(child.id());
    let pid: u32 = tokio::time::timeout(Duration::from_secs(30), async {
        let mut bytes = Vec::new();
        loop {
            let (stdout, _, status) = child.poll().expect("poll parent");
            bytes.extend(stdout);
            assert!(bytes.len() <= 1024, "unexpected stdout");
            if let Some(end) = bytes.iter().position(|&byte| byte == b'\n') {
                break String::from_utf8_lossy(&bytes[..end])
                    .trim()
                    .parse()
                    .expect("descendant PID");
            }
            assert!(status.is_none(), "parent exited prematurely");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("descendant PID timeout");
    let descendant = open(pid);
    assert!(child.contains_process(parent.as_raw_handle()));
    assert!(child.contains_process(descendant.as_raw_handle()));
    drop(child);
    // SAFETY: both handles are live and owned by the closure for the duration of the waits.
    let result = tokio::task::spawn_blocking(move || unsafe {
        (
            WaitForSingleObject(parent.as_raw_handle(), 15_000),
            WaitForSingleObject(descendant.as_raw_handle(), 15_000),
        )
    })
    .await
    .expect("process wait task");
    assert_eq!(result, (0, 0), "parent and descendant must terminate");
}

#[test]
fn only_descendants_started_after_their_parent_are_ended() {
    let entry = |pid, parent, created| ProcessEntry {
        pid,
        parent,
        created,
    };
    let table = [
        entry(10, 1, Some(100)),
        entry(11, 10, Some(110)),
        entry(12, 11, Some(120)),
        entry(13, 12, Some(130)),
        // Its parent's id was reused: it is older than the process that has it now.
        entry(20, 10, Some(50)),
        entry(21, 10, None),
        entry(30, 1, Some(140)),
    ];
    assert_eq!(escaped_descendants(&[10, 11], &table), vec![12, 13]);
    assert!(escaped_descendants(&[], &table).is_empty());
}

/// A program of the Microsoft Store runs outside the job of its parent. Here the child starts
/// before its parent enters the job, which leaves it outside in the same way.
#[test]
fn closing_job_terminates_a_descendant_outside_it() {
    use std::io::BufRead;
    use std::process::Stdio;
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, IsProcessInJob};
    let mut parent = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$p = Start-Process powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 120' -WindowStyle Hidden -PassThru; [Console]::WriteLine($p.Id); Start-Sleep -Seconds 120"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn parent");
    let mut line = String::new();
    std::io::BufReader::new(parent.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let pid: u32 = line.trim().parse().expect("descendant PID");
    // SAFETY: OpenProcess takes plain integers; the handle is checked for null and then owned.
    let child = unsafe {
        let raw = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        assert!(!raw.is_null(), "open descendant");
        OwnedHandle::from_raw_handle(raw)
    };
    let job = WindowsJob::new_broker_supervisor().unwrap();
    let mut inside = 1;
    // SAFETY: every handle is live and `inside` is a valid out-pointer.
    unsafe {
        assert_ne!(
            AssignProcessToJobObject(job.0.as_raw_handle(), parent.as_raw_handle()),
            0
        );
        assert_ne!(
            IsProcessInJob(child.as_raw_handle(), job.0.as_raw_handle(), &mut inside),
            0
        );
    }
    assert_eq!(inside, 0, "the descendant must be outside the job");
    drop(job);
    parent.wait().unwrap();
    // SAFETY: the handle is live for the whole wait.
    let ended = unsafe { WaitForSingleObject(child.as_raw_handle(), 15_000) };
    assert_eq!(ended, 0, "the descendant must terminate");
}
