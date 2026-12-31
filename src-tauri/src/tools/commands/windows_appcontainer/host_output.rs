//! Runs known tools on the host with explicit arguments and environment.

use super::*;

pub(in crate::tools::commands) struct ShellLaunch {
    pub(super) directory: std::path::PathBuf,
    pub(super) line: Vec<u16>,
    pub(super) environment: Vec<u16>,
    /// What it runs with instead of the token of Loors.
    pub(super) token: Option<OwnedHandle>,
}

// Only the shell_command builder (which explicitly clears the inherited
// environment) may use this adapter. Generic Command does not expose
// whether env_clear or raw_arg was used, so do not generalize it.
pub(in crate::tools::commands) fn shell_launch_spec(
    command: &tokio::process::Command,
) -> io::Result<ShellLaunch> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::os::windows::ffi::OsStrExt;
    let spec = command.as_std();
    let args: Vec<_> = spec.get_args().collect();
    let low = spec.get_program() == super::super::windows_low::PROGRAM;
    if !(low || spec.get_program() == "powershell")
        || args.len() != 4
        || args[0] != std::ffi::OsStr::new("-NoProfile")
        || args[1] != std::ffi::OsStr::new("-NonInteractive")
        || args[2] != std::ffi::OsStr::new("-Command")
    {
        return Err(io::Error::other("Unexpected host shell specification"));
    }
    let directory = spec
        .get_current_dir()
        .ok_or_else(|| io::Error::other("Missing shell workspace"))?
        .to_path_buf();
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(io::Error::other("Invalid shell workspace"));
    }
    let script: Vec<u16> = args[3].encode_wide().collect();
    if script.contains(&0) || script.len() > 12000 {
        return Err(io::Error::other("Invalid or oversized shell script"));
    }
    // EncodedCommand preserves quotes and newlines without introducing
    // command-line argument ambiguity. It is encoding, not encryption.
    let bytes: Vec<u8> = script.into_iter().flat_map(u16::to_le_bytes).collect();
    let line: Vec<u16> = format!(
        "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
        STANDARD.encode(bytes)
    )
    .encode_utf16()
    .chain(Some(0))
    .collect();
    if line.len() > 32767 {
        return Err(io::Error::other(
            "Encoded shell command exceeds Windows command-line limit",
        ));
    }

    let token = low.then(|| super::super::windows_low::prepare(&directory));
    Ok(ShellLaunch {
        token: token.transpose()?,
        environment: explicit_environment(spec)?,
        directory,
        line,
    })
}

pub(in crate::tools::commands) fn explicit_environment(
    spec: &std::process::Command,
) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut entries: Vec<_> = spec
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key, value)))
        .collect();
    entries.sort_by_key(|(key, _)| key.to_string_lossy().to_ascii_uppercase());
    let mut environment = Vec::new();
    for (key, value) in entries {
        let key: Vec<u16> = key.encode_wide().collect();
        let value: Vec<u16> = value.encode_wide().collect();
        if key.is_empty() || key.contains(&0) || key.contains(&(b'=' as u16)) || value.contains(&0)
        {
            return Err(io::Error::other("Invalid shell environment"));
        }
        environment.extend(key);
        environment.push(b'=' as u16);
        environment.extend(value);
        environment.push(0);
        if environment.len() >= 32767 {
            return Err(io::Error::other("Oversized shell environment"));
        }
    }
    if environment.is_empty() {
        environment.push(0);
    }
    environment.push(0);
    Ok(environment)
}

pub(in crate::tools::commands) fn native_powershell() -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    // SAFETY: `buffer` is a writable UTF-16 buffer and its exact length in elements is passed;
    // the result is checked against that length before it is used.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || length as usize >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(
        std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]))
            .join(r"WindowsPowerShell\v1.0\powershell.exe"),
    )
}

// Encode an ordinary executable's argv according to Windows CRT
// quoting, not shell grammar. Always quote, including empty arguments.
pub(in crate::tools::commands) fn append_quoted_arg(
    line: &mut Vec<u16>,
    arg: &std::ffi::OsStr,
) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    const SLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    line.push(QUOTE);
    let mut slashes = 0usize;
    for ch in arg.encode_wide() {
        if ch == 0 {
            return Err(io::Error::other("NUL in native tool argument"));
        }
        if ch == SLASH {
            slashes += 1;
        } else {
            let count = if ch == QUOTE {
                slashes * 2 + 1
            } else {
                slashes
            };
            line.extend(std::iter::repeat_n(SLASH, count));
            line.push(ch);
            slashes = 0;
        }
        if line.len() + slashes > 32765 {
            return Err(io::Error::other("Native tool argument too long"));
        }
    }
    line.extend(std::iter::repeat_n(SLASH, slashes * 2));
    line.push(QUOTE);
    if line.len() > 32766 {
        return Err(io::Error::other("Native tool command too long"));
    }
    Ok(())
}

pub(in crate::tools::commands) fn known_tool_spec(
    command: &tokio::process::Command,
) -> io::Result<(std::path::PathBuf, std::path::PathBuf, Vec<u16>, Vec<u16>)> {
    let spec = command.as_std();
    let executable = match spec.get_program().to_str() {
        Some("psql") => "psql.exe",
        Some("python") => "python.exe",
        Some("docker") => "docker.exe",
        Some("git") => "git.exe",
        Some("llvm-objdump") => "llvm-objdump.exe",
        Some("objdump") => "objdump.exe",
        Some("dumpbin") => "dumpbin.exe",
        _ => return Err(io::Error::other("Unsupported native tool")),
    };
    // Search only explicit absolute PATH entries; never the current
    // project, relative PATH entries, or executable script extensions.
    let path = spec
        .get_envs()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
        .and_then(|(_, value)| value)
        .ok_or_else(|| io::Error::other("Tool PATH unavailable"))?;
    let executable = std::env::split_paths(path)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(executable))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Native tool executable not found on absolute PATH",
            )
        })?;
    let directory = match spec.get_current_dir() {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let mut line = Vec::new();
    append_quoted_arg(&mut line, executable.as_os_str())?;
    for arg in spec.get_args() {
        line.push(b' ' as u16);
        append_quoted_arg(&mut line, arg)?;
    }
    line.push(0);
    Ok((executable, directory, line, explicit_environment(spec)?))
}

pub(in crate::tools::commands) async fn known_tool_output(
    command: &tokio::process::Command,
    seconds: u64,
    input: Option<&[u8]>,
) -> io::Result<std::process::Output> {
    let (executable, directory, line, environment) = known_tool_spec(command)?;
    native_input_output(
        &executable,
        ShellLaunch {
            directory,
            line,
            environment,
            token: None,
        },
        seconds,
        1_048_576,
        input,
    )
    .await
}

// Child reads a blocking byte pipe. The parent writes with PIPE_NOWAIT
// in small chunks, so no outstanding overlapped write can be lost when
// signalling EOF, and cancellation needs no blocked writer thread.
pub(in crate::tools::commands) fn input_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_NOWAIT,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| io::Error::other("Cannot generate stdin pipe identity"))?;
    let name = format!(r"\\.\pipe\loors-stdin-{}", hex::encode(nonce));
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 pipe name that outlives the call and the
    // security attributes are null (default, non-inheritable).
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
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
    let reader = unsafe { OwnedHandle::from_raw_handle(raw) };
    // GENERIC_WRITE, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION.
    // The child's server handle must not be able to impersonate us.
    // SAFETY: `wide` is a NUL-terminated UTF-16 pipe name that outlives the call; the security
    // attributes and template file are null.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0x40000000,
            0,
            null(),
            OPEN_EXISTING,
            0x00110000,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a valid file handle (INVALID_HANDLE_VALUE was ruled out above) that
    // nothing else owns, so OwnedHandle closes it exactly once.
    let writer = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mode = PIPE_NOWAIT;
    // SAFETY: `writer` is a live handle and `mode` is a valid pointer to a local; the other
    // pointers are null, which the API allows.
    if unsafe { SetNamedPipeHandleState(writer.as_raw_handle(), &mode, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // The client is already connected. ConnectNamedPipe therefore
    // returns ERROR_PIPE_CONNECTED rather than waiting for a peer.
    // SAFETY: `reader` is a live server pipe handle; a null OVERLAPPED makes the call
    // synchronous.
    if unsafe { ConnectNamedPipe(reader.as_raw_handle(), null_mut()) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
            return Err(error);
        }
    }
    Ok((reader, writer))
}

pub(in crate::tools::commands) async fn native_input_output(
    executable: &std::path::Path,
    launch: ShellLaunch,
    seconds: u64,
    limit: usize,
    input: Option<&[u8]>,
) -> io::Result<std::process::Output> {
    if input.is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Command input exceeds 4 MiB",
        ));
    }
    let (stdio, capture, writer) = if input.is_some() {
        let (reader, writer) = input_pipe()?;
        let (stdio, capture) = ChildStdio::with_stdin(reader)?;
        (stdio, capture, Some(writer))
    } else {
        let (stdio, capture) = ChildStdio::create()?;
        (stdio, capture, None)
    };
    let (job, process, capture) = launch_job_process_with_stdio(
        executable,
        launch,
        super::super::WindowsJob::new()?,
        stdio,
        capture,
    )?;
    let send = async move {
        if let (Some(writer), Some(bytes)) = (writer, input) {
            use windows_sys::Win32::Storage::FileSystem::WriteFile;
            let mut offset = 0usize;
            while offset < bytes.len() {
                let end = (offset + 8192).min(bytes.len());
                let mut written = 0u32;
                // SAFETY: `writer` is a live handle; the buffer is the slice
                // `bytes[offset..end]`, which is in bounds, and the length passed is its exact
                // length; `written` is a valid out-pointer and OVERLAPPED is null
                // (synchronous).
                let ok = unsafe {
                    WriteFile(
                        writer.as_raw_handle(),
                        bytes[offset..end].as_ptr(),
                        (end - offset) as u32,
                        &mut written,
                        null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                if written as usize > end - offset {
                    return Err(io::Error::other("Invalid stdin write count"));
                }
                offset += written as usize;
                if written == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                } else {
                    tokio::task::yield_now().await;
                }
            }
            // Every byte has been accepted by the kernel pipe buffer.
            // Closing the writer signals EOF without a blocking flush.
            drop(writer);
        }
        Ok::<(), io::Error>(())
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
        tokio::try_join!(collect_job_output(process, capture, seconds, limit), send)
    })
    .await;
    // The job remains owned during both I/O operations and is killed on
    // every return, timeout or dropped future.
    drop(job);
    let (output, ()) =
        result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Command timed out"))??;
    Ok(output)
}

pub(in crate::tools::commands) async fn host_shell_output(
    command: &tokio::process::Command,
    seconds: u64,
    limit: usize,
) -> io::Result<std::process::Output> {
    host_shell_output_with_input(command, seconds, limit, None).await
}

pub(in crate::tools::commands) async fn host_shell_output_with_input(
    command: &tokio::process::Command,
    seconds: u64,
    limit: usize,
    input: Option<&[u8]>,
) -> io::Result<std::process::Output> {
    let launch = shell_launch_spec(command)?;
    native_input_output(&native_powershell()?, launch, seconds, limit, input).await
}

pub(in crate::tools::commands) async fn collect_job_output(
    process: OwnedHandle,
    mut capture: CapturedStdio,
    seconds: u64,
    limit: usize,
) -> io::Result<std::process::Output> {
    use std::os::windows::process::ExitStatusExt;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    let start = Instant::now();
    let limit = limit.clamp(1, 1_048_576);
    let result = loop {
        if start.elapsed() >= Duration::from_secs(seconds) {
            break Err(io::Error::new(io::ErrorKind::TimedOut, "Command timed out"));
        }
        if let Err(error) = capture
            .stdout
            .drain_with_limit(limit)
            .and_then(|_| capture.stderr.drain_with_limit(limit))
        {
            break Err(error);
        }
        if process_has_exited(&process, 0) && capture.stdout.closed && capture.stderr.closed {
            let mut code = 0u32;
            // SAFETY: `process` is a live handle owned by this function and `code` is a valid
            // out-pointer.
            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                break Err(io::Error::last_os_error());
            }
            let output = |pipe: OutputPipe| {
                let mut text = String::from_utf8_lossy(&pipe.bytes).into_owned();
                if pipe.truncated {
                    text.push_str("\n... [truncated]");
                }
                text.into_bytes()
            };
            break Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(code),
                stdout: output(capture.stdout),
                stderr: output(capture.stderr),
            });
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    result
}
