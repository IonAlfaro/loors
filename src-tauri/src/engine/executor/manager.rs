//! Starts, stops and resumes runs, one per tab, and passes answers to their human gates.

use super::graph_helpers::validate_graph_connections;
use super::run_log::{open_run_log_file, write_event_to_log};
use super::run_state::{
    graph_fingerprint, ActiveRun, EventEmitter, LastRunSnapshot, OpenGates, ResumeEntry, ResumeSlot,
};
use super::{execute_graph_run, GraphRun};
use crate::engine::types::{EngineEvent, GraphNode, HumanDecision, RunCheckpoint, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::inference::llama_cpp::LlamaCppManager;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct EngineManager {
    resume: Arc<Mutex<HashMap<String, ResumeEntry>>>,
    runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pub llama: LlamaCppManager,
}

impl Default for EngineManager {
    fn default() -> Self {
        Self {
            resume: Arc::new(Mutex::new(HashMap::new())),
            runs: Arc::new(Mutex::new(HashMap::new())),
            llama: LlamaCppManager::new(),
        }
    }
}

/// How a run begins.
pub(super) struct RunStart {
    pub(super) tab_id: Option<String>,
    pub(super) graph: WorkflowGraph,
    pub(super) backend: RuntimeBackendKind,
    pub(super) start_node_id: Option<String>,
    pub(super) inherit_context: bool,
    /// The interrupted run to continue, and where it was.
    pub(super) resume: Option<(String, RunCheckpoint)>,
    /// The outputs a test of one step starts from.
    pub(super) seed: Option<LastRunSnapshot>,
}

/// How long a tab remembers its last run, and how many tabs do.
const REMEMBER_RUN_FOR: Duration = Duration::from_secs(1800);
const REMEMBERED_RUNS: usize = 16;

/// Moves what the last run of the tab left to the new one, if the workflow is still the same.
fn inherit_snapshot(
    cache: &HashMap<String, ResumeEntry>,
    tab_key: &str,
    fingerprint: &[u8; 32],
    slot: &ResumeSlot,
) {
    let Some(entry) = cache
        .get(tab_key)
        .filter(|entry| entry.fingerprint == *fingerprint)
    else {
        return;
    };
    if let (Ok(mut old), Ok(mut new)) = (entry.slot.lock(), slot.lock()) {
        *new = old.take();
    }
}

/// Makes `slot` what the tab remembers, forgetting the oldest run when there are too many.
fn remember_run(
    cache: &mut HashMap<String, ResumeEntry>,
    tab_key: &str,
    fingerprint: [u8; 32],
    slot: &ResumeSlot,
) {
    if cache.len() >= REMEMBERED_RUNS && !cache.contains_key(tab_key) {
        let oldest = cache.iter().min_by_key(|(_, entry)| entry.created);
        if let Some(key) = oldest.map(|(key, _)| key.clone()) {
            cache.remove(&key);
        }
    }
    cache.insert(
        tab_key.to_owned(),
        ResumeEntry {
            fingerprint,
            created: std::time::Instant::now(),
            slot: slot.clone(),
        },
    );
}

/// Takes the run out of its tab when it ends, unless another one has taken its place.
struct RunGuard {
    runs: Arc<Mutex<HashMap<String, ActiveRun>>>,
    tab_key: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if let Ok(mut runs) = self.runs.lock() {
            let is_same = runs
                .get(&self.tab_key)
                .is_some_and(|run| Arc::ptr_eq(&run.cancel, &self.cancel));
            if is_same {
                runs.remove(&self.tab_key);
            }
        }
    }
}

/// Runs the task in the background, also when nothing asynchronous is running yet.
fn spawn_run(task: impl std::future::Future<Output = ()> + Send + 'static) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(task);
    } else {
        #[cfg(feature = "desktop")]
        {
            tauri::async_runtime::spawn(task);
        }
        #[cfg(not(feature = "desktop"))]
        {
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(task);
                }
            });
        }
    }
}

impl EngineManager {
    pub fn is_running(&self) -> bool {
        self.runs.lock().map(|m| !m.is_empty()).unwrap_or(false)
    }

    pub fn start_run<F>(
        &self,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_in_tab(None, graph, backend, None, emit)
    }

    pub fn start_run_from<F>(
        &self,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        start_node_id: Option<String>,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_in_tab(None, graph, backend, start_node_id, emit)
    }

    pub fn start_run_in_tab<F>(
        &self,
        tab_id: Option<String>,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        start_node_id: Option<String>,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_in_tab_with_context(tab_id, graph, backend, start_node_id, true, emit)
    }

    pub(crate) fn start_run_in_tab_with_context<F>(
        &self,
        tab_id: Option<String>,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        start_node_id: Option<String>,
        inherit_context: bool,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_inner(
            RunStart {
                tab_id,
                graph,
                backend,
                start_node_id,
                inherit_context,
                resume: None,
                seed: None,
            },
            emit,
        )
    }

    /// Continues an interrupted run from its checkpoint in its own tab slot, keeping `run_id`.
    /// The caller has already checked that repeating the checkpoint's next node is acceptable.
    pub fn resume_run_in_tab<F>(
        &self,
        tab_id: Option<String>,
        run_id: String,
        graph: WorkflowGraph,
        backend: RuntimeBackendKind,
        checkpoint: RunCheckpoint,
        emit: F,
    ) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        self.start_run_inner(
            RunStart {
                tab_id,
                graph,
                backend,
                start_node_id: None,
                inherit_context: false,
                resume: Some((run_id, checkpoint)),
                seed: None,
            },
            emit,
        )
    }

    pub(super) fn start_run_inner<F>(&self, start: RunStart, emit: F) -> Result<String, String>
    where
        F: Fn(EngineEvent) + Send + Sync + 'static,
    {
        let RunStart {
            tab_id,
            graph,
            backend,
            start_node_id,
            inherit_context,
            resume,
            seed,
        } = start;
        let tab_key = tab_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".to_string());

        let nodes: HashMap<String, &GraphNode> =
            graph.nodes.iter().map(|n| (n.id.clone(), n)).collect();
        validate_graph_connections(&graph, &nodes)?;
        if start_node_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty() && !nodes.contains_key(id.trim()))
        {
            return Err("Requested start node does not exist".into());
        }
        let fingerprint = graph_fingerprint(&graph)?;
        // A step test brings its own context and leaves the tab's remembered run alone.
        let seeded = seed.is_some();
        let resume_slot = Arc::new(Mutex::new(seed));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let open_gates: OpenGates = OpenGates::default();

        self.take_tab(
            &tab_key,
            ActiveRun {
                cancel: cancel_flag.clone(),
                open_gates: open_gates.clone(),
            },
            |cache, was_running| {
                if seeded {
                    return;
                }
                // Running from a node goes on from what the last run of the tab left.
                if inherit_context && start_node_id.is_some() && !was_running {
                    inherit_snapshot(cache, &tab_key, &fingerprint, &resume_slot);
                }
                remember_run(cache, &tab_key, fingerprint, &resume_slot);
            },
        )?;

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let (run_id, checkpoint) = match resume {
            Some((run_id, checkpoint)) => (run_id, Some(checkpoint)),
            None => (
                format!(
                    "run-{now_ms}-{}",
                    crate::random_token::generate_random_token()
                ),
                None,
            ),
        };
        let run_id_clone = run_id.clone();
        let llama = self.llama.clone();
        let runs_map = self.runs.clone();
        let cancel_for_cleanup = cancel_flag.clone();
        let workflow_name = graph.name.clone();

        // Prepare live log file in %LOCALAPPDATA%/loors/logs/latest.log
        let log_file = open_run_log_file(&run_id, checkpoint.is_some());

        let task = async move {
            // Models this run uses are listed under its workflow's name.
            let _owner =
                crate::inference::model_uses::name_owner(&cancel_flag, "harness", &workflow_name);
            let _guard = RunGuard {
                runs: runs_map,
                tab_key,
                cancel: cancel_for_cleanup,
            };
            let log_file_arc = Arc::new(Mutex::new(log_file));
            let emitter: EventEmitter = Arc::new(move |ev| {
                write_event_to_log(&log_file_arc, &ev);
                crate::runstore::record_event(&ev);
                emit(ev);
            });
            execute_graph_run(GraphRun {
                run_id: run_id_clone,
                graph,
                backend,
                llama,
                open_gates,
                cancel: cancel_flag,
                emit: emitter,
                depth: 0,
                start_node_id,
                resume_slot: Some(resume_slot),
                checkpoint,
            })
            .await;
        };
        // Work spawned by a test keeps using the run history that test installed.
        #[cfg(test)]
        let task = {
            let store = crate::runstore::current_override();
            async move {
                match store {
                    Some(store) => crate::runstore::with_store(store, task).await,
                    None => task.await,
                }
            }
        };
        spawn_run(task);

        Ok(run_id)
    }

    /// Registers `run` in the tab and stops the one it had: other tabs go on. `update` changes
    /// what the tabs remember, knowing whether there was a run to stop.
    fn take_tab(
        &self,
        tab_key: &str,
        run: ActiveRun,
        update: impl FnOnce(&mut HashMap<String, ResumeEntry>, bool),
    ) -> Result<(), String> {
        let mut runs = self.runs.lock().map_err(|_| "Engine lock poisoned")?;
        let previous = runs.remove(tab_key);
        if let Some(previous) = &previous {
            previous.cancel.store(true, Ordering::SeqCst);
            if let Ok(mut open) = previous.open_gates.lock() {
                open.clear();
            }
        }
        let mut cache = self.resume.lock().map_err(|_| "Resume cache poisoned")?;
        cache.retain(|_, entry| entry.created.elapsed() < REMEMBER_RUN_FOR);
        update(&mut cache, previous.is_some());
        runs.insert(tab_key.to_owned(), run);
        Ok(())
    }

    pub fn stop_run(&self) -> Result<(), String> {
        self.stop_run_for(None)
    }

    pub fn stop_run_for(&self, tab_id: Option<&str>) -> Result<(), String> {
        let mut guard = self
            .runs
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?;
        if let Some(tid) = tab_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(run) = guard.remove(tid) {
                run.cancel.store(true, Ordering::SeqCst);
                if let Ok(mut open) = run.open_gates.lock() {
                    open.clear();
                }
            }
        } else {
            for (_, run) in guard.drain() {
                run.cancel.store(true, Ordering::SeqCst);
                if let Ok(mut open) = run.open_gates.lock() {
                    open.clear();
                }
            }
        }
        Ok(())
    }

    pub fn resolve_human_gate(&self, decision: HumanDecision) -> Result<(), String> {
        self.resolve_human_gate_for(None, decision)
    }

    pub fn resolve_human_gate_for(
        &self,
        tab_id: Option<&str>,
        mut decision: HumanDecision,
    ) -> Result<(), String> {
        if !decision.approved {
            decision.data = None;
        }
        super::super::gate_form::authorize_decision(&decision)?;
        let guard = self
            .runs
            .lock()
            .map_err(|_| "Engine lock poisoned".to_string())?;
        if let Some(tid) = tab_id.map(str::trim).filter(|s| !s.is_empty()) {
            let Some(run) = guard.get(tid) else {
                return Err("No Human Gate is waiting for a response in this tab.".to_string());
            };
            let mut open = run
                .open_gates
                .lock()
                .map_err(|_| "Gate lock poisoned".to_string())?;
            let Some(tx) = open.remove(&decision.request_id) else {
                return Err("Human Gate request mismatch".into());
            };
            return tx
                .send(decision)
                .map_err(|_| "The Human Gate was no longer active.".to_string());
        }
        if guard.len() != 1 {
            return Err(
                "Human Gate requires an explicit tab when multiple workflows are active".into(),
            );
        }
        for run in guard.values() {
            if let Ok(mut open) = run.open_gates.lock() {
                if let Some(tx) = open.remove(&decision.request_id) {
                    return tx
                        .send(decision)
                        .map_err(|_| "Human Gate is no longer active".into());
                }
            }
        }
        Err("No Human Gate is waiting for a response.".to_string())
    }
}
