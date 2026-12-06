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
    assert!(verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap()).is_ok());
    std::fs::write(&source, b"user edit").unwrap();
    assert!(verify_originals(&proposals, &read_approved(&root, &["input.txt"]).unwrap()).is_err());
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
    assert!(
        decode_supervised_reply(BrokerOperation::ExecuteAndPropose, &failed, Some(&original))
            .is_err()
    );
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
    let request =
        broker_request_with_script(BrokerOperation::ExecuteSnapshot, Some(&files), Some(script))
            .unwrap();
    let manifest_len = u32::from_le_bytes(request[8..12].try_into().unwrap()) as usize;
    let offset = 12 + manifest_len;
    let script_len = u32::from_le_bytes(request[offset..offset + 4].try_into().unwrap()) as usize;
    assert_eq!(script_len, script.len());
    assert_eq!(&request[offset + 4..], script.as_bytes());
    assert!(
        broker_request_with_script(BrokerOperation::ExecuteSnapshot, None, Some(script)).is_err()
    );
    assert!(
        broker_request_with_script(BrokerOperation::ExecuteSnapshot, Some(&files), None).is_err()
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
        assert!(decode_broker_reply(BrokerOperation::ExecuteSnapshot, &encoded[..len]).is_err());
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
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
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
        unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) } != 0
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
