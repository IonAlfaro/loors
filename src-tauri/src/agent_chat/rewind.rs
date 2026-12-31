//! Going back to an earlier message of a conversation, and going on from one in another
//! conversation. What going back takes out is kept until the next message is sent, so that it
//! can be brought back.

use super::checkpoints::undo_call;
use super::*;
use crate::tools::{file_state_fingerprint, restore_file_state};

/// What going back took out of a conversation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rewound {
    pub messages: Vec<AgentChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<HistoryDigest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_checkpoint: Option<Value>,
    pub files: Vec<RewoundFile>,
}

/// A file whose changes were undone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewoundFile {
    pub path: String,
    /// What it had before going back; `None` when it did not exist.
    pub content: Option<String>,
    /// The state going back left it in.
    pub left: String,
    /// The edits that were undone.
    pub calls: Vec<String>,
}

/// A file that was left as it is, and why.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptFile {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindResult {
    pub session: AgentSession,
    /// The message that was gone back to, to write it again.
    pub text: String,
    pub attachments: Vec<String>,
    pub kept: Vec<KeptFile>,
    /// How many commands ran after it: what they did stays.
    pub commands: usize,
}

fn edits_a_file(call: &AgentToolCallRecord) -> bool {
    matches!(
        call.name.as_str(),
        "edit_file" | "write_file" | "delete_file"
    ) && call.status == "success"
        && !call.undone
        && call.file_path.is_some()
}

fn place_of(session: &AgentSession, message_id: &str) -> Result<usize, String> {
    session
        .messages
        .iter()
        .position(|message| message.id == message_id && message.role == "user")
        .ok_or_else(|| "Message not found.".into())
}

/// Undoes the edits of some messages, newest first. A file that cannot be put back keeps all of
/// its changes from there on, because the earlier ones are under them.
fn undo_edits(
    workspace: &str,
    messages: &mut [AgentChatMessage],
) -> (Vec<RewoundFile>, Vec<KeptFile>) {
    let (mut files, mut kept) = (Vec::<RewoundFile>::new(), Vec::<KeptFile>::new());
    let calls = messages
        .iter_mut()
        .rev()
        .flat_map(|message| message.tool_calls.iter_mut().rev());
    for call in calls.filter(|call| edits_a_file(call)) {
        let path = call.file_path.clone().unwrap_or_default();
        if kept.iter().any(|file| file.path == path) {
            continue;
        }
        let before = capture_file_state(workspace, &path).map(|(_, content)| content);
        if let Err(reason) = undo_call(workspace, call) {
            kept.push(KeptFile { path, reason });
            continue;
        }
        call.undone = true;
        let previous = call.previous_content.as_deref();
        let left = file_state_fingerprint(previous.filter(|_| call.file_existed));
        match files.iter_mut().find(|file| file.path == path) {
            Some(file) => {
                file.left = left;
                file.calls.push(call.id.clone());
            }
            // Without its content it is undone all the same, but it cannot be brought back.
            None => files.extend(before.ok().map(|content| RewoundFile {
                path,
                content,
                left,
                calls: vec![call.id.clone()],
            })),
        }
    }
    (files, kept)
}

/// Takes a message of the user and everything after it out of the conversation, and undoes the
/// edits made since then if asked.
pub fn rewind_session_in(
    dir: &Path,
    id: &str,
    message_id: &str,
    undo_files: bool,
) -> Result<RewindResult, String> {
    let mut session = load_session_in(dir, id)?;
    let at = place_of(&session, message_id)?;
    let mut removed = session.messages.split_off(at);
    let (files, kept) = if undo_files {
        undo_edits(&session.workspace, &mut removed)
    } else {
        Default::default()
    };
    let commands = removed
        .iter()
        .flat_map(|message| &message.tool_calls)
        .filter(|call| matches!(call.name.as_str(), "run_cmd" | "run_bg_cmd"))
        .count();
    let (text, attachments) = (removed[0].content.clone(), removed[0].attachments.clone());

    // Going back twice keeps all of it, and each file as it was the first time.
    let mut rewound = session
        .rewound
        .take()
        .map(|kept| *kept)
        .unwrap_or_else(|| Rewound {
            digest: session.digest.clone(),
            execution_checkpoint: session.execution_checkpoint.clone(),
            ..Default::default()
        });
    removed.append(&mut rewound.messages);
    rewound.messages = removed;
    for file in files {
        match rewound.files.iter_mut().find(|old| old.path == file.path) {
            Some(old) => {
                old.left = file.left;
                old.calls.extend(file.calls);
            }
            None => rewound.files.push(file),
        }
    }
    session.rewound = Some(Box::new(rewound));
    if covered_by_digest(&session) == 0 {
        session.digest = None;
    }
    session.execution_checkpoint = None;
    session.updated_at = now_epoch_secs();
    save_session_in(dir, &mut session)?;
    Ok(RewindResult {
        session,
        text,
        attachments,
        kept,
        commands,
    })
}

/// Brings back what going back took out. A file that was changed meanwhile stays as it is.
pub fn restore_rewound_in(dir: &Path, id: &str) -> Result<RewindResult, String> {
    let mut session = load_session_in(dir, id)?;
    let mut rewound = *session
        .rewound
        .take()
        .ok_or("There is nothing to bring back.")?;
    let mut kept = Vec::new();
    for file in &rewound.files {
        let content = file.content.as_deref();
        let restored = restore_file_state(&session.workspace, &file.path, &file.left, content);
        if let Err(reason) = restored {
            let path = file.path.clone();
            kept.push(KeptFile { path, reason });
            continue;
        }
        let calls = rewound
            .messages
            .iter_mut()
            .flat_map(|message| &mut message.tool_calls);
        for call in calls.filter(|call| file.calls.contains(&call.id)) {
            call.undone = false;
        }
    }
    session.messages.append(&mut rewound.messages);
    session.digest = rewound.digest;
    session.execution_checkpoint = rewound.execution_checkpoint;
    session.updated_at = now_epoch_secs();
    save_session_in(dir, &mut session)?;
    Ok(RewindResult {
        session,
        text: String::new(),
        attachments: Vec::new(),
        kept,
        commands: 0,
    })
}

/// A new conversation with what this one had before a message, or with all of it. The files of
/// the project are the same for both.
pub fn fork_session_in(
    dir: &Path,
    id: &str,
    message_id: Option<&str>,
) -> Result<RewindResult, String> {
    let mut session = load_session_in(dir, id)?;
    let next = match message_id {
        Some(message_id) => {
            let at = place_of(&session, message_id)?;
            session.messages.split_off(at).into_iter().next()
        }
        None => None,
    };
    session.id = new_session_id("fork")?;
    session.revision = 0;
    session.title = next_title(&session.title);
    session.pinned = false;
    session.rewound = None;
    session.execution_checkpoint = None;
    // What was allowed "for this conversation" was not allowed for another one.
    session.allowed_session_tools.clear();
    if covered_by_digest(&session) == 0 {
        session.digest = None;
    }
    session.updated_at = now_epoch_secs();
    save_session_in(dir, &mut session)?;
    let (text, attachments) = next
        .map(|message| (message.content, message.attachments))
        .unwrap_or_default();
    Ok(RewindResult {
        session,
        text,
        attachments,
        kept: Vec::new(),
        commands: 0,
    })
}

/// "Title" becomes "Title (2)", and that one "Title (3)".
fn next_title(title: &str) -> String {
    let numbered = title.strip_suffix(')').and_then(|title| {
        let (name, number) = title.rsplit_once(" (")?;
        Some((name, number.parse::<u32>().ok()?))
    });
    match numbered {
        Some((name, number)) => format!("{name} ({})", number.saturating_add(1)),
        None => format!("{title} (2)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, role: &str, content: &str, calls: Vec<Value>) -> Value {
        json!({"id": id, "role": role, "content": content, "timestamp": 1, "toolCalls": calls})
    }

    /// An edit as the agent leaves it: the file is changed and the record says how it was.
    fn edit(folder: &Path, id: &str, path: &str, after: &str) -> Value {
        let file = folder.join(path);
        let before = fs::read_to_string(&file).ok();
        fs::write(&file, after).unwrap();
        json!({
            "id": id, "name": "write_file", "argsJson": "{}", "status": "success",
            "outputPreview": "", "durationMs": 1, "filePath": path,
            "fileExisted": before.is_some(), "previousContent": before,
            "undoExpectedState": file_state_fingerprint(Some(after)),
        })
    }

    /// Two requests that edited `a.txt`; the second also made `b.txt` and ran a command.
    fn conversation(root: &TestRoot) -> (tempfile::TempDir, PathBuf) {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path();
        fs::write(folder.join("a.txt"), "one").unwrap();
        let first = edit(folder, "c1", "a.txt", "two");
        let second = edit(folder, "c2", "a.txt", "three");
        let third = edit(folder, "c3", "b.txt", "new");
        let again = edit(folder, "c4", "a.txt", "four");
        let command = json!({"id": "c5", "name": "run_cmd", "argsJson": "{}", "status": "success",
            "outputPreview": "", "durationMs": 1});
        let mut session: AgentSession = serde_json::from_value(json!({
            "id": "s1", "title": "Work", "workspace": folder, "modelPath": "m",
            "allowedSessionTools": ["run_cmd:git status"],
            "digest": {"text": "all of it", "through": "a2"},
            "messages": [
                message("u1", "user", "first", vec![]),
                message("a1", "assistant", "done", vec![first]),
                message("u2", "user", "second", vec![]),
                message("a2", "assistant", "", vec![second, third]),
                message("a3", "assistant", "done", vec![again, command]),
            ],
        }))
        .unwrap();
        let dir = root.path().join("sessions");
        save_session_in(&dir, &mut session).unwrap();
        (project, dir)
    }

    fn contents(project: &tempfile::TempDir) -> (Option<String>, Option<String>) {
        let read = |name| fs::read_to_string(project.path().join(name)).ok();
        (read("a.txt"), read("b.txt"))
    }

    #[test]
    fn going_back_undoes_what_came_after_and_can_be_taken_back() {
        let root = TestRoot::new();
        let (project, dir) = conversation(&root);
        let back = rewind_session_in(&dir, "s1", "u2", true).unwrap();
        assert_eq!((back.text.as_str(), back.commands), ("second", 1));
        assert!(back.kept.is_empty());
        assert_eq!(back.session.messages.len(), 2);
        assert!(back.session.digest.is_none(), "it told what was taken out");
        assert_eq!(contents(&project), (Some("two".into()), None));

        // And further back, before bringing all of it back at once.
        let back = rewind_session_in(&dir, "s1", "u1", true).unwrap();
        assert!(back.session.messages.is_empty());
        assert_eq!(contents(&project), (Some("one".into()), None));
        let whole = restore_rewound_in(&dir, "s1").unwrap();
        let ids: Vec<_> = whole.session.messages.iter().map(|m| &m.id).collect();
        assert_eq!(ids, ["u1", "a1", "u2", "a2", "a3"]);
        assert!(whole.kept.is_empty() && whole.session.digest.is_some());
        let mut calls = whole.session.messages.iter().flat_map(|m| &m.tool_calls);
        assert!(calls.all(|call| !call.undone));
        assert_eq!(
            contents(&project),
            (Some("four".into()), Some("new".into()))
        );
        assert!(restore_rewound_in(&dir, "s1").is_err());
    }

    #[test]
    fn a_file_changed_by_someone_else_is_left_alone_both_ways() {
        let root = TestRoot::new();
        let (project, dir) = conversation(&root);
        fs::write(project.path().join("a.txt"), "mine").unwrap();
        let back = rewind_session_in(&dir, "s1", "u2", true).unwrap();
        assert_eq!(back.kept.len(), 1);
        assert_eq!(back.kept[0].path, "a.txt");
        assert_eq!(contents(&project), (Some("mine".into()), None));

        fs::write(project.path().join("b.txt"), "mine too").unwrap();
        let whole = restore_rewound_in(&dir, "s1").unwrap();
        assert_eq!(whole.kept[0].path, "b.txt");
        assert_eq!(
            contents(&project),
            (Some("mine".into()), Some("mine too".into()))
        );
        let undone = |id: &str| {
            let mut calls = whole.session.messages.iter().flat_map(|m| &m.tool_calls);
            calls.find(|call| call.id == id).unwrap().undone
        };
        assert!(undone("c3") && !undone("c2") && !undone("c4"));
    }

    #[test]
    fn going_back_can_leave_the_files() {
        let root = TestRoot::new();
        let (project, dir) = conversation(&root);
        let back = rewind_session_in(&dir, "s1", "u1", false).unwrap();
        assert!(back.session.messages.is_empty() && back.kept.is_empty());
        assert_eq!(
            contents(&project),
            (Some("four".into()), Some("new".into()))
        );
        // Only a message of the user is a place to go back to.
        assert!(rewind_session_in(&dir, "s1", "a1", false).is_err());
    }

    #[test]
    fn a_fork_has_what_came_before_and_leaves_the_original_as_it_was() {
        let root = TestRoot::new();
        let (project, dir) = conversation(&root);
        let fork = fork_session_in(&dir, "s1", Some("u2")).unwrap();
        assert_ne!(fork.session.id, "s1");
        assert_eq!(fork.text, "second");
        assert_eq!(fork.session.title, "Work (2)");
        assert_eq!(fork.session.messages.len(), 2);
        assert!(fork.session.allowed_session_tools.is_empty());
        assert!(fork.session.digest.is_none());
        let original = load_session_in(&dir, "s1").unwrap();
        assert_eq!(original.messages.len(), 5);
        assert_eq!(original.allowed_session_tools.len(), 1);
        assert_eq!(contents(&project).0.as_deref(), Some("four"));

        let whole = fork_session_in(&dir, &fork.session.id, None).unwrap();
        assert_eq!(whole.session.title, "Work (3)");
        assert_eq!(whole.session.messages.len(), 2);
        assert_eq!(next_title("Plan (draft)"), "Plan (draft) (2)");
    }
}
