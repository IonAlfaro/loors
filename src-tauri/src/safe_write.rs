//! Replaces a file in one step, so that a crash or a full disk halfway leaves the old one whole.

use std::io::{self, Write};
use std::path::Path;

pub(crate) fn replace_file(path: &Path, content: &[u8]) -> io::Result<()> {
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
        std::fs::metadata(&target).map_or_else(
            |_| std::fs::Permissions::from_mode(0o666),
            |meta| meta.permissions(),
        )
    };
    #[cfg(unix)]
    builder.permissions(permissions);
    let mut staged = builder.tempfile_in(folder)?;
    staged.write_all(content)?;
    staged.as_file().sync_all()?;
    staged.persist(&target).map_err(|failed| failed.error)?;
    Ok(())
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
    }
}
