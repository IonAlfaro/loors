//! Element numbers ("refs") the agent uses to point at things a snapshot listed.
//!
//! A ref names one node of one document: the frame it lives in, its backend node id and the
//! document (loader) it belonged to when it was listed. The same node keeps the same number across
//! snapshots, numbers are never reused, and a ref whose document was replaced is *stale*: using it
//! is an error that says to take a new snapshot, never a click on whatever sits in that place now.

use std::collections::HashMap;

/// The frame a node belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum FrameKey {
    /// The top-level document.
    Main,
    /// A frame that runs in the same process as the page.
    Frame(String),
    /// A frame that runs in its own process (another site); the id is its target id.
    Oopif(String),
}

#[derive(Clone, Debug)]
pub(super) struct RefEntry {
    pub id: u32,
    pub frame: FrameKey,
    pub backend: i64,
    /// The loader id of the frame's document when the node was listed.
    pub doc: String,
    pub role: String,
    pub name: String,
    pub active: bool,
}

#[derive(Default)]
pub(super) struct TabRefs {
    next: u32,
    entries: Vec<RefEntry>,
    by_identity: HashMap<(FrameKey, i64, String), usize>,
}

const MAX_ENTRIES: usize = 4000;

impl TabRefs {
    /// Marks every ref as no longer listed. A full snapshot calls this before it lists the page again.
    pub(super) fn deactivate_all(&mut self) {
        for entry in &mut self.entries {
            entry.active = false;
        }
    }

    /// Gives the node a number (the one it already had, if it was listed before).
    pub(super) fn register(
        &mut self,
        frame: &FrameKey,
        backend: i64,
        doc: &str,
        role: &str,
        name: &str,
    ) -> u32 {
        let key = (frame.clone(), backend, doc.to_string());
        if let Some(&index) = self.by_identity.get(&key) {
            let entry = &mut self.entries[index];
            entry.active = true;
            entry.role = role.to_string();
            entry.name = name.to_string();
            return entry.id;
        }
        self.next += 1;
        let id = self.next;
        self.entries.push(RefEntry {
            id,
            frame: frame.clone(),
            backend,
            doc: doc.to_string(),
            role: role.to_string(),
            name: name.to_string(),
            active: true,
        });
        self.by_identity.insert(key, self.entries.len() - 1);
        if self.entries.len() > MAX_ENTRIES {
            self.compact();
        }
        id
    }

    pub(super) fn get(&self, id: u32) -> Option<&RefEntry> {
        self.entries.iter().rev().find(|e| e.id == id)
    }

    /// Refs of documents that are gone can never be used again; they stay only to say "stale".
    pub(super) fn retire_changed(&mut self, current: &HashMap<FrameKey, String>) {
        for entry in &mut self.entries {
            if entry.active && current.get(&entry.frame) != Some(&entry.doc) {
                entry.active = false;
            }
        }
    }

    /// Forgets the oldest retired refs once there are too many.
    fn compact(&mut self) {
        let mut excess = self.entries.len().saturating_sub(MAX_ENTRIES / 2);
        self.entries.retain(|e| {
            if !e.active && excess > 0 {
                excess -= 1;
                false
            } else {
                true
            }
        });
        self.by_identity = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| ((e.frame.clone(), e.backend, e.doc.clone()), i))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_node_keeps_its_number_and_a_new_document_makes_it_stale() {
        let mut refs = TabRefs::default();
        let a = refs.register(&FrameKey::Main, 10, "doc1", "button", "Save");
        let b = refs.register(&FrameKey::Main, 11, "doc1", "link", "Home");
        assert_eq!((a, b), (1, 2));
        assert_eq!(
            refs.register(&FrameKey::Main, 10, "doc1", "button", "Save"),
            1
        );
        // The same backend id in another document is a different node.
        assert_eq!(
            refs.register(&FrameKey::Main, 10, "doc2", "button", "Save"),
            3
        );
        // Another frame with the same backend id is a different node too.
        assert_eq!(
            refs.register(&FrameKey::Frame("f".into()), 10, "doc1", "button", "Save"),
            4
        );

        let mut current = HashMap::new();
        current.insert(FrameKey::Main, "doc2".to_string());
        refs.retire_changed(&current);
        assert!(!refs.get(1).unwrap().active, "doc1 is gone");
        assert!(refs.get(3).unwrap().active);
        assert!(
            !refs.get(4).unwrap().active,
            "a frame that no longer exists retires its refs"
        );
        assert!(refs.get(99).is_none());
    }

    #[test]
    fn a_full_snapshot_retires_what_it_no_longer_lists() {
        let mut refs = TabRefs::default();
        refs.register(&FrameKey::Main, 1, "d", "button", "A");
        refs.register(&FrameKey::Main, 2, "d", "button", "B");
        refs.deactivate_all();
        let again = refs.register(&FrameKey::Main, 2, "d", "button", "B");
        assert_eq!(again, 2);
        assert!(!refs.get(1).unwrap().active);
        assert!(refs.get(2).unwrap().active);
    }
}
