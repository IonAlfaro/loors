//! The broker's requests and answers.

use super::*;

#[test]
pub(super) fn proposal_response_requires_success_and_rejects_unapproved_files() {
    let original = [super::super::super::broker_workspace::ApprovedFile {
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
        let wire = super::super::super::broker_workspace::encode_wire(&[
            super::super::super::broker_workspace::ApprovedFile {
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
pub(super) fn isolated_proposal_execution_never_applies_changes_to_project() {
    let root = tempfile::tempdir().unwrap();
    let original_path = root.path().join("input.txt");
    std::fs::write(&original_path, b"before").unwrap();
    let snapshot =
        super::super::super::broker_workspace::read_approved(root.path(), &["input.txt"]).unwrap();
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
pub(super) fn execution_request_requires_script_and_manifest_and_preserves_exact_bytes() {
    let files = [super::super::super::broker_workspace::ApprovedFile {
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
pub(super) fn change_envelope_requires_exact_nonempty_manifest_and_successful_exit() {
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
pub(super) fn empty_outer_job_is_verified_before_release() {
    let job = super::super::super::WindowsJob::new_broker_supervisor().unwrap();
    assert!(job_is_empty(&job).unwrap());
    assert!(terminate_and_drain_job(&job));
}

#[test]
pub(super) fn execution_reply_preserves_binary_streams_and_rejects_malformed_frames() {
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
pub(super) fn isolated_execution_reads_and_changes_only_private_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("input.txt");
    std::fs::write(&path, b"original").unwrap();
    let snapshot =
        super::super::super::broker_workspace::read_approved(root.path(), &["input.txt"]).unwrap();
    let output = execute_snapshot(&snapshot,
                "$x = [IO.File]::ReadAllText('input.txt'); [Console]::Write($x); [IO.File]::WriteAllText('input.txt','changed'); exit 7")
                .unwrap();
    assert_eq!(output.exit_code, 7);
    assert_eq!(output.stdout, b"original");
    assert_eq!(std::fs::read(path).unwrap(), b"original");
}

#[test]
pub(super) fn snapshot_request_requires_valid_nonempty_manifest_and_no_other_payload() {
    let files = [super::super::super::broker_workspace::ApprovedFile {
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
    let decoded = super::super::super::broker_workspace::decode_wire(&request[12..]).unwrap();
    assert_eq!(decoded.files()[0].relative, "src/a.txt");
    assert_eq!(decoded.files()[0].bytes, b"test\0bytes");
    assert!(broker_request(BrokerOperation::VerifySnapshot, None).is_err());
    assert!(broker_request(BrokerOperation::VerifySnapshot, Some(&[])).is_err());
    assert!(broker_request(BrokerOperation::SelfTest, Some(&files)).is_err());
}

#[test]
#[ignore = "requires a Windows user profile with AppContainer support"]
pub(super) fn verified_snapshot_staging_preserves_binary_data() {
    let input = [
        super::super::super::broker_workspace::ApprovedFile {
            relative: "src/a.bin",
            bytes: b"\0\xff",
        },
        super::super::super::broker_workspace::ApprovedFile {
            relative: "src/b.txt",
            bytes: b"",
        },
    ];
    let wire = super::super::super::broker_workspace::encode_wire(&input).unwrap();
    let snapshot = super::super::super::broker_workspace::decode_wire(&wire).unwrap();
    verify_staged_snapshot(&snapshot).unwrap();
}

#[test]
pub(super) fn broker_success_requires_matching_status_and_exact_frame() {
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
pub(super) fn typed_broker_frames_reject_unknown_version_operation_and_flags() {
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
pub(super) fn staged_read_fixture_is_visible_only_inside_private_workspace() {
    staged_read_test().unwrap();
}

#[test]
pub(super) fn diagnostic_pipe_name_accepts_only_fixed_local_namespace_and_hex_nonce() {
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
pub(super) fn broker_environment_is_sorted_and_only_requests_allowed_names() {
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
pub(super) fn fixed_broker_command_line_parses_as_single_json_argument() {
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
    // SAFETY: `command` is a NUL-terminated UTF-16 string that outlives the call and `count` is
    // a valid out-pointer; the returned array is released with LocalFree below.
    let raw = unsafe { CommandLineToArgvW(command.as_ptr(), &mut count) };
    assert!(!raw.is_null());
    let args = (|| -> io::Result<Vec<std::ffi::OsString>> {
        if count != 3 {
            return Err(io::Error::other("Unexpected broker argument count"));
        }
        (0..count as usize)
            // SAFETY: `index` is below `count`, so `raw.add(index)` stays inside the array
            // CommandLineToArgvW returned, and each element is a NUL-terminated string.
            .map(|index| read_native_wide(unsafe { *raw.add(index) }))
            .collect()
    })();
    // SAFETY: `raw` was allocated by CommandLineToArgvW, which requires LocalFree; it is not
    // used afterwards.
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
pub(super) fn job_membership_exists_before_resume_and_closing_job_kills_child() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };
    let mut profile = Profile::create().unwrap();
    let workspace = profile.private_workspace().unwrap();
    let job = super::super::super::WindowsJob::new().unwrap();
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
    let environment = super::super::contained::container_environment_block();
    profile.lease.mark(false).unwrap();
    profile.cleanup_safe = false;
    let (process, _thread) = stdio
        .with_inheritance(|stdio| {
            let attrs = profile.attributes(stdio, &job)?;
            // SAFETY: STARTUPINFOEXW is a plain C struct of integers and pointers for which the
            // all-zero bit pattern is valid.
            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = attrs.as_ptr();
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = stdio.stdin.as_raw_handle();
            startup.StartupInfo.hStdOutput = stdio.stdout.as_raw_handle();
            startup.StartupInfo.hStdError = stdio.stderr.as_raw_handle();
            // SAFETY: PROCESS_INFORMATION is a plain C struct of handles and integers for which
            // the all-zero bit pattern is valid.
            let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: `app`, `command` and `cwd` are NUL-terminated UTF-16 buffers that outlive
            // the call; `startup` is initialised, its attribute list and standard handles stay
            // alive until the call returns, and `info` is a valid out-pointer.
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
            // SAFETY: CreateProcessW succeeded, so `info.hProcess` and `info.hThread` are valid
            // handles that nothing else owns; OwnedHandle closes each exactly once.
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
        // SAFETY: both handles are live and owned by the test, and `member` is a valid
        // out-pointer.
        unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut member) } != 0
            && member != 0;
    let was_suspended = !process_has_exited(&process, 0);
    drop(job);
    let killed_by_job = process_has_exited(&process, 5000);
    if !killed_by_job {
        // Even a regression in the test must not leave a suspended process.
        // SAFETY: `process` is a live handle owned by the test; terminating a leftover
        // suspended child is the intended cleanup.
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
        }
    }
    profile.cleanup_safe = process_has_exited(&process, 5000);
    assert!(verified && was_suspended && killed_by_job);
}

#[test]
#[ignore = "requires a Windows user profile with AppContainer support"]
pub(super) fn profile_and_security_attributes_can_be_created() {
    let profile = Profile::create().expect("create isolated profile");
    let (stdio, _capture) = ChildStdio::create().expect("create pipes");
    stdio
        .with_inheritance(|stdio| {
            let job = super::super::super::WindowsJob::new()?;
            let attrs = profile.attributes(stdio, &job)?;
            assert!(!attrs.as_ptr().is_null());
            Ok(())
        })
        .expect("initialize security capabilities");
    drop(profile);
}
