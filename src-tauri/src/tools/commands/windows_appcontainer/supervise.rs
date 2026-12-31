//! Runs the broker in a child process and stops it when the user cancels.

use super::*;

pub(in crate::tools::commands) async fn supervise_fixed_broker(
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    supervise_broker_operation(BrokerOperation::SelfTest, None, None, cancelled)
        .await
        .map(|_| ())
}

pub(in crate::tools::commands) async fn supervise_staged_read(
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    supervise_broker_operation(BrokerOperation::StagedReadTest, None, None, cancelled)
        .await
        .map(|_| ())
}

pub(in crate::tools::commands) async fn supervise_transfer_read(
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    let files = [super::super::broker_workspace::ApprovedFile {
        relative: "fixture.txt",
        bytes: b"loors-staged-read-v1",
    }];
    supervise_broker_operation(
        BrokerOperation::TransferReadTest,
        Some(&files),
        None,
        cancelled,
    )
    .await
    .map(|_| ())
}

pub(in crate::tools::commands) async fn supervise_approved_snapshot(
    snapshot: &super::super::broker_workspace::ApprovedSnapshot,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    let files = snapshot.files();
    supervise_broker_operation(
        BrokerOperation::VerifySnapshot,
        Some(&files),
        None,
        cancelled,
    )
    .await
    .map(|_| ())
}

pub(in crate::tools::commands) async fn supervise_snapshot_execution(
    snapshot: &super::super::broker_workspace::ApprovedSnapshot,
    script: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<super::super::AppContainerCommandResult> {
    let files = snapshot.files();
    match supervise_broker_operation(
        BrokerOperation::ExecuteSnapshot,
        Some(&files),
        Some(script),
        cancelled,
    )
    .await?
    {
        BrokerReply::Execution(output) => Ok(output),
        _ => Err(io::Error::other("Missing isolated execution result")),
    }
}

pub(in crate::tools::commands) async fn supervise_snapshot_proposals(
    snapshot: &super::super::broker_workspace::ApprovedSnapshot,
    script: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<(
    super::super::AppContainerCommandResult,
    Vec<super::super::broker_workspace::ProposedReplacement>,
)> {
    let files = snapshot.files();
    match supervise_broker_operation(
        BrokerOperation::ExecuteAndPropose,
        Some(&files),
        Some(script),
        cancelled,
    )
    .await?
    {
        BrokerReply::Proposals(output, proposals) => Ok((output, proposals)),
        _ => Err(io::Error::other("Missing isolated proposals")),
    }
}

pub(in crate::tools::commands) fn broker_request(
    operation: BrokerOperation,
    files: Option<&[super::super::broker_workspace::ApprovedFile<'_>]>,
) -> io::Result<Vec<u8>> {
    broker_request_with_script(operation, files, None)
}

pub(in crate::tools::commands) fn broker_request_with_script(
    operation: BrokerOperation,
    files: Option<&[super::super::broker_workspace::ApprovedFile<'_>]>,
    script: Option<&str>,
) -> io::Result<Vec<u8>> {
    if operation == BrokerOperation::ExecuteLifecycle {
        return Err(io::Error::other(
            "Lifecycle requires its own manifest format",
        ));
    }
    if operation.requires_script() != script.is_some() {
        return Err(io::Error::other("Script does not match broker operation"));
    }
    if let Some(script) = script {
        isolated_script_line(script)?;
    }
    if operation.requires_manifest() != files.is_some() {
        return Err(io::Error::other("Broker manifest does not match operation"));
    }
    let mut request = operation.frame().to_vec();
    if let Some(files) = files {
        if files.is_empty() {
            return Err(io::Error::other("Empty broker manifest"));
        }
        let manifest = super::super::broker_workspace::encode_wire(files)?;
        request.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
        request.extend_from_slice(&manifest);
    }
    if let Some(script) = script {
        request.extend_from_slice(&(script.len() as u32).to_le_bytes());
        request.extend_from_slice(script.as_bytes());
    }
    Ok(request)
}

pub(in crate::tools::commands) fn lifecycle_request(
    snapshot: &super::super::broker_workspace::LifecycleSnapshot,
    script: &str,
) -> io::Result<Vec<u8>> {
    isolated_script_line(script)?;
    if snapshot.paths().is_empty() {
        return Err(io::Error::other("Empty lifecycle manifest"));
    }
    let manifest = snapshot.encode()?;
    let mut request = BrokerOperation::ExecuteLifecycle.frame().to_vec();
    request.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
    request.extend_from_slice(&manifest);
    request.extend_from_slice(&(script.len() as u32).to_le_bytes());
    request.extend_from_slice(script.as_bytes());
    Ok(request)
}

pub(in crate::tools::commands) async fn supervise_lifecycle(
    snapshot: &super::super::broker_workspace::LifecycleSnapshot,
    script: &str,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<(
    super::super::AppContainerCommandResult,
    Vec<super::super::broker_workspace::LifecycleChange>,
)> {
    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    let request = lifecycle_request(snapshot, script)?;
    match supervise_broker_request(request, MAX_LIFECYCLE_REPLY, cancelled, |reply| {
        decode_lifecycle_reply(snapshot, reply)
    })
    .await?
    {
        BrokerReply::Lifecycle(output, changes) => Ok((output, changes)),
        _ => Err(io::Error::other("Missing lifecycle result")),
    }
}

pub(in crate::tools::commands) async fn supervise_broker_operation(
    operation: BrokerOperation,
    files: Option<&[super::super::broker_workspace::ApprovedFile<'_>]>,
    script: Option<&str>,
    cancelled: &std::sync::atomic::AtomicBool,
) -> io::Result<BrokerReply> {
    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    let max_response = match operation {
        BrokerOperation::ExecuteSnapshot => MAX_EXEC_REPLY,
        BrokerOperation::ExecuteAndPropose => MAX_PROPOSAL_REPLY,
        _ => 256,
    };
    let request = broker_request_with_script(operation, files, script)?;
    supervise_broker_request(request, max_response, cancelled, |reply| {
        decode_supervised_reply(operation, reply, files)
    })
    .await
}

pub(in crate::tools::commands) async fn supervise_broker_request(
    request: Vec<u8>,
    max_response: usize,
    cancelled: &std::sync::atomic::AtomicBool,
    decode: impl Fn(&[u8]) -> io::Result<BrokerReply>,
) -> io::Result<BrokerReply> {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING};
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, PeekNamedPipe};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessId};
    let start = Instant::now();
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    // The request is already validated and serialized.
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| io::Error::other("Cannot generate diagnostic pipe identity"))?;
    let (job, process, pipe) = launch_pipe_broker(&hex::encode(nonce))?;
    // SAFETY: `process` is a live handle owned by this function.
    let expected_pid = unsafe { GetProcessId(process.as_raw_handle()) };
    if expected_pid == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut request_offset = 0usize;
    let mut connected = false;
    let mut acknowledged = false;
    let mut response = Vec::new();
    let mut decoded = None;
    // Both the pipe and job are non-inheritable. The broker owns its
    // independent client connection, not a handle inherited at launch.
    let result = loop {
        if cancelled.load(Ordering::Acquire) {
            break Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "AppContainer broker cancelled",
            ));
        }
        if start.elapsed() >= Duration::from_secs(30) {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "AppContainer broker timed out",
            ));
        }
        if !connected {
            // SAFETY: `pipe` is a live server pipe handle owned by this function; a null
            // OVERLAPPED makes the call synchronous.
            let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
            if ok == 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(code) if code == ERROR_PIPE_LISTENING as i32 => {
                        if process_has_exited(&process, 0) {
                            break Err(io::Error::other("Broker exited before connecting"));
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        continue;
                    }
                    Some(code) if code == ERROR_PIPE_CONNECTED as i32 => (),
                    _ => break Err(error),
                }
            }
            let mut peer = 0;
            // SAFETY: `pipe` is a live handle and `peer` is a valid out-pointer.
            if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut peer) } == 0
                || peer != expected_pid
            {
                break Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Unverified diagnostic pipe peer",
                ));
            }
            connected = true;
        }
        if request_offset < request.len() {
            let end = (request_offset + 16384).min(request.len());
            let mut written = 0u32;
            // SAFETY: `pipe` is live; the buffer is the slice `request[request_offset..end]`,
            // which is in bounds, and the length passed is its exact length; `written` is a
            // valid out-pointer and OVERLAPPED is null (synchronous).
            if unsafe {
                WriteFile(
                    pipe.as_raw_handle(),
                    request[request_offset..end].as_ptr(),
                    (end - request_offset) as u32,
                    &mut written,
                    null_mut(),
                )
            } == 0
                || written as usize > end - request_offset
            {
                break Err(io::Error::other("Broker request write failed"));
            }
            request_offset += written as usize;
            if process_has_exited(&process, 0) {
                break Err(io::Error::other("Broker exited during request transfer"));
            }
            if written == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            } else {
                tokio::task::yield_now().await;
            }
            continue;
        }
        let mut receiving_progress = false;
        if !acknowledged {
            let mut available = 0u32;
            // SAFETY: `pipe` is live and `available` is a valid out-pointer; the buffer,
            // bytes-read and bytes-left pointers are null, which PeekNamedPipe allows.
            if unsafe {
                PeekNamedPipe(
                    pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                break Err(io::Error::last_os_error());
            }
            if available as usize > (max_response + 4).saturating_sub(response.len()) {
                break Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Oversized broker frame",
                ));
            }
            if available != 0 {
                let mut buffer = [0u8; 8192];
                let wanted = available.min(buffer.len() as u32);
                let mut read = 0u32;
                // SAFETY: `pipe` is live; `buffer` is a local array of at least `wanted` bytes
                // (`wanted` is capped at its length) and `read` is a valid out-pointer;
                // OVERLAPPED is null (synchronous).
                if unsafe {
                    ReadFile(
                        pipe.as_raw_handle(),
                        buffer.as_mut_ptr(),
                        wanted,
                        &mut read,
                        null_mut(),
                    )
                } == 0
                {
                    break Err(io::Error::last_os_error());
                }
                if read == 0 || read > wanted {
                    break Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid broker pipe read",
                    ));
                }
                response.extend_from_slice(&buffer[..read as usize]);
                receiving_progress = true;
            }
            let complete = if response.len() >= 4 {
                let length =
                    u32::from_le_bytes(response[..4].try_into().expect("slice has a fixed length"))
                        as usize;
                if length == 0 || length > max_response || response.len() > length + 4 {
                    break Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid broker frame length",
                    ));
                }
                response.len() == length + 4
            } else {
                false
            };
            if complete {
                decoded = match decode(&response[4..]) {
                    Ok(reply) => Some(reply),
                    Err(error) => break Err(error),
                };
                let mut written = 0u32;
                // SAFETY: `pipe` is live; the buffer is a one-byte array that lives until the
                // call returns and the length passed is 1; `written` is a valid out-pointer and
                // OVERLAPPED is null.
                if unsafe {
                    WriteFile(
                        pipe.as_raw_handle(),
                        [0x06u8].as_ptr(),
                        1,
                        &mut written,
                        null_mut(),
                    )
                } == 0
                    || written != 1
                {
                    break Err(io::Error::other("Diagnostic acknowledgement failed"));
                }
                acknowledged = true;
            }
        }
        if process_has_exited(&process, 0) {
            if !acknowledged {
                break Err(io::Error::other("Broker exited without verified response"));
            }
            let mut code = 0u32;
            // SAFETY: `process` is a live handle owned by this function and `code` is a valid
            // out-pointer.
            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                break Err(io::Error::last_os_error());
            }
            break validate_broker_exit(code, decoded.take());
        }
        if receiving_progress {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    // A successful primary exit is not proof that its descendants
    // are gone. Keep the outer job open while querying termination.
    // On cancellation of this future, kill-on-close remains the fallback.
    drop(pipe);
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    // SAFETY: `job` is a live job handle owned by this function; terminating it is the intended
    // cleanup.
    unsafe {
        TerminateJobObject(job.0.as_raw_handle(), 1);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let drained = loop {
        match job_is_empty(&job) {
            Ok(true) if process_has_exited(&process, 0) => break true,
            Ok(_) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(25)).await
            }
            _ => break false,
        }
    };
    drop(job);
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "AppContainer broker cancelled",
        ));
    }
    if !drained {
        return Err(io::Error::other(
            "AppContainer broker job termination could not be verified",
        ));
    }
    result
}
