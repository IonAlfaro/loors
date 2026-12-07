#![allow(unused_imports)]

use super::*;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

impl ExecutionContext {
    pub fn render_template(&self, template: &str) -> String {
        let mut out = template
            .replace("{{prompt}}", &self.initial_prompt)
            .replace("{{current_prompt}}", &self.current_prompt)
            .replace("{{stdout}}", &self.last_stdout)
            .replace("{{stderr}}", &self.last_stderr)
            .replace("{{agent_output}}", &self.last_agent_output)
            .replace("{{git_diff}}", &self.last_git_diff)
            .replace("{{memory}}", &self.last_memory)
            .replace("{{judge_reason}}", &self.last_judge_reason)
            .replace("{{http_response}}", &self.last_http_response)
            .replace("{{db_result}}", &self.last_db_result)
            .replace("{{db_row_count}}", &self.last_db_row_count.to_string())
            .replace("{{gate_code}}", &self.last_gate_code)
            .replace("{{gate_request_id}}", &self.last_gate_request_id)
            .replace("{{gate_recipients}}", &self.last_gate_recipients)
            .replace("{{gate_sent_at}}", &self.last_gate_sent_at)
            .replace("{{gate_outcome}}", &self.last_gate_outcome)
            .replace("{{gate_channel}}", &self.last_gate_channel)
            .replace("{{gate_decided_by}}", &self.last_gate_decided_by)
            .replace("{{gate_feedback}}", &self.last_gate_feedback)
            .replace("{{gate_data}}", &self.last_gate_data)
            .replace("{{gate_diff}}", &self.last_gate_diff)
            .replace("{{custom_output}}", &self.last_custom_output)
            .replace("{{rag_context}}", &self.last_rag_context)
            .replace("{{swarm_output}}", &self.last_swarm_output)
            .replace("{{swarm_board}}", &self.last_swarm_board)
            .replace("{{dispatch_route}}", &self.last_dispatch_route)
            .replace("{{dispatch_reason}}", &self.last_dispatch_reason)
            .replace("{{email_output}}", &self.last_email_output)
            .replace("{{email_from}}", &self.last_email_from)
            .replace("{{email_subject}}", &self.last_email_subject)
            .replace("{{email_message_id}}", &self.last_email_message_id)
            .replace("{{email_attachments}}", &self.last_email_attachments)
            .replace("{{variant}}", &self.variant)
            .replace("{{branch_index}}", &self.branch_index.to_string())
            .replace("{{branch_total}}", &self.branch_total.to_string())
            .replace("{{item}}", &self.current_item)
            .replace("{{item_index}}", &self.current_item_index.to_string())
            .replace("{{item_total}}", &self.current_item_total.to_string())
            .replace("{{loop_ledger}}", &self.loop_ledger.join("\n"))
            .replace(
                "{{http_status}}",
                &self
                    .last_http_status
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "none".to_string()),
            )
            .replace("{{iteration}}", &self.iteration.to_string())
            .replace(
                "{{exit_code}}",
                &self
                    .last_exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "none".to_string()),
            );

        // `{{node:ID|section:NAME}}` inserts only the block of that node's output that
        // sits under a `--- ... NAME ---` heading, so each consumer gets just its slice.
        for (k, v) in &self.node_outputs {
            let prefix = format!("{{{{node:{k}|section:");
            let mut from = 0;
            while let Some(rel) = out[from..].find(&prefix) {
                let start = from + rel;
                let after = start + prefix.len();
                let Some(len) = out[after..].find("}}") else {
                    break;
                };
                let marker = out[after..after + len].trim().to_string();
                let replacement = extract_output_section(v, &marker);
                out.replace_range(start..after + len + 2, &replacement);
                from = start + replacement.len();
            }
        }
        for (k, v) in &self.node_outputs {
            let pat = format!("{{{{node:{k}}}}}");
            if out.contains(&pat) {
                out = out.replace(&pat, v);
            }
        }
        expand_research(out)
    }
}

/// `{{research:digest}}`, `{{research:open_claims}}` and `{{research:dead_ends}}` read the run's
/// research store (see `engine::research_store`). Outside a run, or before anything was
/// recorded, they are empty. `digest` takes a size: `{{research:digest|chars=2000}}`.
pub(super) fn expand_research(mut text: String) -> String {
    use super::super::research_store::{current, DEFAULT_DIGEST_CHARS};
    const PREFIX: &str = "{{research:";
    if !text.contains(PREFIX) {
        return text;
    }
    let store = current();
    let mut from = 0;
    while let Some(rel) = text[from..].find(PREFIX) {
        let start = from + rel;
        let after = start + PREFIX.len();
        let Some(len) = text[after..].find("}}") else {
            break;
        };
        let spec = text[after..after + len].to_string();
        let (name, option) = spec
            .split_once('|')
            .map_or((spec.as_str(), ""), |(n, o)| (n, o));
        let chars = option
            .trim()
            .strip_prefix("chars=")
            .and_then(|n| n.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_DIGEST_CHARS);
        let replacement = match (name.trim(), &store) {
            ("digest", Some(s)) => Some(s.digest(chars)),
            ("open_claims", Some(s)) => Some(s.open_claims()),
            ("dead_ends", Some(s)) => Some(s.dead_ends()),
            ("digest" | "open_claims" | "dead_ends", None) => Some(String::new()),
            _ => None,
        };
        match replacement {
            Some(value) => {
                text.replace_range(start..after + len + 2, &value);
                from = start + value.len();
            }
            // Not one of ours: leave it and keep looking after it.
            None => from = after + len + 2,
        }
    }
    text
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
        (true, true) => "(no RSS leads for this desk)".to_string(),
        (false, true) => leads,
        (true, false) => format!("(no RSS headlines)\n\nGaps the sources do not cover (use web search or the browser):\n{gaps}"),
        (false, false) => format!("{leads}\n\nGaps the sources do not cover (use web search or the browser):\n{gaps}"),
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn extracts_only_the_requested_section() {
        let rss = "=== RSS leads ===\n\n--- RSS topic: gaming ---\n  [x] A\n  https://a\n\n--- RSS topic: world-news ---\n  [y] B\n  https://b\n";
        assert_eq!(
            extract_output_section(rss, "world-news"),
            "[y] B\n  https://b"
        );
        assert_eq!(extract_output_section(rss, "gaming"), "[x] A\n  https://a");
        assert!(extract_output_section(rss, "cybersecurity").contains("no RSS leads"));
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

    /// Lists every field on purpose (no `..Default::default()`): adding a field to
    /// `ExecutionContext` stops this from compiling until it is considered for checkpoints.
    fn populated() -> ExecutionContext {
        ExecutionContext {
            workspace: "C:/work/Ünïcode ws".into(),
            initial_prompt: "initial".into(),
            current_prompt: "current".into(),
            iteration: 4,
            last_exit_code: Some(-1),
            last_stdout: "out".into(),
            last_stderr: "err".into(),
            last_agent_output: "agent".into(),
            last_git_diff: "diff".into(),
            last_memory: "memory".into(),
            last_judge_reason: "judge".into(),
            last_http_response: "{\"ok\":true}".into(),
            last_http_status: Some(503),
            last_db_result: "{\"rows\":[]}".into(),
            last_db_row_count: 7,
            last_gate_code: "ABC123".into(),
            last_gate_request_id: "req".into(),
            last_gate_recipients: "a@b.c".into(),
            last_gate_sent_at: "2026-01-01T00:00:00Z".into(),
            last_gate_outcome: "approved".into(),
            last_gate_channel: "api".into(),
            last_gate_decided_by: "ops".into(),
            last_gate_feedback: "fine".into(),
            last_gate_data: "{\"total\":1}".into(),
            last_gate_diff: "{}".into(),
            last_custom_output: "custom".into(),
            last_rag_context: "rag".into(),
            last_swarm_output: "swarm".into(),
            last_swarm_board: "board".into(),
            last_dispatch_route: "route".into(),
            last_dispatch_reason: "why".into(),
            last_email_output: "mail".into(),
            last_email_from: "x@y.z".into(),
            last_email_subject: "subject".into(),
            last_email_message_id: "<id>".into(),
            last_email_attachments: "[\"a.pdf\"]".into(),
            node_outputs: HashMap::from([("n1".to_string(), "o1".to_string())]),
            loop_ledger: vec!["first".into(), "second".into()],
            loop_counts: HashMap::from([("guard".to_string(), 3)]),
            for_each_queues: HashMap::from([(
                "each".to_string(),
                vec!["item-181".to_string(), "item-182".to_string()],
            )]),
            for_each_index: HashMap::from([("each".to_string(), 180)]),
            current_item: "item-180".into(),
            current_item_index: 180,
            current_item_total: 300,
            llm_call_count: 42,
            max_llm_calls: 100,
            max_run_secs: 3600,
            branch_index: 2,
            branch_total: 5,
            round: 3,
            variant: "greedy".into(),
            last_verdict: "{\"verdict\":\"pass\",\"score\":0.9}".into(),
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

    #[test]
    fn fields_missing_from_an_older_checkpoint_use_defaults() {
        let mut value = serde_json::to_value(checkpoint()).unwrap();
        let ctx = value["ctx"].as_object_mut().unwrap();
        ctx.remove("last_email_attachments");
        ctx.remove("current_item_total");
        let restored = RunCheckpoint::from_json(&value.to_string()).unwrap();
        assert_eq!(restored.ctx.last_email_attachments, "");
        assert_eq!(restored.ctx.current_item_total, 0);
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
    use crate::engine::research_store::{scope, Kind, Store};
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
