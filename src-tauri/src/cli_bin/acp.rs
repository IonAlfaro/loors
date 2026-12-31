//! ACP v1 adapter for editor clients over newline-delimited JSON-RPC.
use loors_lib::headless::{
    dispatch_rpc, generate_random_token, run_editor_agent_turn, HeadlessState, McpServerConfig,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub(super) async fn command(args: &[String]) -> i32 {
    match args {
        [help] if matches!(help.as_str(), "-h" | "--help") => {
            println!("Usage: loors acp\nServe ACP v1 over stdio. Set LOORS_MODEL in the editor's environment.");
            return 0;
        }
        [] => {}
        _ => {
            eprintln!("Usage: loors acp");
            return 1;
        }
    }
    let (tx, mut input) = mpsc::channel(32);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let state = HeadlessState::new_local();
    let result = serve(&state, &mut input).await;
    state.shutdown_agent_runtime().await;
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ACP: {error}");
            1
        }
    }
}

type Input = mpsc::Receiver<io::Result<String>>;

fn send(value: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()
}

fn reply(request: &Value, result: Value) -> io::Result<()> {
    send(json!({"jsonrpc":"2.0", "id":request["id"], "result":result}))
}

fn error(request: &Value, code: i32, message: &str) -> io::Result<()> {
    send(json!({"jsonrpc":"2.0", "id":request["id"], "error":{"code":code,"message":message}}))
}

async fn read(input: &mut Input) -> io::Result<Option<Value>> {
    while let Some(line) = input.recv().await {
        match serde_json::from_str(&line?) {
            Ok(request) => return Ok(Some(request)),
            Err(_) => error(&Value::Null, -32700, "Invalid JSON")?,
        }
    }
    Ok(None)
}

async fn serve(state: &Arc<HeadlessState>, input: &mut Input) -> io::Result<()> {
    let mut initialized = false;
    let mut sessions = HashMap::new();
    while let Some(request) = read(input).await? {
        if request["jsonrpc"] != "2.0" || !request.is_object() {
            error(&request, -32600, "Invalid request")?;
            continue;
        }
        if request.get("id").is_none() {
            continue;
        }
        let params = &request["params"];
        match request["method"].as_str() {
            Some("initialize") if params["protocolVersion"].as_u64().is_some() => {
                initialized = true;
                reply(
                    &request,
                    json!({
                        "protocolVersion": 1,
                        "agentInfo": {"name":"loors","title":"Loors","version":env!("CARGO_PKG_VERSION")},
                        "agentCapabilities": {"loadSession":false},
                        "authMethods": []
                    }),
                )?;
            }
            Some("initialize") => error(&request, -32602, "Expected protocolVersion")?,
            _ if !initialized => error(&request, -32000, "Initialize the ACP connection first")?,
            Some("session/new") => {
                let Some(cwd) = params["cwd"]
                    .as_str()
                    .filter(|cwd| Path::new(cwd).is_absolute() && Path::new(cwd).is_dir())
                else {
                    error(&request, -32602, "Expected an absolute workspace directory")?;
                    continue;
                };
                let Some(servers) = editor_mcp_servers(&params["mcpServers"]) else {
                    error(
                        &request,
                        -32602,
                        "Expected stdio MCP servers with absolute executable paths",
                    )?;
                    continue;
                };
                let id = generate_random_token();
                let model = std::env::var("LOORS_MODEL").unwrap_or_default();
                sessions.insert(id.clone(), (json!({
                    "id":id,"workspace":cwd,"title":"ACP agent","modelPath":model,"permissionMode":"ask"
                }), servers));
                reply(&request, json!({"sessionId":id}))?;
            }
            Some("session/prompt") => {
                let Some((session, servers)) = params["sessionId"]
                    .as_str()
                    .and_then(|id| sessions.get_mut(id))
                else {
                    error(&request, -32602, "Unknown session")?;
                    continue;
                };
                let Some(prompt) = prompt_text(&params["prompt"]) else {
                    error(&request, -32602, "Expected text or resource links")?;
                    continue;
                };
                if session["modelPath"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
                {
                    error(
                        &request,
                        -32000,
                        "Set LOORS_MODEL in the editor's environment",
                    )?;
                    continue;
                }
                if !run_turn(state, input, &request, session, prompt, servers.clone()).await? {
                    break;
                }
            }
            _ => error(&request, -32601, "Method not found")?,
        }
    }
    Ok(())
}

fn editor_mcp_servers(value: &Value) -> Option<Vec<McpServerConfig>> {
    if value.is_null() {
        return Some(Vec::new());
    }
    value
        .as_array()?
        .iter()
        .map(|server| {
            if server.get("type").is_some_and(|kind| kind != "stdio") {
                return None;
            }
            let name = server["name"].as_str()?.trim();
            let command = server["command"].as_str()?;
            if name.is_empty() || !Path::new(command).is_absolute() {
                return None;
            }
            let args = serde_json::from_value(server["args"].clone()).ok()?;
            let env = server["env"]
                .as_array()?
                .iter()
                .map(|pair| {
                    Some((
                        pair["name"].as_str()?.to_owned(),
                        pair["value"].as_str()?.to_owned(),
                    ))
                })
                .collect::<Option<_>>()?;
            Some(McpServerConfig {
                name: name.to_owned(),
                command: command.to_owned(),
                args,
                env,
                ..Default::default()
            })
        })
        .collect()
}

fn prompt_text(content: &Value) -> Option<String> {
    let blocks: Option<Vec<_>> = content
        .as_array()?
        .iter()
        .map(|block| match block["type"].as_str()? {
            "text" => block["text"].as_str(),
            "resource_link" => block["uri"].as_str(),
            _ => None,
        })
        .collect();
    let text = blocks?.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

async fn run_turn(
    state: &Arc<HeadlessState>,
    input: &mut Input,
    request: &Value,
    session: &mut Value,
    prompt: String,
    servers: Vec<McpServerConfig>,
) -> io::Result<bool> {
    let id = session["id"].as_str().unwrap_or_default().to_owned();
    let turn_id = generate_random_token();
    let args = json!({"session": &*session, "userPrompt":prompt, "turnId":turn_id});
    let turn = run_editor_agent_turn(state, &args, servers);
    let mut events = state.events_tx.subscribe();
    let mut pending = HashMap::new();
    let mut finish = Value::Null;
    let mut cancelled = false;
    tokio::pin!(turn);

    let result: io::Result<bool> = async {
        loop {
            tokio::select! {
                incoming = read(input) => {
                    let Some(message) = incoming? else { return Ok(false); };
                    if message["jsonrpc"] != "2.0" {
                        error(&message, -32600, "Invalid request")?;
                        continue;
                    }
                    if message["method"] == "session/cancel" && message["params"]["sessionId"] == id {
                        cancelled = true;
                        state.agent.stop_turn(Some(&id));
                    } else if message.get("method").is_none() {
                        if let Some(permission) = message["id"].as_str().and_then(|id| pending.remove(id)) {
                            let outcome = &message["result"]["outcome"];
                            let approved = outcome["outcome"] == "selected" && outcome["optionId"] == "allow";
                            let _ = dispatch_rpc(state.clone(), "resolve_agent_permission", json!({
                                "sessionId":id,"decision":{"requestId":permission,"approved":approved}
                            })).await;
                        }
                    } else if message.get("id").is_some() {
                        error(&message, -32000, "An agent turn is in progress")?;
                    }
                }
                event = events.recv() => {
                    match event {
                        Ok((channel, event)) if channel == "loors://agent-chat-event" && event["turn_id"] == turn_id => {
                            handle_event(state, &id, event, &mut pending, &mut finish).await?;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            state.agent.stop_turn(Some(&id));
                            error(request, -32603, "Lost agent events")?;
                            return Ok(true);
                        }
                        _ => {}
                    }
                }
                // The editor can cancel before the agent has registered the turn.
                _ = tokio::time::sleep(Duration::from_millis(50)), if cancelled => {
                    state.agent.stop_turn(Some(&id));
                }
                outcome = &mut turn => {
                    while let Ok((channel, event)) = events.try_recv() {
                        if channel == "loors://agent-chat-event" && event["turn_id"] == turn_id {
                            handle_event(state, &id, event, &mut pending, &mut finish).await?;
                        }
                    }
                    if let Ok(updated) = &outcome {
                        *session = updated.clone();
                    }
                    if cancelled || finish["status"] == "cancelled" {
                        reply(request, json!({"stopReason":"cancelled"}))?;
                    } else if let Err(message) = outcome {
                        error(request, -32603, &message)?;
                    } else if finish["status"] == "completed" {
                        reply(request, json!({"stopReason":"end_turn"}))?;
                    } else {
                        error(request, -32603, finish["summary"].as_str().unwrap_or("Agent turn failed"))?;
                    }
                    return Ok(true);
                }
            }
        }
    }.await;
    let _ = dispatch_rpc(state.clone(), "stop_agent_turn", json!({"sessionId":id})).await;
    result
}

async fn handle_event(
    state: &Arc<HeadlessState>,
    id: &str,
    event: Value,
    pending: &mut HashMap<String, Value>,
    finish: &mut Value,
) -> io::Result<()> {
    let call = &event["call"];
    let update = match event["type"].as_str() {
        Some("token") => {
            let kind = if event["is_thinking"] == true {
                "agent_thought_chunk"
            } else {
                "agent_message_chunk"
            };
            json!({"sessionUpdate":kind,"content":{"type":"text","text":event["token"]}})
        }
        Some("tool_started") => json!({
            "sessionUpdate":"tool_call","toolCallId":call["id"],"title":call["name"],"status":"in_progress"
        }),
        Some("tool_finished") => {
            let status = if call["status"] == "success" {
                "completed"
            } else {
                "failed"
            };
            json!({"sessionUpdate":"tool_call_update","toolCallId":call["id"],"status":status})
        }
        Some("permission_requested") => {
            let rpc_id = generate_random_token();
            pending.insert(rpc_id.clone(), event["request_id"].clone());
            return send(json!({
                "jsonrpc":"2.0","id":rpc_id,"method":"session/request_permission","params":{
                    "sessionId":id,
                    "toolCall":{"toolCallId":event["call_id"],"title":event["summary"],"rawInput":event["preview"]},
                    "options":[
                        {"optionId":"allow","name":"Allow once","kind":"allow_once"},
                        {"optionId":"reject","name":"Reject once","kind":"reject_once"}
                    ]
                }
            }));
        }
        Some("question_requested") => {
            let _ = dispatch_rpc(
                state.clone(),
                "resolve_agent_question",
                json!({
                    "sessionId":id,"decision":{"requestId":event["request_id"],"answers":[]}
                }),
            )
            .await;
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":event["question"]}})
        }
        Some("turn_finished") => {
            *finish = event;
            return Ok(());
        }
        _ => return Ok(()),
    };
    send(json!({
        "jsonrpc":"2.0","method":"session/update","params":{"sessionId":id,"update":update}
    }))
}
