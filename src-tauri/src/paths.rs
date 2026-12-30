//! Where Loors keeps its own files.

use std::path::PathBuf;

pub(crate) fn loors_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("LOORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    // Tests never touch the person's own data: logs are pruned to 200, so they would push out
    // real ones.
    #[cfg(test)]
    return std::env::temp_dir().join(format!("loors-tests-{}", std::process::id()));
    #[cfg(not(test))]
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
}

pub(crate) fn workflows_dir() -> PathBuf {
    loors_data_dir().join("workflows")
}
