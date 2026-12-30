//! Taking conversations to another machine with export and import.

use super::*;
use crate::agent_chat::types::{AgentSession, PermissionMode};
use crate::agent_chat::TestRoot;
use serde_json::json;
use std::fs;

fn session(id: &str, title: &str) -> AgentSession {
    serde_json::from_value(json!({
        "id": id, "title": title, "workspace": "", "modelPath": "m.gguf",
        "permissionMode": "full_auto", "allowedSessionTools": ["run_cmd"], "pinned": true,
        "messages": [{"id": "u1", "role": "user", "content": "hola", "timestamp": 1}],
        "updatedAt": 100
    }))
    .unwrap()
}

#[test]
fn export_then_import_on_another_machine_creates_safe_new_conversations() {
    let source = TestRoot::new();
    let source_dir = source.path().join("sessions");
    for (id, title) in [("sess-a", "Primera"), ("sess-b", "Segunda")] {
        save_session_in(&source_dir, &mut session(id, title)).unwrap();
    }
    let file = source.path().join("export.json");
    let exported = export_sessions_in(&source_dir, &file).unwrap();
    assert_eq!(
        exported,
        SessionTransferSummary {
            transferred: 2,
            skipped: 0,
            failed: 0
        }
    );
    // The export is portable plaintext, independent of the keyring.
    let raw = fs::read_to_string(&file).unwrap();
    assert!(raw.contains("\"loors-agent-sessions\"") && raw.contains("Primera"));

    let target = TestRoot::new();
    let target_dir = target.path().join("sessions");
    let imported = import_sessions_in(&target_dir, &file).unwrap();
    assert_eq!(
        imported,
        SessionTransferSummary {
            transferred: 2,
            skipped: 0,
            failed: 0
        }
    );
    let listed = list_sessions_checked(&target_dir).unwrap();
    assert_eq!(listed.len(), 2);
    for summary in &listed {
        assert!(summary.id.starts_with("imported-"));
        let loaded = load_session_in(&target_dir, &summary.id).unwrap();
        // Grants from the original machine are never carried over.
        assert_eq!(loaded.permission_mode, PermissionMode::Ask);
        assert!(loaded.allowed_session_tools.is_empty() && !loaded.pinned);
        assert_eq!(loaded.messages[0].content, "hola");
    }
}

#[test]
fn reimporting_on_the_same_machine_skips_unchanged_sessions() {
    let root = TestRoot::new();
    let dir = root.path().join("sessions");
    save_session_in(&dir, &mut session("sess-a", "Primera")).unwrap();
    let file = root.path().join("export.json");
    export_sessions_in(&dir, &file).unwrap();
    let again = import_sessions_in(&dir, &file).unwrap();
    assert_eq!(
        again,
        SessionTransferSummary {
            transferred: 0,
            skipped: 1,
            failed: 0
        }
    );
    assert_eq!(list_sessions_checked(&dir).unwrap().len(), 1);
}

#[test]
fn rejects_files_that_are_not_exports() {
    let root = TestRoot::new();
    let file = root.path().join("other.json");
    fs::write(
        &file,
        r#"{"format":"something-else","version":1,"exportedAt":0,"sessions":[]}"#,
    )
    .unwrap();
    assert!(import_sessions_in(&root.path().join("sessions"), &file).is_err());
    fs::write(&file, "not json").unwrap();
    assert!(import_sessions_in(&root.path().join("sessions"), &file).is_err());
}
