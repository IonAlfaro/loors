//! The variables of a run and the `{{templates}}` that read them.

use super::graph::ExecutionContext;

impl ExecutionContext {
    /// Fills in the `{{name}}` variables of a template written by the workflow's author.
    ///
    /// It reads the template once: whatever a variable brings in (an e-mail, a web page, a model's
    /// answer) is inserted as it is, never read again for more variables.
    pub fn render_template(&self, template: &str) -> String {
        self.render_template_with(template, |_| None)
    }

    /// `render_template` with further names, resolved in the same pass. Built-in names win.
    pub(crate) fn render_template_with(
        &self,
        template: &str,
        extra: impl Fn(&str) -> Option<String>,
    ) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            out.push_str(&rest[..open]);
            let tail = &rest[open..];
            let Some(len) = tail[2..].find("}}") else {
                rest = tail;
                break;
            };
            let name = &tail[2..2 + len];
            match self.lookup(name).or_else(|| extra(name)) {
                Some(value) => {
                    out.push_str(&value);
                    rest = &tail[len + 4..];
                }
                // Not a variable: keep one brace and look again, as in `{{ {{prompt}}`.
                None => {
                    out.push('{');
                    rest = &tail[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// The value of the variable `name`, if there is one by that name.
    pub(crate) fn lookup(&self, name: &str) -> Option<String> {
        let value = match name {
            "prompt" => &self.initial_prompt,
            "current_prompt" => &self.current_prompt,
            "stdout" => &self.last.stdout,
            "stderr" => &self.last.stderr,
            "agent_output" => &self.last.agent_output,
            "git_diff" => &self.last.git_diff,
            "memory" => &self.last.memory,
            "judge_reason" => &self.last.judge_reason,
            "http_response" => &self.last.http.response,
            "db_result" => &self.last.db.result,
            "db_row_count" => return Some(self.last.db.row_count.to_string()),
            "gate_code" => &self.last.gate.code,
            "gate_request_id" => &self.last.gate.request_id,
            "gate_recipients" => &self.last.gate.recipients,
            "gate_sent_at" => &self.last.gate.sent_at,
            "gate_outcome" => &self.last.gate.outcome,
            "gate_channel" => &self.last.gate.channel,
            "gate_decided_by" => &self.last.gate.decided_by,
            "gate_feedback" => &self.last.gate.feedback,
            "gate_data" => &self.last.gate.data,
            "gate_diff" => &self.last.gate.diff,
            "custom_output" => &self.last.custom_output,
            "rag_context" => &self.last.rag_context,
            "swarm_output" => &self.last.swarm.output,
            "swarm_board" => &self.last.swarm.board,
            "dispatch_route" => &self.last.dispatch.route,
            "dispatch_reason" => &self.last.dispatch.reason,
            "email_output" => &self.last.email.output,
            "email_from" => &self.last.email.from,
            "email_subject" => &self.last.email.subject,
            "email_message_id" => &self.last.email.message_id,
            "email_attachments" => &self.last.email.attachments,
            "variant" => &self.variant,
            "branch_index" => return Some(self.branch_index.to_string()),
            "branch_total" => return Some(self.branch_total.to_string()),
            "item" => &self.item.value,
            "item_index" => return Some(self.item.index.to_string()),
            "item_total" => return Some(self.item.total.to_string()),
            "loop_ledger" => return Some(self.loop_ledger.join("\n")),
            "iteration" => return Some(self.iteration.to_string()),
            "http_status" => {
                return Some(
                    self.last
                        .http
                        .status
                        .map_or_else(|| "none".to_string(), |c| c.to_string()),
                )
            }
            "exit_code" => {
                return Some(
                    self.last
                        .exit_code
                        .map_or_else(|| "none".to_string(), |c| c.to_string()),
                )
            }
            _ => return self.reference(name),
        };
        Some(value.clone())
    }

    /// `node:ID`, `node:ID|section:NAME`, `index:FOR_EACH_ID` and `research:…`, and any variable
    /// with a `|` option.
    fn reference(&self, name: &str) -> Option<String> {
        if let Some(id) = name.strip_prefix("node:") {
            if let Some(output) = self.node_outputs.get(id) {
                return Some(output.clone());
            }
            let Some((id, section)) = id.split_once("|section:") else {
                return self.output_field(id).or_else(|| self.shaped(name));
            };
            let output = self.node_outputs.get(id)?;
            return Some(extract_output_section(output, section.trim()));
        }
        if let Some(id) = name.strip_prefix("index:") {
            if let Some(index) = self.for_each_index.get(id) {
                return Some(index.to_string());
            }
        }
        name.strip_prefix("research:")
            .and_then(research_variable)
            .or_else(|| self.shaped(name))
    }

    /// Any variable with a shape: `stdout|tail=4000` (its end), `memory|chars=4000` (its start)
    /// or `index:chapters|pad=3` (zeros in front, so file names sort).
    fn shaped(&self, name: &str) -> Option<String> {
        let (base, option) = name.rsplit_once('|')?;
        let (kind, size) = option.trim().split_once('=')?;
        let size = size.trim().parse::<usize>().ok()?;
        let value = self.lookup(base.trim_end())?;
        let length = value.chars().count();
        Some(match kind.trim() {
            "tail" if length > size => {
                format!("…{}", value.chars().skip(length - size).collect::<String>())
            }
            "chars" if length > size => {
                format!("{}…", value.chars().take(size).collect::<String>())
            }
            "tail" | "chars" => value,
            "pad" => format!("{value:0>width$}", width = size.min(12)),
            _ => return None,
        })
    }

    /// A field of a step's JSON output: `ID.total`, `ID.lines.0.sku`.
    fn output_field(&self, spec: &str) -> Option<String> {
        spec.match_indices('.')
            .find_map(|(at, _)| json_field(self.node_outputs.get(&spec[..at])?, &spec[at + 1..]))
    }

    /// The first `{{node:…}}` in `template` naming a field that a finished step did not produce.
    pub(crate) fn missing_field(&self, template: &str) -> Option<String> {
        template.split("{{node:").skip(1).find_map(|part| {
            let spec = &part[..part.find("}}")?];
            let ran = spec
                .match_indices('.')
                .any(|(at, _)| self.node_outputs.contains_key(&spec[..at]));
            (ran && self.lookup(&format!("node:{spec}")).is_none()).then(|| spec.to_string())
        })
    }
}

/// Reads `path` (`a.b.0`) in a JSON output, which a model may have wrapped in a code fence.
fn json_field(output: &str, path: &str) -> Option<String> {
    let text = output.trim();
    let text = text
        .strip_prefix("```")
        .and_then(|t| t.strip_suffix("```"))
        .map_or(text, |t| t.strip_prefix("json").unwrap_or(t));
    let mut value = &serde_json::from_str::<serde_json::Value>(text.trim()).ok()?;
    for key in path.split('.') {
        value = match value {
            serde_json::Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
            _ => value.get(key)?,
        };
    }
    Some(match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    })
}

/// `{{research:digest}}`, `{{research:open_claims}}` and `{{research:dead_ends}}` read the run's
/// research store (see `research_store`). Outside a run, or before anything was
/// recorded, they are empty. `digest` takes a size: `{{research:digest|chars=2000}}`.
fn research_variable(spec: &str) -> Option<String> {
    use crate::research_store::{current, DEFAULT_DIGEST_CHARS};
    let (name, option) = spec.split_once('|').unwrap_or((spec, ""));
    let name = name.trim();
    if !matches!(name, "digest" | "open_claims" | "dead_ends") {
        return None;
    }
    let Some(store) = current() else {
        return Some(String::new());
    };
    let chars = option
        .trim()
        .strip_prefix("chars=")
        .and_then(|n| n.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_DIGEST_CHARS);
    Some(match name {
        "digest" => store.digest(chars),
        "open_claims" => store.open_claims(),
        _ => store.dead_ends(),
    })
}

/// Name a `---` heading refers to: the text after `topic:` up to `|`
/// (`--- News topic: gaming | 12 headlines ---` -> `gaming`), or the whole heading.
pub(super) fn heading_name(heading: &str) -> String {
    let h = heading.trim_matches('-').trim().to_lowercase();
    let after = h.rsplit_once("topic:").map_or(h.as_str(), |(_, rest)| rest);
    after.split('|').next().unwrap_or("").trim().to_string()
}

/// Returns what a multi-section report says about `marker`: the lines under its `---`
/// heading (up to the next `---` or `===` heading) plus the indented lines under a bare
/// `marker:` line inside a `===` block (e.g. the "gaps to cover" list), case-insensitive.
pub fn extract_output_section(text: &str, marker: &str) -> String {
    let wanted = marker.trim().to_lowercase();
    let bare = format!("{wanted}:");
    let mut leads: Vec<&str> = Vec::new();
    let mut gaps: Vec<&str> = Vec::new();
    // 0 = outside, 1 = in the matching `---` block, 2 = in the matching `name:` block
    let mut mode = 0;
    if !wanted.is_empty() {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("---") || trimmed.starts_with("===") {
                mode = if trimmed.starts_with("---") && {
                    let name = heading_name(trimmed);
                    name == wanted
                        || trimmed
                            .trim_matches('-')
                            .trim()
                            .to_lowercase()
                            .ends_with(&wanted)
                } {
                    1
                } else {
                    0
                };
                continue;
            }
            let indented = line.starts_with(char::is_whitespace);
            if mode != 1 && !indented && !trimmed.is_empty() {
                mode = if trimmed.to_lowercase() == bare { 2 } else { 0 };
                continue;
            }
            match mode {
                1 => leads.push(line),
                2 if !trimmed.is_empty() => gaps.push(trimmed),
                _ => {}
            }
        }
    }
    let leads = leads.join("\n").trim().to_string();
    let gaps = gaps.join("\n");
    match (leads.is_empty(), gaps.is_empty()) {
        (true, true) => format!("(the output has no section '{}')", marker.trim()),
        (false, true) => leads,
        (true, false) => format!("(no entries)\n\nGaps the sources do not cover (use web search or the browser):\n{gaps}"),
        (false, false) => format!("{leads}\n\nGaps the sources do not cover (use web search or the browser):\n{gaps}"),
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn a_variable_can_be_cut_or_padded() {
        let mut ctx = ExecutionContext {
            ..Default::default()
        };
        ctx.last.stdout = "ábcdef".into();
        ctx.for_each_index.insert("chapters".into(), 7);
        ctx.node_outputs.insert("plan".into(), "long text".into());
        let shown = |template: &str| ctx.render_template(template);
        assert_eq!(shown("{{stdout|tail=2}}"), "…ef");
        assert_eq!(shown("{{stdout|chars=2}}"), "áb…");
        assert_eq!(shown("{{stdout|tail=6}}"), "ábcdef");
        assert_eq!(shown("{{node:plan|chars=4}}"), "long…");
        assert_eq!(shown("{{index:chapters}}"), "7");
        assert_eq!(shown("ch-{{index:chapters|pad=3}}.md"), "ch-007.md");
        assert_eq!(shown("{{index:none}}"), "{{index:none}}");
        assert_eq!(shown("{{stdout|other=2}}"), "{{stdout|other=2}}");
    }

    #[test]
    fn extracts_only_the_requested_section() {
        let rss = "=== RSS leads ===\n\n--- RSS topic: gaming ---\n  [x] A\n  https://a\n\n--- RSS topic: world-news ---\n  [y] B\n  https://b\n";
        assert_eq!(
            extract_output_section(rss, "world-news"),
            "[y] B\n  https://b"
        );
        assert_eq!(extract_output_section(rss, "gaming"), "[x] A\n  https://a");
        assert!(extract_output_section(rss, "cybersecurity").contains("no section 'cybersecurity'"));
    }

    #[test]
    fn handles_news_headings_with_counts_and_stops_at_next_block() {
        let rss = "=== News leads ===\n\n--- News topic: gaming | 212 headlines -> 187 stories (showing 6) ---\n  [x] A\n      https://a\n\n--- News topic: technology | 191 headlines -> 179 stories (showing 6) ---\n  [t] T\n      https://t\n\n=== Gaps to cover ===\ngaming:\n    open https://g.example  (G: could not be read)\n    search: gaming news\ntechnology:\n    search: chips\n\n=== Source health ===\ngaming: 22 with items | 1 quiet\n    FAILED: Capcom\n";
        let gaming = extract_output_section(rss, "gaming");
        assert!(gaming.starts_with("[x] A"));
        assert!(
            gaming.contains("search: gaming news") && gaming.contains("open https://g.example")
        );
        assert!(
            !gaming.contains("chips") && !gaming.contains("FAILED") && !gaming.contains("[t] T")
        );
        let tech = extract_output_section(rss, "technology");
        assert!(tech.contains("[t] T") && tech.contains("search: chips"));
        assert!(!tech.contains("Source health") && !tech.contains("gaming news"));
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    use crate::engine::types::graph::{
        BranchSummary, RunCheckpoint, RunCheckpointRef, CHECKPOINT_SCHEMA_VERSION,
    };
    use crate::engine::types::last_outputs::{
        DbAnswer, DispatchAnswer, EmailAnswer, GateAnswer, HttpAnswer, SwarmAnswer,
    };
    use crate::engine::types::{CurrentItem, LastOutputs};
    use std::collections::HashMap;

    /// Lists every field on purpose (no `..Default::default()`): adding a field to
    /// `ExecutionContext` stops this from compiling until it is considered for checkpoints.
    fn populated() -> ExecutionContext {
        ExecutionContext {
            workspace: "C:/work/Ünïcode ws".into(),
            initial_prompt: "initial".into(),
            current_prompt: "current".into(),
            iteration: 4,
            last: LastOutputs {
                exit_code: Some(-1),
                stdout: "out".into(),
                stderr: "err".into(),
                agent_output: "{{email_subject}}".into(),
                custom_output: "custom".into(),
                git_diff: "diff".into(),
                memory: "memory".into(),
                rag_context: "rag".into(),
                judge_reason: "judge".into(),
                verdict: "{\"verdict\":\"pass\",\"score\":0.9}".into(),
                http: HttpAnswer {
                    response: "{\"ok\":true}".into(),
                    status: Some(503),
                },
                db: DbAnswer {
                    result: "{\"rows\":[]}".into(),
                    row_count: 7,
                },
                gate: GateAnswer {
                    code: "ABC123".into(),
                    request_id: "req".into(),
                    recipients: "a@b.c".into(),
                    sent_at: "2026-01-01T00:00:00Z".into(),
                    outcome: "approved".into(),
                    channel: "api".into(),
                    decided_by: "ops".into(),
                    feedback: "fine".into(),
                    data: "PRIVATE".into(),
                    diff: "{}".into(),
                },
                swarm: SwarmAnswer {
                    output: "swarm".into(),
                    board: "board".into(),
                },
                dispatch: DispatchAnswer {
                    route: "route".into(),
                    reason: "why".into(),
                },
                email: EmailAnswer {
                    output: "mail".into(),
                    from: "x@y.z".into(),
                    subject: "{{gate_data}} {{node:secret}} {{agent_output}}".into(),
                    message_id: "<id>".into(),
                    attachments: "[\"a.pdf\"]".into(),
                },
            },
            node_outputs: HashMap::from([("n1".to_string(), "o1".to_string())]),
            loop_ledger: vec!["first".into(), "second".into()],
            loop_counts: HashMap::from([("guard".to_string(), 3)]),
            for_each_queues: HashMap::from([(
                "each".to_string(),
                vec!["item-181".to_string(), "item-182".to_string()],
            )]),
            for_each_index: HashMap::from([("each".to_string(), 180)]),
            item: CurrentItem {
                value: "item-180".into(),
                index: 180,
                total: 300,
            },
            llm_call_count: 42,
            max_llm_calls: 100,
            max_run_secs: 3600,
            branch_index: 2,
            branch_total: 5,
            round: 3,
            variant: "greedy".into(),
            branch_results: vec![BranchSummary {
                index: 1,
                variant: "greedy".into(),
                outcome: "completed".into(),
                result: "answer".into(),
                verdict: "pass".into(),
                score: Some(0.9),
                diff: "d".into(),
                note: "n".into(),
            }],
        }
    }

    fn checkpoint() -> RunCheckpoint {
        RunCheckpoint {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            run_id: "run-1".into(),
            graph_hash: "ab".repeat(32),
            next_node: Some("each".into()),
            steps: 361,
            elapsed_ms: 91_000,
            llm_budget_remaining: Some(58),
            ctx: populated(),
        }
    }

    #[test]
    fn a_checkpoint_survives_a_round_trip_with_every_context_field() {
        let original = checkpoint();
        let restored = RunCheckpoint::from_json(&original.to_json().unwrap()).unwrap();
        assert_eq!(restored, original);
        // The mid-batch loop position is what lets a `for_each` resume at item 181.
        assert_eq!(
            restored.ctx.for_each_queues["each"],
            ["item-181", "item-182"]
        );
        assert_eq!(restored.ctx.for_each_index["each"], 180);
        assert_eq!(restored.ctx.loop_counts["guard"], 3);
    }

    #[test]
    fn the_context_equals_its_serialized_form_field_by_field() {
        let value = serde_json::to_value(populated()).unwrap();
        let object = value.as_object().unwrap();
        // A field that serializes as its default would hide a missing assignment above.
        for (key, field) in object {
            assert_ne!(
                field,
                &serde_json::to_value(ExecutionContext::default()).unwrap()[key],
                "`{key}` is left at its default in `populated()`"
            );
        }
    }

    /// The groups of `LastOutputs` are for the code: on disk every field keeps its own name, or
    /// the checkpoints of earlier versions would lose it.
    #[test]
    fn the_last_outputs_are_written_flat() {
        let ctx = serde_json::to_value(populated()).unwrap();
        for (name, value) in [
            ("last_stdout", serde_json::json!("out")),
            ("last_http_status", serde_json::json!(503)),
            ("last_db_row_count", serde_json::json!(7)),
            ("last_gate_decided_by", serde_json::json!("ops")),
            ("last_swarm_board", serde_json::json!("board")),
            ("last_dispatch_reason", serde_json::json!("why")),
            ("last_email_message_id", serde_json::json!("<id>")),
            ("current_item_index", serde_json::json!(180)),
        ] {
            assert_eq!(ctx[name], value, "{name}");
        }
    }

    #[test]
    fn fields_missing_from_an_older_checkpoint_use_defaults() {
        let mut value = serde_json::to_value(checkpoint()).unwrap();
        let ctx = value["ctx"].as_object_mut().unwrap();
        ctx.remove("last_email_attachments");
        ctx.remove("current_item_total");
        let restored = RunCheckpoint::from_json(&value.to_string()).unwrap();
        assert_eq!(restored.ctx.last.email.attachments, "");
        assert_eq!(restored.ctx.item.total, 0);
        assert_eq!(restored.ctx.node_outputs["n1"], "o1");
    }

    #[test]
    fn unknown_fields_from_a_newer_writer_are_ignored_but_a_newer_format_is_refused() {
        let mut value = serde_json::to_value(checkpoint()).unwrap();
        value["ctx"]["a_field_added_later"] = serde_json::json!("x");
        assert!(RunCheckpoint::from_json(&value.to_string()).is_ok());
        value["schemaVersion"] = serde_json::json!(CHECKPOINT_SCHEMA_VERSION + 1);
        let err = RunCheckpoint::from_json(&value.to_string()).unwrap_err();
        assert!(err.contains("Update Loors"), "{err}");
    }

    #[test]
    fn the_borrowed_form_writes_the_same_json_as_the_owned_one() {
        let owned = checkpoint();
        let borrowed = RunCheckpointRef {
            schema_version: owned.schema_version,
            run_id: &owned.run_id,
            graph_hash: &owned.graph_hash,
            next_node: owned.next_node.as_deref(),
            steps: owned.steps,
            elapsed_ms: owned.elapsed_ms,
            llm_budget_remaining: owned.llm_budget_remaining,
            ctx: &owned.ctx,
        };
        assert_eq!(
            RunCheckpoint::from_json(&borrowed.to_json().unwrap()).unwrap(),
            owned
        );
    }

    #[test]
    fn garbage_and_unversioned_input_is_rejected() {
        assert!(RunCheckpoint::from_json("not json").is_err());
        assert!(RunCheckpoint::from_json("{}")
            .unwrap_err()
            .contains("schemaVersion"));
        assert!(RunCheckpoint::from_json(r#"{"schemaVersion":1}"#).is_err());
    }

    #[test]
    fn large_outputs_round_trip_unchanged() {
        let mut cp = checkpoint();
        cp.ctx
            .node_outputs
            .insert("big".into(), "é".repeat(2_000_000));
        let restored = RunCheckpoint::from_json(&cp.to_json().unwrap()).unwrap();
        assert_eq!(restored.ctx.node_outputs["big"].chars().count(), 2_000_000);
    }
}

#[cfg(test)]
mod research_template_tests {
    use super::*;
    use crate::research_store::{scope, Kind, Store};
    use std::sync::Arc;

    #[tokio::test]
    async fn research_variables_read_the_runs_store_and_are_empty_without_one() {
        let ctx = ExecutionContext {
            initial_prompt: "goal".into(),
            ..Default::default()
        };
        let template = "{{prompt}} | {{research:open_claims}} | {{research:dead_ends}} | {{research:digest|chars=40}} | {{research:other}}";
        assert_eq!(
            ctx.render_template(template),
            "goal |  |  |  | {{research:other}}",
            "no store: empty, unknown names untouched"
        );

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(dir.path().join("r")));
        let fields = |v: serde_json::Value| v.as_object().cloned().unwrap();
        store
            .upsert(
                Kind::Claim,
                "c1",
                "n",
                fields(serde_json::json!({"text": "primes"})),
            )
            .unwrap();
        store
            .upsert(
                Kind::DeadEnd,
                "d1",
                "n",
                fields(serde_json::json!({"text": "sieve", "why": "slow"})),
            )
            .unwrap();
        let out = scope(store, async { ctx.render_template(template) }).await;
        assert!(
            out.starts_with(
                "goal | - [c1] primes (open, 0 evidence) | - [d1] sieve — why: slow | "
            ),
            "{out}"
        );
        assert!(out.ends_with("| {{research:other}}"), "{out}");
        let digest = out.split(" | ").nth(3).unwrap();
        assert!(
            digest.chars().count() <= 40,
            "chars= limits the digest: {digest:?}"
        );
    }
}

#[cfg(test)]
mod template_tests {
    use super::*;
    use crate::engine::types::LastOutputs;

    #[test]
    fn inserted_values_are_never_read_as_variables() {
        let mut ctx = ExecutionContext {
            last: LastOutputs {
                agent_output: "{{email_subject}}".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        ctx.last.email.subject = "{{gate_data}} {{node:secret}} {{agent_output}}".into();
        ctx.last.gate.data = "PRIVATE".into();
        ctx.node_outputs.insert("secret".into(), "PRIVATE".into());
        ctx.node_outputs
            .insert("mail".into(), "{{gate_data}}".into());
        assert_eq!(
            ctx.render_template("{{email_subject}} | {{agent_output}} | {{node:mail}}"),
            "{{gate_data}} {{node:secret}} {{agent_output}} | {{email_subject}} | {{gate_data}}"
        );
    }

    #[test]
    fn unknown_names_and_stray_braces_are_left_as_written() {
        let ctx = ExecutionContext {
            initial_prompt: "P".into(),
            ..Default::default()
        };
        assert_eq!(
            ctx.render_template("{{nope}} {{ {{prompt}} }} {{{prompt}}} {{node:none}} {{"),
            "{{nope}} {{ P }} {P} {{node:none}} {{"
        );
    }

    #[test]
    fn extra_names_resolve_in_the_same_pass_and_built_ins_win() {
        let ctx = ExecutionContext {
            initial_prompt: "{{token}}".into(),
            ..Default::default()
        };
        let extra = |name: &str| match name {
            "token" => Some("T".to_string()),
            "prompt" => Some("shadowed".to_string()),
            _ => None,
        };
        assert_eq!(
            ctx.render_template_with("{{prompt}} {{token}}", extra),
            "{{token}} T"
        );
    }
}
