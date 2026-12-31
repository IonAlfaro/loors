//! Changes waiting for a person to approve or reject them.

use super::{
    broker_workspace::{LifecycleChange, RecoveryGroup},
    PendingAppContainerChanges, PendingAppContainerLifecycle, ReviewEntry,
};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const MAX_BATCHES: usize = 4;
const TTL: Duration = Duration::from_secs(600);
const MAX_TEXT_BYTES: usize = 65536;

#[derive(serde::Serialize)]
pub(crate) struct ReviewItem {
    pub(crate) id: String,
    pub(crate) relative: String,
}

#[derive(serde::Serialize)]
pub(crate) struct ReviewContent {
    pub(crate) relative: String,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
    pub(crate) before_bytes: usize,
    pub(crate) after_bytes: usize,
    pub(crate) before_sha256: String,
    pub(crate) after_sha256: String,
    pub(crate) operation: &'static str,
    pub(crate) before_absent: bool,
    pub(crate) after_absent: bool,
    pub(crate) reviewable: bool,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct ReviewDecision {
    relative: String,
    status: &'static str,
}

pub(crate) struct ReviewReceipt {
    pub(crate) project: std::path::PathBuf,
    pub(crate) decisions: Vec<ReviewDecision>,
}

enum Pending {
    Replacement(PendingAppContainerChanges),
    Lifecycle(PendingAppContainerLifecycle),
}

impl Pending {
    fn project(&self) -> &Path {
        match self {
            Self::Replacement(p) => &p.project,
            Self::Lifecycle(p) => &p.project,
        }
    }

    fn changed_paths(&self) -> Vec<&str> {
        match self {
            Self::Replacement(p) => p.changed_paths(),
            Self::Lifecycle(p) => p.changed_paths(),
        }
    }

    fn review(&self, relative: &str) -> Option<ReviewEntry<'_>> {
        match self {
            Self::Replacement(p) => p
                .review(relative)
                .map(|(before, after)| ("replace", Some(before), Some(after))),
            Self::Lifecycle(p) => p.review(relative),
        }
    }

    fn remove(&mut self, relative: &str) {
        match self {
            Self::Replacement(p) => p.proposals.retain(|p| p.relative != relative),
            Self::Lifecycle(p) => p.changes.retain(|change| match change {
                LifecycleChange::Create { relative: name, .. }
                | LifecycleChange::Replace { relative: name, .. }
                | LifecycleChange::Delete { relative: name, .. } => name != relative,
            }),
        }
    }

    fn apply(
        &mut self,
        relative: &str,
        cancelled: &AtomicBool,
        group: &RecoveryGroup,
        approve: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> io::Result<std::path::PathBuf> {
        match self {
            Self::Replacement(p) => p.apply_one(relative, cancelled, |path, before, after| {
                approve(path, "replace", Some(before), Some(after))
            }),
            Self::Lifecycle(p) => p.apply_one_grouped(relative, cancelled, Some(group), approve),
        }
    }
}

struct Batch {
    pending: Option<Pending>,
    group_id: String,
    proposed: usize,
    project: std::path::PathBuf,
    tickets: HashMap<String, String>,
    decisions: Vec<ReviewDecision>,
}

impl Batch {
    fn finish(&mut self, relative: String, status: &'static str) {
        self.decisions.push(ReviewDecision { relative, status });
        // Completed reviews retain only a small receipt, never file
        // contents or handles that would keep the project locked.
        if self.tickets.is_empty() {
            self.pending.take();
        }
    }
}

struct Entry {
    expires: Instant,
    cancelled: AtomicBool,
    batch: Mutex<Batch>,
}

#[derive(Default)]
pub(crate) struct Registry {
    sessions: Mutex<HashMap<String, Arc<Entry>>>,
}

fn unavailable() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "Pending review unavailable")
}

fn busy() -> io::Error {
    io::Error::other("Pending review is busy")
}

fn valid_session(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 128
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_ticket(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn ticket() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Review identity unavailable"))?;
    Ok(hex::encode(bytes))
}

fn safe_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_TEXT_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    // Never render terminal escapes, bidi controls or invisible format
    // controls as ordinary text in a security confirmation.
    if text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    }) {
        return None;
    }
    Some(text.to_owned())
}

fn review_content(
    relative: &str,
    operation: &'static str,
    before: Option<&[u8]>,
    after: Option<&[u8]>,
) -> ReviewContent {
    use sha2::{Digest, Sha256};
    let before_text = before.and_then(safe_text);
    let after_text = after.and_then(safe_text);
    let shape = matches!(
        (operation, before.is_some(), after.is_some()),
        ("create", false, true) | ("delete", true, false) | ("replace", true, true)
    );
    let reviewable = shape
        && (before.is_none() || before_text.is_some())
        && (after.is_none() || after_text.is_some());
    ReviewContent {
        relative: relative.to_owned(),
        before: before_text,
        after: after_text,
        before_bytes: before.map_or(0, |bytes| bytes.len()),
        after_bytes: after.map_or(0, |bytes| bytes.len()),
        before_sha256: before
            .map(|bytes| hex::encode(Sha256::digest(bytes)))
            .unwrap_or_default(),
        after_sha256: after
            .map(|bytes| hex::encode(Sha256::digest(bytes)))
            .unwrap_or_default(),
        operation,
        before_absent: before.is_none(),
        after_absent: after.is_none(),
        reviewable,
    }
}

impl Registry {
    fn prune(sessions: &mut HashMap<String, Arc<Entry>>) {
        sessions.retain(|_, entry| {
            if Instant::now() >= entry.expires {
                entry.cancelled.store(true, Ordering::Release);
            }
            // A cancelled or expired in-flight confirmation still
            // occupies capacity until its worker releases the batch.
            // Otherwise repeated expiry could bypass the memory bound.
            match entry.batch.try_lock() {
                Ok(batch) => {
                    !entry.cancelled.load(Ordering::Acquire)
                        && (!batch.tickets.is_empty() || !batch.decisions.is_empty())
                }
                Err(std::sync::TryLockError::WouldBlock) => true,
                Err(std::sync::TryLockError::Poisoned(_)) => false,
            }
        });
    }

    pub(crate) fn register(
        &self,
        session: &str,
        pending: PendingAppContainerChanges,
    ) -> io::Result<Vec<ReviewItem>> {
        self.register_pending(session, Pending::Replacement(pending))
    }

    pub(crate) fn register_lifecycle(
        &self,
        session: &str,
        pending: PendingAppContainerLifecycle,
    ) -> io::Result<Vec<ReviewItem>> {
        self.register_pending(session, Pending::Lifecycle(pending))
    }

    fn register_pending(&self, session: &str, pending: Pending) -> io::Result<Vec<ReviewItem>> {
        if !valid_session(session) {
            return Err(unavailable());
        }
        let mut sessions = self.sessions.lock().map_err(|_| busy())?;
        Self::prune(&mut sessions);
        if sessions.contains_key(session) || sessions.len() >= MAX_BATCHES {
            return Err(io::Error::other("Pending review capacity reached"));
        }
        let mut items = Vec::new();
        let mut tickets = HashMap::new();
        for relative in pending.changed_paths() {
            let id = ticket()?;
            if tickets.insert(id.clone(), relative.to_owned()).is_some() {
                return Err(io::Error::other("Review identity collision"));
            }
            items.push(ReviewItem {
                id,
                relative: relative.to_owned(),
            });
        }
        if !items.is_empty() {
            sessions.insert(
                session.to_owned(),
                Arc::new(Entry {
                    expires: Instant::now() + TTL,
                    cancelled: AtomicBool::new(false),
                    batch: Mutex::new(Batch {
                        group_id: ticket()?,
                        proposed: items.len(),
                        project: pending.project().to_path_buf(),
                        pending: Some(pending),
                        tickets,
                        decisions: Vec::new(),
                    }),
                }),
            );
        }
        Ok(items)
    }

    fn entry(&self, session: &str) -> io::Result<Arc<Entry>> {
        if !valid_session(session) {
            return Err(unavailable());
        }
        let mut sessions = self.sessions.lock().map_err(|_| busy())?;
        Self::prune(&mut sessions);
        sessions.get(session).cloned().ok_or_else(unavailable)
    }

    pub(crate) fn list(&self, session: &str) -> io::Result<Vec<ReviewItem>> {
        let entry = self.entry(session)?;
        let batch = entry.batch.try_lock().map_err(|_| busy())?;
        Self::ensure_live(&entry)?;
        let mut items: Vec<_> = batch
            .tickets
            .iter()
            .map(|(id, relative)| ReviewItem {
                id: id.clone(),
                relative: relative.clone(),
            })
            .collect();
        items.sort_by(|a, b| a.relative.cmp(&b.relative));
        Ok(items)
    }

    fn ensure_live(entry: &Entry) -> io::Result<()> {
        if entry.cancelled.load(Ordering::Acquire) || Instant::now() >= entry.expires {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(crate) fn review(&self, session: &str, id: &str) -> io::Result<ReviewContent> {
        if !valid_ticket(id) {
            return Err(unavailable());
        }
        let entry = self.entry(session)?;
        let batch = entry.batch.try_lock().map_err(|_| busy())?;
        Self::ensure_live(&entry)?;
        let relative = batch.tickets.get(id).ok_or_else(unavailable)?;
        let (operation, before, after) = batch
            .pending
            .as_ref()
            .and_then(|pending| pending.review(relative))
            .ok_or_else(unavailable)?;
        Ok(review_content(relative, operation, before, after))
    }

    pub(crate) fn reject(&self, session: &str, id: &str) -> io::Result<()> {
        if !valid_ticket(id) {
            return Err(unavailable());
        }
        let entry = self.entry(session)?;
        let mut batch = entry.batch.try_lock().map_err(|_| busy())?;
        Self::ensure_live(&entry)?;
        let relative = batch.tickets.remove(id).ok_or_else(unavailable)?;
        if let Some(pending) = batch.pending.as_mut() {
            pending.remove(&relative);
        }
        batch.finish(relative, "rejected");
        drop(batch);
        self.prune_empty();
        Ok(())
    }

    pub(crate) fn apply(
        &self,
        session: &str,
        id: &str,
        approve: impl FnOnce(&Path, &[u8], &[u8]) -> bool,
    ) -> io::Result<()> {
        self.apply_lifecycle(session, id, |path, operation, before, after| {
            match (operation, before, after) {
                ("replace", Some(before), Some(after)) => approve(path, before, after),
                _ => false,
            }
        })
    }

    pub(crate) fn apply_lifecycle(
        &self,
        session: &str,
        id: &str,
        approve: impl FnOnce(&Path, &'static str, Option<&[u8]>, Option<&[u8]>) -> bool,
    ) -> io::Result<()> {
        if !valid_ticket(id) {
            return Err(unavailable());
        }
        let entry = self.entry(session)?;
        // No global registry lock is held during the confirmation or
        // write. Other requests for this same batch fail as busy.
        let mut batch = entry.batch.try_lock().map_err(|_| busy())?;
        Self::ensure_live(&entry)?;
        let relative = batch.tickets.get(id).ok_or_else(unavailable)?.clone();
        let (operation, before, after) = batch
            .pending
            .as_ref()
            .and_then(|pending| pending.review(&relative))
            .ok_or_else(unavailable)?;
        if !review_content(&relative, operation, before, after).reviewable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Full text review unavailable",
            ));
        }
        // Consume the ticket even when confirmation is denied or a
        // conflict is discovered. A retry requires a fresh proposal.
        batch.tickets.remove(id);
        let group = RecoveryGroup {
            id: batch.group_id.clone(),
            ordinal: batch.decisions.len() + 1,
            proposed: batch.proposed,
        };
        let pending = batch.pending.as_mut().ok_or_else(unavailable)?;
        let result = pending.apply(
            &relative,
            &entry.cancelled,
            &group,
            |path, operation, before, after| {
                Self::ensure_live(&entry).is_ok()
                    && approve(path, operation, before, after)
                    && Self::ensure_live(&entry).is_ok()
            },
        );
        pending.remove(&relative);
        let status = match &result {
            Ok(_) => "applied",
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => "not_approved",
            Err(error) if error.kind() == io::ErrorKind::Interrupted => "cancelled",
            Err(_) => "unverified_failure",
        };
        batch.finish(relative, status);
        drop(batch);
        self.prune_empty();
        result.map(|_| ())
    }

    // Consume a completed receipt once, at the beginning of a new
    // turn. Pending tickets or an in-flight write block continuation.
    pub(crate) fn take_receipt(&self, session: &str) -> io::Result<Option<ReviewReceipt>> {
        if !valid_session(session) {
            return Err(unavailable());
        }
        let mut sessions = self.sessions.lock().map_err(|_| busy())?;
        Self::prune(&mut sessions);
        let Some(entry) = sessions.get(session).cloned() else {
            return Ok(None);
        };
        let mut batch = entry.batch.try_lock().map_err(|_| busy())?;
        Self::ensure_live(&entry)?;
        if !batch.tickets.is_empty() {
            return Err(io::Error::other("Pending isolated changes require review"));
        }
        let receipt = ReviewReceipt {
            project: batch.project.clone(),
            decisions: std::mem::take(&mut batch.decisions),
        };
        drop(batch);
        sessions.remove(session);
        Ok(Some(receipt))
    }

    fn prune_empty(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            Self::prune(&mut sessions);
        }
    }

    pub(crate) fn clear_session(&self, session: &str) {
        if let Ok(mut sessions) = self.sessions.lock() {
            if let Some(entry) = sessions.get(session) {
                entry.cancelled.store(true, Ordering::Release);
            }
            Self::prune(&mut sessions);
        }
    }

    pub(crate) fn clear_all(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            for entry in sessions.values() {
                entry.cancelled.store(true, Ordering::Release);
            }
            Self::prune(&mut sessions);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_text_rejects_binary_and_invisible_control_sequences() {
        assert_eq!(
            safe_text(b"hello\r\nworld\t").as_deref(),
            Some("hello\r\nworld\t")
        );
        for bytes in [
            b"\xff".as_slice(),
            b"\x1b[31m".as_slice(),
            b"a\0b".as_slice(),
            "a\u{202e}b".as_bytes(),
            "a\u{200b}b".as_bytes(),
        ] {
            assert!(safe_text(bytes).is_none());
        }
        assert!(safe_text(&vec![b'a'; MAX_TEXT_BYTES + 1]).is_none());
        assert!(!review_content("a.bin", "replace", Some(b"\xff"), Some(b"new")).reviewable);
        assert!(review_content("a.txt", "replace", Some(b"old"), Some(b"new")).reviewable);
    }

    #[test]
    fn lifecycle_review_distinguishes_empty_and_absent() {
        let creation = review_content("a.txt", "create", None, Some(b""));
        assert!(creation.reviewable && creation.before_absent && !creation.after_absent);
        assert_eq!(creation.before, None);
        assert_eq!(creation.after.as_deref(), Some(""));
        assert!(creation.before_sha256.is_empty());
        assert_eq!(creation.after_sha256.len(), 64);
        let deletion = review_content("a.txt", "delete", Some(b""), None);
        assert!(deletion.reviewable && deletion.after_absent && !deletion.before_absent);
        assert!(!review_content("a.txt", "replace", None, Some(b"")).reviewable);
        assert!(!review_content("a.txt", "create", None, Some(b"\xff")).reviewable);
    }

    fn pending(project: &Path) -> PendingAppContainerChanges {
        use super::super::{broker_workspace, AppContainerCommandResult};
        let project = project.canonicalize().unwrap();
        std::fs::write(project.join("a.txt"), b"before").unwrap();
        std::fs::write(project.join("b.txt"), b"other").unwrap();
        let original = broker_workspace::read_approved(&project, &["a.txt", "b.txt"]).unwrap();
        let wire = broker_workspace::encode_wire(&[
            broker_workspace::ApprovedFile {
                relative: "a.txt",
                bytes: b"after",
            },
            broker_workspace::ApprovedFile {
                relative: "b.txt",
                bytes: b"changed",
            },
        ])
        .unwrap();
        let proposals = broker_workspace::proposals_from_wire(&original.files(), &wire).unwrap();
        let pinned_root = broker_workspace::open_native_directory(&project).unwrap();
        PendingAppContainerChanges {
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
        }
    }

    #[test]
    fn lifecycle_registry_uses_one_session_gate_for_all_operations() {
        use super::super::{broker_workspace, AppContainerCommandResult};
        let root = tempfile::tempdir().unwrap();
        let project = root.path().canonicalize().unwrap();
        std::fs::write(project.join("delete.txt"), b"old").unwrap();
        let original =
            broker_workspace::read_lifecycle_root(&project, &["create.txt", "delete.txt"], true)
                .unwrap();
        let pinned_root = broker_workspace::open_native_directory(&project).unwrap();
        let changes = vec![
            LifecycleChange::Create {
                relative: "create.txt".into(),
                bytes: Vec::new(),
            },
            LifecycleChange::Delete {
                relative: "delete.txt".into(),
                original_sha256: {
                    use sha2::{Digest, Sha256};
                    Sha256::digest(b"old").into()
                },
            },
        ];
        let pending = PendingAppContainerLifecycle {
            output: AppContainerCommandResult {
                exit_code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
                stdout_truncated: false,
                stderr_truncated: false,
            },
            project: project.clone(),
            pinned_root,
            original,
            changes,
        };
        let registry = Registry::default();
        let items = registry.register_lifecycle("session-a", pending).unwrap();
        let create = items.iter().find(|i| i.relative == "create.txt").unwrap();
        let delete = items.iter().find(|i| i.relative == "delete.txt").unwrap();
        assert!(registry.review("session-b", &create.id).is_err());
        assert!(registry.take_receipt("session-a").is_err());
        let review = registry.review("session-a", &create.id).unwrap();
        assert!(review.reviewable && review.before_absent && !review.after_absent);
        assert!(registry
            .apply_lifecycle("session-a", &create.id, |_, op, before, after| {
                assert_eq!(op, "create");
                assert_eq!(before, None);
                assert_eq!(after, Some(&b""[..]));
                false
            })
            .is_err());
        assert!(registry.review("session-a", &create.id).is_err());
        registry.reject("session-a", &delete.id).unwrap();
        assert_eq!(
            registry
                .take_receipt("session-a")
                .unwrap()
                .unwrap()
                .decisions
                .len(),
            2
        );
        assert!(!project.join("create.txt").exists());
        assert_eq!(std::fs::read(project.join("delete.txt")).unwrap(), b"old");
    }

    #[test]
    fn registry_rejects_cross_session_replay_and_consumes_denied_ticket() {
        let root = tempfile::tempdir().unwrap();
        let registry = Registry::default();
        let items = registry
            .register("session-a", pending(root.path()))
            .unwrap();
        assert_eq!(items.len(), 2);
        let id = &items[0].id;
        assert!(registry.review("session-b", id).is_err());
        assert!(registry.reject("session-b", id).is_err());
        assert!(registry
            .apply("session-b", id, |_, _, _| panic!("wrong session"))
            .is_err());
        let review = registry.review("session-a", id).unwrap();
        assert!(review.reviewable);
        assert_eq!(review.before.as_deref(), Some("before"));
        assert_eq!(review.after.as_deref(), Some("after"));
        // Explicit rejection consumes the ticket and leaves other
        // independently reviewable changes intact.
        registry.reject("session-a", id).unwrap();
        assert!(registry.review("session-a", id).is_err());
        assert_eq!(registry.list("session-a").unwrap().len(), 1);
        assert_eq!(std::fs::read(root.path().join("a.txt")).unwrap(), b"before");
        registry.clear_session("session-a");
        assert!(registry.review("session-a", &items[1].id).is_err());
        assert_eq!(std::fs::read(root.path().join("b.txt")).unwrap(), b"other");
    }

    #[test]
    fn completed_receipt_is_single_use_and_releases_project_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let registry = Registry::default();
        let items = registry
            .register("session-a", pending(root.path()))
            .unwrap();
        assert!(registry.take_receipt("session-a").is_err());
        assert!(registry.take_receipt("session-b").unwrap().is_none());
        for item in &items {
            registry.reject("session-a", &item.id).unwrap();
        }
        assert!(registry.list("session-a").unwrap().is_empty());
        {
            let entry = registry.entry("session-a").unwrap();
            assert!(entry.batch.lock().unwrap().pending.is_none());
        }
        let receipt = registry.take_receipt("session-a").unwrap().unwrap();
        assert_eq!(receipt.project, root.path().canonicalize().unwrap());
        assert_eq!(receipt.decisions.len(), 2);
        assert!(receipt.decisions.iter().all(|d| d.status == "rejected"));
        assert!(registry.take_receipt("session-a").unwrap().is_none());
        assert_eq!(std::fs::read(root.path().join("a.txt")).unwrap(), b"before");
    }

    #[test]
    fn expiry_and_cancellation_keep_busy_batch_reserved_until_release() {
        let root = tempfile::tempdir().unwrap();
        let registry = Registry::default();
        let items = registry
            .register("session-a", pending(root.path()))
            .unwrap();
        {
            let mut sessions = registry.sessions.lock().unwrap();
            Arc::get_mut(sessions.get_mut("session-a").unwrap())
                .unwrap()
                .expires = Instant::now() - Duration::from_secs(1);
        }
        assert!(registry.review("session-a", &items[0].id).is_err());
        let _ = registry
            .register("session-a", pending(root.path()))
            .unwrap();
        let entry = registry.entry("session-a").unwrap();
        let worker = entry.batch.lock().unwrap();
        registry.clear_session("session-a");
        assert!(entry.cancelled.load(Ordering::Acquire));
        assert!(registry.sessions.lock().unwrap().contains_key("session-a"));
        drop(worker);
        registry.prune_empty();
        assert!(!registry.sessions.lock().unwrap().contains_key("session-a"));
    }

    #[test]
    fn opaque_ticket_and_session_validation() {
        let id = ticket().unwrap();
        assert!(valid_ticket(&id));
        assert!(!valid_ticket("../a.txt"));
        assert!(valid_session("session-123"));
        assert!(!valid_session("../session"));
        assert!(Registry::default().review("session-123", &id).is_err());
    }
}
