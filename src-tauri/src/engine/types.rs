use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

fn workflow_schema_version() -> u64 {
    static VERSION: OnceLock<u64> = OnceLock::new();
    *VERSION.get_or_init(|| {
        serde_json::from_str::<Value>(include_str!("../../../src/types/workflow-contract.json"))
            .expect("shared workflow contract must be valid JSON")
            .get("schemaVersion")
            .and_then(Value::as_u64)
            .expect("shared workflow contract must define an integer schemaVersion")
    })
}

#[derive(Debug, Clone)]
pub struct WorkflowGraph {
    pub name: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

impl Serialize for WorkflowGraph {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("WorkflowGraph", 4)?;
        state.serialize_field("schemaVersion", &workflow_schema_version())?;
        state.serialize_field("name", &self.name)?;
        state.serialize_field("nodes", &self.nodes)?;
        state.serialize_field("edges", &self.edges)?;
        state.end()
    }
}

#[derive(Deserialize)]
struct WorkflowGraphWire {
    #[serde(default)]
    name: String,
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
}

impl<'de> Deserialize<'de> for WorkflowGraph {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        if let Some(version) = value.get("schemaVersion") {
            let version = version.as_u64().ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "Invalid workflow schemaVersion; expected integer {}",
                    workflow_schema_version()
                ))
            })?;
            if version != workflow_schema_version() {
                return Err(serde::de::Error::custom(format!(
                    "Unsupported workflow schemaVersion {version}; this Loors version supports {}",
                    workflow_schema_version()
                )));
            }
        }
        let wire: WorkflowGraphWire =
            serde_json::from_value(value.take()).map_err(serde::de::Error::custom)?;
        Ok(Self {
            name: wire.name,
            nodes: wire.nodes,
            edges: wire.edges,
        })
    }
}

#[cfg(test)]
mod workflow_graph_version_tests {
    use super::*;

    #[test]
    fn workflow_versions_are_checked_and_legacy_files_remain_supported() {
        let legacy: WorkflowGraph = serde_json::from_str(r#"{"nodes":[],"edges":[]}"#).unwrap();
        assert_eq!(legacy.name, "");
        let current: WorkflowGraph =
            serde_json::from_str(r#"{"schemaVersion":1,"nodes":[],"edges":[]}"#).unwrap();
        assert!(serde_json::to_value(current).unwrap()["schemaVersion"] == 1);
        let error =
            serde_json::from_str::<WorkflowGraph>(r#"{"schemaVersion":2,"nodes":[],"edges":[]}"#)
                .unwrap_err();
        assert!(error.to_string().contains("schemaVersion 2"));
        assert!(serde_json::from_str::<WorkflowGraph>(
            r#"{"schemaVersion":"1","nodes":[],"edges":[]}"#
        )
        .is_err());
    }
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
    /// A run that was interrupted (restart, crash) continues from its last checkpoint.
    /// It keeps its `run_id`; this event replaces `RunStarted` for it.
    RunResumed {
        run_id: String,
        workflow_name: String,
        /// Node the run continues from.
        from_node: Option<String>,
        /// Steps the run had already executed.
        step: u32,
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
    /// A gate waited past its service level: a reminder went out, or it was escalated.
    HumanGateSla {
        request_id: String,
        run_id: String,
        node_id: String,
        node_title: String,
        /// `reminder` or `escalated`.
        stage: String,
        message: String,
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
        /// JSON Schema of the form to fill in, when the gate has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_schema: Option<serde_json::Value>,
        /// Values the form starts with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form_initial: Option<serde_json::Value>,
        /// The person who started the run may not decide this gate.
        #[serde(default)]
        four_eyes: bool,
    },
    /// The gate got its answer (from any channel) or stopped waiting.
    HumanGateResolved { request_id: String, run_id: String },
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
    /// What the reviewer submitted in the gate's form (validated against its schema).
    #[serde(default)]
    pub data: Option<serde_json::Value>,
}

/// What one attempt of a `parallel_map` came back with (see the `select` node).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BranchSummary {
    /// 1-based.
    pub index: usize,
    pub variant: String,
    /// `completed`, `exhausted`, `failed`, `cancelled` or `not_run`.
    pub outcome: String,
    /// What the attempt produced: its last agent answer, or else its last command output.
    pub result: String,
    /// The last verifier verdict inside the attempt: `pass`, `fail`, `cheat`, or `none`.
    pub verdict: String,
    pub score: Option<f64>,
    /// Changes the attempt made in its own worktree, when it had one.
    pub diff: String,
    pub note: String,
}

/// The mutable state of one run. It is serializable on purpose: it is what a checkpoint stores,
/// so every field must be plain data. `#[serde(default)]` lets a checkpoint written by an
/// older version load after a field is added.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    /// JSON the reviewer submitted in the gate's form, and what they changed from the pre-filled values.
    pub last_gate_data: String,
    pub last_gate_diff: String,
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
    /// Inside an attempt of a `parallel_map`: which one, out of how many, and its variant.
    pub branch_index: usize,
    pub branch_total: usize,
    /// The cycle of the main run an attempt belongs to (0 outside an attempt). An attempt's own
    /// `iteration` restarts at 1, so scores are grouped by this number instead.
    pub round: u32,
    pub variant: String,
    /// JSON of the last verifier verdict of this run (`verdict`, `score`, `diagnostics`...).
    pub last_verdict: String,
    /// The attempts of the last `parallel_map`, for the `select` node.
    pub branch_results: Vec<BranchSummary>,
}

/// Version of the checkpoint format. Bump it when a change cannot be read by older code;
/// adding a field to `ExecutionContext` does not need a bump (missing fields use defaults).
pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

/// Everything needed to continue a run from the point after a node finished.
///
/// The graph is not stored here: the caller keeps the exact graph the run started with and
/// stores its hash in `graph_hash`, so a harness edited in the meantime is never resumed
/// against a different graph.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunCheckpoint {
    pub schema_version: u32,
    pub run_id: String,
    /// SHA-256 of the graph the run started with, hex encoded.
    pub graph_hash: String,
    /// Node to execute next. `None` means the run had no node left.
    pub next_node: Option<String>,
    /// Steps executed so far (the engine's safety counter).
    pub steps: u32,
    /// Time already spent in the run, so `maxRunSeconds` keeps counting across a restart.
    pub elapsed_ms: u64,
    /// Calls left in the run-wide model call budget, when one is configured.
    pub llm_budget_remaining: Option<u64>,
    pub ctx: ExecutionContext,
}

/// Borrowing twin of [`RunCheckpoint`] with the same JSON shape, so a checkpoint can be written
/// after every node without first cloning a context that may hold megabytes of output.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCheckpointRef<'a> {
    pub schema_version: u32,
    pub run_id: &'a str,
    pub graph_hash: &'a str,
    pub next_node: Option<&'a str>,
    pub steps: u32,
    pub elapsed_ms: u64,
    pub llm_budget_remaining: Option<u64>,
    pub ctx: &'a ExecutionContext,
}

impl RunCheckpointRef<'_> {
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| format!("Could not serialize the checkpoint: {e}"))
    }
}

impl RunCheckpoint {
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| format!("Could not serialize the checkpoint: {e}"))
    }

    /// Parses a checkpoint, refusing ones written by a newer version of the format.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| format!("Invalid checkpoint: {e}"))?;
        let version = value
            .get("schemaVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if version == 0 {
            return Err("Invalid checkpoint: missing schemaVersion.".into());
        }
        if version > u64::from(CHECKPOINT_SCHEMA_VERSION) {
            return Err(format!(
                "The checkpoint uses format {version}, newer than this Loors supports ({CHECKPOINT_SCHEMA_VERSION}). Update Loors to resume it."
            ));
        }
        serde_json::from_value(value).map_err(|e| format!("Invalid checkpoint: {e}"))
    }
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
fn expand_research(mut text: String) -> String {
    use super::research_store::{current, DEFAULT_DIGEST_CHARS};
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
