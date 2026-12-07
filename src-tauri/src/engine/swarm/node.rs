//! Swarm node driver: rounds of a coordinator turn followed by the workers it woke up.

use super::{
    compute_hardware_concurrency, create_worker_checkout, integrate_worker_checkout, run_git_cmd,
    run_single_swarm_agent_turn, unfit_claimed_files, EventEmitter, FileFormat, SwarmBoard,
    SwarmConfig, SwarmModelDefaults, SwarmRunResult, SwarmWorkerSpec,
};
use crate::engine::executor::{LLM_BUDGET_EXHAUSTED, RUN_LLM_BUDGET};
use crate::engine::research_store;
use crate::engine::types::{EngineEvent, LogStreamKind};
use crate::hardware::{detect_hardware_profile, RuntimeBackendKind};
use crate::inference::llama_cpp::LlamaCppManager;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const CANCELLED: &str = "__CANCELLED__";

type WorkerOutcome = (String, Result<Vec<String>, String>);

fn format_board_lines(entries: &[super::SwarmBoardEntry]) -> String {
    entries
        .iter()
        .map(|e| format!("[#{} @{}] {}", e.seq, e.from, e.content))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A worker's private git checkout, merged back into `root` once its turn succeeds.
struct IsolatedCheckout {
    root: String,
    checkout: PathBuf,
    base: String,
    prefix: String,
}

/// Everything one worker needs to run its turn on a spawned task.
struct WorkerJob {
    run_id: String,
    node_id: String,
    node_title: String,
    iteration: u32,
    workspace: String,
    worker: SwarmWorkerSpec,
    objective: String,
    board_snapshot: String,
    required_files: Vec<String>,
    file_format: Option<FileFormat>,
    defaults: SwarmModelDefaults,
    roster: Arc<Mutex<Vec<SwarmWorkerSpec>>>,
    board: Arc<SwarmBoard>,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    gpu_semaphore: Arc<Semaphore>,
    git_apply_lock: Arc<tokio::sync::Mutex<()>>,
    concurrency_sem: Arc<Semaphore>,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
    use_worktree: bool,
    limit_mentions: bool,
}

impl WorkerJob {
    fn emit_status(&self, status: &str, summary: String) {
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

    async fn create_isolated_checkout(&self) -> Result<Option<IsolatedCheckout>, String> {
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

    fn system_prompt(&self) -> String {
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

    fn user_prompt(&self) -> String {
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
    async fn run_turns(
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
                &self.run_id,
                &self.node_id,
                &self.node_title,
                self.iteration,
                &self.worker.id,
                &self.worker.name,
                &self.worker.role,
                false,
                false,
                false,
                system_prompt,
                &attempt_prompt,
                workspace,
                model_path,
                &self.defaults,
                &self.worker.tools,
                self.worker.max_steps,
                &self.required_files,
                self.file_format.as_ref(),
                self.limit_mentions,
                &self.roster,
                &self.board,
                &self.backend,
                &self.llama,
                &self.gpu_semaphore,
                &self.cancel,
                &self.emit,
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

    async fn run(self) -> Result<Vec<String>, String> {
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
fn spawn_worker_job(join_set: &mut JoinSet<WorkerOutcome>, job: WorkerJob) {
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

struct SwarmRun<'a> {
    run_id: &'a str,
    node_id: &'a str,
    node_title: &'a str,
    iteration: u32,
    workspace: &'a str,
    cfg: &'a SwarmConfig,
    defaults: &'a SwarmModelDefaults,
    extra_context: &'a str,
    backend: &'a RuntimeBackendKind,
    llama: &'a LlamaCppManager,
    cancel: &'a Arc<AtomicBool>,
    emit: &'a EventEmitter,
    board: Arc<SwarmBoard>,
    gpu_semaphore: Arc<Semaphore>,
    git_apply_lock: Arc<tokio::sync::Mutex<()>>,
    roster: Arc<Mutex<Vec<SwarmWorkerSpec>>>,
    allow_spawn: bool,
    effective_concurrency: usize,
    hw_note: String,
    coord_last_seq: u64,
    worker_last_seq: HashMap<String, u64>,
    pending_workers: HashSet<String>,
    failed_workers: HashSet<String>,
}

#[allow(clippy::too_many_arguments)]
pub async fn run_swarm_node(
    run_id: &str,
    node_id: &str,
    node_title: &str,
    iteration: u32,
    workspace: &str,
    cfg: SwarmConfig,
    defaults: SwarmModelDefaults,
    extra_context: &str,
    backend: RuntimeBackendKind,
    llama: LlamaCppManager,
    cancel: Arc<AtomicBool>,
    emit: EventEmitter,
) -> Result<SwarmRunResult, String> {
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

impl SwarmRun<'_> {
    async fn execute(&mut self) -> Result<SwarmRunResult, String> {
        self.announce_roster();
        let coord_system = self.coordinator_system_prompt();

        for round in 1..=self.cfg.max_rounds {
            if self.cancelled() {
                return Err(CANCELLED.into());
            }
            if self.all_desks_resolved(round) {
                break;
            }
            self.log(format!(
                "Swarm round {round}/{} — Coordinator's turn...",
                self.cfg.max_rounds
            ));

            let (coord_prompt, settle_only) = self.coordinator_turn_prompt(round);
            let coord_mentions = if self.cfg.auto_start && round == 1 {
                // Fixed assignment: workers start from their own task, the coordinator does not rewrite it.
                Vec::new()
            } else {
                self.coordinator_turn(round, &coord_system, &coord_prompt, settle_only)
                    .await?
            };
            self.coord_last_seq = self.board.latest_seq();

            if let Some(summary) = self.board.finished_summary() {
                return Ok(SwarmRunResult {
                    output: summary,
                    board_transcript: self.board.format_transcript(40),
                    converged: true,
                });
            }

            let current_roster: Vec<SwarmWorkerSpec> = self
                .roster
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if current_roster.is_empty() {
                continue;
            }
            let targets = self.select_targets(round, coord_mentions, &current_roster);
            let join_set = self.spawn_round(targets, &current_roster);
            self.collect_round(join_set, &current_roster).await?;
        }
        Ok(self.closing_result())
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn roster_ids(&self) -> Vec<String> {
        self.roster
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|w| w.id.clone())
            .collect()
    }

    fn log(&self, text: String) {
        (self.emit)(EngineEvent::NodeLog {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            node_title: self.node_title.to_string(),
            iteration: self.iteration,
            stream: LogStreamKind::System,
            text,
        });
    }

    fn coordinator_role(&self) -> &'static str {
        if self.allow_spawn {
            "Planner & Lead"
        } else {
            "Swarm Lead"
        }
    }

    fn announce_roster(&self) {
        self.log(format!(
            "Swarm modo={} | Pool={} slots ({})",
            self.cfg.planning_mode, self.effective_concurrency, self.hw_note
        ));
        let status = |agent_id: &str, agent_name: &str, role: &str, summary: String| {
            (self.emit)(EngineEvent::SwarmAgentStatus {
                run_id: self.run_id.to_string(),
                node_id: self.node_id.to_string(),
                agent_id: agent_id.to_string(),
                agent_name: agent_name.to_string(),
                role: role.to_string(),
                status: "waiting".into(),
                summary,
            });
        };
        status(
            "coordinator",
            "Coordinator",
            self.coordinator_role(),
            format!("Pool: {} slots", self.effective_concurrency),
        );
        for w in &self.cfg.workers {
            status(&w.id, &w.name, &w.role, "Waiting for an assignment".into());
        }
    }

    fn coordinator_system_prompt(&self) -> String {
        let cfg = self.cfg;
        let roster_desc = if cfg.workers.is_empty() {
            "(No fixed workers yet — you are the Planner: analyse the task and create them dynamically with `swarm_spawn_worker` or `swarm_spawn_batch`)".to_string()
        } else {
            cfg.workers
                .iter()
                .map(|w| {
                    format!(
                        "- @{} ({} — {}): tools=[{}]",
                        w.id,
                        w.name,
                        if w.role.is_empty() { "Worker" } else { &w.role },
                        w.tools.join(", ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let coord_rules = if self.allow_spawn {
            let slots = self.effective_concurrency;
            format!(
                "## Hardware capacity\n- {}\n- Parallel execution pool: {} simultaneous workers (if you create 10, 50 or 200 tasks with `swarm_spawn_batch`, Loors queues them and runs them automatically in batches of {}, never more than {} at once).\n\n## Planning and coordination rules (Auto mode)\n1. In Round 1, analyse the real complexity of the task (you can use `list_files` / `read_file` if you need to see the project) and decide how many workers are needed.\n2. Use `swarm_spawn_worker` (for 1–3 specialists) or `swarm_spawn_batch` (for many independent subtasks in a single call), specifying `id`, `role`, `task`, `system_prompt` and the minimum `tools`.\n3. Optionally publish additional instructions with `swarm_post(message, mentions)`.\n4. Review deliveries on the board; when everything is complete and verified, you MUST call `swarm_finish(summary)`.",
                self.hw_note, slots, slots, slots
            )
        } else {
            let first_id = cfg.workers.first().map(|s| s.id.as_str()).unwrap_or("all");
            format!(
                "## Coordination rules\n1. In the first round, split the goal and assign concrete tasks using `swarm_post` with `mentions` (e.g. `mentions: [\"{first_id}\"]` or `[\"all\"]`).\n2. Review the workers' replies on the board. If something is missing or there are errors, mention the relevant worker again.\n3. When the goal is met and verified, you MUST call `swarm_finish(summary)` with the complete final synthesis."
            )
        };

        format!(
            "{}\n\n## Initial Swarm Team\n{}\n\n{}",
            cfg.coordinator_prompt, roster_desc, coord_rules
        )
    }

    /// With `partial_ok`, the swarm stops early once every desk delivered or dropped out.
    fn all_desks_resolved(&self, round: usize) -> bool {
        if !(self.cfg.partial_ok && round > 1 && self.pending_workers.is_empty()) {
            return false;
        }
        let resolved = self.roster_ids().iter().all(|id| {
            self.failed_workers.contains(id) || self.board.all_delivered(std::slice::from_ref(id))
        });
        resolved && self.board.duplicate_url_report().is_none()
    }

    /// The coordinator's prompt for this round, and whether it should only settle (close) the swarm.
    fn coordinator_turn_prompt(&self, round: usize) -> (String, bool) {
        let cfg = self.cfg;
        let delta = self.board.read_since(self.coord_last_seq);
        let dup_report = self.board.duplicate_url_report();
        let settle_only = round > 1
            && self.failed_workers.is_empty()
            && dup_report.is_none()
            && self.board.all_delivered(&self.roster_ids());
        if round == 1 {
            let extra = if self.extra_context.trim().is_empty() {
                String::new()
            } else {
                format!("\n\n## Additional harness context\n{}", self.extra_context)
            };
            let prompt = format!(
                "## Swarm Objective\n{}{}\n\n{}",
                cfg.objective,
                extra,
                if self.allow_spawn {
                    "Plan the team needed for the task and the hardware, create it with `swarm_spawn_worker` or `swarm_spawn_batch` and start the execution."
                } else {
                    "Start coordinating now: assign the initial tasks to your workers with `swarm_post`."
                }
            );
            return (prompt, settle_only);
        }
        let delta_text = if delta.is_empty() {
            "(No new messages since your last turn)".to_string()
        } else {
            format_board_lines(&delta)
        };
        let duplicates = dup_report
            .map(|d| format!("\n\n## ⚠ Possible duplicates between desks (same URL)\nAssign each story to a single desk; tell the others to pick another lead or abstain before finishing:\n{d}"))
            .unwrap_or_default();
        let settle_note = if settle_only {
            "\n\n## Closing\nAll desks have delivered and there are no duplicates. Do NOT write to the desks (you would wake their turns and they would change their leads): call `swarm_finish` now with the summary."
        } else {
            ""
        };
        let objective_note = if cfg.auto_start {
            format!("## Swarm Objective\n{}\n\n", cfg.objective)
        } else {
            String::new()
        };
        let prompt = format!(
            "{objective_note}Round {round}/{}. New messages on the board:\n{delta_text}{duplicates}{settle_note}\n\nEvaluate progress. Retry failed tasks by mentioning the worker. Dispatch dependent tasks, such as QA, after receiving the delivery they need. When everything is verified call `swarm_finish(summary)`; use `swarm_post` to assign the next steps{}.",
            cfg.max_rounds,
            if self.allow_spawn {
                " (or spawn new workers if needed)"
            } else {
                ""
            }
        );
        (prompt, settle_only)
    }

    /// Runs the coordinator's turn and returns the agents it mentioned.
    async fn coordinator_turn(
        &self,
        round: usize,
        system_prompt: &str,
        turn_prompt: &str,
        settle_only: bool,
    ) -> Result<Vec<String>, String> {
        let can_finish = self.pending_workers.is_empty()
            && self.failed_workers.is_empty()
            && (round > 1 || self.cfg.workers.is_empty());
        let tools: Vec<String> = ["list_files", "read_file", "git_diff"]
            .into_iter()
            .map(String::from)
            .collect();
        let (_, mentions) = run_single_swarm_agent_turn(
            self.run_id,
            self.node_id,
            self.node_title,
            self.iteration,
            "coordinator",
            "Coordinator",
            self.coordinator_role(),
            true,
            self.allow_spawn,
            can_finish,
            system_prompt,
            turn_prompt,
            self.workspace,
            &self.defaults.model_path,
            self.defaults,
            &tools,
            6,
            &[],
            None,
            settle_only,
            &self.roster,
            &self.board,
            self.backend,
            self.llama,
            &self.gpu_semaphore,
            self.cancel,
            self.emit,
        )
        .await?;
        Ok(mentions)
    }

    /// Workers to run this round: whoever the coordinator (or a previous worker) mentioned.
    fn select_targets(
        &mut self,
        round: usize,
        coord_mentions: Vec<String>,
        current_roster: &[SwarmWorkerSpec],
    ) -> Vec<String> {
        self.pending_workers.extend(coord_mentions);
        if round == 1 && self.pending_workers.iter().all(|id| id == "coordinator") {
            self.pending_workers.extend(
                current_roster
                    .iter()
                    .filter(|worker| !worker.task.trim().is_empty())
                    .map(|worker| worker.id.clone()),
            );
        }
        let targets = current_roster
            .iter()
            .map(|w| w.id.clone())
            .filter(|id| self.pending_workers.contains(id))
            .collect();
        self.pending_workers.clear();
        targets
    }

    fn spawn_round(
        &mut self,
        targets: Vec<String>,
        current_roster: &[SwarmWorkerSpec],
    ) -> JoinSet<WorkerOutcome> {
        let concurrency_sem = Arc::new(Semaphore::new(self.effective_concurrency.max(1)));
        let mut join_set = JoinSet::new();
        let round_seq = self.board.latest_seq();

        for wid in targets {
            let Some(worker) = current_roster.iter().find(|w| w.id == wid).cloned() else {
                continue;
            };
            let prev_seq = *self.worker_last_seq.get(&wid).unwrap_or(&0);
            let new_msgs = self.board.read_since_for(prev_seq, &wid);
            let visible: Vec<_> = new_msgs
                .into_iter()
                .take_while(|entry| entry.seq <= round_seq)
                .collect();
            let board_snapshot = format_board_lines(&visible);
            self.worker_last_seq.insert(wid, round_seq);

            let job = WorkerJob {
                run_id: self.run_id.to_string(),
                node_id: self.node_id.to_string(),
                node_title: self.node_title.to_string(),
                iteration: self.iteration,
                workspace: self.workspace.to_string(),
                objective: if worker.objective.trim().is_empty() {
                    self.cfg.objective.clone()
                } else {
                    worker.objective.clone()
                },
                board_snapshot,
                required_files: worker.required_files.clone(),
                file_format: worker.required_file_format.clone(),
                defaults: self.defaults.clone(),
                roster: self.roster.clone(),
                board: self.board.clone(),
                backend: self.backend.clone(),
                llama: self.llama.clone(),
                gpu_semaphore: self.gpu_semaphore.clone(),
                git_apply_lock: self.git_apply_lock.clone(),
                concurrency_sem: concurrency_sem.clone(),
                cancel: self.cancel.clone(),
                emit: self.emit.clone(),
                use_worktree: worker.use_worktree.unwrap_or(self.cfg.use_worktrees),
                limit_mentions: !self.cfg.peer_messaging,
                worker,
            };
            spawn_worker_job(&mut join_set, job);
        }
        join_set
    }

    /// Waits for the round's workers: records who they woke up and posts failures to the board.
    async fn collect_round(
        &mut self,
        mut join_set: JoinSet<WorkerOutcome>,
        current_roster: &[SwarmWorkerSpec],
    ) -> Result<(), String> {
        let mut cancelled = false;
        while let Some(joined) = join_set.join_next().await {
            let (worker, error) = match joined {
                Ok((worker, Ok(mentions))) => {
                    self.failed_workers.remove(&worker);
                    self.pending_workers
                        .extend(mentions.into_iter().filter(|id| id != "coordinator"));
                    continue;
                }
                Ok((_, Err(error))) if error == CANCELLED => {
                    cancelled = true;
                    continue;
                }
                Ok((_, Err(error))) if error == LLM_BUDGET_EXHAUSTED => return Err(error),
                Ok((worker, Err(error))) => (worker, error),
                Err(error) => ("runtime".into(), error.to_string()),
            };
            self.report_failure(worker, error, current_roster);
        }
        if cancelled || self.cancelled() {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    fn report_failure(
        &mut self,
        worker: String,
        error: String,
        current_roster: &[SwarmWorkerSpec],
    ) {
        self.failed_workers.insert(worker.clone());
        let entry = self.board.post(
            &worker,
            vec!["coordinator".into()],
            &format!("[FAILED] {error}"),
        );
        (self.emit)(EngineEvent::SwarmBoardMessage {
            run_id: self.run_id.into(),
            node_id: self.node_id.into(),
            seq: entry.seq,
            from: entry.from,
            mentions: entry.mentions,
            content: entry.content,
            timestamp: entry.timestamp,
        });
        if let Some(spec) = current_roster.iter().find(|spec| spec.id == worker) {
            (self.emit)(EngineEvent::SwarmAgentStatus {
                run_id: self.run_id.into(),
                node_id: self.node_id.into(),
                agent_id: worker,
                agent_name: spec.name.clone(),
                role: spec.role.clone(),
                status: "blocked".into(),
                summary: error,
            });
        }
    }

    /// Reached maxRounds without an explicit swarm_finish: synthesize the transcript.
    fn closing_result(&self) -> SwarmRunResult {
        let cfg = self.cfg;
        let transcript = self.board.format_transcript(40);
        let roster_ids = self.roster_ids();
        let delivered = |id: &String| self.board.all_delivered(std::slice::from_ref(id));
        if cfg.partial_ok && roster_ids.iter().any(delivered) {
            let missing: Vec<&str> = roster_ids
                .iter()
                .filter(|id| !delivered(id))
                .map(|s| s.as_str())
                .collect();
            return SwarmRunResult {
                output: format!(
                    "Partial delivery; no valid delivery from: {}.\n\n{}",
                    if missing.is_empty() {
                        "ninguna".to_string()
                    } else {
                        missing.join(", ")
                    },
                    transcript
                ),
                board_transcript: transcript,
                converged: true,
            };
        }
        if self.failed_workers.is_empty() && self.board.all_delivered(&roster_ids) {
            // Every desk reported and none failed: the coordinator only forgot to close it.
            return SwarmRunResult {
                output: format!(
                    "All desks delivered; the coordinator did not formally close within {} rounds.\n\n{}",
                    cfg.max_rounds, transcript
                ),
                board_transcript: transcript,
                converged: true,
            };
        }
        SwarmRunResult {
            output: format!(
                "The swarm reached the limit of {} rounds. Latest activity:\n\n{}",
                cfg.max_rounds, transcript
            ),
            board_transcript: transcript,
            converged: false,
        }
    }
}
