//! Logs that only grow: one JSON line per event, for the audit of the server and of the approvals.

use std::fs;
use std::path::{Path, PathBuf};

/// Opens a log to add to it, readable only by its owner. From `max_bytes` on, the log so far is
/// kept as `<name>.1` and a new one is started. `None` if it cannot be written or is not a file.
pub(crate) fn open(path: &Path, max_bytes: u64) -> Option<fs::File> {
    if path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|parent| fs::create_dir_all(parent).is_err())
    {
        return None;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() {
            return None;
        }
        if meta.len() >= max_bytes {
            let mut rotated = path.as_os_str().to_os_string();
            rotated.push(".1");
            let _ = fs::rename(path, PathBuf::from(rotated));
        }
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path).ok()
}
