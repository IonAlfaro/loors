//! Replaces a file in one step, so that a crash or a full disk halfway leaves the old one whole.
//! A settings file that cannot be read is copied aside before anything takes its place.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(crate) fn replace_file(path: &Path, content: &[u8]) -> io::Result<()> {
    replace(path, content, false)
}

/// The same for a file that only its owner may read, whatever permissions it had.
pub(crate) fn replace_private_file(path: &Path, content: &[u8]) -> io::Result<()> {
    replace(path, content, true)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn replace(path: &Path, content: &[u8], private: bool) -> io::Result<()> {
    // The file behind a link is the one to replace, not the link.
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let folder = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        // Temporary files are private by default; an ordinary new file follows the umask.
        match std::fs::metadata(&target) {
            _ if private => std::fs::Permissions::from_mode(0o600),
            Ok(meta) => meta.permissions(),
            Err(_) => std::fs::Permissions::from_mode(0o666),
        }
    };
    #[cfg(unix)]
    builder.permissions(permissions);
    let mut staged = builder.tempfile_in(folder)?;
    staged.write_all(content)?;
    staged.as_file().sync_all()?;
    staged.persist(&target).map_err(|failed| failed.error)?;
    Ok(())
}

/// Call before saving over a settings file. One that is not a valid `T` of at most `max_bytes` is
/// read as empty, so saving would lose what it holds: a copy stays next to it, named
/// `<file>.damaged-<time>`. If the copy cannot be made the file must not be replaced.
pub(crate) fn keep_if_damaged<T: serde::de::DeserializeOwned>(
    path: &Path,
    max_bytes: u64,
) -> io::Result<Option<PathBuf>> {
    let size = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if size <= max_bytes && serde_json::from_slice::<T>(&std::fs::read(path)?).is_ok() {
        return Ok(None);
    }
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".damaged-{}", since_epoch.as_millis()));
    let copy = path.with_file_name(name);
    std::fs::copy(path, &copy)?;
    eprintln!(
        "Loors: {} could not be read; a copy was kept in {}",
        path.display(),
        copy.display()
    );
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn it_creates_and_replaces_without_leaving_anything_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flow.json");
        replace_file(&path, b"one").unwrap();
        replace_file(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_damaged_file_is_copied_aside_and_a_good_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        let keep = |max| keep_if_damaged::<Vec<String>>(&path, max).unwrap();
        assert_eq!(keep(100), None, "there is no file yet");
        fs::write(&path, r#"["a"]"#).unwrap();
        assert_eq!(keep(100), None);
        assert!(keep(2).is_some(), "too big to be read");
        fs::write(&path, r#"["a", "b"#).unwrap();
        let copy = keep(100).unwrap();
        assert_eq!(fs::read(copy).unwrap(), fs::read(&path).unwrap());
    }

    /// Whoever has the old file open keeps seeing it whole: it was never written over.
    #[test]
    fn the_old_content_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flow.json");
        fs::write(&path, "old").unwrap();
        let second_name = dir.path().join("same-file");
        fs::hard_link(&path, &second_name).unwrap();
        replace_file(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read(&second_name).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn it_keeps_the_permissions_and_the_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flow.json");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        replace_file(&link, b"new").unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        replace_private_file(&path, b"secret").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
