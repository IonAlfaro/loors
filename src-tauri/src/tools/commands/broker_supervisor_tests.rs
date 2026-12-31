//! Proposed changes need a review, and a cancelled broker never starts.

#[cfg(windows)]
#[test]
fn pending_replacement_requires_review_and_journals_before_apply() {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    let outer = tempfile::tempdir().unwrap();
    let project = outer.path().join("project");
    let base = outer.path().join("data");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&base).unwrap();
    let path = project.join("a.txt");
    std::fs::write(&path, b"before").unwrap();
    let project = project.canonicalize().unwrap();
    let original = broker_workspace::read_approved(&project, &["a.txt"]).unwrap();
    let wire = broker_workspace::encode_wire(&[broker_workspace::ApprovedFile {
        relative: "a.txt",
        bytes: b"after",
    }])
    .unwrap();
    let proposals = broker_workspace::proposals_from_wire(&original.files(), &wire).unwrap();
    let pinned_root = broker_workspace::open_native_directory(&project).unwrap();
    let mut pending = PendingAppContainerChanges {
        output: AppContainerCommandResult {
            exit_code: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        },
        project,
        pinned_root,
        original,
        proposals,
    };
    let cancelled = AtomicBool::new(false);
    assert!(pending
        .apply_one_in(&base, "missing.txt", &cancelled, |_, _, _| panic!(
            "unknown file"
        ))
        .is_err());
    let denied = pending
        .apply_one_in(&base, "a.txt", &cancelled, |target, before, after| {
            assert_eq!(target, pending_path(&path));
            assert_eq!(before, b"before");
            assert_eq!(after, b"after");
            false
        })
        .unwrap_err();
    assert_eq!(denied.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!base.join("loors").exists());
    assert_eq!(std::fs::read(&path).unwrap(), b"before");
    let interrupted = pending
        .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| {
            cancelled.store(true, Ordering::Release);
            true
        })
        .unwrap_err();
    assert_eq!(interrupted.kind(), std::io::ErrorKind::Interrupted);
    cancelled.store(false, Ordering::Release);
    // Changes made while reviewing invalidate the pending replacement.
    assert!(pending
        .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| {
            std::fs::write(&path, b"user edit").unwrap();
            true
        })
        .is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"user edit");
    assert_eq!(pending.changed_paths(), vec!["a.txt"]);
    std::fs::write(&path, b"before").unwrap();
    let journal = pending
        .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| true)
        .unwrap();
    assert!(journal.is_file());
    assert_eq!(std::fs::read(&path).unwrap(), b"after");
    assert!(pending.changed_paths().is_empty());
    assert!(pending
        .apply_one_in(&base, "a.txt", &cancelled, |_, _, _| panic!(
            "already applied"
        ))
        .is_err());

    fn pending_path(path: &std::path::Path) -> std::path::PathBuf {
        path.parent()
            .unwrap()
            .canonicalize()
            .unwrap()
            .join(path.file_name().unwrap())
    }
}

#[cfg(windows)]
#[tokio::test]
async fn pre_cancelled_broker_never_spawns() {
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let result = super::supervise_appcontainer_diagnostic(&cancelled).await;
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
}
