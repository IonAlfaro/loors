//! Agent turns of the web panel. A turn belongs to the server, not to the request that started
//! it: closing or reloading the panel does not stop it, and a panel that comes back receives what
//! it missed and goes on from there.

use super::rpc::{get_opt_str, get_str, parse_backend};
use super::HeadlessState;
use crate::agent_chat::{load_session_in, run_agent_turn_with_retry, sessions_dir, AgentSession};
use crate::engine::types::EngineEvent;
use crate::inference;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::watch;

/// How long `wait_agent_turn` holds a request before answering that the turn is still running,
/// below what proxies usually allow.
const WAIT_ANSWER: Duration = Duration::from_secs(25);

#[derive(Default)]
struct TurnLog {
    /// What the turn has sent so far, without what later events made useless.
    events: Vec<Value>,
    /// The number of the last event sent.
    seq: u64,
}

pub(super) struct LiveTurn {
    turn_id: Option<String>,
    started: Instant,
    log: Mutex<TurnLog>,
    /// How the turn ended, once it has.
    outcome: watch::Sender<Option<Result<(), String>>>,
}

pub(super) type LiveTurns = Mutex<HashMap<String, Arc<LiveTurn>>>;

impl LiveTurn {
    fn running(&self) -> bool {
        self.outcome.borrow().is_none()
    }

    fn finish(&self, outcome: Result<(), String>) {
        self.outcome.send_replace(Some(outcome));
        if let Ok(mut log) = self.log.lock() {
            log.events = Vec::new();
        }
    }

    /// Numbers an event, keeps it and hands it to `send`, in the same order for everybody.
    fn record(&self, mut event: Value, send: impl FnOnce(Value)) {
        let Ok(mut log) = self.log.lock() else {
            return;
        };
        log.seq += 1;
        event["turn_id"] = json!(self.turn_id);
        event["seq"] = json!(log.seq);
        log.keep(&event);
        send(event);
    }
}

impl TurnLog {
    fn keep(&mut self, event: &Value) {
        match event["type"].as_str().unwrap_or_default() {
            "token" => {
                if let Some(last) = self.events.last_mut().filter(|last| {
                    ["type", "message_id", "is_thinking"]
                        .iter()
                        .all(|key| last[*key] == event[*key])
                }) {
                    if let (Value::String(text), Some(more)) =
                        (&mut last["token"], event["token"].as_str())
                    {
                        text.push_str(more);
                        return;
                    }
                }
            }
            // Asked again to the turn itself, which knows whether it was answered.
            "permission_requested" | "question_requested" => return,
            // Only the last one counts.
            "tool_output" | "prompt_progress" | "harness_progress" | "context_usage"
            | "todo_updated" | "artifact_updated" => self
                .events
                .retain(|e| e["type"] != event["type"] || e["call_id"] != event["call_id"]),
            "worker_updated" => self.events.retain(|e| {
                e["type"] != event["type"] || e["worker"]["id"] != event["worker"]["id"]
            }),
            "tool_finished" => {
                let call = event["call"]["id"].clone();
                self.events
                    .retain(|e| e["type"] != "tool_output" || e["call_id"] != call);
            }
            _ => {}
        }
        self.events.push(event.clone());
    }

    /// Whether a message of the conversation is written again by the events kept.
    fn writes(&self, message_id: &str) -> bool {
        self.events
            .iter()
            .any(|e| e["message_id"] == message_id || e["message"]["id"] == message_id)
    }
}

fn find(state: &HeadlessState, session_id: &str) -> Option<Arc<LiveTurn>> {
    state.live_turns.lock().ok()?.get(session_id).cloned()
}

/// Runs a turn in a task of its own and waits for it. If the client goes away only the waiting
/// ends.
pub(super) async fn run(state: &Arc<HeadlessState>, args: &Value) -> Result<Value, String> {
    run_editor_agent_turn(state, args, Vec::new()).await
}

/// Runs a local editor turn with transient MCP configuration.
pub async fn run_editor_agent_turn(
    state: &Arc<HeadlessState>,
    args: &Value,
    servers: Vec<crate::mcp::McpServerConfig>,
) -> Result<Value, String> {
    let mut session: AgentSession =
        serde_json::from_value(args.get("session").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("Invalid session: {e}"))?;
    session.editor_mcp = servers;
    let live = Arc::new(LiveTurn {
        turn_id: get_opt_str(args, &["turnId", "turn_id"]),
        started: Instant::now(),
        log: Mutex::default(),
        outcome: watch::channel(None).0,
    });
    {
        let mut turns = state.live_turns.lock().map_err(|_| "Agent lock poisoned")?;
        if turns.get(&session.id).is_some_and(|turn| turn.running()) {
            return Err("This conversation already has an active turn.".into());
        }
        turns.insert(session.id.clone(), live.clone());
    }
    let (state, args) = (state.clone(), args.clone());
    let task = tokio::spawn({
        let live = live.clone();
        async move {
            let result = run_turn(&state, &args, session, &live).await;
            live.finish(result.as_ref().map(|_| ()).map_err(Clone::clone));
            result
        }
    });
    let updated = task.await.unwrap_or_else(|_| {
        let reason = "The turn stopped unexpectedly.".to_string();
        live.finish(Err(reason.clone()));
        Err(reason)
    })?;
    Ok(json!(updated))
}

async fn run_turn(
    state: &Arc<HeadlessState>,
    args: &Value,
    session: AgentSession,
    live: &Arc<LiveTurn>,
) -> Result<AgentSession, String> {
    let user_prompt = get_str(args, &["userPrompt", "user_prompt"]);
    let backend = parse_backend(args);
    let override_ctx = args
        .get("overrideCtx")
        .or_else(|| args.get("override_ctx"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let attachments: Vec<String> = args
        .get("attachments")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let retry_message_id = get_opt_str(args, &["retryMessageId", "retry_message_id"]);
    let locale_es = get_str(args, &["locale"]) == "es";

    let is_cloud = inference::cloud::is_cloud_model(&session.model_path);
    let override_ctx = match args.get("slotContext").and_then(Value::as_u64) {
        Some(tokens) if !is_cloud => {
            let profile = inference::load_model_profile(&session.model_path);
            Some(
                u32::try_from(tokens)
                    .ok()
                    .and_then(|tokens| tokens.checked_mul(profile.agent_parallelism.max(1)))
                    .ok_or("Requested context is too large for the shared agent runtime")?,
            )
        }
        _ => override_ctx,
    };
    let binary_path = if is_cloud {
        let model_short = inference::cloud::parse_cloud_model(&session.model_path)
            .map(|(p, m)| format!("{p}/{m}"))
            .unwrap_or_else(|| session.model_path.clone());
        state.emit_event(
            "loors://engine-event",
            EngineEvent::ModelState {
                loaded: true,
                model_name: Some(model_short),
                context_size: Some(128_000),
                cloud: true,
            },
        );
        String::new()
    } else {
        let rt = crate::runtime::find_installed_binary(backend)
            .ok_or_else(|| "No llama.cpp runtime installed.".to_string())?;
        rt.binary_path
    };

    let (st, live) = (state.clone(), live.clone());
    run_agent_turn_with_retry(
        &state.engine.llama,
        binary_path,
        &state.agent,
        session,
        user_prompt,
        override_ctx,
        attachments,
        retry_message_id,
        locale_es,
        move |ev| {
            if let Ok(event) = serde_json::to_value(ev) {
                live.record(event, |event| {
                    st.emit_event("loors://agent-chat-event", event)
                });
            }
        },
    )
    .await
}

/// The conversations with a turn running, for a panel that has just connected.
pub(super) fn list(state: &HeadlessState) -> Result<Value, String> {
    let turns = state.live_turns.lock().map_err(|_| "Agent lock poisoned")?;
    let running = turns.iter().filter(|(_, turn)| turn.running());
    Ok(running
        .map(|(id, turn)| json!({ "sessionId": id, "turnId": turn.turn_id }))
        .collect())
}

/// All a panel needs to show a running turn and follow it: the conversation as it was before the
/// turn wrote in it, what the turn has sent and what it is waiting for. `null` once it has ended.
pub(super) fn attach(state: &HeadlessState, session_id: &str) -> Result<Value, String> {
    let Some(live) = find(state, session_id).filter(|turn| turn.running()) else {
        return Ok(Value::Null);
    };
    // Read before the events: whatever the turn has saved by now is among them.
    let mut session = load_session_in(&sessions_dir(), session_id)?;
    let (events, seq) = {
        let log = live.log.lock().map_err(|_| "Agent lock poisoned")?;
        session.messages.retain(|message| !log.writes(&message.id));
        (log.events.clone(), log.seq)
    };
    Ok(json!({
        "turnId": live.turn_id,
        "session": session,
        "events": events,
        "seq": seq,
        "request": state.agent.pending_request(session_id),
        "elapsedMs": live.started.elapsed().as_millis() as u64,
    }))
}

/// Waits for a turn to end: `{running: true}` when it is taking long (ask again), its conversation
/// or its error when it has ended, `null` when the server does not know that turn.
pub(super) async fn wait(
    state: &HeadlessState,
    session_id: &str,
    turn_id: &str,
) -> Result<Value, String> {
    let Some(live) =
        find(state, session_id).filter(|turn| turn.turn_id.as_deref() == Some(turn_id))
    else {
        return Ok(Value::Null);
    };
    let mut ended = live.outcome.subscribe();
    let outcome = match tokio::time::timeout(WAIT_ANSWER, ended.wait_for(Option::is_some)).await {
        Ok(Ok(outcome)) => outcome.clone(),
        _ => None,
    };
    Ok(match outcome {
        None => json!({ "running": true }),
        Some(Err(error)) => json!({ "error": error }),
        Some(Ok(())) => json!({ "session": load_session_in(&sessions_dir(), session_id)? }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn live(turn_id: &str) -> Arc<LiveTurn> {
        Arc::new(LiveTurn {
            turn_id: Some(turn_id.into()),
            started: Instant::now(),
            log: Mutex::default(),
            outcome: watch::channel(None).0,
        })
    }

    fn token(message: &str, text: &str) -> Value {
        json!({"type": "token", "message_id": message, "is_thinking": false, "token": text})
    }

    #[test]
    fn the_events_kept_are_enough_to_show_the_turn_again() {
        let turn = live("t1");
        let mut sent = Vec::new();
        for event in [
            token("a", "Hel"),
            token("a", "lo"),
            json!({"type": "tool_started", "message_id": "a", "call": {"id": "c"}}),
            json!({"type": "tool_output", "call_id": "c", "tail": "1"}),
            json!({"type": "tool_output", "call_id": "c", "tail": "2"}),
            json!({"type": "permission_requested", "call_id": "d"}),
            json!({"type": "context_usage", "used_tokens": 1}),
            json!({"type": "context_usage", "used_tokens": 2}),
            json!({"type": "tool_finished", "message_id": "a", "call": {"id": "c"}}),
            token("a", "!"),
            json!({"type": "user_message_injected", "message": {"id": "u"}}),
        ] {
            turn.record(event, |event| sent.push(event));
        }
        assert_eq!(sent.len(), 11);
        assert_eq!(
            (&sent[10]["seq"], &sent[0]["turn_id"]),
            (&json!(11), &json!("t1"))
        );
        let log = turn.log.lock().unwrap();
        let kinds: Vec<_> = log
            .events
            .iter()
            .map(|e| e["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "token",
                "tool_started",
                "context_usage",
                "tool_finished",
                "token",
                "user_message_injected"
            ]
        );
        assert_eq!(log.events[0]["token"], "Hello");
        assert_eq!(log.events[2]["used_tokens"], 2);
        assert!(log.writes("a") && log.writes("u") && !log.writes("other"));
    }

    #[tokio::test]
    async fn a_turn_is_followed_until_it_ends_and_its_error_is_kept() {
        let state = HeadlessState::new(None, None);
        let turn = live("t1");
        let turns = || state.live_turns.lock().unwrap();
        turns().insert("s1".into(), turn.clone());
        assert_eq!(
            list(&state).unwrap(),
            json!([{"sessionId": "s1", "turnId": "t1"}])
        );
        assert_eq!(wait(&state, "s1", "older").await.unwrap(), Value::Null);

        let waiting = tokio::spawn({
            let state = state.clone();
            async move { wait(&state, "s1", "t1").await }
        });
        tokio::task::yield_now().await;
        turn.finish(Err("no model".into()));
        assert_eq!(
            waiting.await.unwrap().unwrap(),
            json!({"error": "no model"})
        );
        // Also for who asks later.
        assert_eq!(
            wait(&state, "s1", "t1").await.unwrap(),
            json!({"error": "no model"})
        );
        assert_eq!(list(&state).unwrap(), json!([]));
        assert_eq!(attach(&state, "s1").unwrap(), Value::Null);
    }

    /// A model that says "Hello", waits for `go` and says " world".
    async fn slow_model(go: Arc<tokio::sync::Notify>) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let go = go.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 65536];
                    // Headers and body: the body is JSON and ends the request.
                    loop {
                        let n = socket.read(&mut buffer).await.unwrap_or(0);
                        request.extend_from_slice(&buffer[..n]);
                        let text = String::from_utf8_lossy(&request).to_lowercase();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            if n == 0 {
                                return;
                            }
                            continue;
                        };
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .and_then(|l| l.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if n == 0 || body.len() >= length {
                            break;
                        }
                    }
                    let chunk = |text: &str, finish: Value| {
                        let data = json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": finish}]});
                        format!("data: {data}\n\n")
                    };
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket
                        .write_all(chunk("Hello", Value::Null).as_bytes())
                        .await;
                    go.notified().await;
                    let rest = chunk(" world", json!("stop")) + "data: [DONE]\n\n";
                    let _ = socket.write_all(rest.as_bytes()).await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn a_turn_goes_on_when_the_panel_that_started_it_goes_away() {
        let _env = crate::connections::tests::authorization::ENV_LOCK
            .lock()
            .await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("LOORS_DATA_DIR", dir.path());
        let go = Arc::new(tokio::sync::Notify::new());
        let port = slow_model(go.clone()).await;
        let providers = json!([{
            "id": "ollama", "name": "Ollama", "kind": "openai_compat",
            "base_url": format!("http://127.0.0.1:{port}/v1"), "baseUrl": format!("http://127.0.0.1:{port}/v1"),
            "api_key": "", "apiKey": "", "models": ["m"], "enabled": true
        }]);
        std::fs::write(dir.path().join("providers.json"), providers.to_string()).unwrap();

        let state = HeadlessState::new(None, None);
        let id = "s-live-turn";
        let session = json!({
            "id": id, "title": "t", "workspace": "", "modelPath": "cloud::ollama::m",
            "permissionMode": "ask", "messages": [], "updatedAt": 0
        });
        let args = json!({"session": session, "userPrompt": "hi", "turnId": "t1"});
        let request = tokio::spawn({
            let state = state.clone();
            async move { run(&state, &args).await }
        });
        let attached = async {
            loop {
                if let Ok(turn) = attach(&state, id) {
                    let text = turn["events"].to_string();
                    if text.contains("Hello") {
                        return turn;
                    }
                }
                assert!(!request.is_finished(), "the turn ended early");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let turn = tokio::time::timeout(Duration::from_secs(20), attached)
            .await
            .expect("the turn starts");
        // What the turn writes comes in its events; the question is already in the conversation.
        let messages = turn["session"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"], "hi");

        request.abort();
        let _ = request.await;
        assert_eq!(list(&state).unwrap()[0]["turnId"], "t1");
        go.notify_waiters();
        go.notify_one();
        let ended = tokio::time::timeout(Duration::from_secs(20), wait(&state, id, "t1"))
            .await
            .unwrap()
            .unwrap();
        let last = ended["session"]["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        std::env::remove_var("LOORS_DATA_DIR");
        assert_eq!(last["content"], "Hello world", "{ended}");
    }
}
