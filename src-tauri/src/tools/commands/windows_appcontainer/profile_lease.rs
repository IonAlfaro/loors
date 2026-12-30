//! Marks profiles in use, so abandoned ones can be removed.

use super::*;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    FILE_FLAG_OPEN_REPARSE_POINT,
};

const MAX_ENTRIES: usize = 256;

fn nonce_valid(nonce: &str) -> bool {
    nonce.len() == 32
        && nonce
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn name_from_marker(name: &str) -> Option<String> {
    let nonce = name.strip_prefix("profile-")?.strip_suffix(".lease")?;
    nonce_valid(nonce).then(|| format!("Loors.Sandbox.{nonce}"))
}

fn directory(create: bool) -> io::Result<Option<PathBuf>> {
    let base = dirs::data_local_dir()
        .ok_or_else(|| io::Error::other("Local application data unavailable"))?;
    let base = base.canonicalize()?;
    if !matches!(base.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(io::Error::other(
            "Unsupported AppContainer registry location",
        ));
    }
    let mut path = base;
    for component in ["loors", "appcontainer-profiles"] {
        path.push(component);
        if create {
            match std::fs::create_dir(&path) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
        }
        match std::fs::symlink_metadata(&path) {
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
            Ok(_) => (),
        }
        super::super::broker_workspace::open_native_directory(&path)?;
    }
    Ok(Some(path))
}

fn open_marker(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .access_mode(0x80000000 | 0x40000000 | 0x00010000)
        .share_mode(0)
        .create_new(create)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    super::super::broker_workspace::verify_native_handle(&file, path, false)?;
    Ok(file)
}

fn remove_marker(file: &File) -> io::Result<()> {
    let mut info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the handle belongs to the open `file`, `info` is a valid FILE_DISPOSITION_INFO and the size passed matches it.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&mut info as *mut FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) struct Lease {
    file: File,
    _directory: File,
    name: String,
}

impl Lease {
    pub(super) fn create(nonce: &str) -> io::Result<Self> {
        if !nonce_valid(nonce) {
            return Err(io::Error::other("Invalid profile identity"));
        }
        let directory =
            directory(true)?.ok_or_else(|| io::Error::other("Profile registry unavailable"))?;
        let directory_handle = super::super::broker_workspace::open_native_directory(&directory)?;
        let file = open_marker(&directory.join(format!("profile-{nonce}.lease")), true)?;
        let mut lease = Self {
            file,
            _directory: directory_handle,
            name: format!("Loors.Sandbox.{nonce}"),
        };
        lease.mark(false)?;
        Ok(lease)
    }

    pub(super) fn mark(&mut self, idle: bool) -> io::Result<()> {
        // Invalidate the previous state before writing the new one.
        // Any interrupted marker update must fail closed.
        self.file.set_len(0)?;
        self.file.sync_all()?;
        self.file.seek(SeekFrom::Start(0))?;
        let state = if idle { "idle" } else { "uncertain" };
        self.file
            .write_all(format!("loors-profile-v1:{state}:{}", self.name).as_bytes())?;
        self.file.sync_all()
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        remove_marker(&self.file)
    }
}

pub(super) fn cleanup() -> io::Result<usize> {
    let Some(directory) = directory(false)? else {
        return Ok(0);
    };
    let _directory = super::super::broker_workspace::open_native_directory(&directory)?;
    cleanup_directory(&directory)
}

fn cleanup_directory(directory: &Path) -> io::Result<usize> {
    cleanup_directory_with(directory, |name| {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
        let hr = unsafe { DeleteAppContainerProfile(wide.as_ptr()) };
        hr >= 0 || hr as u32 == 0x80070490
    })
}

fn cleanup_directory_with(
    directory: &Path,
    mut delete: impl FnMut(&str) -> bool,
) -> io::Result<usize> {
    let mut removed = 0usize;
    for entry in std::fs::read_dir(directory)?.take(MAX_ENTRIES) {
        let Ok(entry) = entry else {
            continue;
        };
        let filename = entry.file_name();
        let Some(name) = filename.to_str().and_then(name_from_marker) else {
            continue;
        };
        // Active brokers hold the marker exclusively. Never wait for
        // them, and do not infer safety from a PID or timestamp.
        let Ok(mut file) = open_marker(&entry.path(), false) else {
            continue;
        };
        let mut bytes = Vec::new();
        if (&mut file).take(128).read_to_end(&mut bytes).is_err()
            || bytes != format!("loors-profile-v1:idle:{name}").as_bytes()
        {
            continue;
        }
        if delete(&name) && remove_marker(&file).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_identity_is_exact() {
        assert_eq!(
            name_from_marker("profile-0123456789abcdef0123456789abcdef.lease").as_deref(),
            Some("Loors.Sandbox.0123456789abcdef0123456789abcdef")
        );
        for name in [
            "profile-../other.lease",
            "profile-abc.lease",
            "profile-0123456789abcdef0123456789abcdeF.lease",
            "profile-0123456789abcdef0123456789abcdef.lease:stream",
        ] {
            assert!(name_from_marker(name).is_none());
        }
    }

    #[test]
    fn cleanup_retains_active_corrupt_and_uncertain_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let nonce = "0123456789abcdef0123456789abcdef";
        let path = root.join(format!("profile-{nonce}.lease"));
        let mut lease = Lease {
            file: open_marker(&path, true).unwrap(),
            _directory: super::super::super::broker_workspace::open_native_directory(&root)
                .unwrap(),
            name: format!("Loors.Sandbox.{nonce}"),
        };
        lease.mark(true).unwrap();
        assert_eq!(cleanup_directory(&root).unwrap(), 0);
        lease.mark(false).unwrap();
        drop(lease);
        assert_eq!(cleanup_directory(&root).unwrap(), 0);
        std::fs::write(&path, b"corrupt").unwrap();
        assert_eq!(cleanup_directory(&root).unwrap(), 0);
        assert!(path.exists());
    }

    #[test]
    fn cleanup_retries_only_verified_idle_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let nonce = "fedcba9876543210fedcba9876543210";
        let path = root.join(format!("profile-{nonce}.lease"));
        let mut lease = Lease {
            file: open_marker(&path, true).unwrap(),
            _directory: super::super::super::broker_workspace::open_native_directory(&root)
                .unwrap(),
            name: format!("Loors.Sandbox.{nonce}"),
        };
        lease.mark(true).unwrap();
        drop(lease);
        std::fs::write(root.join("other.lease"), b"loors-profile-v1:idle:unrelated").unwrap();
        assert_eq!(cleanup_directory_with(&root, |_| false).unwrap(), 0);
        assert!(path.exists());
        let mut calls = Vec::new();
        assert_eq!(
            cleanup_directory_with(&root, |name| {
                calls.push(name.to_owned());
                true
            })
            .unwrap(),
            1
        );
        assert_eq!(calls, vec![format!("Loors.Sandbox.{nonce}")]);
        assert!(!path.exists());
        assert!(root.join("other.lease").exists());
    }
}
