//! A process inside the container: what it reads, writes and leaves behind.

use super::*;

#[test]
#[ignore = "requires a Windows user profile with AppContainer support"]
pub(super) fn native_lifecycle_execution_exports_only_explicitly_selected_paths() {
    use super::super::super::broker_workspace::{read_lifecycle_root, LifecycleChange};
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
pub(super) fn contained_process_runs_with_verified_token_and_job() {
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32");
    let cmd = system.join("cmd.exe");
    let child = ContainedProcess::launch(&cmd, "cmd.exe /d /c exit 37", &system)
        .expect("launch AppContainer");
    assert_eq!(child.wait(15000).unwrap(), Some(37));
}

#[test]
#[ignore = "requires a Windows user profile with AppContainer support"]
pub(super) fn private_workspace_can_be_written_without_touching_original_project() {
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
pub(super) fn contained_process_reads_only_staged_input_and_changes_private_copy() {
    let original = tempfile::tempdir().unwrap();
    let source = original.path().join("input.txt");
    std::fs::write(&source, b"approved-input").unwrap();
    let bytes = std::fs::read(&source).unwrap();
    let files = [super::super::super::broker_workspace::ApprovedFile {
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
pub(super) fn exports_replacements_without_touching_original_project() {
    use super::super::super::broker_workspace::{read_approved, verify_originals};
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
    assert!(verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap()).is_ok());
    std::fs::write(&source, b"user edit").unwrap();
    assert!(verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap()).is_err());
}

#[test]
#[ignore = "requires a Windows user profile with AppContainer support"]
pub(super) fn job_is_empty_after_termination() {
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32");
    let cmd = system.join("cmd.exe");
    let child = ContainedProcess::launch(&cmd, "cmd.exe /d /c exit 0", &system)
        .expect("launch AppContainer");
    assert_eq!(child.wait(15000).unwrap(), Some(0));
    assert!(terminate_and_drain_job(child.job.as_ref().unwrap()));
}

#[test]
pub(super) fn only_child_pipe_ends_are_inheritable_during_launch() {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
    fn inheritable(handle: HANDLE) -> bool {
        let mut flags = 0;
        // SAFETY: `handle` is a live handle owned by the test and `flags` is a valid
        // out-pointer.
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
pub(super) fn launch_failure_closes_both_child_output_handles() {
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
pub(super) fn captures_separate_output_and_exit_status() {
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
pub(super) fn capture_drains_output_after_limit() {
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
pub(super) async fn generic_windows_launcher_refuses_unmigrated_programs() {
    let mut command = tokio::process::Command::new("not-a-supported-loors-tool");
    let error = super::super::super::bounded_output(&mut command, 1)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}

#[test]
pub(super) fn native_tool_argv_preserves_quotes_and_trailing_backslashes() {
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
    // SAFETY: `line` is a NUL-terminated UTF-16 string that outlives the call and `count` is a
    // valid out-pointer; the returned array is released with LocalFree below.
    let raw = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
    assert!(!raw.is_null());
    let actual: Vec<_> = (0..count as usize)
        // SAFETY: `index` is below `count`, so `raw.add(index)` stays inside the array
        // CommandLineToArgvW returned, and each element is a NUL-terminated string.
        .map(|index| read_native_wide(unsafe { *raw.add(index) }).unwrap())
        .collect();
    // SAFETY: `raw` was allocated by CommandLineToArgvW, which requires LocalFree; it is not
    // used afterwards.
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
pub(super) async fn native_input_is_delivered_and_eof_is_observed() {
    let root = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("powershell");
    command.args(["-NoProfile", "-NonInteractive", "-Command",
                "$s=[Console]::OpenStandardInput(); $m=New-Object IO.MemoryStream; $s.CopyTo($m); [Console]::Write($m.Length)"])
                .current_dir(root.path());
    super::super::super::restrict_shell_environment(&mut command);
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
pub(super) async fn native_input_cannot_block_timeout_when_child_does_not_read() {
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
    super::super::super::restrict_shell_environment(&mut command);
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
pub(super) fn native_shell_preserves_script_and_explicit_environment() {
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
pub(super) async fn native_host_shell_preserves_output_exit_status_and_bounds() {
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
    super::super::super::restrict_shell_environment(&mut command);
    let output = host_shell_output(&command, 15, 5).await.unwrap();
    assert_eq!(output.status.code(), Some(17));
    assert_eq!(output.stdout, b"01234\n... [truncated]");
    assert_eq!(output.stderr, b"stder\n... [truncated]");
}

#[tokio::test]
#[ignore = "requires Windows PowerShell and native job-list support"]
pub(super) async fn native_host_shell_times_out() {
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
    super::super::super::restrict_shell_environment(&mut command);
    let start = std::time::Instant::now();
    let error = host_shell_output(&command, 1, 1024).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
pub(super) fn lifecycle_reply_requires_complete_authorized_path_set_and_success() {
    use super::super::super::broker_workspace::{read_lifecycle_root, LifecycleChange};
    let before = tempfile::tempdir().unwrap();
    let after = tempfile::tempdir().unwrap();
    let before_root = before.path().canonicalize().unwrap();
    let after_root = after.path().canonicalize().unwrap();
    std::fs::write(before_root.join("delete.txt"), b"before").unwrap();
    std::fs::write(after_root.join("create.txt"), b"").unwrap();
    let original = read_lifecycle_root(&before_root, &["delete.txt", "create.txt"], true).unwrap();
    let modified = read_lifecycle_root(&after_root, &["delete.txt", "create.txt"], true).unwrap();
    let request = lifecycle_request(&original, "exit 0").unwrap();
    assert_eq!(&request[..8], &BrokerOperation::ExecuteLifecycle.frame());
    assert!(
        broker_request_with_script(BrokerOperation::ExecuteLifecycle, None, Some("exit 0"))
            .is_err()
    );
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
        assert!(decode_lifecycle_reply(&original, &make_reply(invalid.encode().unwrap())).is_err());
    }
    let mut failed = valid.clone();
    failed[8..12].copy_from_slice(&7u32.to_le_bytes());
    assert!(decode_lifecycle_reply(&original, &failed).is_err());
    let mut trailing = valid;
    trailing.push(0);
    assert!(decode_lifecycle_reply(&original, &trailing).is_err());
}
