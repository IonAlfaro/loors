use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowGraph {
    #[serde(default)]
    pub name: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub data: GraphNodeData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNodeData {
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub config: HashMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub id: String,
    pub source: String,
    pub source_handle: Option<String>,
    pub target: String,
    pub target_handle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatusKind {
    Idle,
    Running,
    Success,
    Error,
    Paused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStreamKind {
    System,
    Stdout,
    Stderr,
    Agent,
    Thinking,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcomeKind {
    Completed,
    Exhausted,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineEvent {
    RunStarted {
        run_id: String,
        workflow_name: String,
    },
    NodeStatus {
        run_id: String,
        node_id: String,
        status: NodeStatusKind,
        iteration: u32,
        message: Option<String>,
    },
    NodeResult {
        run_id: String,
        node_id: String,
        status: NodeStatusKind,
        iteration: u32,
        step: u32,
        out_port: Option<String>,
        value_port: Option<String>,
        value_preview: Option<String>,
        value_truncated: bool,
    },
    NodeLog {
        run_id: String,
        node_id: String,
        node_title: String,
        iteration: u32,
        stream: LogStreamKind,
        text: String,
    },
    IterationChanged {
        run_id: String,
        iteration: u32,
        max_iterations: u32,
    },
    ModelState {
        loaded: bool,
        model_name: Option<String>,
        context_size: Option<u32>,
    },
    HumanGateWaiting {
        request_id: String,
        run_id: String,
        node_id: String,
        node_title: String,
        iteration: u32,
        message: String,
        git_diff: String,
        /// Chat channels (e.g. "telegram") the decision can also be given through.
        /// When non-empty, headless `--on-human-gate` policies do not apply.
        #[serde(default)]
        external_channels: Vec<String>,
    },
    /// The gate got its answer (from any channel) or stopped waiting.
    HumanGateResolved {
        request_id: String,
        run_id: String,
    },
    SwarmAgentStatus {
        run_id: String,
        node_id: String,
        agent_id: String,
        agent_name: String,
        role: String,
        status: String,
        summary: String,
    },
    SwarmBoardMessage {
        run_id: String,
        node_id: String,
        seq: u64,
        from: String,
        mentions: Vec<String>,
        content: String,
        timestamp: String,
    },
    RunFinished {
        run_id: String,
        outcome: RunOutcomeKind,
        total_iterations: u32,
        summary: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HumanDecision {
    pub request_id: String,
    pub approved: bool,
    pub feedback: Option<String>,
    /// Where the decision came from ("studio", "api", "telegram", "email", "policy").
    /// Never read from clients: the server fills it in.
    #[serde(default, skip_deserializing)]
    pub channel: Option<String>,
    /// Verified identity of whoever decided (token id, chat user, sender address...).
    #[serde(default, skip_deserializing)]
    pub decided_by: Option<String>,
}

#[derive(Debug, Default)]
pub struct ExecutionContext {
    pub workspace: String,
    pub initial_prompt: String,
    pub current_prompt: String,
    pub iteration: u32,
    pub last_exit_code: Option<i32>,
    pub last_stdout: String,
    pub last_stderr: String,
    pub last_agent_output: String,
    pub last_git_diff: String,
    pub last_memory: String,
    pub last_judge_reason: String,
    pub last_http_response: String,
    pub last_http_status: Option<u16>,
    pub last_db_result: String,
    pub last_db_row_count: usize,
    pub last_gate_code: String,
    pub last_gate_request_id: String,
    pub last_gate_recipients: String,
    pub last_gate_sent_at: String,
    pub last_gate_outcome: String,
    pub last_gate_channel: String,
    pub last_gate_decided_by: String,
    pub last_gate_feedback: String,
    pub last_custom_output: String,
    pub last_rag_context: String,
    pub last_swarm_output: String,
    pub last_swarm_board: String,
    pub last_dispatch_route: String,
    pub last_dispatch_reason: String,
    pub last_email_output: String,
    pub last_email_from: String,
    pub last_email_subject: String,
    pub last_email_message_id: String,
    pub last_email_attachments: String,
    pub node_outputs: HashMap<String, String>,
    pub loop_ledger: Vec<String>,
    pub loop_counts: HashMap<String, u32>,
    pub for_each_queues: HashMap<String, Vec<String>>,
    pub for_each_index: HashMap<String, usize>,
    pub current_item: String,
    pub current_item_index: usize,
    pub current_item_total: usize,
    pub llm_call_count: usize,
    pub max_llm_calls: usize,
    pub max_run_secs: u64,
}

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
                let Some(len) = out[after..].find("}}") else { break };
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
        out
    }
}

/// Name a `---` heading refers to: the text after `topic:` up to `|`
/// (`--- News topic: gaming | 12 headlines ---` -> `gaming`), or the whole heading.
fn heading_name(heading: &str) -> String {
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
                    name == wanted || trimmed.trim_matches('-').trim().to_lowercase().ends_with(&wanted)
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
        (true, true) => "(sin pistas RSS para esta mesa)".to_string(),
        (false, true) => leads,
        (true, false) => format!("(sin titulares RSS)\n\nHuecos que las fuentes no cubren (usa búsqueda web o navegador):\n{gaps}"),
        (false, false) => format!("{leads}\n\nHuecos que las fuentes no cubren (usa búsqueda web o navegador):\n{gaps}"),
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn extracts_only_the_requested_section() {
        let rss = "=== RSS leads ===\n\n--- RSS topic: gaming ---\n  [x] A\n  https://a\n\n--- RSS topic: world-news ---\n  [y] B\n  https://b\n";
        assert_eq!(extract_output_section(rss, "world-news"), "[y] B\n  https://b");
        assert_eq!(extract_output_section(rss, "gaming"), "[x] A\n  https://a");
        assert!(extract_output_section(rss, "cybersecurity").contains("sin pistas"));
    }

    #[test]
    fn handles_news_headings_with_counts_and_stops_at_next_block() {
        let rss = "=== News leads ===\n\n--- News topic: gaming | 212 headlines -> 187 stories (showing 6) ---\n  [x] A\n      https://a\n\n--- News topic: technology | 191 headlines -> 179 stories (showing 6) ---\n  [t] T\n      https://t\n\n=== Gaps to cover ===\ngaming:\n    open https://g.example  (G: could not be read)\n    search: gaming news\ntechnology:\n    search: chips\n\n=== Source health ===\ngaming: 22 with items | 1 quiet\n    FAILED: Capcom\n";
        let gaming = extract_output_section(rss, "gaming");
        assert!(gaming.starts_with("[x] A"));
        assert!(gaming.contains("search: gaming news") && gaming.contains("open https://g.example"));
        assert!(!gaming.contains("chips") && !gaming.contains("FAILED") && !gaming.contains("[t] T"));
        let tech = extract_output_section(rss, "technology");
        assert!(tech.contains("[t] T") && tech.contains("search: chips"));
        assert!(!tech.contains("Source health") && !tech.contains("gaming news"));
    }
}
