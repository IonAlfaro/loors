//! Conversations still save on a Linux without a secret service.

use super::{load_session_in, save_session_in};
use crate::agent_chat::storage_crypto;
use crate::agent_chat::types::AgentSession;
use serde_json::json;
use std::fs;

#[test]
fn sessions_work_without_a_secret_service_using_a_user_only_key_file() {
    if storage_crypto::linux_secret_service_available_for_tests() {
        return; // Covered by the native keyring path on this machine.
    }
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    let mut session: AgentSession = serde_json::from_value(json!({
        "id": "sess-a", "title": "t", "workspace": "", "modelPath": "m",
        "messages": [], "updatedAt": 1
    }))
    .unwrap();
    save_session_in(&dir, &mut session).unwrap();
    save_session_in(&dir, &mut session).unwrap();
    let key = dir.join("session-key.local");
    assert_eq!(fs::metadata(&key).unwrap().permissions().mode() & 0o077, 0);
    assert!(!dir.join("session-key.ref").exists());
    // Stored history stays encrypted with the file key.
    assert!(fs::read(dir.join("sess-a.json"))
        .unwrap()
        .starts_with(storage_crypto::MAGIC));
    assert_eq!(load_session_in(&dir, "sess-a").unwrap().revision, 2);
    // A key readable by others is refused.
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(load_session_in(&dir, "sess-a").is_err());
}
