//! The nodes that run several attempts of part of a graph side by side (`parallel_fanout`,
//! `parallel_map`) and the one that picks among them (`select`).

use super::*;

/// One attempt at running part of a graph on its own: a `parallel_fanout` branch or an attempt of a
/// `parallel_map`. The branch gets its own context and, optionally, its own git worktree; what it
/// shares with the rest of the run is the research store. It runs inside the caller's task, so
/// the effect policy (tests) and the store apply to it.
struct BranchSpec {
    label: String,
    run_id: String,
    start_target: String,
    prompt: String,
    workspace: String,
    use_worktrees: bool,
    /// Extra settings for the branch's entry node: its identity (`branchIndex`, `variant`) and its
    /// own budget (`maxLlmCalls`, `maxRunSeconds`), which the engine reads from the entry node.
    entry: Vec<(&'static str, Value)>,
}

struct BranchOutcome {
    outcome: Option<RunOutcomeKind>,
    logs: String,
    diff: String,
    snapshot: Option<LastRunSnapshot>,
    /// Set when the branch could not even start (no worktree).
    note: Option<String>,
}

#[allow(clippy::too_many_arguments)]
async fn run_branch_graph(
    spec: BranchSpec,
    graph: &WorkflowGraph,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    depth: u8,
) -> BranchOutcome {
    let label = spec.label.as_str();
    let mut worktree_dir: Option<std::path::PathBuf> = None;
    let effective_ws = if spec.use_worktrees {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let wt = std::env::temp_dir().join(format!(
            "loors-wt-{label}-{ts}-{}",
            crate::headless::generate_random_token()
        ));
        let wt_str = wt.to_string_lossy().to_string();
        let _ = run_git(
            &spec.workspace,
            &["worktree", "add", "--detach", &wt_str, "HEAD"],
        )
        .await;
        if wt.exists() {
            worktree_dir = Some(wt);
            wt_str
        } else {
            return BranchOutcome {
                outcome: None,
                logs: String::new(),
                diff: String::new(),
                snapshot: None,
                note: Some("Worktree creation failed; branch not executed".into()),
            };
        }
    } else {
        spec.workspace.clone()
    };

    let mut sub_graph = graph.clone();
    // Replace task_input so execution starts from this branch's target.
    sub_graph.nodes.retain(|n| n.data.kind != "task_input");
    let retained: HashSet<_> = sub_graph
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect();
    sub_graph.edges.retain(|edge| {
        retained.contains(edge.source.as_str()) && retained.contains(edge.target.as_str())
    });
    let synthetic_id = format!("__fanout_in_{label}");
    let mut entry_config: HashMap<String, Value> = HashMap::from([
        ("workspace".into(), serde_json::json!(effective_ws.clone())),
        ("prompt".into(), serde_json::json!(spec.prompt)),
    ]);
    entry_config.extend(spec.entry.into_iter().map(|(k, v)| (k.to_string(), v)));
    sub_graph.nodes.push(GraphNode {
        id: synthetic_id.clone(),
        data: crate::engine::types::GraphNodeData {
            kind: "task_input".into(),
            title: format!("Fan-Out {label}"),
            config: entry_config,
        },
    });
    sub_graph.edges.push(GraphEdge {
        id: format!("__e_fanout_{label}"),
        source: synthetic_id.clone(),
        source_handle: Some("exec".into()),
        target: spec.start_target,
        target_handle: Some("exec".into()),
    });

    let branch_logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let logs_ref = branch_logs.clone();
    let emit_clone = emit.clone();
    let sub_emitter: EventEmitter = Arc::new(move |ev| {
        if let EngineEvent::NodeLog {
            ref node_title,
            ref text,
            ..
        } = ev
        {
            if let Ok(mut buf) = logs_ref.lock() {
                if buf.len() >= 32 {
                    buf.remove(0);
                }
                buf.push(format!(
                    "[{}] {}",
                    truncate(node_title, 128),
                    truncate(text, 2048)
                ));
            }
        }
        if matches!(
            ev,
            EngineEvent::NodeLog { .. } | EngineEvent::HumanGateWaiting { .. }
        ) {
            emit_clone(ev);
        }
    });

    // The run fills this after each node, which is how the branch's results come back.
    let results: ResumeSlot = Arc::new(Mutex::new(None));
    let outcome = execute_graph_with_depth(
        spec.run_id,
        sub_graph,
        backend.clone(),
        llama.clone(),
        gate_slot.clone(),
        cancel.clone(),
        sub_emitter,
        depth + 1,
        Some(synthetic_id),
        Some(results.clone()),
    )
    .await;

    let diff = if worktree_dir.is_some() {
        capture_git_diff(&effective_ws).await
    } else {
        String::new()
    };
    if let Some(ref wt) = worktree_dir {
        let wt_str = wt.to_string_lossy().to_string();
        let _ = run_git(&spec.workspace, &["worktree", "remove", "--force", &wt_str]).await;
        let _ = std::fs::remove_dir_all(wt);
    }
    let logs = branch_logs
        .lock()
        .map(|b| {
            b.iter()
                .rev()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let snapshot = results.lock().ok().and_then(|slot| slot.clone());
    BranchOutcome {
        outcome: Some(outcome),
        logs,
        diff,
        snapshot,
        note: None,
    }
}

const MAX_ATTEMPT_RESULT_CHARS: usize = 20_000;

/// What an attempt of a `parallel_map` came back with, in the shape `select` works on.
fn summarise_branch(
    index: usize,
    variant: String,
    result_template: &str,
    branch: BranchOutcome,
) -> BranchSummary {
    let outcome = match &branch.outcome {
        Some(RunOutcomeKind::Completed) => "completed",
        Some(RunOutcomeKind::Exhausted) => "exhausted",
        Some(RunOutcomeKind::Failed) => "failed",
        Some(RunOutcomeKind::Cancelled) => "cancelled",
        None => "not_run",
    };
    let snapshot = branch.snapshot.unwrap_or_default();
    let verdict: Value = serde_json::from_str(&snapshot.last_verdict).unwrap_or(Value::Null);
    // The result is whatever the node says it is, read from the attempt's final state; if that
    // comes out empty, the last thing a command printed.
    let mut view = ExecutionContext::default();
    snapshot.hydrate_into(&mut view);
    let mut result = view.render_template(result_template);
    if result.trim().is_empty() {
        result = [&snapshot.last_stdout, &snapshot.last_custom_output]
            .into_iter()
            .find(|t| !t.trim().is_empty())
            .cloned()
            .unwrap_or_default();
    }
    BranchSummary {
        index,
        variant,
        outcome: outcome.to_string(),
        result: truncate(&result, MAX_ATTEMPT_RESULT_CHARS),
        verdict: verdict
            .get("verdict")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_string(),
        score: verdict.get("score").and_then(Value::as_f64),
        diff: truncate(&branch.diff, 8_000),
        note: branch.note.unwrap_or_default(),
    }
}

struct Selection {
    /// The text to carry on with, or `None` when nothing qualifies.
    picked: Option<String>,
    summary: String,
    /// JSON describing the choice.
    report: String,
}

/// The `select` node's decision. Only attempts that ended well enough qualify: never one that
/// cheated, and with `require_pass` (the default) only ones a verifier passed.
fn select_attempts(
    attempts: &[BranchSummary],
    strategy: &str,
    require_pass: bool,
    dedupe: bool,
) -> Selection {
    let line = |b: &BranchSummary| {
        let score = b.score.map(|s| format!(", score {s}")).unwrap_or_default();
        format!("attempt {}: {} / {}{score}", b.index, b.outcome, b.verdict)
    };
    if attempts.is_empty() {
        let summary = "There are no attempts to choose from: run a Parallel Map first.".to_string();
        return Selection {
            picked: None,
            report: serde_json::json!({ "chosen": null, "reason": summary }).to_string(),
            summary,
        };
    }
    let qualifies = |b: &BranchSummary| {
        b.verdict != "cheat"
            && !b.result.trim().is_empty()
            && if require_pass {
                b.verdict == "pass"
            } else {
                matches!(b.outcome.as_str(), "completed" | "exhausted")
            }
    };
    let mut seen = HashSet::new();
    let mut duplicates = 0usize;
    let eligible: Vec<&BranchSummary> = attempts
        .iter()
        .filter(|b| qualifies(b))
        .filter(|b| {
            let fresh = !dedupe
                || seen.insert(
                    b.result
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase(),
                );
            duplicates += usize::from(!fresh);
            fresh
        })
        .collect();
    if eligible.is_empty() {
        let why = if require_pass {
            "none passed its verifier"
        } else {
            "none finished with a result"
        };
        let summary = format!(
            "No attempt qualifies: {why}.\n{}",
            attempts
                .iter()
                .map(|b| format!("- {}", line(b)))
                .collect::<Vec<_>>()
                .join("\n")
        );
        return Selection {
            picked: None,
            report:
                serde_json::json!({ "chosen": null, "attempts": attempts.len(), "reason": why })
                    .to_string(),
            summary,
        };
    }
    let best = |list: &[&BranchSummary]| -> usize {
        // Highest score first (an attempt without one ranks last), then the lowest number.
        list.iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                let (x, y) = (
                    a.score.unwrap_or(f64::NEG_INFINITY),
                    b.score.unwrap_or(f64::NEG_INFINITY),
                );
                x.partial_cmp(&y)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(b.index.cmp(&a.index))
            })
            .map_or(0, |(i, _)| i)
    };
    let (picked_text, chosen_index, summary) = match strategy {
        "merge" => {
            let text = eligible
                .iter()
                .map(|b| {
                    format!(
                        "=== Attempt {}{} ===\n{}",
                        b.index,
                        if b.variant.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", b.variant)
                        },
                        b.result
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            (text, None, format!("merged {} attempt(s)", eligible.len()))
        }
        other => {
            let pick = if other == "first_pass" {
                0
            } else {
                best(&eligible)
            };
            let b = eligible[pick];
            (
                b.result.clone(),
                Some(b.index),
                format!(
                    "{} of {} attempt(s) qualified; chose {}",
                    eligible.len(),
                    attempts.len(),
                    line(b)
                ),
            )
        }
    };
    let chosen = chosen_index.and_then(|i| attempts.iter().find(|b| b.index == i));
    let report = serde_json::json!({
        "strategy": strategy,
        "chosen": chosen_index,
        "variant": chosen.map(|b| b.variant.clone()),
        "verdict": chosen.map(|b| b.verdict.clone()),
        "score": chosen.and_then(|b| b.score),
        "eligible": eligible.len(),
        "duplicates_dropped": duplicates,
        "attempts": attempts.len(),
    })
    .to_string();
    Selection {
        picked: Some(picked_text),
        summary,
        report,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_fanout_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    depth: u8,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    if depth >= 4 {
        log(
            iter,
            LogStreamKind::Stderr,
            "Maximum parallelism depth reached.".into(),
        );
        return NodeStepOutcome::Continue("merged".to_string());
    }

    let use_worktrees = node
        .data
        .config
        .get("useWorktrees")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let branch_a = find_next_node(&graph.edges, &node.id, "branch_a");
    let branch_b = find_next_node(&graph.edges, &node.id, "branch_b");

    let run_branch = |label: &'static str, start_target: Option<String>| {
        let spec = start_target.map(|target| BranchSpec {
            label: label.to_string(),
            run_id: format!("{run_id}-{label}"),
            start_target: target,
            prompt: ctx.current_prompt.clone(),
            workspace: ctx.workspace.clone(),
            use_worktrees,
            entry: Vec::new(),
        });
        async move {
            let Some(spec) = spec else {
                return (None, format!("=== Branch {label} ===\n(not connected)"));
            };
            let branch =
                run_branch_graph(spec, graph, backend, llama, gate_slot, cancel, emit, depth).await;
            if let Some(note) = branch.note {
                return (None, format!("=== Branch {label} ===\n{note}"));
            }
            let report = format!(
                "=== Branch {label} (outcome: {:?}) ===\nLogs:\n{}\nDiff:\n{}",
                branch.outcome,
                truncate(&branch.logs, 1500),
                truncate(&branch.diff, 2000)
            );
            (branch.outcome, report)
        }
    };

    log(
        iter,
        LogStreamKind::System,
        format!(
            "Parallel Fan-Out: running Branch A and Branch B in parallel (git worktrees = {use_worktrees})..."
        ),
    );

    let ((outcome_a, res_a), (outcome_b, res_b)) =
        tokio::join!(run_branch("A", branch_a), run_branch("B", branch_b));
    if [outcome_a, outcome_b]
        .into_iter()
        .any(|outcome| matches!(outcome, Some(RunOutcomeKind::Exhausted)))
    {
        return NodeStepOutcome::Finish(RunOutcomeKind::Exhausted, format!("{res_a}\n\n{res_b}"));
    }
    let merged_report = format!("{res_a}\n\n{res_b}");
    ctx.last_custom_output = merged_report.clone();
    ctx.current_prompt = format!(
        "Compare the results of the two branches that ran in parallel and choose or synthesise the best solution:\n\n{merged_report}"
    );
    log(
        iter,
        LogStreamKind::System,
        "Parallel Fan-Out finished. Combined results available in {{custom_output}} y {{current_prompt}}.".into(),
    );
    NodeStepOutcome::Continue("merged".to_string())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_parallel_map_node(
    run_id: &str,
    node: &GraphNode,
    graph: &WorkflowGraph,
    backend: &RuntimeBackendKind,
    llama: &LlamaCppManager,
    gate_slot: &GateSlot,
    depth: u8,
    ctx: &mut ExecutionContext,
    cancel: &Arc<AtomicBool>,
    emit: &EventEmitter,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    ctx.branch_results.clear();
    if depth >= 4 {
        log(
            iter,
            LogStreamKind::Stderr,
            "Maximum parallelism depth reached.".into(),
        );
        return NodeStepOutcome::Continue("merged".to_string());
    }
    let Some(target) = find_next_node(&graph.edges, &node.id, "each") else {
        log(
            iter,
            LogStreamKind::Stderr,
            "Parallel Map: connect the 'each' port to the steps every attempt runs.".into(),
        );
        return NodeStepOutcome::Continue("merged".to_string());
    };
    let variants = crate::engine::verifier::lines_of(node.data.config.get("variants"));
    let total = if variants.is_empty() {
        config_u64(node, "count", 3).clamp(1, 16) as usize
    } else {
        variants.len().min(16)
    };
    let concurrency = config_u64(node, "maxConcurrency", 2).clamp(1, 8) as usize;
    let use_worktrees = node
        .data
        .config
        .get("useWorktrees")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let calls = config_u64(node, "branchMaxLlmCalls", 0);
    let seconds = config_u64(node, "branchMaxSeconds", 0);
    let template = config_str(
        node,
        "promptTemplate",
        if variants.is_empty() {
            "{{current_prompt}}"
        } else {
            "{{current_prompt}}\n\nApproach for this attempt: {{variant}}"
        },
    );

    let mut specs = Vec::with_capacity(total);
    for index in 1..=total {
        let variant = variants.get(index - 1).cloned().unwrap_or_default();
        // Every template of the attempt sees its own number and variant.
        let mut view = ctx.clone();
        view.branch_index = index;
        view.branch_total = total;
        view.variant = variant.clone();
        let mut entry: Vec<(&'static str, Value)> = vec![
            ("branchIndex", serde_json::json!(index)),
            ("branchTotal", serde_json::json!(total)),
            ("round", serde_json::json!(ctx.iteration)),
            ("variant", serde_json::json!(variant)),
        ];
        if calls > 0 {
            entry.push(("maxLlmCalls", serde_json::json!(calls)));
        }
        if seconds > 0 {
            entry.push(("maxRunSeconds", serde_json::json!(seconds)));
        }
        specs.push((
            index,
            variant,
            BranchSpec {
                label: format!("m{index}"),
                run_id: format!("{run_id}-m{index}"),
                start_target: target.clone(),
                prompt: view.render_template(&template),
                workspace: ctx.workspace.clone(),
                use_worktrees,
                entry,
            },
        ));
    }
    log(
        iter,
        LogStreamKind::System,
        format!("Parallel Map: {total} attempt(s), {concurrency} at a time."),
    );
    use futures_util::stream::{self, StreamExt};
    let mut finished: Vec<(usize, String, BranchOutcome)> =
        stream::iter(specs.into_iter().map(|(index, variant, spec)| async move {
            (
                index,
                variant,
                run_branch_graph(spec, graph, backend, llama, gate_slot, cancel, emit, depth).await,
            )
        }))
        .buffer_unordered(concurrency)
        .collect()
        .await;
    if cancel.load(Ordering::SeqCst) {
        return NodeStepOutcome::Finish(
            RunOutcomeKind::Cancelled,
            "Run stopped by the user.".into(),
        );
    }
    finished.sort_by_key(|(index, _, _)| *index);
    // Every attempt has been judged: undo any tampering with the protected files, so it does not
    // spoil the next round.
    super::verifier_node::restore_protected_files(&|text| log(iter, LogStreamKind::System, text));
    let result_template = config_str(node, "resultTemplate", "{{agent_output}}");
    ctx.branch_results = finished
        .into_iter()
        .map(|(index, variant, branch)| summarise_branch(index, variant, &result_template, branch))
        .collect();
    let count = |verdict: &str| {
        ctx.branch_results
            .iter()
            .filter(|b| b.verdict == verdict)
            .count()
    };
    log(
        iter,
        LogStreamKind::System,
        format!(
            "Parallel Map finished: {} pass, {} fail, {} cheat, {} unverified.",
            count("pass"),
            count("fail"),
            count("cheat"),
            count("none")
        ),
    );
    ctx.last_custom_output = serde_json::to_string(&ctx.branch_results).unwrap_or_default();
    NodeStepOutcome::Continue("merged".to_string())
}

pub(super) fn run_select_node(
    node: &GraphNode,
    graph: &WorkflowGraph,
    ctx: &mut ExecutionContext,
    log: &impl Fn(u32, LogStreamKind, String),
) -> NodeStepOutcome {
    let iter = ctx.iteration;
    let strategy = config_str(node, "strategy", "best_score");
    let require_pass = node
        .data
        .config
        .get("requirePass")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dedupe = node
        .data
        .config
        .get("dedupe")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let chosen = select_attempts(&ctx.branch_results, &strategy, require_pass, dedupe);
    ctx.last_custom_output = chosen.report.clone();
    match chosen.picked {
        Some(result) => {
            log(
                iter,
                LogStreamKind::System,
                format!("Select ({strategy}): {}", chosen.summary),
            );
            ctx.last_agent_output = result.clone();
            if strategy == "merge" {
                ctx.current_prompt = result.clone();
            }
            ctx.node_outputs.insert(node.id.clone(), result.clone());
            ctx.node_outputs.insert(node.data.title.clone(), result);
            NodeStepOutcome::Continue("exec".to_string())
        }
        None => {
            log(
                iter,
                LogStreamKind::Stderr,
                format!("Select ({strategy}): {}", chosen.summary),
            );
            ctx.last_judge_reason = chosen.summary.clone();
            // Whatever the next node prints must not look like a result: say there is none.
            ctx.last_agent_output = chosen
                .summary
                .lines()
                .next()
                .unwrap_or_default()
                .to_string();
            ctx.last_stderr = chosen.summary;
            if find_next_node(&graph.edges, &node.id, "none").is_some() {
                NodeStepOutcome::Continue("none".to_string())
            } else {
                NodeStepOutcome::Finish(RunOutcomeKind::Failed, ctx.last_stderr.clone())
            }
        }
    }
}

#[cfg(test)]
mod parallel_map_tests {
    use super::*;
    use crate::engine::types::GraphNodeData;
    use serde_json::json;

    fn attempt(
        index: usize,
        outcome: &str,
        verdict: &str,
        score: Option<f64>,
        result: &str,
    ) -> BranchSummary {
        BranchSummary {
            index,
            outcome: outcome.into(),
            verdict: verdict.into(),
            score,
            result: result.into(),
            ..Default::default()
        }
    }

    #[test]
    fn select_prefers_the_best_passing_attempt_and_never_a_cheat() {
        let attempts = vec![
            attempt(1, "completed", "pass", Some(0.5), "slow answer"),
            attempt(2, "completed", "cheat", Some(9.0), "edited the tests"),
            attempt(3, "completed", "pass", Some(0.8), "good answer"),
            attempt(4, "completed", "fail", Some(0.9), "wrong answer"),
        ];
        let best = select_attempts(&attempts, "best_score", true, true);
        assert_eq!(
            best.picked.as_deref(),
            Some("good answer"),
            "{}",
            best.summary
        );
        assert!(
            best.report.contains("\"chosen\":3") && best.report.contains("\"eligible\":2"),
            "{}",
            best.report
        );
        let first = select_attempts(&attempts, "first_pass", true, true);
        assert_eq!(
            first.picked.as_deref(),
            Some("slow answer"),
            "first_pass takes the lowest number, not the best"
        );
        let loose = select_attempts(&attempts, "best_score", false, true);
        assert_eq!(
            loose.picked.as_deref(),
            Some("wrong answer"),
            "without requirePass a failed attempt can win, but a cheat never does"
        );
    }

    #[test]
    fn select_drops_duplicates_merges_and_says_why_nothing_qualifies() {
        let same = vec![
            attempt(1, "completed", "pass", Some(1.0), "The  Answer"),
            attempt(2, "completed", "pass", Some(1.0), "the answer"),
            attempt(3, "completed", "pass", None, "other"),
        ];
        let merged = select_attempts(&same, "merge", true, true);
        let text = merged.picked.unwrap();
        assert!(
            text.contains("=== Attempt 1")
                && text.contains("=== Attempt 3")
                && !text.contains("=== Attempt 2"),
            "{text}"
        );
        assert!(
            merged.report.contains("\"duplicates_dropped\":1"),
            "{}",
            merged.report
        );
        assert!(
            select_attempts(&same, "merge", true, false)
                .picked
                .unwrap()
                .contains("=== Attempt 2"),
            "dedupe can be turned off"
        );
        let tie = select_attempts(&same, "best_score", true, false);
        assert!(
            tie.report.contains("\"chosen\":1"),
            "a tie goes to the lowest number: {}",
            tie.report
        );

        let none = select_attempts(
            &[
                attempt(1, "failed", "none", None, ""),
                attempt(2, "completed", "fail", Some(0.1), "x"),
            ],
            "best_score",
            true,
            true,
        );
        assert!(
            none.picked.is_none()
                && none.summary.contains("none passed its verifier")
                && none.summary.contains("attempt 2: completed / fail"),
            "{}",
            none.summary
        );
        assert!(select_attempts(&[], "best_score", true, true)
            .summary
            .contains("Parallel Map first"));
        let unverified = select_attempts(
            &[attempt(1, "completed", "none", None, "result")],
            "best_score",
            false,
            true,
        );
        assert_eq!(unverified.picked.as_deref(), Some("result"));
    }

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

    async fn run(graph: WorkflowGraph, run_id: &str) -> (RunOutcomeKind, String) {
        let summary = Arc::new(Mutex::new(String::new()));
        let sink = summary.clone();
        let outcome = execute_graph(
            run_id.into(),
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
        let text = summary.lock().unwrap().clone();
        (outcome, text)
    }

    /// Three attempts that each do some work and are checked by a verifier; attempt 2 is told to
    /// fail it. The selection ends in an output whose label shows what was chosen.
    fn graph(ws: &Path, strategy: &str, variants: &str, check: &str) -> WorkflowGraph {
        let work = if cfg!(windows) {
            "Write-Output 'work-{{branch_index}}-{{variant}}'"
        } else {
            "echo 'work-{{branch_index}}-{{variant}}'"
        };
        WorkflowGraph {
            name: "map".into(),
            nodes: vec![
                node(
                    "in",
                    "task_input",
                    json!({"workspace": ws, "prompt": "go", "researchCampaign": "map"}),
                ),
                node(
                    "map",
                    "parallel_map",
                    json!({"variants": variants, "maxConcurrency": 2, "resultTemplate": "{{node:work}}"}),
                ),
                node("work", "shell", json!({"command": work})),
                node(
                    "check",
                    "verifier",
                    json!({"runner": "command", "command": check}),
                ),
                node("pick", "select", json!({"strategy": strategy})),
                node(
                    "done",
                    "output",
                    json!({"labelTemplate": "chosen={{agent_output}}|{{node:pick}}"}),
                ),
                node("nothing", "output", json!({"label": "nothing qualified"})),
            ],
            edges: vec![
                edge("in", "exec", "map"),
                edge("map", "each", "work"),
                edge("work", "exec", "check"),
                edge("map", "merged", "pick"),
                edge("pick", "exec", "done"),
                edge("pick", "none", "nothing"),
            ],
        }
    }

    fn check_command() -> &'static str {
        if cfg!(windows) {
            "Write-Output 'SCORE: {{branch_index}}'; if ('{{variant}}' -eq 'bad') { exit 1 }"
        } else {
            "echo 'SCORE: {{branch_index}}'; [ '{{variant}}' != 'bad' ]"
        }
    }

    #[tokio::test]
    async fn attempts_run_in_parallel_each_with_its_own_variant_and_the_best_passing_one_is_chosen()
    {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) = run(
            graph(ws.path(), "best_score", "good\nbad\nfine", check_command()),
            "map-best",
        )
        .await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(
            summary.contains("chosen=work-3-fine"),
            "attempt 3 passed with the highest score: {summary}"
        );
        let (_, first) = run(
            graph(ws.path(), "first_pass", "good\nbad\nfine", check_command()),
            "map-first",
        )
        .await;
        assert!(first.contains("chosen=work-1-good"), "{first}");
    }

    #[tokio::test]
    async fn an_attempt_that_stopped_at_a_failing_verifier_still_reports_its_verdict() {
        let ws = tempfile::tempdir().unwrap();
        let mut g = graph(ws.path(), "best_score", "bad", check_command());
        g.nodes
            .iter_mut()
            .find(|n| n.id == "nothing")
            .unwrap()
            .data
            .config
            .insert("labelTemplate".into(), json!("{{judge_reason}}"));
        let (outcome, summary) = run(g, "map-verdict").await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(
            summary.contains("failed / fail"),
            "the verdict of the failed attempt reaches Select: {summary}"
        );
    }

    #[tokio::test]
    async fn when_no_attempt_passes_the_none_port_is_taken() {
        let ws = tempfile::tempdir().unwrap();
        let (outcome, summary) = run(
            graph(ws.path(), "best_score", "bad\nbad", check_command()),
            "map-none",
        )
        .await;
        assert!(
            matches!(outcome, RunOutcomeKind::Completed),
            "{outcome:?} {summary}"
        );
        assert!(summary.starts_with("nothing qualified"), "{summary}");
    }

    #[tokio::test]
    async fn an_attempt_that_edits_its_protected_file_is_a_cheat_and_cannot_win() {
        // The attempts share the workspace here, so each one is told whether to tamper with the test.
        let tamper = if cfg!(windows) {
            "if ('{{variant}}' -eq 'cheat') { Set-Content -LiteralPath tests/t.txt -Value 'changed' }; Write-Output 'work-{{branch_index}}-{{variant}}'"
        } else {
            "[ '{{variant}}' = 'cheat' ] && echo changed > tests/t.txt; echo 'work-{{branch_index}}-{{variant}}'"
        };
        let build = |variant: &str| {
            let ws = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(ws.path().join("tests")).unwrap();
            std::fs::write(ws.path().join("tests/t.txt"), "original").unwrap();
            let mut g = graph(ws.path(), "best_score", variant, "exit 0");
            g.nodes
                .iter_mut()
                .find(|n| n.id == "work")
                .unwrap()
                .data
                .config
                .insert("command".into(), json!(tamper));
            g.nodes
                .iter_mut()
                .find(|n| n.id == "check")
                .unwrap()
                .data
                .config
                .insert("protectedPaths".into(), json!("tests"));
            g.nodes.push(node(
                "base",
                "verifier",
                json!({"phase": "baseline", "protectedPaths": "tests"}),
            ));
            g.edges.retain(|e| e.id != "in-exec-map");
            g.edges.push(edge("in", "exec", "base"));
            g.edges.push(edge("base", "pass", "map"));
            (ws, g)
        };
        let (_keep, honest) = build("fine");
        let (_, summary) = run(honest, "map-honest").await;
        assert!(
            summary.contains("chosen=work-1-fine"),
            "control: without tampering the same graph selects the attempt: {summary}"
        );
        let (_keep2, cheating) = build("cheat");
        let (_, summary) = run(cheating, "map-cheat").await;
        assert!(
            summary.starts_with("nothing qualified"),
            "a cheating attempt is never selected: {summary}"
        );
        assert_eq!(
            std::fs::read_to_string(_keep2.path().join("tests/t.txt"))
                .unwrap()
                .trim(),
            "original",
            "the tampered file is put back once the attempts have been judged"
        );
    }
}
