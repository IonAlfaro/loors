//! A write that fails leaves the original file alone.

use super::*;
use std::fs;
#[test]
fn oversized_write_preserves_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.txt");
    atomic_write_workspace_file(&path, "original").unwrap();
    assert!(atomic_write_workspace_file(&path, &"x".repeat(MAX_EDIT_BYTES + 1)).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
}
