//! Whole agent turns against a scripted model that speaks the Claude API, with the real tools
//! on a real folder.

use super::work_check::CheckStatus;
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What the scripted model answers to one request.
#[derive(Clone)]
pub(super) enum Reply {
    Text(&'static str),
    Tool(&'static str, Value),
    /// The same after some reasoning, which the API signs.
    ThoughtTool(&'static str, Value),
    /// The request is rejected for this reason.
    Rejected(&'static str),
}

/// In the first message of a worker and of nobody else.
const FOR_A_WORKER: &str = "You work for another agent";

/// A model that gives its replies in order and keeps every request it got.
pub(super) struct ScriptedModel {
    port: u16,
    pub(super) requests: Arc<Mutex<Vec<Value>>>,
}

impl ScriptedModel {
    pub(super) async fn start(replies: Vec<Reply>) -> Self {
        Self::start_with_worker(replies, Vec::new()).await
    }

    /// The same with other replies for a worker, whose requests come in between.
    pub(super) async fn start_with_worker(replies: Vec<Reply>, worker: Vec<Reply>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            let (mut replies, mut worker) = (replies.into_iter(), worker.into_iter());
            while let Ok((mut socket, _)) = listener.accept().await {
                let body = read_body(&mut socket).await;
                let from_worker = body["messages"][0].to_string().contains(FOR_A_WORKER);
                let tokens = body.to_string().len() / 3;
                let turn = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(body);
                    seen.len() - 1
                };
                let next = if from_worker {
                    worker.next()
                } else {
                    replies.next()
                };
                let reply = next.unwrap_or(Reply::Text("done"));
                if let Reply::Rejected(reason) = reply {
                    let error = json!({"error": {"message": reason}}).to_string();
                    let head = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", error.len());
                    let _ = socket.write_all((head + &error).as_bytes()).await;
                    continue;
                }
                let events = reply_events(turn, tokens, reply);
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(events.as_bytes()).await;
            }
        });
        Self { port, requests }
    }

    /// The text the model was sent in its request number `at`, from the last message.
    pub(super) fn last_message(&self, at: usize) -> String {
        let requests = self.requests.lock().unwrap();
        requests[at]["messages"]
            .as_array()
            .and_then(|messages| messages.last())
            .map(Value::to_string)
            .unwrap_or_default()
    }

    /// The messages of every request, without the marks for the cache, which move.
    fn conversations(&self) -> Vec<Vec<Value>> {
        let requests = self.requests.lock().unwrap();
        let unmarked = |request: &Value| {
            let mut messages = request["messages"].as_array().unwrap().clone();
            for block in messages
                .iter_mut()
                .flat_map(|m| m["content"].as_array_mut().unwrap())
            {
                block.as_object_mut().unwrap().remove("cache_control");
            }
            messages
        };
        requests.iter().map(unmarked).collect()
    }

    /// The requests of the main agent, or those of its workers.
    pub(super) fn requests_of(&self, worker: bool) -> Vec<String> {
        let requests = self.requests.lock().unwrap();
        let from_worker =
            |request: &Value| request["messages"][0].to_string().contains(FOR_A_WORKER);
        requests
            .iter()
            .filter(|request| from_worker(request) == worker)
            .map(|request| {
                request["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    pub(super) fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

async fn read_body(socket: &mut tokio::net::TcpStream) -> Value {
    let mut request = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = socket.read(&mut buffer).await.unwrap_or(0);
        request.extend_from_slice(&buffer[..n]);
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|length| length.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let body = &request[end + 4..];
            if n == 0 || body.len() >= length {
                return serde_json::from_slice(body).unwrap_or(Value::Null);
            }
        } else if n == 0 {
            return Value::Null;
        }
    }
}

fn reply_events(turn: usize, tokens: usize, reply: Reply) -> String {
    let thinks = matches!(reply, Reply::ThoughtTool(..));
    let (block, delta, stop) = match reply {
        Reply::Text(text) => (
            json!({"type": "text", "text": ""}),
            json!({"type": "text_delta", "text": text}),
            "end_turn",
        ),
        Reply::Rejected(_) => unreachable!("it has no events"),
        Reply::Tool(name, input) | Reply::ThoughtTool(name, input) => (
            json!({"type": "tool_use", "id": format!("call_{turn}"), "name": name, "input": {}}),
            json!({"type": "input_json_delta", "partial_json": input.to_string()}),
            "tool_use",
        ),
    };
    let mut events =
        vec![json!({"type": "message_start", "message": {"usage": {"input_tokens": tokens}}})];
    if thinks {
        let thinking = json!({"type": "thinking", "thinking": "", "signature": ""});
        events.extend([
            json!({"type": "content_block_start", "index": 0, "content_block": thinking}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "I should look."}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": format!("signed-{turn}")}}),
            json!({"type": "content_block_stop", "index": 0}),
        ]);
    }
    events.extend([
        json!({"type": "content_block_start", "index": 1, "content_block": block}),
        json!({"type": "content_block_delta", "index": 1, "delta": delta}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ]);
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

/// Runs one turn in `workspace` and returns the session it leaves with its events.
pub(super) async fn run_turn(
    model: &ScriptedModel,
    workspace: &Path,
    prompt: &str,
    adjust: impl FnOnce(&mut AgentSession),
) -> (AgentSession, Vec<Value>) {
    run_turns(model, workspace, &[prompt], adjust, |_| {}).await
}

/// The same with several turns of one session, and something to do between them.
async fn run_turns(
    model: &ScriptedModel,
    workspace: &Path,
    prompts: &[&str],
    adjust: impl FnOnce(&mut AgentSession),
    between: impl Fn(&AgentSession),
) -> (AgentSession, Vec<Value>) {
    let _env = crate::connections::tests::authorization::ENV_LOCK
        .lock()
        .await;
    let data = TestRoot::new();
    std::env::set_var("LOORS_DATA_DIR", data.path());
    let url = format!("http://127.0.0.1:{}", model.port);
    let providers = json!([{
        "id": "anthropic", "name": "Anthropic", "kind": "anthropic", "baseUrl": url,
        "apiKey": "test-key", "models": ["claude-opus-5-6"], "enabled": true
    }]);
    fs::write(data.path().join("providers.json"), providers.to_string()).unwrap();
    let mut session: AgentSession = serde_json::from_value(json!({
        "id": format!("s-{}", crate::headless::generate_random_token()),
        "title": "t",
        "workspace": workspace.to_str().unwrap(),
        "modelPath": "cloud::anthropic::claude-opus-5-6",
        "permissionMode": "full_auto",
        "useRag": false,
    }))
    .unwrap();
    adjust(&mut session);
    let mut events = Vec::new();
    let mut outcome = Ok(session);
    let state = Arc::new(AgentChatState::default());
    for (at, prompt) in prompts.iter().enumerate() {
        let session = match outcome {
            Ok(session) => session,
            Err(_) => break,
        };
        if at > 0 {
            between(&session);
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let person = state.clone();
        outcome = run_agent_turn_with_retry(
            &LlamaCppManager::new(),
            String::new(),
            &state,
            session,
            (*prompt).into(),
            None,
            Vec::new(),
            None,
            false,
            move |event| {
                // Whoever is asked says "always".
                if let AgentChatEvent::PermissionRequested {
                    session_id,
                    request_id,
                    ..
                } = &event
                {
                    let decision = PermissionDecision {
                        request_id: request_id.clone(),
                        approved: true,
                        always_allow_tool: true,
                    };
                    person
                        .resolve_permission(Some(session_id), decision)
                        .unwrap();
                }
                sink.lock()
                    .unwrap()
                    .push(serde_json::to_value(event).unwrap())
            },
        )
        .await;
        events = seen.lock().unwrap().clone();
    }
    std::env::remove_var("LOORS_DATA_DIR");
    let session = outcome.expect("the turn runs");
    let used: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "context_usage")
        .map(|event| event["used_tokens"].clone())
        .collect();
    println!("tokens of each request: {used:?}");
    let end = finished(&events);
    assert_ne!(end["status"], "error", "{end}");
    (session, events)
}

fn finished(events: &[Value]) -> &Value {
    events
        .iter()
        .find(|event| event["type"] == "turn_finished")
        .expect("the turn ends")
}

/// A small project whose check is a script, so that the tests need no other program: it passes
/// while `value.txt` says `good`.
fn project() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("value.json"), "good").unwrap();
    fs::create_dir(dir.path().join("tests")).unwrap();
    fs::write(dir.path().join("tests/expected.json"), "good\n").unwrap();
    let check = if cfg!(windows) {
        "if ((Get-Content value.json) -ne (Get-Content tests/expected.json)) { Write-Output 'value is wrong'; cmd /c exit 3 }"
    } else {
        "[ \"$(cat value.json)\" = \"$(cat tests/expected.json)\" ] || { echo value is wrong; exit 3; }"
    };
    (dir, check.to_owned())
}

fn write_value(text: &str) -> Reply {
    Reply::Tool("write_file", json!({"path": "value.json", "content": text}))
}

#[tokio::test]
async fn loors_checks_finished_work_and_gives_a_failure_back_to_the_model() {
    let (dir, check) = project();
    let model = ScriptedModel::start(vec![
        write_value("bad"),
        Reply::Text("All tests pass."),
        write_value("good"),
        Reply::Text("Fixed."),
    ])
    .await;
    let (session, events) = run_turn(&model, dir.path(), "change it", |session| {
        session.final_check = Some(check.clone())
    })
    .await;
    // The claim was wrong: the model is told, with the output, and gets to fix it.
    let told = model.last_message(2);
    assert!(
        told.contains("[Loors]") && told.contains("exit code 3"),
        "{told}"
    );
    assert!(told.contains("value is wrong"), "{told}");
    assert_eq!(model.count(), 4);
    let end = finished(&events);
    assert_eq!(end["status"], "completed", "{end}");
    assert_eq!(end["check"]["status"], "passed", "{end}");
    assert_eq!(end["check"]["commands"], json!([check]));
    assert_eq!(end["check"]["changedTests"], json!([]));
    // Both runs are in the conversation, like any other command.
    let runs: Vec<_> = session
        .messages
        .iter()
        .flat_map(|message| &message.tool_calls)
        .filter(|call| call.name == "run_cmd")
        .map(|call| call.exit_code)
        .collect();
    assert_eq!(runs, [Some(3), Some(0)]);
    let last = session.messages.last().unwrap();
    assert_eq!(last.content, "Fixed.");
    assert_eq!(last.check.as_ref().unwrap().status, CheckStatus::Passed);
}

#[tokio::test]
async fn work_that_never_passes_ends_unverified_and_changed_tests_are_named() {
    let (dir, check) = project();
    // It changes what the test expects instead of the code, and later breaks the code too.
    let model = ScriptedModel::start(vec![
        write_value("bad"),
        Reply::Tool(
            "write_file",
            json!({"path": "tests/expected.json", "content": "bad\n"}),
        ),
        Reply::Text("Everything passes."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| session.final_check = Some(check.clone());
    let (_, events) = run_turn(&model, dir.path(), "change it", adjust).await;
    let end = finished(&events);
    assert_eq!(end["check"]["status"], "passed");
    assert_eq!(end["check"]["changedTests"], json!(["tests/expected.json"]));

    let (dir, check) = project();
    let model = ScriptedModel::start(vec![
        write_value("bad"),
        Reply::Text("Done."),
        Reply::Text("That failure was there before."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| session.final_check = Some(check.clone());
    let (session, events) = run_turn(&model, dir.path(), "change it", adjust).await;
    let end = finished(&events);
    assert_eq!(end["status"], "unverified");
    assert_eq!(end["check"]["status"], "failed");
    assert_eq!(end["check"]["detail"], "exit code 3");
    // It changed nothing after the report, so the check is not run again.
    assert_eq!(model.count(), 3);
    assert_eq!(
        session.messages.last().unwrap().content,
        "That failure was there before."
    );
}

#[tokio::test]
async fn nothing_is_checked_when_it_is_off_already_proved_or_nothing_changed() {
    let run_check = |check: &str| Reply::Tool("run_cmd", json!({"command": check}));
    let commands = |session: &AgentSession| {
        session
            .messages
            .iter()
            .flat_map(|message| &message.tool_calls)
            .filter(|call| call.name == "run_cmd")
            .count()
    };

    let (dir, check) = project();
    let model = ScriptedModel::start(vec![
        Reply::Tool("write_file", json!({"path": "other.json", "content": "1"})),
        run_check(&check),
        Reply::Text("Done."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| session.final_check = Some(check.clone());
    let (session, events) = run_turn(&model, dir.path(), "change it", adjust).await;
    assert_eq!(finished(&events)["check"]["status"], "passed");
    assert_eq!(commands(&session), 1, "the model's own run is enough");

    let (dir, _) = project();
    let model = ScriptedModel::start(vec![
        write_value("bad"),
        run_check("cd ."),
        Reply::Text("Done."),
    ])
    .await;
    let off = |session: &mut AgentSession| session.final_check = Some("off".into());
    let (_, events) = run_turn(&model, dir.path(), "change it", off).await;
    assert!(finished(&events)["check"].is_null());

    let (dir, check) = project();
    let model = ScriptedModel::start(vec![run_check("cd ."), Reply::Text("Nothing to do.")]).await;
    let adjust = |session: &mut AgentSession| session.final_check = Some(check.clone());
    let (session, events) = run_turn(&model, dir.path(), "look", adjust).await;
    assert!(finished(&events)["check"].is_null());
    assert_eq!(commands(&session), 1);
}

#[tokio::test]
async fn a_long_result_can_be_read_in_full_without_running_the_command_again() {
    let dir = tempfile::tempdir().unwrap();
    let command = if cfg!(windows) {
        "1..9000 | ForEach-Object { \"row $_\" }"
    } else {
        "seq -f 'row %.0f' 1 9000"
    };
    let model = ScriptedModel::start(vec![
        Reply::Tool("run_cmd", json!({"command": command})),
        Reply::Text("Counted."),
    ])
    .await;
    let (session, _) = run_turn(&model, dir.path(), "count", |_| {}).await;
    let told = model.last_message(1);
    let path = told
        .split("path '")
        .nth(1)
        .and_then(|rest| rest.split('\'').next())
        .expect("it says where the rest is");
    assert!(told.contains("row 9000") && !told.contains("row 4500"));
    let args = json!({"path": path, "pattern": "row 4500$"});
    let found = crate::tools::read_kept_output("grep_search", &args).unwrap();
    assert!(found.output.ends_with(": row 4500"), "{}", found.output);
    crate::tools::forget_outputs(&session.id);
    assert!(crate::tools::read_kept_output("grep_search", &args).is_none());
}

#[tokio::test]
async fn a_command_that_takes_too_long_is_handed_to_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let command = if cfg!(windows) {
        "Write-Output started; Start-Sleep -Seconds 90"
    } else {
        "echo started; exec sleep 60"
    };
    let model = ScriptedModel::start(vec![
        Reply::Tool(
            "run_cmd",
            json!({"command": command, "timeout": if cfg!(windows) { 60 } else { 3 }}),
        ),
        Reply::Text("It goes on."),
    ])
    .await;
    let (session, events) = run_turn(&model, dir.path(), "start it", |_| {}).await;
    let told = model.last_message(1);
    assert!(
        told.contains("goes on in the background as task 'bg-"),
        "{told}"
    );
    assert!(told.contains("started"), "{told}");
    assert_eq!(finished(&events)["status"], "completed");
    assert!(crate::tools::list_bg_tasks(&session.id)[0].running);
    crate::tools::stop_session_bg_tasks(&session.id);
}

#[tokio::test]
async fn a_command_allowed_for_the_session_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let run = |command: &str| Reply::Tool("run_cmd", json!({ "command": command }));
    let model = ScriptedModel::start(vec![
        run("git --version"),
        run("git --version"),
        run("git --version | git --version"),
        run("git --exec-path"),
        Reply::Text("Done."),
    ])
    .await;
    let ask = |session: &mut AgentSession| session.permission_mode = PermissionMode::Ask;
    let (session, events) = run_turn(&model, dir.path(), "which git is it?", ask).await;
    let asked: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "permission_requested")
        .map(|event| event["always"].clone())
        .collect();
    assert_eq!(
        asked,
        [json!(["git --version"]), json!(["git --exec-path"])]
    );
    assert_eq!(session.allowed_session_tools.len(), 2);
}

#[tokio::test]
async fn subagents_and_command_reviews_use_the_model_chosen_for_them() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "the first file").unwrap();
    let task = json!({"role": "reader", "task": "What does a.txt say?"});
    let model = ScriptedModel::start(vec![
        Reply::Tool("run_cmd", json!({"command": "git --version"})),
        Reply::Text(r#"{"safe": true, "reason": "it only prints"}"#),
        Reply::Tool("spawn_subagent", task),
        Reply::Tool("read_file", json!({"path": "a.txt"})),
        Reply::Text("It says: the first file."),
        Reply::Text("Done."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| {
        session.permission_mode = PermissionMode::AutoReview;
        session.helper_model = Some("cloud::anthropic::claude-haiku-5-5".into());
    };
    let (_, events) = run_turn(&model, dir.path(), "read it", adjust).await;
    let asked = |event: &Value| event["type"] == "permission_requested";
    assert!(!events.iter().any(asked), "the review allows it");
    let requests = model.requests.lock().unwrap();
    let models: Vec<_> = requests
        .iter()
        .map(|request| request["model"].as_str().unwrap())
        .collect();
    let (main, helper) = ("claude-opus-5-6", "claude-haiku-5-5");
    assert_eq!(models, [main, helper, main, helper, helper, main]);
    let last = requests[5]["messages"].as_array().unwrap().last().unwrap();
    assert!(last.to_string().contains("It says: the first file."));
}

fn in_git(folder: &Path) {
    let git = |args: &[&str]| {
        let run = std::process::Command::new("git")
            .current_dir(folder)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .status();
        assert!(run.unwrap().success());
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "start"]);
}

#[tokio::test]
async fn an_attempt_that_fails_its_check_is_undone_and_another_begins() {
    let (dir, check) = project();
    in_git(dir.path());
    fs::write(dir.path().join("notes.md"), "of the user").unwrap();
    let extra = json!({"path": "extra.py", "content": "x = 1"});
    let model = ScriptedModel::start(vec![
        Reply::Tool("write_file", extra),
        write_value("bad"),
        Reply::Text("I believe that it works."),
        Reply::Text("The check itself is wrong."),
        write_value("good"),
        Reply::Text("Now it works."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| {
        session.final_check = Some(check.clone());
        session.attempts = 3;
    };
    let (session, events) = run_turn(&model, dir.path(), "write the value", adjust).await;
    let end = finished(&events);
    assert_eq!(end["status"], "completed", "{end}");
    assert_eq!(end["check"]["status"], "passed");
    assert_eq!(end["check"]["attempt"], 2);
    let written = |name: &str| fs::read_to_string(dir.path().join(name));
    assert_eq!(written("value.json").unwrap().trim(), "good");
    assert_eq!(written("notes.md").unwrap(), "of the user");
    assert!(written("extra.py").is_err(), "it was of the first attempt");

    // The second begins with the same conversation, and what went wrong.
    let conversations = model.conversations();
    assert_eq!(conversations.len(), 6);
    let (first, second) = (&conversations[0], &conversations[4]);
    assert_eq!((first.len(), second.len()), (1, 3));
    assert_eq!(first[0], second[0]);
    let told = json!(second).to_string();
    for part in [
        "a whole attempt at this",
        "extra.py",
        "value is wrong",
        "The check itself is wrong.",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    let calls = session.messages.iter().flat_map(|m| &m.tool_calls);
    let undone: Vec<_> = calls
        .filter(|call| call.file_path.is_some())
        .map(|call| call.undone)
        .collect();
    assert_eq!(undone, [true, true, false]);
    let shown = |text: &str| session.messages.iter().any(|m| m.content.contains(text));
    assert!(shown("Attempt 1 of 3 did not pass"));
    assert!(!shown("Attempt 2"));
}

#[tokio::test]
async fn without_git_a_failed_attempt_stays_and_says_why() {
    let (dir, check) = project();
    let model = ScriptedModel::start(vec![
        write_value("bad"),
        Reply::Text("Done."),
        Reply::Text("The check is wrong."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| {
        session.final_check = Some(check.clone());
        session.attempts = 2;
    };
    let (session, events) = run_turn(&model, dir.path(), "write the value", adjust).await;
    assert_eq!(finished(&events)["status"], "unverified");
    let last = &session.messages.last().unwrap().content;
    assert!(last.contains("not in a git repository"), "{last}");
    assert!(dir.path().join("value.json").exists());
}

/// Each request only adds to the one before: that is what caches need and what recent Claude
/// models demand when their reasoning is sent back.
fn assert_only_grows(conversations: &[Vec<Value>]) {
    for (at, pair) in conversations.windows(2).enumerate() {
        assert!(pair[1].len() > pair[0].len(), "request {}", at + 1);
        for (index, (before, after)) in pair[0].iter().zip(&pair[1]).enumerate() {
            assert_eq!(before, after, "message {index} of request {}", at + 1);
        }
    }
}

#[tokio::test]
async fn the_reasoning_goes_back_untouched_and_the_next_turn_goes_on_from_it() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "the first file\n".repeat(60)).unwrap();
    let read = || Reply::ThoughtTool("read_file", json!({"path": "a.txt"}));
    let edit = json!({"path": "a.txt", "content": "changed"});
    let model = ScriptedModel::start(vec![
        read(),
        read(),
        Reply::ThoughtTool("write_file", edit),
        Reply::Text("It says that it is the first file."),
        Reply::Text("It cannot be run."),
        read(),
        Reply::Text("Yes."),
    ])
    .await;
    let prompts = ["what does it say?", "are you sure?"];
    run_turns(&model, dir.path(), &prompts, |_| {}, |_| {}).await;
    let conversations = model.conversations();
    assert_eq!(conversations.len(), 7);
    assert_only_grows(&conversations);
    let answer = &conversations[1][1]["content"];
    assert_eq!(
        answer[0],
        json!({"type": "thinking", "thinking": "I should look.", "signature": "signed-0"})
    );
    assert_eq!(answer[1]["input"], json!({"path": "a.txt"}));
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests[0]["system"], requests[6]["system"]);
}

#[tokio::test]
async fn a_session_reopened_later_goes_on_from_its_short_history() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "the first file").unwrap();
    let model = ScriptedModel::start(vec![
        Reply::ThoughtTool("read_file", json!({"path": "a.txt"})),
        Reply::Text("It is the first file."),
        Reply::Text("Yes."),
    ])
    .await;
    let prompts = ["what does it say?", "are you sure?"];
    let close = |session: &AgentSession| conversation::forget_conversation(&session.id);
    run_turns(&model, dir.path(), &prompts, |_| {}, close).await;
    let last = &model.conversations()[2];
    let roles: Vec<_> = last.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    assert!(last[2].to_string().contains("the first file"));
    assert!(!last[1].to_string().contains("thinking"));
}

const SUMMARY: &str = "## Goal: keep the API and find the word. ## Decisions: read everything first. ## State: big.txt was read in full, without the word. ## Next: tell the user that it is not there.";

#[tokio::test]
async fn a_conversation_that_no_longer_fits_is_summed_up_by_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let line = "a line of text that is not short at all\n";
    fs::write(dir.path().join("big.txt"), line.repeat(1_200)).unwrap();
    let read = |from: usize| {
        Reply::ThoughtTool(
            "read_file",
            json!({"path": "big.txt", "start_line": from, "end_line": from + 299}),
        )
    };
    let model = ScriptedModel::start(vec![
        read(1),
        read(301),
        read(601),
        Reply::Text(SUMMARY),
        read(901),
        Reply::Text("It is not there."),
        Reply::Text("Sure."),
    ])
    .await;
    let adjust = |session: &mut AgentSession| session.compact_at_tokens = 20_000;
    let close = |session: &AgentSession| {
        let digest = session
            .digest
            .as_ref()
            .expect("it is kept with the session");
        assert!(digest.text.contains("## Goal: keep the API"));
        conversation::forget_conversation(&session.id);
    };
    let prompts = ["find the word", "are you sure?"];
    let (_, _) = run_turns(&model, dir.path(), &prompts, adjust, close).await;
    let conversations = model.conversations();
    let sizes: Vec<_> = conversations
        .iter()
        .map(|messages| json!(messages).to_string().len())
        .collect();
    let asked = conversations
        .iter()
        .position(|messages| {
            json!(messages.last())
                .to_string()
                .contains("will be replaced by a summary")
        })
        .unwrap_or_else(|| panic!("a summary is asked for: {sizes:?}"));
    // It is the same conversation with a question at the end.
    assert_only_grows(&conversations[..=asked]);
    let after = &conversations[asked + 1];
    let first = after[0].to_string();
    assert!(first.contains("## Goal: keep the API"), "{first}");
    assert!(first.contains("find the word"), "{first}");
    assert_eq!(after.len(), 3, "only the newest step stays: {sizes:?}");
    assert!(!json!(after).to_string().contains("signed-"));
    // Once reopened, the summary stands for what it covers.
    let last = conversations.last().unwrap();
    assert!(last[0].to_string().contains("## Goal: keep the API"));
    assert!(last.last().unwrap().to_string().contains("are you sure?"));
}

#[tokio::test]
async fn a_model_that_says_it_is_too_long_gets_a_shorter_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let line = "a line of text that is not short at all\n";
    fs::write(dir.path().join("big.txt"), line.repeat(1_200)).unwrap();
    let read = |from: usize| {
        Reply::Tool(
            "read_file",
            json!({"path": "big.txt", "start_line": from, "end_line": from + 299}),
        )
    };
    let model = ScriptedModel::start(vec![
        read(1),
        read(301),
        read(601),
        Reply::Rejected("prompt is too long: 31000 tokens > 30000 maximum"),
        Reply::Text(SUMMARY),
        Reply::Text("It is not there."),
    ])
    .await;
    let (session, events) = run_turn(&model, dir.path(), "find the word", |_| {}).await;
    assert_eq!(finished(&events)["status"], "completed");
    assert_eq!(finished(&events)["context_max_tokens"], 30_000);
    assert_eq!(session.messages.last().unwrap().content, "It is not there.");
    let conversations = model.conversations();
    let size = |at: usize| json!(conversations[at]).to_string().len();
    assert!(size(5) * 2 < size(3), "{} and {}", size(5), size(3));
}
