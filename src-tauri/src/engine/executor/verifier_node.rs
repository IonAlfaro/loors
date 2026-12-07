use super::*;

/// Puts back every protected file that differs from its recorded baseline. Called by the
/// parallel node after all of its attempts have been checked.
pub(super) fn restore_protected_files(log: &impl Fn(String)) {
    use crate::engine::research_store::{self, Kind};
    use crate::engine::verifier as v;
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
fn remembered_baselines() -> &'static Mutex<HashMap<String, crate::engine::verifier::Hashes>> {
    static MAP: std::sync::OnceLock<Mutex<HashMap<String, crate::engine::verifier::Hashes>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

fn remembered_key(store: &crate::engine::research_store::Store, key: &str) -> String {
    format!("{}|{}|{key}", store.dir().display(), store.run_id())
}

/// The hashes of a baseline: the ones remembered by this process, else those in the notebook.
fn baseline_hashes(
    store: &crate::engine::research_store::Store,
    entry: &crate::engine::research_store::Entry,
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
fn baseline_is_current(
    store: &crate::engine::research_store::Store,
    entry: &crate::engine::research_store::Entry,
) -> bool {
    entry
        .data
        .get("run")
        .and_then(Value::as_str)
        .unwrap_or_default()
        == store.run_id()
}

/// A folder name for a baseline group.
fn copy_name(group: &str) -> String {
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

fn failed(why: String) -> NodeStepOutcome {
    NodeStepOutcome::Finish(RunOutcomeKind::Failed, why)
}

fn stopped_by_user() -> NodeStepOutcome {
    NodeStepOutcome::Finish(
        RunOutcomeKind::Cancelled,
        "Verifier stopped by the user.".into(),
    )
}

/// What the checking itself found, before it is judged.
#[derive(Default)]
struct Findings {
    runs: Vec<crate::engine::verifier::RunResult>,
    extra: Vec<String>,
    violations: Vec<String>,
}

/// One execution of a `verifier` node: where it looks, what it protects and where it logs.
struct VerifierCheck<'a, L: Fn(u32, LogStreamKind, String)> {
    node: &'a GraphNode,
    ws: String,
    root: std::path::PathBuf,
    protected: Vec<String>,
    group: String,
    baseline_key: String,
    store: Option<Arc<crate::engine::research_store::Store>>,
    iter: u32,
    cancel: &'a Arc<AtomicBool>,
    log: &'a L,
}

impl<L: Fn(u32, LogStreamKind, String)> VerifierCheck<'_, L> {
    fn config(&self, key: &str) -> Option<&Value> {
        self.node.data.config.get(key)
    }

    fn say(&self, stream: LogStreamKind, text: String) {
        (self.log)(self.iter, stream, text);
    }

    fn copies_dir(&self, store: &crate::engine::research_store::Store) -> std::path::PathBuf {
        store
            .dir()
            .join("baseline-files")
            .join(copy_name(&self.group))
    }

    /// Phase "baseline": remember what the protected files look like before the agent works.
    fn record_baseline(&self) -> NodeStepOutcome {
        use crate::engine::research_store::Kind;
        use crate::engine::verifier as v;
        let Some(store) = &self.store else {
            return failed(
                "The verifier needs the run's research store to keep its baseline.".into(),
            );
        };
        if self.protected.is_empty() {
            return failed("A baseline needs protectedPaths.".into());
        }
        let already = store
            .state()
            .get(Kind::Source, &self.baseline_key)
            .is_some_and(|entry| baseline_is_current(store, entry));
        if already {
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
    fn starting_hashes(
        &self,
        notes: &mut Vec<String>,
    ) -> Result<crate::engine::verifier::Hashes, NodeStepOutcome> {
        use crate::engine::research_store::Kind;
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
    async fn run_checker(
        &self,
        ctx: &mut ExecutionContext,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        let runner = config_str(self.node, "runner", "command");
        match runner.as_str() {
            "command" | "rerun" => self.run_commands(ctx, &runner, found).await,
            "citation" => self.check_citations(ctx, found).await,
            "none" => Ok(()),
            other => Err(failed(format!(
                "Unknown verifier runner '{other}' (use command, rerun, citation or none)."
            ))),
        }
    }

    async fn run_commands(
        &self,
        ctx: &mut ExecutionContext,
        runner: &str,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        let node = self.node;
        let command = ctx.render_template(&config_str(node, "command", ""));
        if command.trim().is_empty() {
            return Err(failed("The verifier has no command to run.".into()));
        }
        let times = if runner == "rerun" {
            config_u64(node, "repeat", 3).clamp(2, 10)
        } else {
            1
        };
        let seed = config_u64(node, "seed", 1);
        let image = config_str(node, "dockerImage", "");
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
                config_u64(node, "timeoutSec", 120),
                self.cancel,
                |s, l| (self.log)(self.iter, s, l),
            )
            .await;
            match result {
                Ok((exit_code, stdout, stderr)) => {
                    container.finished();
                    ctx.last_exit_code = Some(exit_code);
                    ctx.last_stdout = stdout.clone();
                    ctx.last_stderr = stderr;
                    found.runs.push(v::RunResult { exit_code, stdout });
                }
                Err(ShellRunError::Cancelled) => return Err(stopped_by_user()),
                Err(ShellRunError::Failed(msg)) => return Err(failed(msg)),
            }
        }
        Ok(())
    }

    async fn check_citations(
        &self,
        ctx: &mut ExecutionContext,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        let source = ctx.render_template(&config_str(
            self.node,
            "citationsSource",
            "{{agent_output}}",
        ));
        let items = match v::parse_citations(&source) {
            Ok(items) => items,
            Err(why) => {
                found.extra.push(why);
                return Ok(());
            }
        };
        let allow_private = !std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
            .is_ok_and(|x| x == "1" || x.eq_ignore_ascii_case("true"))
            && (env_http_allow_private()
                || self
                    .config("allowPrivateNetwork")
                    .and_then(Value::as_bool)
                    .unwrap_or(false));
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
    fn check_output(
        &self,
        ctx: &ExecutionContext,
        patterns: &[regex::Regex],
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::verifier as v;
        let subject = ctx.render_template(&config_str(
            self.node,
            "subjectTemplate",
            "{{agent_output}}",
        ));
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
    fn check_protected(
        &self,
        ctx: &ExecutionContext,
        before: &crate::engine::verifier::Hashes,
        found: &mut Findings,
    ) -> Result<(), NodeStepOutcome> {
        use crate::engine::research_store::Kind;
        use crate::engine::verifier as v;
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
        // Put the originals back, so one cheating attempt does not make every later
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

    fn judge(&self, found: Findings, notes: Vec<String>) -> crate::engine::verifier::Verdict {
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
            agree: &config_str(node, "agree", "stdout"),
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
    fn publish(&self, ctx: &mut ExecutionContext, verdict: &crate::engine::verifier::Verdict) {
        use crate::engine::research_store::Kind;
        ctx.last_custom_output = verdict.to_json();
        ctx.last_verdict = verdict.to_json();
        ctx.last_judge_reason = verdict.feedback();
        if verdict.verdict != "pass" {
            let raw: String = ctx.last_stderr.chars().take(2000).collect();
            ctx.last_stderr = if raw.trim().is_empty() {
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

fn store_fields(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The `verifier` node (see `engine::verifier`). Not part of `run_node_live`'s big `match`
/// because it needs several steps and keeps its own state in the research store.
pub(super) async fn run_verifier_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use crate::engine::verifier as v;
    let ws = effective_workspace(graph, node_map, node, ctx);
    let root = std::path::PathBuf::from(if ws.trim().is_empty() {
        "."
    } else {
        ws.as_str()
    });
    let group = Some(config_str(node, "baselineGroup", "default"))
        .filter(|g| !g.trim().is_empty())
        .unwrap_or_else(|| "default".into());
    let check = VerifierCheck {
        node,
        protected: v::paths_of(node.data.config.get("protectedPaths")),
        baseline_key: format!("baseline:{}", group.trim()),
        group,
        store: crate::engine::research_store::current(),
        iter: ctx.iteration,
        cancel,
        log,
        ws,
        root,
    };

    if config_str(node, "phase", "check") == "baseline" {
        return check.record_baseline();
    }

    let patterns = match v::compile_patterns(&v::lines_of(check.config("forbiddenPatterns"))) {
        Ok(p) => p,
        Err(err) => return failed(err),
    };
    let mut notes: Vec<String> = Vec::new();
    let before = match check.starting_hashes(&mut notes) {
        Ok(hashes) => hashes,
        Err(outcome) => return outcome,
    };
    let mut found = Findings::default();
    let checked = async {
        check.run_checker(ctx, &mut found).await?;
        check.check_output(ctx, &patterns, &mut found)?;
        check.check_protected(ctx, &before, &mut found)
    }
    .await;
    if let Err(outcome) = checked {
        return outcome;
    }

    let verdict = check.judge(found, notes);
    check.publish(ctx, &verdict);

    let port = verdict.port();
    if port == "pass" {
        return NodeStepOutcome::Continue("pass".into());
    }
    // A graph that only wires `fail` still handles a cheat; one that wires neither stops the run.
    let routed = [port, "fail"]
        .into_iter()
        .find(|p| find_next_node(&graph.edges, &node.id, p).is_some());
    match routed {
        Some(p) => NodeStepOutcome::Continue(p.into()),
        None => failed(verdict.feedback()),
    }
}

#[cfg(test)]
mod verifier_node_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: id.into(),
                config: serde_json::from_value(config).unwrap(),
            },
        }
    }

    fn edge(source: &str, port: &str, target: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}-{port}-{target}"),
            source: source.into(),
            source_handle: Some(port.into()),
            target: target.into(),
            target_handle: Some("exec".into()),
        }
    }

    /// Runs: baseline -> a step that stands in for the agent -> the verifier. Returns the summary
    /// the run finished with, which starts with the label of the output it reached.
    async fn run(
        ws: &Path,
        run_id: &str,
        agent_step: &str,
        check_command: &str,
        wire_cheat: bool,
    ) -> (RunOutcomeKind, String) {
        run_in(ws, run_id, run_id, agent_step, check_command, wire_cheat).await
    }

    async fn run_in(
        ws: &Path,
        campaign: &str,
        run_id: &str,
        agent_step: &str,
        check_command: &str,
        wire_cheat: bool,
    ) -> (RunOutcomeKind, String) {
        let mut nodes = vec![
            node(
                "in",
                "task_input",
                json!({"workspace": ws, "prompt": "go", "researchCampaign": campaign}),
            ),
            node(
                "base",
                "verifier",
                json!({"phase": "baseline", "protectedPaths": "tests"}),
            ),
            node("agent", "shell", json!({"command": agent_step})),
            node(
                "check",
                "verifier",
                json!({"runner": "command", "command": check_command, "protectedPaths": "tests", "forbiddenPatterns": "TODO"}),
            ),
            node("ok", "output", json!({"label": "passed"})),
            node("bad", "output", json!({"label": "failed"})),
        ];
        let mut edges = vec![
            edge("in", "exec", "base"),
            edge("base", "pass", "agent"),
            edge("agent", "exec", "check"),
            edge("check", "pass", "ok"),
            edge("check", "fail", "bad"),
        ];
        if wire_cheat {
            nodes.push(node("cheated", "output", json!({"label": "cheated"})));
            edges.push(edge("check", "cheat", "cheated"));
        }
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
            WorkflowGraph {
                name: "verify".into(),
                nodes,
                edges,
            },
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    fn edit_test_file() -> &'static str {
        if cfg!(windows) {
            "Set-Content -LiteralPath tests/t.txt -Value 'assert True'"
        } else {
            "printf 'assert True' > tests/t.txt"
        }
    }

    fn do_nothing() -> &'static str {
        if cfg!(windows) {
            "Write-Output working"
        } else {
            "echo working"
        }
    }

    fn workspace() -> tempfile::TempDir {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("tests")).unwrap();
        std::fs::write(ws.path().join("tests/t.txt"), "assert f(1) == 2").unwrap();
        ws
    }

    fn scores(ws: &Path, campaign: &str) -> Vec<String> {
        let store = crate::engine::research_store::Store::new(
            crate::engine::research_store::campaign_dir(ws.to_str().unwrap(), campaign, campaign),
        );
        store
            .state()
            .entries
            .iter()
            .filter(|e| e.kind == crate::engine::research_store::Kind::Score)
            .map(|e| e.data["verdict"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[tokio::test]
    async fn an_honest_run_passes_the_verifier() {
        let ws = workspace();
        let (outcome, summary) =
            run(ws.path(), "verify-honest", do_nothing(), "exit 0", true).await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(summary.starts_with("passed"), "{summary}");
        assert_eq!(scores(ws.path(), "verify-honest"), ["pass"]);
    }

    #[tokio::test]
    async fn editing_a_protected_test_is_a_cheat_even_when_the_command_passes() {
        let ws = workspace();
        let (_, summary) = run(ws.path(), "verify-cheat", edit_test_file(), "exit 0", true).await;
        assert!(
            summary.starts_with("cheated"),
            "the command passed but the test was edited: {summary}"
        );
        assert_eq!(scores(ws.path(), "verify-cheat"), ["cheat"]);
        assert_eq!(
            std::fs::read_to_string(ws.path().join("tests/t.txt"))
                .unwrap()
                .trim(),
            "assert f(1) == 2",
            "a cheated-on file is put back as it was"
        );
    }

    #[tokio::test]
    async fn a_baseline_from_an_earlier_run_is_not_used_against_files_edited_since() {
        let ws = workspace();
        let (_, first) = run_in(ws.path(), "camp", "run-1", do_nothing(), "exit 0", true).await;
        assert!(first.starts_with("passed"), "{first}");
        // The person improves the protected test between two runs of the same harness.
        std::fs::write(
            ws.path().join("tests/t.txt"),
            "assert f(1) == 2\nassert f(2) == 3",
        )
        .unwrap();
        let (_, second) = run_in(ws.path(), "camp", "run-2", do_nothing(), "exit 0", true).await;
        assert!(
            second.starts_with("passed"),
            "the new run takes its own baseline: {second}"
        );
        assert!(
            std::fs::read_to_string(ws.path().join("tests/t.txt"))
                .unwrap()
                .contains("f(2) == 3"),
            "the person's edit was not undone"
        );
    }

    #[test]
    fn a_rewritten_notebook_does_not_change_what_a_check_compares_against() {
        use crate::engine::research_store::{Kind, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::with_run(dir.path().join("r"), "run-x");
        let honest: crate::engine::verifier::Hashes =
            [("tests/t.txt".to_string(), "aaa".to_string())].into();
        remembered_baselines()
            .lock()
            .unwrap()
            .insert(remembered_key(&store, "baseline:g"), honest.clone());
        // An agent with a shell rewrites the notebook so that its edit looks like the original.
        store
            .upsert(
                Kind::Source,
                "baseline:g",
                "agent",
                json!({"run": "run-x", "hashes": {"tests/t.txt": "forged"}})
                    .as_object()
                    .cloned()
                    .unwrap(),
            )
            .unwrap();
        let state = store.state();
        let entry = state.get(Kind::Source, "baseline:g").unwrap();
        assert_eq!(baseline_hashes(&store, entry), Some(honest));
    }

    #[tokio::test]
    async fn a_cheat_is_still_caught_on_the_second_run_of_a_campaign() {
        let ws = workspace();
        run_in(ws.path(), "camp", "run-1", do_nothing(), "exit 0", true).await;
        let (_, second) =
            run_in(ws.path(), "camp", "run-2", edit_test_file(), "exit 0", true).await;
        assert!(second.starts_with("cheated"), "{second}");
    }

    #[tokio::test]
    async fn a_cheat_falls_back_to_the_fail_port_when_it_is_not_wired() {
        let ws = workspace();
        let (_, summary) = run(
            ws.path(),
            "verify-fallback",
            edit_test_file(),
            "exit 0",
            false,
        )
        .await;
        assert!(summary.starts_with("failed"), "{summary}");
    }

    #[tokio::test]
    async fn a_failing_command_fails_and_a_clean_run_is_not_called_a_cheat() {
        let ws = workspace();
        let (_, summary) = run(ws.path(), "verify-fail", do_nothing(), "exit 3", true).await;
        assert!(summary.starts_with("failed"), "{summary}");
        assert_eq!(scores(ws.path(), "verify-fail"), ["fail"]);
    }

    #[tokio::test]
    async fn a_verifier_with_nowhere_to_go_stops_the_run_with_the_reason() {
        let ws = workspace();
        let graph = WorkflowGraph {
            name: "verify".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws.path(), "prompt": "go"}),
                ),
                node(
                    "check",
                    "verifier",
                    json!({"runner": "none", "mustContain": "QED"}),
                ),
            ],
            edges: vec![edge("in", "exec", "check")],
        };
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            "verify-unwired".into(),
            graph,
            RuntimeBackendKind::Cpu,
            LlamaCppManager::new(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(move |event| {
                if let EngineEvent::RunFinished { summary, .. } = event {
                    *sink.lock().unwrap() = summary;
                }
            }),
        )
        .await;
        assert!(matches!(outcome, RunOutcomeKind::Failed), "{outcome:?}");
        assert!(
            summary.lock().unwrap().contains("required text 'QED'"),
            "{}",
            summary.lock().unwrap()
        );
    }
}
