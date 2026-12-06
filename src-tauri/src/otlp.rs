//! OpenTelemetry export of finished runs.
//!
//! When `LOORS_OTLP_ENDPOINT` is set, every run that finishes is turned into one trace and sent
//! to that collector as OTLP/HTTP JSON (`POST <endpoint>/v1/traces`). The trace is built from the
//! run history, so nothing is measured twice and nothing is added to the engine's hot path:
//!
//! - one `run <workflow>` span for the whole run,
//! - one `node <title>` span per node execution (child of the run),
//! - one `llm <model>` span per model call (child of the node that made it), carrying tokens and
//!   the estimated cost. Model calls are recorded as instants: only their time is known.
//!
//! The JSON is written by hand on purpose: the `opentelemetry` crates add a lot of build time
//! and binary size for what is a small, stable wire format.
//!
//! Environment:
//! - `LOORS_OTLP_ENDPOINT`: collector base URL, e.g. `http://otel-collector:4318`.
//! - `LOORS_OTLP_HEADERS`: extra request headers, `Name=value,Name2=value2` (for example a token).
//! - `LOORS_OTLP_SERVICE_NAME`: `service.name` of the trace (default `loors`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Where and how traces are sent.
#[derive(Debug, Clone, PartialEq)]
pub struct OtlpConfig {
    /// Full URL of the traces endpoint.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub service_name: String,
}

impl OtlpConfig {
    pub fn from_env() -> Option<Self> {
        let endpoint = std::env::var("LOORS_OTLP_ENDPOINT").ok()?;
        Self::parse(
            &endpoint,
            &std::env::var("LOORS_OTLP_HEADERS").unwrap_or_default(),
            &std::env::var("LOORS_OTLP_SERVICE_NAME").unwrap_or_default(),
        )
    }

    pub fn parse(endpoint: &str, headers: &str, service_name: &str) -> Option<Self> {
        let endpoint = endpoint.trim().trim_end_matches('/');
        if endpoint.is_empty()
            || !(endpoint.starts_with("http://") || endpoint.starts_with("https://"))
        {
            return None;
        }
        let url = if endpoint.ends_with("/v1/traces") {
            endpoint.to_string()
        } else {
            format!("{endpoint}/v1/traces")
        };
        let headers = headers
            .split(',')
            .filter_map(|pair| {
                let (name, value) = pair.split_once('=')?;
                let (name, value) = (name.trim(), value.trim());
                (!name.is_empty()).then(|| (name.to_string(), value.to_string()))
            })
            .collect();
        let service_name = match service_name.trim() {
            "" => "loors".to_string(),
            name => name.to_string(),
        };
        Some(Self {
            url,
            headers,
            service_name,
        })
    }
}

/// One model call of a run.
#[derive(Debug, Clone)]
pub struct LlmCall {
    pub node_id: String,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cost_microusd: u64,
    pub ts_ms: u64,
}

/// Everything the history knows about one run that a trace needs.
#[derive(Debug, Clone, Default)]
pub struct TraceInput {
    pub run_id: String,
    pub workflow: String,
    pub status: String,
    pub started_ms: u64,
    pub finished_ms: Option<u64>,
    pub summary: String,
    pub resume_attempts: u32,
    pub total_iterations: u32,
    /// Stored events in order: `{ tsMs, kind, nodeId, event }`.
    pub events: Vec<Value>,
    pub llm_calls: Vec<LlmCall>,
    /// Node id → (title, kind), from the graph the run started with.
    pub nodes: HashMap<String, (String, String)>,
}

fn hex_id(seed: &str, bytes: usize) -> String {
    hex::encode(&Sha256::digest(seed.as_bytes())[..bytes])
}

fn nanos(ms: u64) -> String {
    (ms as u128 * 1_000_000).to_string()
}

fn text(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

fn int(key: &str, value: u64) -> Value {
    // OTLP/JSON carries 64-bit integers as strings.
    json!({ "key": key, "value": { "intValue": value.to_string() } })
}

struct Span {
    id: String,
    parent: Option<String>,
    name: String,
    start_ms: u64,
    end_ms: u64,
    attributes: Vec<Value>,
    /// 0 unset, 1 ok, 2 error.
    status: u8,
    message: String,
}

impl Span {
    fn to_json(&self, trace_id: &str) -> Value {
        let mut span = json!({
            "traceId": trace_id,
            "spanId": self.id,
            "name": self.name,
            "kind": 1,
            "startTimeUnixNano": nanos(self.start_ms),
            "endTimeUnixNano": nanos(self.end_ms.max(self.start_ms)),
            "attributes": self.attributes,
            "status": { "code": self.status, "message": self.message },
        });
        if let Some(parent) = &self.parent {
            span["parentSpanId"] = json!(parent);
        }
        span
    }
}

/// Builds the `ExportTraceServiceRequest` JSON for one run.
pub fn build_trace(input: &TraceInput, service_name: &str) -> Value {
    let trace_id = hex_id(&input.run_id, 16);
    let run_span_id = hex_id(&format!("{}|run", input.run_id), 8);
    let last_event_ms = input
        .events
        .iter()
        .filter_map(|e| e["tsMs"].as_u64())
        .max()
        .unwrap_or(input.started_ms);
    let run_end = input
        .finished_ms
        .unwrap_or(last_event_ms)
        .max(input.started_ms);

    let mut spans: Vec<Span> = Vec::new();
    spans.push(Span {
        id: run_span_id.clone(),
        parent: None,
        name: format!("run {}", input.workflow),
        start_ms: input.started_ms,
        end_ms: run_end,
        attributes: vec![
            text("loors.run_id", &input.run_id),
            text("loors.workflow", &input.workflow),
            text("loors.status", &input.status),
            int("loors.iterations", input.total_iterations as u64),
            int("loors.resume_attempts", input.resume_attempts as u64),
        ],
        status: match input.status.as_str() {
            "completed" => 1,
            "failed" | "exhausted" | "interrupted" => 2,
            _ => 0,
        },
        message: if input.status == "completed" {
            String::new()
        } else {
            input.summary.clone()
        },
    });

    // Node executions: from the `running` status event to the `success` or `error` one.
    struct Open {
        start_ms: u64,
        iteration: u64,
    }
    let mut open: HashMap<String, Open> = HashMap::new();
    let mut node_spans: Vec<(String, usize)> = Vec::new();
    let close = |spans: &mut Vec<Span>,
                 node_spans: &mut Vec<(String, usize)>,
                 node_id: &str,
                 opened: Open,
                 end_ms: u64,
                 status: u8,
                 message: String| {
        let (title, kind) = input
            .nodes
            .get(node_id)
            .cloned()
            .unwrap_or_else(|| (node_id.to_string(), String::new()));
        spans.push(Span {
            id: hex_id(
                &format!(
                    "{}|node|{node_id}|{}|{}",
                    input.run_id, opened.iteration, opened.start_ms
                ),
                8,
            ),
            parent: Some(run_span_id.clone()),
            name: format!("node {title}"),
            start_ms: opened.start_ms,
            end_ms,
            attributes: vec![
                text("loors.node_id", node_id),
                text("loors.node_kind", &kind),
                int("loors.iteration", opened.iteration),
            ],
            status,
            message,
        });
        node_spans.push((node_id.to_string(), spans.len() - 1));
    };
    for event in &input.events {
        if event["kind"] != "node_status" {
            continue;
        }
        let ts = event["tsMs"].as_u64().unwrap_or(input.started_ms);
        let node_id = event["nodeId"]
            .as_str()
            .or_else(|| event["event"]["node_id"].as_str())
            .unwrap_or("")
            .to_string();
        let iteration = event["event"]["iteration"].as_u64().unwrap_or(0);
        match event["event"]["status"].as_str().unwrap_or("") {
            "running" => {
                if let Some(previous) = open.insert(
                    node_id.clone(),
                    Open {
                        start_ms: ts,
                        iteration,
                    },
                ) {
                    close(
                        &mut spans,
                        &mut node_spans,
                        &node_id,
                        previous,
                        ts,
                        0,
                        String::new(),
                    );
                }
            }
            outcome @ ("success" | "error") => {
                if let Some(opened) = open.remove(&node_id) {
                    let message = event["event"]["message"].as_str().unwrap_or("").to_string();
                    let (status, message) = if outcome == "success" {
                        (1, String::new())
                    } else {
                        (2, message)
                    };
                    close(
                        &mut spans,
                        &mut node_spans,
                        &node_id,
                        opened,
                        ts,
                        status,
                        message,
                    );
                }
            }
            _ => {}
        }
    }
    for (node_id, opened) in open {
        close(
            &mut spans,
            &mut node_spans,
            &node_id,
            opened,
            run_end,
            0,
            String::new(),
        );
    }

    // Model calls hang off the node that made them (the latest one that had started by then).
    for (n, call) in input.llm_calls.iter().enumerate() {
        let parent = node_spans
            .iter()
            .filter(|(node, index)| *node == call.node_id && spans[*index].start_ms <= call.ts_ms)
            .max_by_key(|(_, index)| spans[*index].start_ms)
            .map(|(_, index)| spans[*index].id.clone())
            .unwrap_or_else(|| run_span_id.clone());
        spans.push(Span {
            id: hex_id(&format!("{}|llm|{n}|{}", input.run_id, call.ts_ms), 8),
            parent: Some(parent),
            name: format!("llm {}", call.model),
            start_ms: call.ts_ms,
            end_ms: call.ts_ms,
            attributes: vec![
                text("gen_ai.request.model", &call.model),
                int("gen_ai.usage.input_tokens", call.prompt_tokens),
                int("gen_ai.usage.output_tokens", call.completion_tokens),
                int("loors.cost_microusd", call.cost_microusd),
                text("loors.node_id", &call.node_id),
            ],
            status: 0,
            message: String::new(),
        });
    }

    let rendered: Vec<Value> = spans.iter().map(|s| s.to_json(&trace_id)).collect();
    json!({
        "resourceSpans": [{
            "resource": { "attributes": [text("service.name", service_name), text("service.version", env!("CARGO_PKG_VERSION"))] },
            "scopeSpans": [{ "scope": { "name": "loors", "version": env!("CARGO_PKG_VERSION") }, "spans": rendered }],
        }]
    })
}

/// Background sender: receives the id of every finished run, builds its trace from the history
/// database at `db_path` and posts it. Failures are retried a few times and then logged; they
/// never affect the run.
pub fn start_exporter(config: OtlpConfig, db_path: PathBuf) -> Option<SyncSender<String>> {
    let (tx, rx) = mpsc::sync_channel::<String>(256);
    std::thread::Builder::new()
        .name("loors-otlp".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            // The client's timers and connector need the runtime to be current.
            let _enter = runtime.enter();
            let Ok(client) = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
            else {
                return;
            };
            while let Ok(run_id) = rx.recv() {
                // The run's last events are committed just before this message is sent; give the
                // writer a moment in case the batch is still being finished.
                std::thread::sleep(Duration::from_millis(200));
                let input = match crate::runstore::load_trace_input(&db_path, &run_id) {
                    Ok(Some(input)) => input,
                    Ok(None) => continue,
                    Err(err) => {
                        eprintln!("[otlp] could not read run {run_id}: {err}");
                        continue;
                    }
                };
                let body = build_trace(&input, &config.service_name);
                let mut delay = Duration::from_secs(1);
                for attempt in 1..=3 {
                    let mut request = client.post(&config.url).json(&body);
                    for (name, value) in &config.headers {
                        request = request.header(name.as_str(), value.as_str());
                    }
                    match runtime.block_on(request.send()) {
                        Ok(response) if response.status().is_success() => break,
                        Ok(response) if attempt == 3 || response.status().is_client_error() => {
                            eprintln!(
                                "[otlp] collector rejected the trace of run {run_id}: HTTP {}",
                                response.status()
                            );
                            break;
                        }
                        Err(err) if attempt == 3 => {
                            eprintln!(
                                "[otlp] could not send the trace of run {run_id}: {}",
                                err.without_url()
                            );
                            break;
                        }
                        _ => {
                            std::thread::sleep(delay);
                            delay *= 4;
                        }
                    }
                }
            }
        })
        .ok()?;
    Some(tx)
}

/// Queues a run for export without ever blocking the caller.
pub fn notify_finished(tx: &SyncSender<String>, run_id: &str) {
    if let Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) =
        tx.try_send(run_id.to_string())
    {
        eprintln!("[otlp] export queue is full; the trace of run {run_id} was skipped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node_event(
        ts: u64,
        node: &str,
        status: &str,
        iteration: u64,
        message: Option<&str>,
    ) -> Value {
        json!({ "tsMs": ts, "kind": "node_status", "nodeId": node, "event": { "type": "node_status", "node_id": node, "status": status, "iteration": iteration, "message": message } })
    }

    fn sample() -> TraceInput {
        TraceInput {
            run_id: "run-1".into(),
            workflow: "invoices".into(),
            status: "failed".into(),
            started_ms: 1_000,
            finished_ms: Some(9_000),
            summary: "boom".into(),
            resume_attempts: 1,
            total_iterations: 2,
            events: vec![
                node_event(1_100, "a", "running", 1, None),
                node_event(2_000, "a", "success", 1, None),
                node_event(2_100, "b", "running", 1, None),
                node_event(8_000, "b", "error", 1, Some("http failed")),
            ],
            llm_calls: vec![
                LlmCall {
                    node_id: "a".into(),
                    model: "gpt-4o-mini".into(),
                    prompt_tokens: 100,
                    completion_tokens: 20,
                    cost_microusd: 30,
                    ts_ms: 1_500,
                },
                LlmCall {
                    node_id: "ghost".into(),
                    model: "x".into(),
                    prompt_tokens: 1,
                    completion_tokens: 1,
                    cost_microusd: 0,
                    ts_ms: 1_600,
                },
            ],
            nodes: HashMap::from([
                (
                    "a".to_string(),
                    ("Extract".to_string(), "agent".to_string()),
                ),
                (
                    "b".to_string(),
                    ("Send".to_string(), "http_request".to_string()),
                ),
            ]),
        }
    }

    fn spans(trace: &Value) -> Vec<Value> {
        trace["resourceSpans"][0]["scopeSpans"][0]["spans"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn attr<'a>(span: &'a Value, key: &str) -> Option<&'a Value> {
        span["attributes"]
            .as_array()?
            .iter()
            .find(|a| a["key"] == key)
            .map(|a| &a["value"])
    }

    #[test]
    fn a_run_becomes_one_trace_with_run_node_and_model_call_spans() {
        let trace = build_trace(&sample(), "loors-prod");
        assert_eq!(
            trace["resourceSpans"][0]["resource"]["attributes"][0]["value"]["stringValue"],
            json!("loors-prod")
        );
        let spans = spans(&trace);
        assert_eq!(spans.len(), 5);
        let trace_ids: std::collections::HashSet<_> = spans
            .iter()
            .map(|s| s["traceId"].as_str().unwrap())
            .collect();
        assert_eq!(trace_ids.len(), 1);
        assert_eq!(trace_ids.iter().next().unwrap().len(), 32);
        assert!(spans
            .iter()
            .all(|s| s["spanId"].as_str().unwrap().len() == 16));

        let run = &spans[0];
        assert_eq!(
            (
                run["name"].as_str(),
                run["status"]["code"].as_u64(),
                run.get("parentSpanId")
            ),
            (Some("run invoices"), Some(2), None)
        );
        assert_eq!(
            (
                run["startTimeUnixNano"].as_str(),
                run["endTimeUnixNano"].as_str()
            ),
            (Some("1000000000"), Some("9000000000"))
        );

        let a = spans.iter().find(|s| s["name"] == "node Extract").unwrap();
        let b = spans.iter().find(|s| s["name"] == "node Send").unwrap();
        assert_eq!(
            (a["status"]["code"].as_u64(), b["status"]["code"].as_u64()),
            (Some(1), Some(2))
        );
        assert_eq!(b["status"]["message"], json!("http failed"));
        assert_eq!(a["parentSpanId"], run["spanId"]);
        assert_eq!(
            attr(a, "loors.node_kind").unwrap()["stringValue"],
            json!("agent")
        );
    }

    #[test]
    fn a_model_call_is_a_child_of_its_node_with_tokens_and_cost() {
        let trace = build_trace(&sample(), "loors");
        let spans = spans(&trace);
        let node_a = spans.iter().find(|s| s["name"] == "node Extract").unwrap();
        let call = spans
            .iter()
            .find(|s| s["name"] == "llm gpt-4o-mini")
            .unwrap();
        assert_eq!(call["parentSpanId"], node_a["spanId"]);
        assert_eq!(
            attr(call, "gen_ai.usage.input_tokens").unwrap()["intValue"],
            json!("100")
        );
        assert_eq!(
            attr(call, "loors.cost_microusd").unwrap()["intValue"],
            json!("30")
        );
        // A call from a node that has no span falls back to the run span.
        let orphan = spans.iter().find(|s| s["name"] == "llm x").unwrap();
        assert_eq!(orphan["parentSpanId"], spans[0]["spanId"]);
    }

    #[test]
    fn a_node_that_never_finished_ends_with_the_run_and_ids_are_stable() {
        let mut input = sample();
        input.events.truncate(1);
        input.llm_calls.clear();
        let first = build_trace(&input, "loors");
        let second = build_trace(&input, "loors");
        assert_eq!(
            first, second,
            "the same run always yields the same ids, so a re-export replaces the trace"
        );
        let node = spans(&first)
            .into_iter()
            .find(|s| s["name"] == "node Extract")
            .unwrap();
        assert_eq!(node["endTimeUnixNano"], json!("9000000000"));
    }

    #[test]
    fn the_endpoint_and_headers_are_parsed_from_the_configuration() {
        let cfg = OtlpConfig::parse(
            "http://collector:4318/",
            "Authorization=Bearer abc, x-team = ops ,bad",
            " ",
        )
        .unwrap();
        assert_eq!(cfg.url, "http://collector:4318/v1/traces");
        assert_eq!(
            cfg.headers,
            [
                ("Authorization".to_string(), "Bearer abc".to_string()),
                ("x-team".to_string(), "ops".to_string())
            ]
        );
        assert_eq!(cfg.service_name, "loors");
        assert_eq!(
            OtlpConfig::parse("https://c/v1/traces", "", "svc")
                .unwrap()
                .url,
            "https://c/v1/traces"
        );
        assert!(OtlpConfig::parse("collector:4318", "", "").is_none());
        assert!(OtlpConfig::parse("  ", "", "").is_none());
    }

    #[test]
    fn a_finished_run_is_exported_to_the_collector_with_its_headers() {
        use crate::engine::types::{EngineEvent, NodeStatusKind, RunOutcomeKind};
        use std::io::{Read, Write};

        let dir = tempfile::tempdir().unwrap();
        let store = crate::runstore::RunStore::open(&dir.path().join("loors.db")).unwrap();
        store.record(&EngineEvent::RunStarted {
            run_id: "run-e".into(),
            workflow_name: "wf".into(),
        });
        store.record(&EngineEvent::NodeStatus {
            run_id: "run-e".into(),
            node_id: "n1".into(),
            status: NodeStatusKind::Running,
            iteration: 1,
            message: None,
        });
        store.record(&EngineEvent::NodeStatus {
            run_id: "run-e".into(),
            node_id: "n1".into(),
            status: NodeStatusKind::Success,
            iteration: 1,
            message: None,
        });
        store.record(&EngineEvent::RunFinished {
            run_id: "run-e".into(),
            outcome: RunOutcomeKind::Completed,
            total_iterations: 1,
            summary: "ok".into(),
        });
        store.flush();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = socket.read(&mut chunk).unwrap();
                data.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&data).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length: usize = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
            String::from_utf8_lossy(&data).to_string()
        });

        let config = OtlpConfig::parse(
            &format!("http://127.0.0.1:{port}"),
            "x-token=secret",
            "loors-test",
        )
        .unwrap();
        let tx = start_exporter(config, dir.path().join("loors.db")).unwrap();
        notify_finished(&tx, "run-e");
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /v1/traces"), "{request}");
        assert!(
            request.to_ascii_lowercase().contains("x-token: secret"),
            "{request}"
        );
        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        let names: Vec<_> = spans(&body)
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["run wf", "node n1"]);
    }
}
