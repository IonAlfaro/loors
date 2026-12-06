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

/// The `verifier` node (see `engine::verifier`). Not part of `run_node_live`'s big `match`
/// because it needs several steps and keeps its own state in the research store.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_verifier_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    node_map: &HashMap<String, &GraphNode>,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    use crate::engine::research_store::{self, Kind};
    use crate::engine::verifier as v;
    let iter = ctx.iteration;
    let fail = |why: String| NodeStepOutcome::Finish(RunOutcomeKind::Failed, why);
    let ws = effective_workspace(graph, node_map, node, ctx);
    let root = std::path::PathBuf::from(if ws.trim().is_empty() {
        "."
    } else {
        ws.as_str()
    });
    let config = |key: &str| node.data.config.get(key);
    let protected = v::paths_of(config("protectedPaths"));
    let group = Some(config_str(node, "baselineGroup", "default"))
        .filter(|g| !g.trim().is_empty())
        .unwrap_or_else(|| "default".into());
    let baseline_key = format!("baseline:{}", group.trim());
    let store = research_store::current();
    let store_fields = |value: Value| value.as_object().cloned().unwrap_or_default();

    // Phase "baseline": remember what the protected files look like before the agent works.
    if config_str(node, "phase", "check") == "baseline" {
        let Some(store) = store else {
            return fail(
                "The verifier needs the run's research store to keep its baseline.".into(),
            );
        };
        if protected.is_empty() {
            return fail("A baseline needs protectedPaths.".into());
        }
        let already = store
            .state()
            .get(Kind::Source, &baseline_key)
            .is_some_and(|entry| baseline_is_current(&store, entry));
        if already {
            log(
                iter,
                LogStreamKind::System,
                format!(
                    "Baseline '{}' already recorded; kept as it was.",
                    group.trim()
                ),
            );
            return NodeStepOutcome::Continue("pass".into());
        }
        return match v::snapshot(&root, &protected) {
            Ok(hashes) => {
                let count = hashes.len();
                if let Ok(mut map) = remembered_baselines().lock() {
                    map.insert(remembered_key(&store, &baseline_key), hashes.clone());
                }
                let recorded = store.upsert(
                    Kind::Source,
                    &baseline_key,
                    &node.id,
                    store_fields(serde_json::json!({ "paths": protected, "hashes": hashes, "root": root.to_string_lossy(), "run": store.run_id(), "restore": true })),
                );
                match recorded {
                    Ok(_) => {
                        // Keep the original files so a tampered one can be put back.
                        let copies = store.dir().join("baseline-files").join(copy_name(&group));
                        match v::save_copies(&root, &protected, &copies) {
                            Ok(true) => {}
                            Ok(false) => log(
                                iter,
                                LogStreamKind::System,
                                "The protected files are too big to keep copies of; tampering is detected but not undone.".into(),
                            ),
                            Err(err) => log(iter, LogStreamKind::Stderr, format!("Could not keep copies of the protected files: {err}")),
                        }
                        log(
                            iter,
                            LogStreamKind::System,
                            format!(
                                "Baseline '{}' recorded: {count} protected file(s).",
                                group.trim()
                            ),
                        );
                        NodeStepOutcome::Continue("pass".into())
                    }
                    Err(err) => fail(err),
                }
            }
            Err(err) => fail(err),
        };
    }

    let patterns = match v::compile_patterns(&v::lines_of(config("forbiddenPatterns"))) {
        Ok(p) => p,
        Err(err) => return fail(err),
    };
    let mut notes: Vec<String> = Vec::new();
    let before = match store.as_ref().and_then(|s| {
        s.state()
            .get(Kind::Source, &baseline_key)
            .filter(|e| baseline_is_current(s, e))
            .and_then(|e| baseline_hashes(s, e))
    }) {
        Some(hashes) => hashes,
        None => {
            if !protected.is_empty() {
                notes.push("No baseline was recorded before the agent worked, so only changes made while the verifier ran are caught.".into());
            }
            match v::snapshot(&root, &protected) {
                Ok(h) => h,
                Err(err) => return fail(err),
            }
        }
    };

    // The checking itself.
    let runner = config_str(node, "runner", "command");
    let mut runs: Vec<v::RunResult> = Vec::new();
    let mut extra: Vec<String> = Vec::new();
    let mut violations: Vec<String> = Vec::new();
    match runner.as_str() {
        "command" | "rerun" => {
            let command = ctx.render_template(&config_str(node, "command", ""));
            if command.trim().is_empty() {
                return fail("The verifier has no command to run.".into());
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
                let to_run = sandboxed_command(&concrete, &image, &ws, true);
                log(
                    iter,
                    LogStreamKind::System,
                    format!("Verifier run {}/{times} $ {concrete}", n + 1),
                );
                match run_shell_command(
                    &to_run,
                    &ws,
                    config_u64(node, "timeoutSec", 120),
                    cancel,
                    |s, l| log(iter, s, l),
                )
                .await
                {
                    Ok((exit_code, stdout, stderr)) => {
                        ctx.last_exit_code = Some(exit_code);
                        ctx.last_stdout = stdout.clone();
                        ctx.last_stderr = stderr;
                        runs.push(v::RunResult { exit_code, stdout });
                    }
                    Err(ShellRunError::Cancelled) => {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Cancelled,
                            "Verifier stopped by the user.".into(),
                        );
                    }
                    Err(ShellRunError::Failed(msg)) => return fail(msg),
                }
            }
        }
        "citation" => {
            let source =
                ctx.render_template(&config_str(node, "citationsSource", "{{agent_output}}"));
            match v::parse_citations(&source) {
                Ok(items) => {
                    let allow_private = !std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
                        .is_ok_and(|x| x == "1" || x.eq_ignore_ascii_case("true"))
                        && (env_http_allow_private()
                            || config("allowPrivateNetwork")
                                .and_then(Value::as_bool)
                                .unwrap_or(false));
                    log(
                        iter,
                        LogStreamKind::System,
                        format!("Checking {} citation(s).", items.len()),
                    );
                    let (bad, unconfirmed) =
                        v::check_citations(&items, allow_private, cancel).await;
                    if cancel.load(Ordering::SeqCst) {
                        return NodeStepOutcome::Finish(
                            RunOutcomeKind::Cancelled,
                            "Verifier stopped by the user.".into(),
                        );
                    }
                    violations.extend(bad);
                    extra.extend(unconfirmed);
                }
                Err(why) => extra.push(why),
            }
        }
        "none" => {}
        other => {
            return fail(format!(
                "Unknown verifier runner '{other}' (use command, rerun, citation or none)."
            ))
        }
    }

    // What the agent produced, and the files it left.
    let subject = ctx.render_template(&config_str(node, "subjectTemplate", "{{agent_output}}"));
    violations.extend(v::find_forbidden(&subject, "the agent's output", &patterns));
    match v::scan_files(&root, &v::paths_of(config("scanPaths")), &patterns) {
        Ok(found) => violations.extend(found),
        Err(err) => return fail(err),
    }
    extra.extend(v::missing_required(
        &subject,
        &v::lines_of(config("mustContain")),
    ));
    if !protected.is_empty() {
        match v::snapshot(&root, &protected) {
            Ok(after) => {
                let tampered = v::changes(&before, &after);
                let restore = config("restoreProtected")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if !restore {
                    // A Parallel Map puts files back after its attempts: tell it this check opted out.
                    if let Some(store) = store
                        .as_ref()
                        .filter(|s| s.state().get(Kind::Source, &baseline_key).is_some())
                    {
                        let _ = store.upsert(
                            Kind::Source,
                            &baseline_key,
                            &node.id,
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
                    if let Some(store) = &store {
                        let copies = store.dir().join("baseline-files").join(copy_name(&group));
                        let done = v::restore_copies(&root, &before, &after, &copies);
                        if !done.is_empty() {
                            log(
                                iter,
                                LogStreamKind::System,
                                format!("Protected files put back: {}.", done.join(", ")),
                            );
                            extra.push(
                                "The protected files were put back to their original content."
                                    .into(),
                            );
                        }
                    }
                }
                violations.extend(tampered);
            }
            Err(err) => return fail(err),
        }
    }

    let mut verdict = v::judge(v::Judgement {
        runs: &runs,
        expect_exit_code: config("expectExitCode")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32,
        pass_score: config("passScore").and_then(Value::as_f64).or_else(|| {
            config("passScore")
                .and_then(Value::as_str)
                .and_then(|s| s.trim().parse().ok())
        }),
        agree: &config_str(node, "agree", "stdout"),
        violations,
        extra_diagnostics: extra,
    });
    verdict.diagnostics.extend(notes);
    log(
        iter,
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
    if let Some(store) = &store {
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
            format!("{}#{}.{}", node.data.title, round, ctx.branch_index)
        } else {
            format!("{}#{}", node.data.title, round)
        };
        if let Err(err) = store.upsert(
            Kind::Score,
            &key,
            &node.id,
            store_fields(serde_json::json!({ "value": value, "verdict": verdict.verdict, "iteration": round })),
        ) {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("Could not record the score: {err}"),
            );
        }
    }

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
        None => NodeStepOutcome::Finish(RunOutcomeKind::Failed, verdict.feedback()),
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
                json!({"runner": "command", "command": check_command, "protectedPaths": "tests", "forbiddenPatterns": "sorry"}),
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
