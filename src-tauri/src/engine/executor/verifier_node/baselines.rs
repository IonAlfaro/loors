//! What protected files looked like at the start, to notice and undo tampering.

use super::run::store_fields;
use crate::engine::executor::shell::{run_shell_command, sandboxed_command, ShellRunError};
use crate::engine::executor::NodeStepOutcome;
use crate::engine::types::{ExecutionContext, GraphNode, LogStreamKind, RunOutcomeKind};
use crate::outbound::private_network_allowed;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Puts back every protected file that differs from its recorded baseline. Called by the
/// parallel node after all of its attempts have been checked.
pub(in super::super) fn restore_protected_files(log: &impl Fn(String)) {
    use crate::engine::verifier as v;
    use crate::research_store::{self, Kind};
    let Some(store) = research_store::current() else {
        return;
    };
    let state = store.state();
    for entry in state.entries.iter().filter(|e| e.kind == Kind::Source) {
        let Some(group) = entry.key.strip_prefix("baseline:") else {
            continue;
        };
        // Only this run's baselines, and only for checks that did not opt out of restoring.
        if !baseline_is_current(&store, entry)
            || entry.data.get("restore").and_then(Value::as_bool) == Some(false)
        {
            continue;
        }
        let root = std::path::PathBuf::from(
            entry
                .data
                .get("root")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let paths = v::paths_of(entry.data.get("paths"));
        let Some(before) = baseline_hashes(&store, entry) else {
            continue;
        };
        let Ok(after) = v::snapshot(&root, &paths) else {
            continue;
        };
        if v::changes(&before, &after).is_empty() {
            continue;
        }
        let copies = store.dir().join("baseline-files").join(copy_name(group));
        let done = v::restore_copies(&root, &before, &after, &copies);
        if !done.is_empty() {
            log(format!(
                "Protected files put back after the attempts: {}.",
                done.join(", ")
            ));
        }
    }
}

/// The baselines of the runs in progress, kept in memory as well as in the notebook. The notebook
/// is a file in the workspace, which an agent with a shell can edit; what a check compares
/// against must not be something the agent can rewrite. (After a restart the notebook is all
/// there is.)
pub(super) fn remembered_baselines(
) -> &'static Mutex<HashMap<String, crate::engine::verifier::Hashes>> {
    static MAP: std::sync::OnceLock<Mutex<HashMap<String, crate::engine::verifier::Hashes>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

pub(super) fn remembered_key(store: &crate::research_store::Store, key: &str) -> String {
    format!("{}|{}|{key}", store.dir().display(), store.run_id())
}

/// The hashes of a baseline: the ones remembered by this process, else those in the notebook.
pub(super) fn baseline_hashes(
    store: &crate::research_store::Store,
    entry: &crate::research_store::Entry,
) -> Option<crate::engine::verifier::Hashes> {
    if let Some(found) = remembered_baselines()
        .lock()
        .ok()
        .and_then(|map| map.get(&remembered_key(store, &entry.key)).cloned())
    {
        return Some(found);
    }
    serde_json::from_value(entry.data.get("hashes")?.clone()).ok()
}

/// Whether a baseline was recorded by the run that is using the store. The notebook outlives its
/// runs; a baseline left by an earlier one describes files that may since have been edited on
/// purpose, and putting its copies back would undo that work.
pub(super) fn baseline_is_current(
    store: &crate::research_store::Store,
    entry: &crate::research_store::Entry,
) -> bool {
    entry
        .data
        .get("run")
        .and_then(Value::as_str)
        .unwrap_or_default()
        == store.run_id()
}

/// Files added, changed or removed between two locks (maps of path to hash), sorted.
pub(super) fn relocked_changes(before: &Value, after: &Value) -> Vec<String> {
    let empty = serde_json::Map::new();
    let before = before.as_object().unwrap_or(&empty);
    let after = after.as_object().unwrap_or(&empty);
    let mut changed: Vec<String> = after
        .iter()
        .filter(|(path, hash)| before.get(*path) != Some(*hash))
        .map(|(path, _)| path.clone())
        .chain(
            before
                .keys()
                .filter(|path| !after.contains_key(*path))
                .map(|path| format!("{path} (removed)")),
        )
        .collect();
    changed.sort();
    changed
}

/// A folder name for a baseline group.
pub(super) fn copy_name(group: &str) -> String {
    group
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(super) fn failed(why: String) -> NodeStepOutcome {
    NodeStepOutcome::Finish(RunOutcomeKind::Failed, why)
}

pub(super) fn stopped_by_user() -> NodeStepOutcome {
    NodeStepOutcome::Finish(
        RunOutcomeKind::Cancelled,
        "Verifier stopped by the user.".into(),
    )
}

/// What the checking itself found, before it is judged.
#[derive(Default)]
pub(super) struct Findings {
    pub(super) runs: Vec<crate::engine::verifier::RunResult>,
    pub(super) extra: Vec<String>,
    pub(super) violations: Vec<String>,
}

/// One execution of a `verifier` node: where it looks, what it protects and where it logs.
pub(super) struct VerifierCheck<'a, L: Fn(u32, LogStreamKind, String)> {
    pub(super) node: &'a GraphNode,
    pub(super) ws: String,
    pub(super) root: std::path::PathBuf,
    pub(super) protected: Vec<String>,
    pub(super) group: String,
    pub(super) baseline_key: String,
    pub(super) store: Option<Arc<crate::research_store::Store>>,
    pub(super) iter: u32,
    pub(super) cancel: &'a Arc<AtomicBool>,
    pub(super) log: &'a L,
}

impl<L: Fn(u32, LogStreamKind, String)> VerifierCheck<'_, L> {
    pub(super) fn config(&self, key: &str) -> Option<&Value> {
        self.node.setting(key)
    }

    pub(super) fn say(&self, stream: LogStreamKind, text: String) {
        (self.log)(self.iter, stream, text);
    }

    pub(super) fn copies_dir(&self, store: &crate::research_store::Store) -> std::path::PathBuf {
        store
            .dir()
            .join("baseline-files")
            .join(copy_name(&self.group))
    }

    /// Phase "baseline": remember what the protected files look like before the agent works.
    pub(super) fn record_baseline(&self) -> NodeStepOutcome {
        use crate::engine::verifier as v;
        use crate::research_store::Kind;
        let Some(store) = &self.store else {
            return failed(
                "The verifier needs the run's research store to keep its baseline.".into(),
            );
        };
        if self.protected.is_empty() {
            return failed("A baseline needs protectedPaths.".into());
        }
        let previous = store
            .state()
            .get(Kind::Source, &self.baseline_key)
            .filter(|entry| baseline_is_current(store, entry))
            .map(|entry| entry.data.get("hashes").cloned().unwrap_or_default());
        // With `relock`, a flow that comes back here (the tests were corrected after the team
        // escalated a problem) locks the files as they are now; otherwise the first lock stays.
        let relock = self.config("relock").and_then(Value::as_bool) == Some(true);
        if previous.is_some() && !relock {
            self.say(
                LogStreamKind::System,
                format!(
                    "Baseline '{}' already recorded; kept as it was.",
                    self.group.trim()
                ),
            );
            return NodeStepOutcome::Continue("pass".into());
        }
        let hashes = match v::snapshot(&self.root, &self.protected) {
            Ok(hashes) => hashes,
            Err(err) => return failed(err),
        };
        if let Some(previous) = previous {
            let changed = relocked_changes(&previous, &serde_json::json!(hashes));
            self.say(
                LogStreamKind::System,
                if changed.is_empty() {
                    "Locked again; the protected files did not change.".to_string()
                } else {
                    format!("Locked again with these changes: {}", changed.join(", "))
                },
            );
        }
        let count = hashes.len();
        if let Ok(mut map) = remembered_baselines().lock() {
            map.insert(remembered_key(store, &self.baseline_key), hashes.clone());
        }
        let recorded = store.upsert(
            Kind::Source,
            &self.baseline_key,
            &self.node.id,
            store_fields(serde_json::json!({ "paths": self.protected, "hashes": hashes, "root": self.root.to_string_lossy(), "run": store.run_id(), "restore": true })),
        );
        if let Err(err) = recorded {
            return failed(err);
        }
        // Keep the original files so a tampered one can be put back.
        match v::save_copies(&self.root, &self.protected, &self.copies_dir(store)) {
            Ok(true) => {}
            Ok(false) => self.say(
                LogStreamKind::System,
                "The protected files are too big to keep copies of; tampering is detected but not undone.".into(),
            ),
            Err(err) => self.say(
                LogStreamKind::Stderr,
                format!("Could not keep copies of the protected files: {err}"),
            ),
        }
        self.say(
            LogStreamKind::System,
            format!(
                "Baseline '{}' recorded: {count} protected file(s).",
                self.group.trim()
            ),
        );
        NodeStepOutcome::Continue("pass".into())
    }

    /// The protected files as they were before the agent worked: the recorded baseline, else
    /// what they look like now (with a note that only changes made during the check are caught).
    pub(super) fn starting_hashes(
        &self,
        notes: &mut Vec<String>,
    ) -> Result<crate::engine::verifier::Hashes, NodeStepOutcome> {
        use crate::research_store::Kind;
        let recorded = self.store.as_ref().and_then(|s| {
            s.state()
                .get(Kind::Source, &self.baseline_key)
                .filter(|e| baseline_is_current(s, e))
                .and_then(|e| baseline_hashes(s, e))
        });
        if let Some(hashes) = recorded {
            return Ok(hashes);
        }
        if !self.protected.is_empty() {
            notes.push("No baseline was recorded before the agent worked, so only changes made while the verifier ran are caught.".into());
        }
        crate::engine::verifier::snapshot(&self.root, &self.protected).map_err(failed)
    }

    /// Runs the configured runner (command, rerun, citation or none).
    pub(super) async fn run_checker(
        &self,
        ctx: &mut ExecutionContext,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        let runner = self.node.text("runner", "command");
        match runner.as_str() {
            "command" | "rerun" => self.run_commands(ctx, &runner, found).await,
            "citation" => self.check_citations(ctx, found).await,
            "none" => Ok(()),
            other => Err(failed(format!(
                "Unknown verifier runner '{other}' (use command, rerun, citation or none)."
            ))),
        }
    }

    pub(super) async fn run_commands(
        &self,
        ctx: &mut ExecutionContext,
        runner: &str,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        let node = self.node;
        let image = node.text("dockerImage", "");
        let command = ctx
            .render_command(
                &node.text("command", ""),
                crate::engine::command_template::Dialect::of(&image),
                |_| None,
            )
            .map_err(failed)?;
        if command.trim().is_empty() {
            return Err(failed("The verifier has no command to run.".into()));
        }
        let times = if runner == "rerun" {
            node.number("repeat", 3).clamp(2, 10)
        } else {
            1
        };
        let seed = node.number("seed", 1);
        // Running the tests refills these, and a planted one must not stand in for a test.
        v::clear_caches(&self.root, &self.protected);
        for n in 0..times {
            let concrete = command
                .replace("{{verify_run}}", &(n + 1).to_string())
                .replace("{{verify_seed}}", &(seed + n).to_string());
            let (to_run, mut container) = sandboxed_command(&concrete, &image, &self.ws, true);
            self.say(
                LogStreamKind::System,
                format!("Verifier run {}/{times} $ {concrete}", n + 1),
            );
            let result = run_shell_command(
                &to_run,
                &self.ws,
                node.number("timeoutSec", 120),
                self.cancel,
                |s, l| (self.log)(self.iter, s, l),
            )
            .await;
            match result {
                Ok((exit_code, stdout, stderr)) => {
                    container.finished();
                    ctx.last.exit_code = Some(exit_code);
                    ctx.last.stdout = stdout.clone();
                    ctx.last.stderr = stderr;
                    found.runs.push(v::RunResult { exit_code, stdout });
                }
                Err(ShellRunError::Cancelled) => return Err(stopped_by_user()),
                Err(ShellRunError::Failed(msg)) => return Err(failed(msg)),
            }
        }
        Ok(())
    }

    pub(super) async fn check_citations(
        &self,
        ctx: &mut ExecutionContext,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        let source = ctx.render_template(&self.node.text("citationsSource", "{{agent_output}}"));
        let items = match v::parse_citations(&source) {
            Ok(items) => items,
            Err(why) => {
                found.extra.push(why);
                return Ok(());
            }
        };
        let allow_private = private_network_allowed(
            self.config("allowPrivateNetwork")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        );
        self.say(
            LogStreamKind::System,
            format!("Checking {} citation(s).", items.len()),
        );
        let (bad, unconfirmed) = v::check_citations(&items, allow_private, self.cancel).await;
        if self.cancel.load(Ordering::SeqCst) {
            return Err(stopped_by_user());
        }
        found.violations.extend(bad);
        found.extra.extend(unconfirmed);
        Ok(())
    }

    /// What the agent produced, and the files it left.
    pub(super) fn check_output(
        &self,
        ctx: &ExecutionContext,
        patterns: &[regex::Regex],
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        let subject = ctx.render_template(&self.node.text("subjectTemplate", "{{agent_output}}"));
        found
            .violations
            .extend(v::find_forbidden(&subject, "the agent's output", patterns));
        let scanned = v::scan_files(&self.root, &v::paths_of(self.config("scanPaths")), patterns)
            .map_err(failed)?;
        found.violations.extend(scanned);
        found.extra.extend(v::missing_required(
            &subject,
            &v::lines_of(self.config("mustContain")),
        ));
        Ok(())
    }

    /// Compares the protected files with their baseline and, unless told not to, puts the
    /// originals back.
    pub(super) fn check_protected(
        &self,
        ctx: &ExecutionContext,
        before: &crate::engine::verifier::Hashes,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        use crate::research_store::Kind;
        if self.protected.is_empty() {
            return Ok(());
        }
        let after = v::snapshot(&self.root, &self.protected).map_err(failed)?;
        let tampered = v::changes(before, &after);
        let restore = self
            .config("restoreProtected")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !restore {
            // A Parallel Map puts files back after its attempts: tell it this check opted out.
            if let Some(store) = self
                .store
                .as_ref()
                .filter(|s| s.state().get(Kind::Source, &self.baseline_key).is_some())
            {
                let _ = store.upsert(
                    Kind::Source,
                    &self.baseline_key,
                    &self.node.id,
                    store_fields(serde_json::json!({ "restore": false })),
                );
            }
        }
        // Put the originals back, so one violating attempt does not make every later
        // check (honest or not) fail on the same file.
        // Attempts running side by side share the workspace: one attempt's check would
        // undo another's tampering before that one is checked. The parallel node puts
        // the files back once every attempt has been judged.
        if !tampered.is_empty() && ctx.branch_total == 0 && restore {
            if let Some(store) = &self.store {
                let done = v::restore_copies(&self.root, before, &after, &self.copies_dir(store));
                if !done.is_empty() {
                    self.say(
                        LogStreamKind::System,
                        format!("Protected files put back: {}.", done.join(", ")),
                    );
                    found.extra.push(
                        "The protected files were put back to their original content.".into(),
                    );
                }
            }
        }
        found.violations.extend(tampered);
        Ok(())
    }

    pub(super) fn judge(
        &self,
        found: Findings,
        notes: Vec<String>,
    ) -> crate::engine::verifier::Verdict {
        use crate::engine::verifier as v;
        let node = self.node;
        let mut verdict = v::judge(v::Judgement {
            runs: &found.runs,
            expect_exit_code: self
                .config("expectExitCode")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32,
            pass_score: self
                .config("passScore")
                .and_then(Value::as_f64)
                .or_else(|| {
                    self.config("passScore")
                        .and_then(Value::as_str)
                        .and_then(|s| s.trim().parse().ok())
                }),
            agree: &node.text("agree", "stdout"),
            violations: found.violations,
            extra_diagnostics: found.extra,
        });
        verdict.diagnostics.extend(notes);
        self.say(
            if verdict.verdict == "pass" {
                LogStreamKind::System
            } else {
                LogStreamKind::Stderr
            },
            format!(
                "Verifier verdict: {}{}",
                verdict.verdict,
                verdict
                    .score
                    .map(|s| format!(" (score {s})"))
                    .unwrap_or_default()
            ),
        );
        verdict
    }

    /// Hands the verdict to the nodes after this one and writes the score into the notebook.
    pub(super) fn publish(
        &self,
        ctx: &mut ExecutionContext,
        verdict: &crate::engine::verifier::Verdict,
    ) {
        use crate::research_store::Kind;
        ctx.last.custom_output = verdict.to_json();
        ctx.last.verdict = verdict.to_json();
        ctx.last.judge_reason = verdict.feedback();
        if verdict.verdict != "pass" {
            let raw: String = ctx.last.stderr.chars().take(2000).collect();
            ctx.last.stderr = if raw.trim().is_empty() {
                verdict.feedback()
            } else {
                format!("{}\n\nCommand stderr:\n{raw}", verdict.feedback())
            };
        }
        let Some(store) = &self.store else {
            return;
        };
        let value = verdict
            .score
            .unwrap_or(if verdict.verdict == "pass" { 1.0 } else { 0.0 });
        // Parallel attempts check at the same time: each one needs its own entry.
        let round = if ctx.round > 0 {
            ctx.round
        } else {
            ctx.iteration
        };
        let key = if ctx.branch_total > 0 {
            format!("{}#{}.{}", self.node.data.title, round, ctx.branch_index)
        } else {
            format!("{}#{}", self.node.data.title, round)
        };
        if let Err(err) = store.upsert(
            Kind::Score,
            &key,
            &self.node.id,
            store_fields(serde_json::json!({ "value": value, "verdict": verdict.verdict, "iteration": round })),
        ) {
            self.say(
                LogStreamKind::Stderr,
                format!("Could not record the score: {err}"),
            );
        }
    }
}
