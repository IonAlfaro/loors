//! Reads stay inside the workspace.

use super::*;
use serde_json::json;
use std::fs;
#[tokio::test]
async fn rejects_absolute_file_outside_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    let args = json!({"path": outside.path().to_str().unwrap()});
    assert!(
        files::read_file_result(workspace.path().to_str().unwrap(), &args)
            .await
            .is_err()
    );
}
#[tokio::test]
async fn accepts_absolute_file_inside_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("test.txt");
    fs::write(&path, "hello").unwrap();
    let args = json!({"path": path.to_str().unwrap()});
    assert!(
        files::read_file_result(workspace.path().to_str().unwrap(), &args)
            .await
            .unwrap()
            .contains("hello")
    );
}
