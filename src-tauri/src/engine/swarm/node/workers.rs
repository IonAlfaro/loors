//! The workers' side of a swarm: one task each, in a checkout of their own.

use super::super::{
    compute_hardware_concurrency, create_worker_checkout, integrate_worker_checkout, run_git_cmd,
    run_single_swarm_agent_turn, unfit_claimed_files, EventEmitter, FileFormat, SwarmBoard,
    SwarmConfig, SwarmModelDefaults, SwarmRunResult, SwarmWorkerSpec, TurnSpec,
};
use crate::engine::executor::{LLM_BUDGET_EXHAUSTED, RUN_LLM_BUDGET};
use crate::engine::types::EngineEvent;
use crate::hardware::{detect_hardware_profile, RuntimeBackendKind};
use crate::inference::llama_cpp::LlamaCppManager;
use crate::research_store;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

pub(super) const CANCELLED: &str = "__CANCELLED__";

pub(super) type WorkerOutcome = (String, Result<Vec<String>, String>);

pub(super) fn format_board_lines(entries: &[super::super::SwarmBoardEntry]) -> String {
    entries
        .iter()
        .map(|e| format!("[#{} @{}] {}", e.seq, e.from, e.content))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A worker's private git checkout, merged back into `root` once its turn succeeds.
pub(super) struct IsolatedCheckout {
    pub(super) root: String,
    pub(super) checkout: PathBuf,
    pub(super) base: String,
    pub(super) prefix: String,
}

/// Everything one worker needs to run its turn on a spawned task.
pub(super) struct WorkerJob {
    pub(super) run_id: String,
    pub(super) node_id: String,
    pub(super) node_title: String,
    pub(super) iteration: u32,
    pub(super) workspace: String,
    pub(super) worker: SwarmWorkerSpec,
    pub(super) objective: String,
    pub(super) board_snapshot: String,
    pub(super) required_files: Vec<String>,
    pub(super) file_format: Option<FileFormat>,
    pub(super) defaults: SwarmModelDefaults,
    pub(super) roster: Arc<Mutex<Vec<SwarmWorkerSpec>>>,
    pub(super) board: Arc<SwarmBoard>,
    pub(super) backend: RuntimeBackendKind,
    pub(super) llama: LlamaCppManager,
    pub(super) gpu_semaphore: Arc<Semaphore>,
    pub(super) git_apply_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) concurrency_sem: Arc<Semaphore>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) emit: EventEmitter,
    pub(super) use_worktree: bool,
    pub(super) limit_mentions: bool,
}

impl WorkerJob {
    pub(super) fn emit_status(&self, status: &str, summary: String) {
        (self.emit)(EngineEvent::SwarmAgentStatus {
            run_id: self.run_id.clone(),
            node_id: self.node_id.clone(),
            agent_id: self.worker.id.clone(),
            agent_name: self.worker.name.clone(),
            role: self.worker.role.clone(),
            status: status.into(),
            summary,
        });
    }

    pub(super) async fn create_isolated_checkout(
        &self,
    ) -> Result<Option<IsolatedCheckout>, String> {
        if !self.use_worktree {
            return Ok(None);
        }
        let _guard = self.git_apply_lock.lock().await;
        let root = run_git_cmd(&self.workspace, &["rev-parse", "--show-toplevel"]).await?;
        let prefix = run_git_cmd(&self.workspace, &["rev-parse", "--show-prefix"]).await?;
        let root = String::from_utf8_lossy(&root)
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        let prefix = String::from_utf8_lossy(&prefix)
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        let (checkout, base) = create_worker_checkout(&root).await?;
        Ok(Some(IsolatedCheckout {
            root,
            checkout,
            base,
            prefix,
        }))
    }

    pub(super) fn system_prompt(&self) -> String {
        let w = &self.worker;
        format!(
            "You are @{} ({}, role: {}) in a coordinated Loors swarm.\n{}\n\nUse `swarm_post(message, mentions)` to report concrete results to `@coordinator`{}. Be direct, evidence-based and concise.",
            w.id,
            w.name,
            w.role,
            w.system_prompt,
            if self.limit_mentions {
                ". You can only write to the coordinator: do not mention other teammates, the coordinator decides the overlaps"
            } else {
                " (or to another teammate if you need something)"
            }
        )
    }

    pub(super) fn user_prompt(&self) -> String {
        let task_block = if self.worker.task.trim().is_empty() {
            String::new()
        } else {
            format!("\n\n## Your assigned task\n{}", self.worker.task)
        };
        format!(
            "## Overall goal\n{}{task_block}\n\n## Recent messages on the board\n{}\n\nDo your part now and report on the board with `swarm_post`.",
            self.objective, self.board_snapshot
        )
    }

    /// Runs the worker's turn; when a required deliverable is missing or malformed it gets one
    /// correction turn before the desk is declared failed.
    pub(super) async fn run_turns(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        workspace: &str,
        model_path: &str,
    ) -> Result<(String, Vec<String>), String> {
        let mut attempt_prompt = user_prompt.to_string();
        let mut attempt = 0;
        loop {
            let res = run_single_swarm_agent_turn(
                TurnSpec {
                    run_id: &self.run_id,
                    node_id: &self.node_id,
                    node_title: &self.node_title,
                    iteration: self.iteration,
                    agent_id: &self.worker.id,
                    agent_name: &self.worker.name,
                    agent_role: &self.worker.role,
                    is_coordinator: false,
                    allow_spawn: false,
                    can_finish: false,
                    workspace,
                    model_path,
                    defaults: &self.defaults,
                    enabled_tools: &self.worker.tools,
                    max_steps: self.worker.max_steps,
                    required_files: &self.required_files,
                    file_format: self.file_format.as_ref(),
                    limit_mentions: self.limit_mentions,
                    roster: &self.roster,
                    board: &self.board,
                    backend: &self.backend,
                    llama: &self.llama,
                    gpu_semaphore: &self.gpu_semaphore,
                    cancel: &self.cancel,
                    emit: &self.emit,
                },
                system_prompt,
                &attempt_prompt,
            )
            .await;
            if res.is_err() || self.required_files.is_empty() {
                return res;
            }
            let names = self.required_files.join(" ");
            let problems = unfit_claimed_files(
                workspace,
                &self.required_files,
                self.file_format.as_ref(),
                &names,
            );
            if problems.is_empty() {
                return res;
            }
            if attempt >= 1 {
                return Err(format!(
                    "Desk without a valid delivery: {}",
                    problems.join("; ")
                ));
            }
            attempt += 1;
            attempt_prompt = format!(
                "{user_prompt}\n\n## Correction needed\nYour previous delivery is not valid: {}. Write the exact file with `write_file`, in the format given in your instructions, and report again with `swarm_post`.",
                problems.join("; ")
            );
        }
    }

    pub(super) async fn run(self) -> Result<Vec<String>, String> {
        self.emit_status(
            "queued",
            if self.worker.task.is_empty() {
                "Waiting for a turn in the pool".into()
            } else {
                self.worker.task.chars().take(80).collect()
            },
        );
        let _conc_permit = self
            .concurrency_sem
            .acquire()
            .await
            .map_err(|_| "Concurrency semaphore closed".to_string())?;

        if self.cancel.load(Ordering::SeqCst) {
            return Err(CANCELLED.into());
        }
        let isolated = self.create_isolated_checkout().await?;
        let effective_ws = isolated
            .as_ref()
            .map(|iso| {
                iso.checkout
                    .join(&iso.prefix)
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| self.workspace.clone());
        let worker_model = if self.worker.model_path.trim().is_empty() {
            self.defaults.model_path.clone()
        } else {
            self.worker.model_path.clone()
        };

        let res = self
            .run_turns(
                &self.system_prompt(),
                &self.user_prompt(),
                &effective_ws,
                &worker_model,
            )
            .await;
        let (_, mentions) = res.map_err(|err| {
            if self.use_worktree && err != CANCELLED && err != LLM_BUDGET_EXHAUSTED {
                format!("{err}. Worktree preserved at {effective_ws}")
            } else {
                err
            }
        })?;
        if self.cancel.load(Ordering::SeqCst) {
            return Err(CANCELLED.into());
        }
        if let Some(iso) = isolated {
            let _guard = self.git_apply_lock.lock().await;
            if self.cancel.load(Ordering::SeqCst) {
                return Err(CANCELLED.into());
            }
            integrate_worker_checkout(&iso.root, &iso.checkout, &iso.base).await?;
        }
        self.emit_status("done", "Delivery completed".into());
        Ok(mentions)
    }
}

/// Spawns the worker on the pool, carrying over the task-locals a spawned task does not inherit.
pub(super) fn spawn_worker_job(join_set: &mut JoinSet<WorkerOutcome>, job: WorkerJob) {
    let budget = RUN_LLM_BUDGET.try_with(Arc::clone).ok();
    // The run's research notebook is a task-local too.
    let research = research_store::current();
    join_set.spawn(async move {
        let worker_id = job.worker.id.clone();
        let run_worker: std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<String>, String>> + Send>,
        > = match research {
            Some(store) => Box::pin(research_store::scope(store, job.run())),
            None => Box::pin(job.run()),
        };
        let result = match budget {
            Some(budget) => RUN_LLM_BUDGET.scope(budget, run_worker).await,
            None => run_worker.await,
        };
        (worker_id, result)
    });
}

pub(super) struct SwarmRun<'a> {
    pub(super) run_id: &'a str,
    pub(super) node_id: &'a str,
    pub(super) node_title: &'a str,
    pub(super) iteration: u32,
    pub(super) workspace: &'a str,
    pub(super) cfg: &'a SwarmConfig,
    pub(super) defaults: &'a SwarmModelDefaults,
    pub(super) extra_context: &'a str,
    pub(super) backend: &'a RuntimeBackendKind,
    pub(super) llama: &'a LlamaCppManager,
    pub(super) cancel: &'a Arc<AtomicBool>,
    pub(super) emit: &'a EventEmitter,
    pub(super) board: Arc<SwarmBoard>,
    pub(super) gpu_semaphore: Arc<Semaphore>,
    pub(super) git_apply_lock: Arc<tokio::sync::Mutex<()>>,
    pub(super) roster: Arc<Mutex<Vec<SwarmWorkerSpec>>>,
    pub(super) allow_spawn: bool,
    pub(super) effective_concurrency: usize,
    pub(super) hw_note: String,
    pub(super) coord_last_seq: u64,
    pub(super) worker_last_seq: HashMap<String, u64>,
    pub(super) pending_workers: HashSet<String>,
    pub(super) failed_workers: HashSet<String>,
}

/// What a swarm node asks for.
pub struct SwarmRequest<'a> {
    pub run_id: &'a str,
    pub node_id: &'a str,
    pub node_title: &'a str,
    pub iteration: u32,
    pub workspace: &'a str,
    pub cfg: SwarmConfig,
    pub defaults: SwarmModelDefaults,
    /// What the connected skills, knowledge and memory add to the goal.
    pub extra_context: &'a str,
}

/// Runs the team until the coordinator closes the work or the rounds run out.
pub async fn run_swarm_node(
    request: SwarmRequest<'_>,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
) -> Result<SwarmRunResult, String> {
    let SwarmRequest {
        run_id,
        node_id,
        node_title,
        iteration,
        workspace,
        cfg,
        defaults,
        extra_context,
    } = request;
    let hw = detect_hardware_profile();
    let (hw_slots, hw_note) =
        compute_hardware_concurrency(&hw, &defaults.model_path, cfg.use_worktrees);
    let effective_concurrency = if cfg.max_concurrency == 0 {
        hw_slots
    } else {
        cfg.max_concurrency.max(1)
    };
    let mut run = SwarmRun {
        run_id,
        node_id,
        node_title,
        iteration,
        workspace,
        cfg: &cfg,
        defaults: &defaults,
        extra_context,
        backend: &backend,
        llama: &llama,
        cancel: &cancel,
        emit: &emit,
        board: Arc::new(SwarmBoard::new(workspace, run_id)),
        gpu_semaphore: Arc::new(Semaphore::new(1)),
        git_apply_lock: Arc::new(tokio::sync::Mutex::new(())),
        roster: Arc::new(Mutex::new(cfg.workers.clone())),
        allow_spawn: cfg.planning_mode == "auto",
        effective_concurrency,
        hw_note,
        coord_last_seq: 0,
        worker_last_seq: HashMap::new(),
        pending_workers: HashSet::new(),
        failed_workers: HashSet::new(),
    };
    run.execute().await
}
