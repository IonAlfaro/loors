//! How the app and the broker recognise each other.

use super::*;

// The supervisor is trusted desktop code, not an AppContainer. It
// receives only fixed diagnostic arguments and the allowlisted environment.
pub(in crate::tools::commands) const FIXED_BROKER_COMMAND_LINE: &str =
    r#"loors --appcontainer-broker "{\"version\":1,\"operation\":\"self_test\"}""#;

pub(in crate::tools::commands) fn broker_environment() -> io::Result<Vec<u16>> {
    broker_environment_from(|key| std::env::var_os(key))
}

pub(in crate::tools::commands) fn broker_environment_from(
    mut get: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // Windows environment blocks require case-insensitive sorted names.
    let mut block = Vec::new();
    for key in [
        "APPDATA",
        "LOCALAPPDATA",
        "LOORS_WINDOWS_JOB_CPU_PERCENT",
        "LOORS_WINDOWS_JOB_MEMORY_MIB",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "WINDIR",
    ] {
        if let Some(value) = get(key) {
            let value: Vec<u16> = value.encode_wide().collect();
            if value.contains(&0) {
                return Err(io::Error::other("Invalid broker environment"));
            }
            block.extend(key.encode_utf16());
            block.push(b'=' as u16);
            block.extend(value);
            block.push(0);
            if block.len() >= 32767 {
                return Err(io::Error::other("Oversized broker environment"));
            }
        }
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

// The diagnostic's transport never makes a desktop handle inheritable.
// The broker connects after startup, before executing the fixed test.
pub(in crate::tools::commands) fn diagnostic_pipe_name(nonce: &str) -> io::Result<Vec<u16>> {
    if nonce.len() != 32
        || !nonce
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(io::Error::other("Invalid diagnostic pipe identity"));
    }
    Ok(format!(r"\\.\pipe\loors-diagnostic-{nonce}")
        .encode_utf16()
        .chain(Some(0))
        .collect())
}

#[link(name = "kernel32")]
extern "system" {
    pub(super) fn GetNamedPipeClientProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
    pub(super) fn GetNamedPipeServerProcessId(pipe: HANDLE, pid: *mut u32) -> i32;
}

// Fixed-size binary request: magic, protocol version, operation, reserved.
// No serialized paths, command lines or caller-supplied executable names.
pub(in crate::tools::commands) const REQUEST_BYTES: usize = 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tools::commands) enum BrokerOperation {
    SelfTest,
    StagedReadTest,
    TransferReadTest,
    VerifySnapshot,
    ExecuteSnapshot,
    ExecuteAndPropose,
    ExecuteLifecycle,
}

impl BrokerOperation {
    pub(in crate::tools::commands) fn frame(self) -> [u8; REQUEST_BYTES] {
        [
            b'L',
            b'O',
            b'O',
            b'R',
            1,
            match self {
                Self::SelfTest => 1,
                Self::StagedReadTest => 2,
                Self::TransferReadTest => 3,
                Self::VerifySnapshot => 4,
                Self::ExecuteSnapshot => 5,
                Self::ExecuteAndPropose => 6,
                Self::ExecuteLifecycle => 7,
            },
            0,
            0,
        ]
    }

    pub(in crate::tools::commands) fn parse(frame: [u8; REQUEST_BYTES]) -> io::Result<Self> {
        match frame {
            [b'L', b'O', b'O', b'R', 1, 1, 0, 0] => Ok(Self::SelfTest),
            [b'L', b'O', b'O', b'R', 1, 2, 0, 0] => Ok(Self::StagedReadTest),
            [b'L', b'O', b'O', b'R', 1, 3, 0, 0] => Ok(Self::TransferReadTest),
            [b'L', b'O', b'O', b'R', 1, 4, 0, 0] => Ok(Self::VerifySnapshot),
            [b'L', b'O', b'O', b'R', 1, 5, 0, 0] => Ok(Self::ExecuteSnapshot),
            [b'L', b'O', b'O', b'R', 1, 6, 0, 0] => Ok(Self::ExecuteAndPropose),
            [b'L', b'O', b'O', b'R', 1, 7, 0, 0] => Ok(Self::ExecuteLifecycle),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unknown broker request",
            )),
        }
    }

    pub(in crate::tools::commands) fn requires_manifest(self) -> bool {
        matches!(
            self,
            Self::TransferReadTest
                | Self::VerifySnapshot
                | Self::ExecuteSnapshot
                | Self::ExecuteAndPropose
                | Self::ExecuteLifecycle
        )
    }

    pub(in crate::tools::commands) fn requires_script(self) -> bool {
        matches!(
            self,
            Self::ExecuteSnapshot | Self::ExecuteAndPropose | Self::ExecuteLifecycle
        )
    }

    pub(in crate::tools::commands) fn run(self) -> io::Result<()> {
        match self {
            Self::SelfTest => super::super::windows_appcontainer_self_test(),
            Self::StagedReadTest => staged_read_test(),
            Self::TransferReadTest
            | Self::VerifySnapshot
            | Self::ExecuteSnapshot
            | Self::ExecuteAndPropose
            | Self::ExecuteLifecycle => Err(io::Error::other("Missing transferred manifest")),
        }
    }
}

pub(in crate::tools::commands) fn staged_read_test() -> io::Result<()> {
    // The entire manifest is trusted, fixed data; no real user file is
    // read by the broker or made accessible to the isolated process.
    let files = [super::super::broker_workspace::ApprovedFile {
        relative: "fixture.txt",
        bytes: b"loors-staged-read-v1",
    }];
    staged_read_files(&files)
}

pub(in crate::tools::commands) fn staged_read_files(
    files: &[super::super::broker_workspace::ApprovedFile<'_>],
) -> io::Result<()> {
    let executable = native_powershell()?
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .ok_or_else(|| io::Error::other("Missing system directory"))?
        .join("cmd.exe");
    let child = ContainedProcess::launch_with_staged_files(
        &executable,
        "cmd.exe /d /c type fixture.txt",
        files,
    )?;
    let output = child.capture(std::time::Duration::from_secs(15))?;
    if output.exit_code != 0
        || output.stdout_truncated
        || output.stderr_truncated
        || output.stdout != b"loors-staged-read-v1"
        || !output.stderr.is_empty()
    {
        return Err(io::Error::other("Staged read diagnostic failed"));
    }
    Ok(())
}

// Broker-side verification only: no project content is executed.
pub(in crate::tools::commands) fn verify_staged_snapshot(
    snapshot: &super::super::broker_workspace::ApprovedSnapshot,
) -> io::Result<()> {
    let files = snapshot.files();
    if files.is_empty() {
        return Err(io::Error::other("Empty approved snapshot"));
    }
    let profile = Profile::create()?;
    let root = profile.private_workspace()?;
    super::super::broker_workspace::stage(&root, &files)?;
    let names: Vec<_> = files.iter().map(|file| file.relative).collect();
    let reread = super::super::broker_workspace::read_verified_root(&root.canonicalize()?, &names)?;
    let actual = reread.files();
    if actual.len() != files.len()
        || actual
            .iter()
            .zip(&files)
            .any(|(a, b)| a.relative != b.relative || a.bytes != b.bytes)
    {
        return Err(io::Error::other("Private workspace verification failed"));
    }
    Ok(())
}
