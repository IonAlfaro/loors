//! Damaged, replaced, rolled back or redirected conversation files.

use super::*;
use std::fs;
use std::path::Path;
#[test]
fn unavailable_native_anchor_is_not_treated_as_corruption() {
    let mut cache = SessionReadKey::default();
    assert!(cache.error().is_none());
    cache.native_error = Some("native store locked".into());
    assert_eq!(cache.error().as_deref(), Some("native store locked"));
}

#[test]
fn observed_revision_detects_rollback_of_both_disk_copies() {
    let mut witness = SessionRevisionWitness::default();
    let a = Path::new("a.json");
    let b = Path::new("b.json");
    assert!(witness.observe(a, 4).is_ok());
    assert!(witness.observe(a, 4).is_ok());
    assert!(witness.observe(a, 2).is_err());
    assert!(witness.observe(b, 2).is_ok());
    assert!(witness.observe(a, 5).is_ok());
    assert!(witness.observe(a, 4).is_err());
}

#[test]
fn revision_pair_rejects_older_primary_but_allows_interrupted_save() {
    assert!(validate_session_revision_pair(3, 2).is_ok());
    assert!(validate_session_revision_pair(2, 2).is_ok());
    assert!(validate_session_revision_pair(1, 2).is_err());
    assert!(validate_session_revision_pair(0, 1).is_err());
}

#[test]
fn rejects_aliases_and_traversal() {
    for id in ["", "../other", "a/b", "a.b", "a b"] {
        assert!(session_file_path(Path::new("."), id).is_err());
    }
    assert!(session_file_path(Path::new("."), "session-123").is_ok());
}

#[cfg(windows)]
#[test]
fn windows_session_storage_encrypts_and_authenticates_payload() {
    let plaintext = b"{\"private\":\"session content\"}";
    let encoded = encode_session_storage(Path::new("test.json"), plaintext).unwrap();
    assert!(encoded.starts_with(SESSION_DPAPI_BOUND_MAGIC));
    assert!(decode_session_storage(Path::new("other.json"), encoded.clone()).is_err());
    assert!(decode_session_storage(Path::new("test.backup"), encoded.clone()).is_err());
    assert_eq!(
        decode_session_storage(Path::new("test.json"), encoded.clone()).unwrap(),
        plaintext
    );
    assert_eq!(
        decode_session_storage(Path::new("test.json"), plaintext.to_vec()).unwrap(),
        plaintext
    );
    let mut damaged = encoded;
    damaged.truncate(SESSION_DPAPI_BOUND_MAGIC.len() + 1);
    assert!(decode_session_storage(Path::new("test.json"), damaged).is_err());
}

#[test]
fn backup_retains_only_the_previous_revision() {
    let root = TestRoot::new();
    let mut session: AgentSession = serde_json::from_value(serde_json::json!({
        "id": "session-123", "title": "first", "workspace": ".", "modelPath": ""
    }))
    .unwrap();
    save_session_in(root.path(), &mut session).unwrap();
    let backup = session_backup_path(root.path(), &session.id).unwrap();
    assert!(!backup.exists());
    session.title = "second".into();
    save_session_in(root.path(), &mut session).unwrap();
    let previous = read_session_storage(&backup, true).unwrap();
    assert_eq!(previous.revision, 1);
    assert_eq!(previous.title, "first");
    session.title = "third".into();
    save_session_in(root.path(), &mut session).unwrap();
    let previous = read_session_storage(&backup, true).unwrap();
    assert_eq!(previous.revision, 2);
    assert_eq!(previous.title, "second");
    assert_eq!(list_sessions_in(root.path()).len(), 1);
    assert_eq!(
        load_session_in(root.path(), &session.id).unwrap().revision,
        3
    );
}

#[test]
fn recovery_preserves_damaged_original_and_uses_new_identity() {
    let root = TestRoot::new();
    let mut session: AgentSession = serde_json::from_value(serde_json::json!({
        "id": "session-123", "title": "first", "workspace": ".", "modelPath": ""
    }))
    .unwrap();
    save_session_in(root.path(), &mut session).unwrap();
    session.title = "second".into();
    save_session_in(root.path(), &mut session).unwrap();
    assert!(recover_session_in(root.path(), &session.id).is_err());
    let source = session_file_path(root.path(), &session.id).unwrap();
    fs::write(&source, b"damaged").unwrap();
    assert!(list_sessions_in(root.path())[0].recovery_available);
    let recovered = recover_session_in(root.path(), &session.id).unwrap();
    assert_ne!(recovered.id, session.id);
    assert_eq!(recovered.revision, 1);
    assert_eq!(recovered.title, "first (recovered)");
    assert_eq!(fs::read(&source).unwrap(), b"damaged");
    assert!(session_backup_path(root.path(), &session.id)
        .unwrap()
        .exists());
    assert_eq!(
        load_session_in(root.path(), &recovered.id).unwrap().id,
        recovered.id
    );
    fs::remove_file(&source).unwrap();
    let summaries = list_sessions_in(root.path());
    assert_eq!(
        summaries
            .iter()
            .filter(|item| item.id == session.id)
            .count(),
        1
    );
    assert!(summaries
        .iter()
        .any(|item| item.id == session.id && item.recovery_available));
}

#[cfg(unix)]
#[test]
fn rejects_redirected_session_directory_and_storage_files() {
    use std::os::unix::fs::symlink;
    let root = TestRoot::new();
    let actual = root.path().join("actual");
    ensure_session_directory(&actual).unwrap();
    let alias = root.path().join("alias");
    symlink(&actual, &alias).unwrap();
    assert!(validate_session_directory(&alias).is_err());
    assert!(lock_session_storage(&alias, "session-123").is_err());
    let target = actual.join("target");
    fs::write(&target, b"unchanged").unwrap();
    symlink(&target, actual.join("session-123.lock")).unwrap();
    assert!(lock_session_storage(&actual, "session-123").is_err());
    symlink(&target, actual.join("session-123.json")).unwrap();
    assert!(load_session_in(&actual, "session-123").is_err());
    assert_eq!(fs::read(&target).unwrap(), b"unchanged");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn restricts_existing_session_directory_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let root = TestRoot::new();
    let dir = root.path().join("sessions");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    ensure_session_directory(&dir).unwrap();
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn a_session_lock_held_for_a_moment_is_waited_for() {
    let root = TestRoot::new();
    let dir = root.path().join("sessions");
    let held = lock_session_storage(&dir, "session-123").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(held);
    });
    assert!(lock_session_storage(&dir, "session-123").is_ok());
    release.join().unwrap();
}
