//! Which models are in use right now, and by whom: the agent chat, a harness run or the
//! workflow designer. The rail shows local models (and who waits for the runtime) under the
//! memory icon, and cloud models under the cloud icon.
//!
//! A use is registered where every request passes (the local runtime lease and the cloud
//! call) and named after its owner through the cancel flag the owner hands to both.

use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// A cloud model stays listed this long after its last request, so the steps between two
/// requests (running a tool) do not make it blink.
const CLOUD_LINGER: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModelUse {
    /// File name of a local model, `provider/model` for a cloud one.
    pub model: String,
    pub cloud: bool,
    /// `chat`, `harness`, `designer`, or empty when the owner is not known.
    pub kind: String,
    /// The conversation or workflow name.
    pub name: String,
    /// Waiting for the local runtime (another model is loaded or being swapped).
    pub waiting: bool,
}

struct Entry {
    item: ModelUse,
    /// Set when a cloud use ended: kept until it expires.
    ended: bool,
}

type Listener = Box<dyn Fn(Vec<ModelUse>) + Send + Sync>;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static USES: Mutex<BTreeMap<u64, Entry>> = Mutex::new(BTreeMap::new());
static OWNERS: OnceLock<Mutex<HashMap<usize, (String, String)>>> = OnceLock::new();
static LISTENER: OnceLock<Listener> = OnceLock::new();

fn owners() -> &'static Mutex<HashMap<usize, (String, String)>> {
    OWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(cancel: &Arc<AtomicBool>) -> usize {
    Arc::as_ptr(cancel) as usize
}

/// Called with the whole list every time it changes (the desktop app sends it to the UI).
pub fn set_listener(listener: impl Fn(Vec<ModelUse>) + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(listener));
}

/// The models in use, one line per model and owner.
pub fn snapshot() -> Vec<ModelUse> {
    let Ok(uses) = USES.lock() else {
        return Vec::new();
    };
    let mut merged: BTreeMap<(String, bool, String, String), bool> = BTreeMap::new();
    for entry in uses.values() {
        let item = &entry.item;
        let waiting = merged
            .entry((
                item.model.clone(),
                item.cloud,
                item.kind.clone(),
                item.name.clone(),
            ))
            .or_insert(true);
        // Several requests of one owner: it is using the model if any of them is.
        *waiting &= item.waiting;
    }
    merged
        .into_iter()
        .map(|((model, cloud, kind, name), waiting)| ModelUse {
            model,
            cloud,
            kind,
            name,
            waiting,
        })
        .collect()
}

fn notify() {
    if let Some(listener) = LISTENER.get() {
        listener(snapshot());
    }
}

/// Names the owner of a cancel flag while the guard lives.
pub struct OwnerGuard(usize);

impl Drop for OwnerGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = owners().lock() {
            map.remove(&self.0);
        }
    }
}

pub fn name_owner(cancel: &Arc<AtomicBool>, kind: &str, name: &str) -> OwnerGuard {
    let id = key(cancel);
    if let Ok(mut map) = owners().lock() {
        map.insert(id, (kind.to_string(), name.trim().to_string()));
    }
    OwnerGuard(id)
}

/// One request (or lease) on a model; ends when dropped.
pub struct UseGuard {
    id: u64,
    cloud: bool,
}

impl UseGuard {
    /// The local runtime is now serving this use.
    pub fn started(&self) {
        let changed = USES.lock().is_ok_and(|mut uses| {
            uses.get_mut(&self.id)
                .is_some_and(|e| std::mem::replace(&mut e.item.waiting, false))
        });
        if changed {
            notify();
        }
    }
}

impl Drop for UseGuard {
    fn drop(&mut self) {
        let id = self.id;
        let linger = self
            .cloud
            .then(|| tokio::runtime::Handle::try_current().ok())
            .flatten();
        match linger {
            Some(handle) => {
                if let Ok(mut uses) = USES.lock() {
                    if let Some(entry) = uses.get_mut(&id) {
                        entry.ended = true;
                    }
                }
                handle.spawn(async move {
                    tokio::time::sleep(CLOUD_LINGER).await;
                    remove(id);
                });
            }
            None => remove(id),
        }
    }
}

fn remove(id: u64) {
    let removed = USES.lock().is_ok_and(|mut uses| uses.remove(&id).is_some());
    if removed {
        notify();
    }
}

/// Registers a use of `model`. A local one starts as waiting until `started` is called.
pub fn begin(model: &str, cloud: bool, cancel: Option<&Arc<AtomicBool>>) -> UseGuard {
    let (kind, name) = cancel
        .and_then(|c| owners().lock().ok()?.get(&key(c)).cloned())
        .unwrap_or_default();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut uses) = USES.lock() {
        // A newer request of the same owner replaces one that only lingers.
        uses.retain(|_, e| {
            !(e.ended
                && e.item.cloud == cloud
                && e.item.model == model
                && e.item.kind == kind
                && e.item.name == name)
        });
        uses.insert(
            id,
            Entry {
                item: ModelUse {
                    model: model.to_string(),
                    cloud,
                    kind,
                    name,
                    waiting: !cloud,
                },
                ended: false,
            },
        );
    }
    notify();
    UseGuard { id, cloud }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mine(model: &str) -> Vec<ModelUse> {
        snapshot()
            .into_iter()
            .filter(|u| u.model == model)
            .collect()
    }

    #[test]
    fn a_local_use_waits_until_started_and_ends_when_dropped() {
        let cancel = Arc::new(AtomicBool::new(false));
        let _owner = name_owner(&cancel, "harness", "Studio");
        let guard = begin("test-local-a.gguf", false, Some(&cancel));
        assert_eq!(
            mine("test-local-a.gguf"),
            vec![ModelUse {
                model: "test-local-a.gguf".into(),
                cloud: false,
                kind: "harness".into(),
                name: "Studio".into(),
                waiting: true,
            }]
        );
        guard.started();
        assert!(!mine("test-local-a.gguf")[0].waiting);
        drop(guard);
        assert!(mine("test-local-a.gguf").is_empty());
    }

    #[test]
    fn requests_of_one_owner_are_one_line_and_an_unknown_owner_is_blank() {
        let cancel = Arc::new(AtomicBool::new(false));
        let _owner = name_owner(&cancel, "chat", "Plan");
        let a = begin("test/cloud-b", true, Some(&cancel));
        let b = begin("test/cloud-b", true, Some(&cancel));
        let other = begin("test/cloud-b", true, None);
        let lines = mine("test/cloud-b");
        assert_eq!(lines.len(), 2);
        assert!(lines
            .iter()
            .any(|u| u.kind == "chat" && u.name == "Plan" && !u.waiting));
        assert!(lines.iter().any(|u| u.kind.is_empty()));
        drop((a, b, other));
        // Outside a runtime a cloud use ends at once.
        assert!(mine("test/cloud-b").is_empty());
    }
}
