//! The coordinator's side of a swarm: gives out work, follows it and decides when it is done.

use super::super::{
    run_single_swarm_agent_turn, SwarmError, SwarmRunResult, SwarmWorkerSpec, TurnSpec,
};
use super::workers::{format_board_lines, spawn_worker_job, SwarmRun, WorkerJob, WorkerOutcome};
use crate::engine::types::{EngineEvent, LogStreamKind};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

impl SwarmRun<'_> {
    pub(super) async fn execute(&mut self) -> Result<SwarmRunResult, SwarmError> {
        self.announce_roster();
        let coord_system = self.coordinator_system_prompt();

        for round in 1..=self.cfg.max_rounds {
            if self.cancelled() {
                return Err(SwarmError::Cancelled);
            }
            if self.all_desks_resolved(round) {
                break;
            }
            self.log(format!(
                "Swarm round {round}/{} — Coordinator's turn...",
                self.cfg.max_rounds
            ));

            let coord_prompt = self.coordinator_turn_prompt(round);
            let coord_mentions = if self.cfg.auto_start && round == 1 {
                // Fixed assignment: workers start from their own task, the coordinator does not rewrite it.
                Vec::new()
            } else {
                self.coordinator_turn(round, &coord_system, &coord_prompt)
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

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub(super) fn roster_ids(&self) -> Vec<String> {
        self.roster
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|w| w.id.clone())
            .collect()
    }

    pub(super) fn log(&self, text: String) {
        (self.emit)(EngineEvent::NodeLog {
            run_id: self.run_id.to_string(),
            node_id: self.node_id.to_string(),
            node_title: self.node_title.to_string(),
            iteration: self.iteration,
            stream: LogStreamKind::System,
            text,
        });
    }

    pub(super) fn coordinator_role(&self) -> &'static str {
        if self.allow_spawn {
            "Planner & Lead"
        } else {
            "Swarm Lead"
        }
    }

    pub(super) fn announce_roster(&self) {
        self.log(format!(
            "Swarm mode={} | Pool={} slots ({})",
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

    pub(super) fn coordinator_system_prompt(&self) -> String {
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
    pub(super) fn all_desks_resolved(&self, round: usize) -> bool {
        if !(self.cfg.partial_ok && round > 1 && self.pending_workers.is_empty()) {
            return false;
        }
        let resolved = self.roster_ids().iter().all(|id| {
            self.failed_workers.contains(id) || self.board.all_delivered(std::slice::from_ref(id))
        });
        resolved && self.board.duplicate_url_report().is_none()
    }

    /// The coordinator's prompt for this round; once every worker has reported it is asked to close
    /// the swarm unless work is still missing.
    pub(super) fn coordinator_turn_prompt(&self, round: usize) -> String {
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
                format!("\n\n## Additional workflow context\n{}", self.extra_context)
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
            return prompt;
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
            "\n\n## Closing\nEvery worker has reported and there are no duplicates. Having reported is not the same as being done: if the reports show the goal is met and verified, call `swarm_finish` now with the summary. If work is still missing or wrong, assign it with `swarm_post` and mention only the workers who must act; leave the others alone so they do not redo finished work."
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
        prompt
    }

    /// Runs the coordinator's turn and returns the agents it mentioned.
    pub(super) async fn coordinator_turn(
        &self,
        round: usize,
        system_prompt: &str,
        turn_prompt: &str,
    ) -> Result<Vec<String>, SwarmError> {
        let can_finish = self.pending_workers.is_empty()
            && self.failed_workers.is_empty()
            && (round > 1 || self.cfg.workers.is_empty());
        let tools: Vec<String> = ["list_files", "read_file", "git_diff"]
            .into_iter()
            .map(String::from)
            .collect();
        let (_, mentions) = run_single_swarm_agent_turn(
            TurnSpec {
                run_id: self.run_id,
                node_id: self.node_id,
                node_title: self.node_title,
                iteration: self.iteration,
                agent_id: "coordinator",
                agent_name: "Coordinator",
                agent_role: self.coordinator_role(),
                is_coordinator: true,
                allow_spawn: self.allow_spawn,
                can_finish,
                workspace: self.workspace,
                model_path: &self.defaults.model_path,
                defaults: self.defaults,
                enabled_tools: &tools,
                max_steps: 6,
                required_files: &[],
                file_format: None,
                // The coordinator may always wake a worker: once everyone has reported it is told
                // to close if the goal is met, but work that is still missing must be able to go
                // out.
                limit_mentions: false,
                roster: &self.roster,
                board: &self.board,
                backend: self.backend,
                llama: self.llama,
                gpu_semaphore: &self.gpu_semaphore,
                cancel: self.cancel,
                emit: self.emit,
            },
            system_prompt,
            turn_prompt,
        )
        .await?;
        Ok(mentions)
    }

    /// Workers to run this round: whoever the coordinator (or a previous worker) mentioned.
    pub(super) fn select_targets(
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

    pub(super) fn spawn_round(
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
    pub(super) async fn collect_round(
        &mut self,
        mut join_set: JoinSet<WorkerOutcome>,
        current_roster: &[SwarmWorkerSpec],
    ) -> Result<(), SwarmError> {
        let mut cancelled = false;
        while let Some(joined) = join_set.join_next().await {
            let (worker, error) = match joined {
                Ok((worker, Ok(mentions))) => {
                    self.failed_workers.remove(&worker);
                    self.pending_workers
                        .extend(mentions.into_iter().filter(|id| id != "coordinator"));
                    continue;
                }
                Ok((_, Err(SwarmError::Cancelled))) => {
                    cancelled = true;
                    continue;
                }
                Ok((_, Err(error @ SwarmError::BudgetExhausted))) => return Err(error),
                Ok((worker, Err(error))) => (worker, error.to_string()),
                Err(error) => ("runtime".into(), error.to_string()),
            };
            self.report_failure(worker, error, current_roster);
        }
        if cancelled || self.cancelled() {
            return Err(SwarmError::Cancelled);
        }
        Ok(())
    }

    pub(super) fn report_failure(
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
    pub(super) fn closing_result(&self) -> SwarmRunResult {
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
                        "none".to_string()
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
