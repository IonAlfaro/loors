//! The pipes of a contained process. Only its own ends are inherited.

use super::*;

// All pipe ends start non-inheritable. Mark the three child ends only
// at the launch boundary, never while preparing the pipes.
pub(in crate::tools::commands) fn pipe_pair() -> io::Result<(OwnedHandle, OwnedHandle)> {
    use windows_sys::Win32::System::Pipes::CreatePipe;
    let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: `read` and `write` are valid out-pointers; the security attributes are null, so
    // the ends are non-inheritable, and a size of 0 selects the default buffer.
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `read` is a non-null handle just created by CreatePipe that nothing else owns, so
    // OwnedHandle closes it exactly once.
    let read = unsafe { OwnedHandle::from_raw_handle(read) };
    // SAFETY: `write` is a non-null handle just created by CreatePipe that nothing else owns,
    // so OwnedHandle closes it exactly once.
    let write = unsafe { OwnedHandle::from_raw_handle(write) };
    Ok((read, write))
}

pub(in crate::tools::commands) struct ChildStdio {
    pub(super) stdin: OwnedHandle,
    pub(super) stdout: OwnedHandle,
    pub(super) stderr: OwnedHandle,
}

impl ChildStdio {
    pub(in crate::tools::commands) fn create() -> io::Result<(Self, CapturedStdio)> {
        let (stdin, stdin_writer) = pipe_pair()?;
        // No input: the child observes EOF immediately.
        drop(stdin_writer);
        Self::with_stdin(stdin)
    }

    pub(in crate::tools::commands) fn with_stdin(
        stdin: OwnedHandle,
    ) -> io::Result<(Self, CapturedStdio)> {
        let (stdout_reader, stdout) = pipe_pair()?;
        let (stderr_reader, stderr) = pipe_pair()?;
        Ok((
            Self {
                stdin,
                stdout,
                stderr,
            },
            CapturedStdio {
                stdout: OutputPipe::new(stdout_reader),
                stderr: OutputPipe::new(stderr_reader),
            },
        ))
    }

    pub(in crate::tools::commands) fn handles(&self) -> [HANDLE; 3] {
        [
            self.stdin.as_raw_handle(),
            self.stdout.as_raw_handle(),
            self.stderr.as_raw_handle(),
        ]
    }

    // Consume the child ends so they are closed even when marking or
    // CreateProcessW fails. Callers cannot retain an inheritable pipe.
    pub(in crate::tools::commands) fn with_inheritance<T>(
        self,
        launch: impl FnOnce(&Self) -> io::Result<T>,
    ) -> io::Result<T> {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        // Serializes only this backend, not Rust std, WebView or other
        // libraries. A dedicated launcher is still required before
        // enabling this backend in a multithreaded production process.
        static LAUNCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LAUNCH_LOCK
            .lock()
            .map_err(|_| io::Error::other("AppContainer launch lock poisoned"))?;
        let child = self;
        let result = (|| {
            for handle in child.handles() {
                // SAFETY: `handle` is a live handle owned by `child`, and the flags passed are
                // valid for SetHandleInformation.
                if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                    == 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
            launch(&child)
        })();
        // Close every child end before releasing the launch lock, on
        // both success and ordinary error. Parent ends stay private.
        drop(child);
        result
    }
}

pub(in crate::tools::commands) const CAPTURE_LIMIT: usize = 64 * 1024;

pub(in crate::tools::commands) struct OutputPipe {
    pub(super) reader: std::fs::File,
    pub(super) bytes: Vec<u8>,
    pub(super) truncated: bool,
    pub(super) closed: bool,
}

impl OutputPipe {
    pub(in crate::tools::commands) fn new(handle: OwnedHandle) -> Self {
        Self {
            reader: std::fs::File::from(handle),
            bytes: Vec::new(),
            truncated: false,
            closed: false,
        }
    }

    // Only read bytes already available. One consumer owns each pipe,
    // so a hostile child cannot block us by withholding further output.
    pub(in crate::tools::commands) fn drain_chunk(&mut self) -> io::Result<bool> {
        self.drain_with_limit(CAPTURE_LIMIT)
    }

    pub(in crate::tools::commands) fn drain_with_limit(
        &mut self,
        limit: usize,
    ) -> io::Result<bool> {
        use std::io::Read;
        use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        if self.closed {
            return Ok(false);
        }
        let mut available = 0u32;
        // SAFETY: `self.reader` is a live handle owned by `self` and `available` is a valid
        // out-pointer; the buffer, bytes-read and bytes-left pointers are null, which
        // PeekNamedPipe allows.
        if unsafe {
            PeekNamedPipe(
                self.reader.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(code) if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_NO_DATA as i32)
            {
                self.closed = true;
                return Ok(false);
            }
            return Err(error);
        }
        if available == 0 {
            return Ok(false);
        }
        let mut buffer = [0u8; 8192];
        let count = (available as usize).min(buffer.len());
        let count = self.reader.read(&mut buffer[..count])?;
        if count == 0 {
            self.closed = true;
            return Ok(false);
        }
        let keep = count.min(limit.saturating_sub(self.bytes.len()));
        self.bytes.extend_from_slice(&buffer[..keep]);
        self.truncated |= keep < count;
        Ok(true)
    }
}

pub(in crate::tools::commands) struct CapturedStdio {
    pub(super) stdout: OutputPipe,
    pub(super) stderr: OutputPipe,
}

pub(in crate::tools::commands) struct CapturedOutput {
    pub(in crate::tools::commands) exit_code: u32,
    pub(in crate::tools::commands) stdout: Vec<u8>,
    pub(in crate::tools::commands) stderr: Vec<u8>,
    pub(in crate::tools::commands) stdout_truncated: bool,
    pub(in crate::tools::commands) stderr_truncated: bool,
}
