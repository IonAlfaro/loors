//! What a run may do to the outside world while it is being tested or rehearsed.
//!
//! A policy is attached to a run with [`EffectPolicy::scope`]. Nodes that call a model, run a
//! command, talk to the network, a database or a mailbox, write documents or wait for a person
//! (see [`KINDS`]) then get their result from a fixture instead of doing the work:
//!
//! * `Mock`: every such node needs a fixture, or the run fails saying which one is missing.
//!   Nothing is executed, so a test can never touch anything real.
//! * `DryRun`: nodes use a fixture when there is one and otherwise answer with an empty result;
//!   nothing is executed and every call is written to the journal.
//! * `Record`: the run is live and what each such node produced is kept as a *cassette*, a file
//!   of fixtures that `Mock` replays later without cost or randomness.
//!
//! A fixture is a JSON object (or a list of them, used one per call, the last one repeating):
//! `{"output": "text", "port": "ok", "exit_code": 0, "status": 200, "approved": true,
//! "passed": true, "route": "name", "feedback": "..."}`. Everything is optional; the port
//! defaults to the node's usual success port.
//!
//! The policy remains active through awaited sub-workflows and `tokio::join!` branches (including
//! the branches of a `parallel_fanout`) because they are polled inside the scoped task. Nodes the
//! engine moves to another task (a `swarm`'s workers) do not see it and run live; keep those out
//! of tests. If engine branches are moved to `tokio::spawn`, that new task must explicitly be
//! wrapped in the same policy scope.
use super::types::{ExecutionContext, GraphNode};
use crate::engine::types::NodeKind;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Mock,
    DryRun,
    Record,
}

#[derive(Debug, Clone, Serialize)]
pub struct Call {
    pub node_id: String,
    pub title: String,
    pub kind: NodeKind,
    /// The settings that say what would have happened (address, query, command...), with variables filled in.
    pub summary: Map<String, Value>,
    pub port: String,
    pub from_fixture: bool,
}

pub struct EffectPolicy {
    mode: Mode,
    mocks: HashMap<String, Vec<Value>>,
    used: Mutex<HashMap<String, usize>>,
    journal: Mutex<Vec<Call>>,
    recorded: Mutex<HashMap<String, Vec<Value>>>,
}

tokio::task_local! {
    static POLICY: Arc<EffectPolicy>;
}

pub enum Intercept {
    /// The node is answered; the run continues by this port.
    Port(String),
    /// The run cannot go on (a mock is missing).
    Fail(String),
}

impl EffectPolicy {
    /// `mocks` maps a node id or title to one fixture or a list of fixtures.
    pub fn new(mode: Mode, mocks: &Map<String, Value>) -> Arc<Self> {
        let mocks = mocks
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    match value {
                        Value::Array(list) => list.clone(),
                        other => vec![other.clone()],
                    },
                )
            })
            .collect();
        Arc::new(Self {
            mode,
            mocks,
            used: Mutex::default(),
            journal: Mutex::default(),
            recorded: Mutex::default(),
        })
    }

    /// Runs `future` with this policy in force.
    pub fn scope<F: Future>(self: &Arc<Self>, future: F) -> impl Future<Output = F::Output> {
        POLICY.scope(self.clone(), future)
    }

    pub fn calls(&self) -> Vec<Call> {
        self.journal.lock().map(|j| j.clone()).unwrap_or_default()
    }

    /// What `Record` kept, in the shape `Mock` reads: `{ node id: [fixture, ...] }`.
    pub fn cassette(&self) -> Value {
        json!({ "version": 1, "nodes": self.recorded.lock().map(|r| r.clone()).unwrap_or_default() })
    }

    fn next_fixture(&self, node: &GraphNode) -> Option<Value> {
        let key = [node.id.as_str(), node.data.title.as_str()]
            .into_iter()
            .find(|k| self.mocks.contains_key(*k))?;
        let list = &self.mocks[key];
        let mut used = self.used.lock().ok()?;
        let count = used.entry(key.to_string()).or_default();
        let fixture = list
            .get((*count).min(list.len().saturating_sub(1)))
            .cloned();
        *count += 1;
        fixture
    }
}

/// The cassette file's fixtures, ready for [`EffectPolicy::new`].
pub fn mocks_from_cassette(cassette: &Value) -> Result<Map<String, Value>, String> {
    cassette
        .get("nodes")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| "A cassette needs a \"nodes\" object".to_string())
}

/// Local knowledge search reads files and runs normally; searching the company's service does not.
fn is_effect(node: &GraphNode) -> bool {
    node.data.kind.has_effects()
        || super::document_nodes::renders_pages(node)
        || (node.data.kind == NodeKind::KnowledgeRag
            && node.data.config.get("mode").and_then(Value::as_str) == Some("external"))
}

fn current() -> Option<Arc<EffectPolicy>> {
    POLICY.try_with(Arc::clone).ok()
}

/// True while the run is a test or a rehearsal, when nothing may be left behind.
pub(crate) fn rehearsing() -> bool {
    current().is_some_and(|policy| policy.mode != Mode::Record)
}

/// Steps that keep files of their own: the search index and the research notebook. A rehearsal
/// holds them back; a test runs them, in its throw-away workspace.
fn keeps_files(node: &GraphNode) -> bool {
    matches!(
        node.data.kind,
        NodeKind::KnowledgeRag | NodeKind::ResearchState
    )
}

fn default_port(kind: &NodeKind, fixture: &Value) -> String {
    let flag = |key: &str| fixture.get(key).and_then(Value::as_bool);
    match kind {
        NodeKind::HumanGate => {
            if flag("approved").unwrap_or(true) {
                "approved"
            } else {
                "rejected"
            }
        }
        NodeKind::LlmJudge | NodeKind::Verifier => {
            if flag("passed").unwrap_or(true) {
                "pass"
            } else {
                "fail"
            }
        }
        NodeKind::LlmDispatcher => {
            return fixture
                .get("route")
                .and_then(Value::as_str)
                .unwrap_or("fallback")
                .to_string()
        }
        NodeKind::Email
        | NodeKind::Database
        | NodeKind::HttpRequest
        | NodeKind::Kernel
        | NodeKind::KnowledgeIngest
        | NodeKind::Custom => "ok",
        _ => "exec",
    }
    .to_string()
}

fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

const SUMMARY_KEYS: &[&str] = &[
    "url",
    "method",
    "bodyTemplate",
    "to",
    "subject",
    "query",
    "sql",
    "command",
    "path",
    "message",
    "prompt",
    "template",
    "channel",
    // What decides whether a step reads, writes or undoes.
    "mode",
    "action",
    "operation",
    // The same things under the names some nodes give them.
    "messageTemplate",
    "commandTemplate",
    "filePath",
];

fn summarise(node: &GraphNode, ctx: &ExecutionContext) -> Map<String, Value> {
    SUMMARY_KEYS
        .iter()
        .filter_map(|key| {
            let value = node.data.config.get(*key)?.as_str()?;
            let rendered: String = ctx.render_template(value).chars().take(300).collect();
            (!rendered.trim().is_empty()).then(|| (key.to_string(), Value::String(rendered)))
        })
        .collect()
}

/// Gives the node its fixture's result. Returns the port to leave by.
fn apply(node: &GraphNode, ctx: &mut ExecutionContext, fixture: &Value) -> String {
    let kind = &node.data.kind;
    let output = text(fixture.get("output"));
    let port = fixture
        .get("port")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| default_port(kind, fixture));
    ctx.node_outputs.insert(node.id.clone(), output.clone());
    ctx.node_outputs
        .insert(node.data.title.clone(), output.clone());
    match kind {
        NodeKind::Agent => ctx.last.agent_output = output,
        NodeKind::Shell | NodeKind::Kernel => {
            ctx.last.stdout = output;
            ctx.last.stderr = text(fixture.get("stderr"));
            ctx.last.exit_code = Some(
                fixture
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as i32,
            );
        }
        NodeKind::Verifier => {
            // The same shape the real node leaves, so a Select after it sees a verdict.
            ctx.last.verdict = json!({
                "verdict": port,
                "score": fixture.get("score").and_then(Value::as_f64),
                "diagnostics": [],
                "violations": [],
                "runs": 0
            })
            .to_string();
            ctx.last.custom_output = if output.is_empty() {
                ctx.last.verdict.clone()
            } else {
                output
            };
        }
        NodeKind::Custom | NodeKind::KnowledgeIngest => ctx.last.custom_output = output,
        NodeKind::HttpRequest => {
            ctx.last.http.response = output;
            ctx.last.http.status =
                Some(fixture.get("status").and_then(Value::as_u64).unwrap_or(200) as u16);
        }
        NodeKind::Database => {
            ctx.last.db.row_count = fixture
                .get("rows")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .or_else(|| {
                    serde_json::from_str::<Value>(&output)
                        .ok()
                        .and_then(|v| v.as_array().map(Vec::len))
                })
                .unwrap_or(0);
            ctx.last.db.result = output;
        }
        NodeKind::Email => ctx.last.email.output = output,
        NodeKind::LlmJudge => ctx.last.judge_reason = output,
        NodeKind::KnowledgeRag => ctx.last.rag_context = output,
        NodeKind::LlmDispatcher => {
            ctx.last.dispatch.route = port.clone();
            ctx.last.dispatch.reason = output;
        }
        NodeKind::HumanGate => {
            ctx.last.gate.outcome = if port == "approved" {
                "approved"
            } else {
                "rejected"
            }
            .to_string();
            ctx.last.gate.feedback = text(fixture.get("feedback"));
            ctx.last.gate.decided_by = "mock".to_string();
            ctx.last.gate.channel = "mock".to_string();
            ctx.last.gate.data = text(fixture.get("data"));
        }
        _ => {}
    }
    port
}

/// Called before a node runs. `None` means the node runs normally.
pub fn before(node: &GraphNode, ctx: &mut ExecutionContext) -> Option<Intercept> {
    let policy = current()?;
    let kind = &node.data.kind;
    let held = is_effect(node) || (policy.mode == Mode::DryRun && keeps_files(node));
    if policy.mode == Mode::Record || !held {
        return None;
    }
    let fixture = policy.next_fixture(node);
    if fixture.is_none() && policy.mode == Mode::Mock {
        return Some(Intercept::Fail(format!(
            "No mock for node '{}' ({kind}). A test never runs it for real: give it a fixture under \"mocks\" or in the cassette.",
            node.data.title
        )));
    }
    let from_fixture = fixture.is_some();
    let summary = summarise(node, ctx);
    let port = apply(node, ctx, &fixture.unwrap_or_else(|| json!({})));
    if let Ok(mut journal) = policy.journal.lock() {
        journal.push(Call {
            node_id: node.id.clone(),
            title: node.data.title.clone(),
            kind: kind.clone(),
            summary,
            port: port.clone(),
            from_fixture,
        });
    }
    Some(Intercept::Port(port))
}

/// Called after a node ran live, to keep its result when recording.
pub fn after(node: &GraphNode, ctx: &ExecutionContext, port: Option<&str>) {
    let Some(policy) = current() else { return };
    let kind = &node.data.kind;
    let Some(port) = port.filter(|_| policy.mode == Mode::Record && is_effect(node)) else {
        return;
    };
    let mut fixture = json!({ "output": ctx.node_outputs.get(&node.id).cloned().unwrap_or_default(), "port": port });
    match kind {
        NodeKind::Shell => {
            fixture["exit_code"] = json!(ctx.last.exit_code.unwrap_or(0));
            fixture["stderr"] = json!(ctx.last.stderr);
        }
        NodeKind::HttpRequest => fixture["status"] = json!(ctx.last.http.status.unwrap_or(0)),
        NodeKind::HumanGate => {
            fixture["feedback"] = json!(ctx.last.gate.feedback);
        }
        _ => {}
    }
    let mut recorded = match policy.recorded.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    recorded.entry(node.id.clone()).or_default().push(fixture);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::types::GraphNodeData;

    fn node(id: &str, kind: &str, config: Value) -> GraphNode {
        GraphNode {
            id: id.into(),
            data: GraphNodeData {
                kind: kind.into(),
                title: format!("T-{id}"),
                config: serde_json::from_value(config).unwrap(),
            },
        }
    }

    #[test]
    fn a_step_that_is_only_rehearsed_leaves_by_a_port_it_really_has() {
        for kind in NodeKind::ALL.iter().filter(|kind| kind.has_effects()) {
            let port = default_port(kind, &json!({}));
            assert!(
                crate::engine::workflow_contract::ports(kind.as_str(), "outputs")
                    .contains(&port.as_str()),
                "{kind} has no port '{port}'"
            );
        }
    }

    #[tokio::test]
    async fn research_nodes_that_run_commands_or_fetch_pages_are_never_run_for_real() {
        let policy = EffectPolicy::new(Mode::DryRun, &Map::new());
        policy
            .scope(async {
                let mut ctx = ExecutionContext::default();
                for (kind, port) in [
                    ("verifier", "pass"),
                    ("kernel", "ok"),
                    ("knowledge_ingest", "ok"),
                ] {
                    let n = node(kind, kind, json!({"command": "echo real"}));
                    assert!(
                        matches!(before(&n, &mut ctx), Some(Intercept::Port(p)) if p == port),
                        "{kind} must be answered by the policy"
                    );
                }
            })
            .await;
    }

    #[tokio::test]
    async fn mock_mode_answers_from_fixtures_in_order_and_refuses_what_it_has_no_fixture_for() {
        let mocks = json!({
            "web": [{"output": "{\"id\":1}", "status": 201}, {"port": "error", "status": 500}],
            "T-sh": {"output": "built", "exit_code": 2},
            "ask": {"approved": false, "feedback": "no"}
        });
        let policy = EffectPolicy::new(Mode::Mock, mocks.as_object().unwrap());
        policy
            .scope(async {
                let mut ctx = ExecutionContext::default();
                let web = node(
                    "web",
                    "http_request",
                    json!({"url": "https://x/{{prompt}}"}),
                );
                ctx.initial_prompt = "items".into();
                assert!(matches!(before(&web, &mut ctx), Some(Intercept::Port(p)) if p == "ok"));
                assert_eq!(
                    (ctx.last.http.response.as_str(), ctx.last.http.status),
                    ("{\"id\":1}", Some(201))
                );
                assert!(matches!(before(&web, &mut ctx), Some(Intercept::Port(p)) if p == "error"));
                assert!(
                    matches!(before(&web, &mut ctx), Some(Intercept::Port(p)) if p == "error"),
                    "the last fixture repeats"
                );
                let sh = node("sh", "shell", json!({"command": "make"}));
                assert!(matches!(before(&sh, &mut ctx), Some(Intercept::Port(p)) if p == "exec"));
                assert_eq!(
                    (ctx.last.stdout.as_str(), ctx.last.exit_code),
                    ("built", Some(2)),
                    "found by title too"
                );
                let ask = node("ask", "human_gate", json!({}));
                assert!(
                    matches!(before(&ask, &mut ctx), Some(Intercept::Port(p)) if p == "rejected")
                );
                assert_eq!(
                    (
                        ctx.last.gate.outcome.as_str(),
                        ctx.last.gate.feedback.as_str()
                    ),
                    ("rejected", "no")
                );
                let unmocked = node("db", "database", json!({"query": "DELETE FROM t"}));
                let Some(Intercept::Fail(why)) = before(&unmocked, &mut ctx) else {
                    panic!("must refuse")
                };
                assert!(
                    why.contains("T-db") && why.contains("never runs it for real"),
                    "{why}"
                );
                assert!(
                    before(&node("c", "condition", json!({})), &mut ctx).is_none(),
                    "pure nodes run normally"
                );
            })
            .await;
        let calls = policy.calls();
        assert_eq!(calls.len(), 5);
        assert_eq!(calls[0].summary["url"], json!("https://x/items"));
        assert!(calls.iter().all(|c| c.from_fixture));
    }

    #[tokio::test]
    async fn dry_run_answers_everything_with_neutral_results_and_journals_it() {
        let policy = EffectPolicy::new(Mode::DryRun, &Map::new());
        policy.scope(async {
            let mut ctx = ExecutionContext::default();
            for (id, kind, port) in [("a", "agent", "exec"), ("m", "email", "ok"), ("n", "notify", "exec"), ("j", "llm_judge", "pass"), ("g", "human_gate", "approved"), ("d", "llm_dispatcher", "fallback")] {
                assert!(matches!(before(&node(id, kind, json!({"to": "x@y.z"})), &mut ctx), Some(Intercept::Port(p)) if p == port), "{kind}");
            }
        }).await;
        let calls = policy.calls();
        assert_eq!(calls.len(), 6);
        assert!(calls.iter().all(|c| !c.from_fixture));
        assert_eq!(calls[1].summary["to"], json!("x@y.z"));
    }

    #[tokio::test]
    async fn recording_keeps_live_results_in_the_shape_mock_mode_replays() {
        let recorder = EffectPolicy::new(Mode::Record, &Map::new());
        recorder
            .scope(async {
                let mut ctx = ExecutionContext::default();
                let agent = node("ag", "agent", json!({}));
                assert!(before(&agent, &mut ctx).is_none(), "recording runs live");
                ctx.node_outputs.insert("ag".into(), "the answer".into());
                after(&agent, &ctx, Some("exec"));
                after(&node("c", "condition", json!({})), &ctx, Some("true"));
                after(&agent, &ctx, None);
            })
            .await;
        let cassette = recorder.cassette();
        assert_eq!(
            cassette["nodes"]["ag"],
            json!([{"output": "the answer", "port": "exec"}])
        );
        assert!(cassette["nodes"].get("c").is_none());
        let replay = EffectPolicy::new(Mode::Mock, &mocks_from_cassette(&cassette).unwrap());
        replay
            .scope(async {
                let mut ctx = ExecutionContext::default();
                assert!(matches!(
                    before(&node("ag", "agent", json!({})), &mut ctx),
                    Some(Intercept::Port(_))
                ));
                assert_eq!(ctx.last.agent_output, "the answer");
            })
            .await;
        assert!(mocks_from_cassette(&json!({})).is_err());
    }

    #[tokio::test]
    async fn policy_covers_nested_awaits_and_parallel_branches() {
        let policy = EffectPolicy::new(
            Mode::Mock,
            json!({
                "nested": {"output": "nested fixture"},
                "parallel": {"output": "parallel fixture"}
            })
            .as_object()
            .unwrap(),
        );
        let results = policy
            .scope(async {
                tokio::join!(
                    async {
                        tokio::task::yield_now().await;
                        let node = node("nested", "memory_file", json!({"path":"nested.txt"}));
                        let mut ctx = ExecutionContext::default();
                        let result = before(&node, &mut ctx);
                        (result, ctx.last.custom_output)
                    },
                    async {
                        tokio::task::yield_now().await;
                        let node = node("parallel", "email", json!({"to":"nobody@example.test"}));
                        let mut ctx = ExecutionContext::default();
                        let result = before(&node, &mut ctx);
                        (result, ctx.last.custom_output)
                    }
                )
            })
            .await;

        assert!(matches!(results.0 .0, Some(Intercept::Port(_))));
        assert!(matches!(results.1 .0, Some(Intercept::Port(_))));
        assert_eq!(policy.calls().len(), 2);
        assert!(policy.calls().iter().all(|call| call.from_fixture));
    }
}
