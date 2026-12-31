use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const CLI_BIN: &str = env!("CARGO_BIN_EXE_loors");

#[test]
fn agent_without_prompt_opens_a_terminal_session() {
    let mut child = Command::new(CLI_BIN)
        .arg("agent")
        .env_remove("LOORS_MODEL")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start agent");
    child.stdin.take().unwrap().write_all(b"\n/exit\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let terminal = String::from_utf8_lossy(&output.stderr);
    assert!(terminal.contains("Session: CLI agent"), "{terminal}");
    assert_eq!(terminal.matches("loors> ").count(), 2);
}

#[test]
fn acp_initializes_and_opens_an_editor_session() {
    let mut child = Command::new(CLI_BIN)
        .arg("acp")
        .env_remove("LOORS_MODEL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start ACP");
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({
            "jsonrpc":"2.0", "id":1, "method":"initialize", "params":{"protocolVersion":1}
        })
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({
            "jsonrpc":"2.0", "id":2, "method":"session/new",
            "params":{"cwd":std::env::current_dir().unwrap(), "mcpServers":[]}
        })
    )
    .unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let responses: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0]["result"]["protocolVersion"], 1);
    assert!(responses[1]["result"]["sessionId"].is_string());
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn read_http_response(stream: &mut TcpStream) -> (u16, String, String) {
    let mut raw = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).expect("read HTTP headers");
        assert!(n > 0, "unexpected EOF while reading HTTP headers");
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = std::str::from_utf8(&raw[..header_end])
        .expect("UTF-8 HTTP headers")
        .to_string();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("HTTP status code");
    let content_len: usize = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while raw.len() < header_end + content_len {
        let n = stream.read(&mut tmp).expect("read HTTP body");
        assert!(n > 0, "unexpected EOF while reading HTTP body");
        raw.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&raw[header_end..header_end + content_len]).to_string();
    (status, head, body)
}

fn http_request(
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to loors HTTP server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("set write timeout");
    let payload = body.unwrap_or("");
    let auth_line = bearer
        .map(|tok| format!("Authorization: Bearer {tok}\r\n"))
        .unwrap_or_default();
    let content_headers = if body.is_some() {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        )
    } else {
        "Content-Length: 0\r\n".to_string()
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         {auth_line}{content_headers}\
         Connection: close\r\n\r\n\
         {payload}"
    );
    stream
        .write_all(req.as_bytes())
        .expect("write HTTP request");
    read_http_response(&mut stream)
}

fn wait_for_health(port: u16, path: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let req = format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(req.as_bytes()).is_ok() {
                let (status, _, body) = read_http_response(&mut stream);
                if let (200, Ok(val)) = (status, serde_json::from_str::<Value>(&body)) {
                    return val;
                }
            }
        }
        thread::sleep(Duration::from_millis(80));
    }
    panic!("loors server did not become healthy on port {port} ({path}) within timeout");
}

fn write_json(path: &Path, val: &Value) {
    fs::write(path, serde_json::to_string_pretty(val).unwrap()).unwrap();
}

fn sample_run_workflow() -> Value {
    json!({
        "name": "e2e-echo",
        "nodes": [
            {
                "id": "in1",
                "data": {
                    "kind": "task_input",
                    "title": "Input",
                    "config": {
                        "prompt": "default-prompt"
                    }
                }
            },
            {
                "id": "out1",
                "data": {
                    "kind": "output",
                    "title": "Done",
                    "config": {
                        "labelTemplate": "DONE: {{current_prompt}}"
                    }
                }
            }
        ],
        "edges": [
            {
                "id": "e1",
                "source": "in1",
                "sourceHandle": "exec",
                "target": "out1",
                "targetHandle": "exec"
            }
        ]
    })
}

fn sample_cron_workflow(cron_expr: &str) -> Value {
    json!({
        "name": "e2e-cron",
        "nodes": [
            {
                "id": "t1",
                "data": {
                    "kind": "trigger",
                    "title": "Cron Trigger",
                    "config": {
                        "triggerType": "cron",
                        "cronExpr": cron_expr,
                        "payloadTemplate": "tick"
                    }
                }
            },
            {
                "id": "out1",
                "data": {
                    "kind": "output",
                    "title": "Done",
                    "config": {
                        "label": "Cron OK"
                    }
                }
            }
        ],
        "edges": [
            {
                "id": "e1",
                "source": "t1",
                "sourceHandle": "exec",
                "target": "out1",
                "targetHandle": "exec"
            }
        ]
    })
}

fn sample_webhook_workflow(name: &str, port: u16) -> Value {
    json!({
        "name": name,
        "nodes": [
            {
                "id": "t1",
                "data": {
                    "kind": "trigger",
                    "title": "Webhook Trigger",
                    "config": {
                        "triggerType": "webhook",
                        "webhookHost": "127.0.0.1",
                        "webhookPort": port,
                        "webhookToken": "w".repeat(36)
                    }
                }
            },
            {
                "id": "out1",
                "data": {
                    "kind": "output",
                    "title": "Done",
                    "config": { "label": "Webhook OK" }
                }
            }
        ],
        "edges": [
            {
                "id": "e1",
                "source": "t1",
                "sourceHandle": "exec",
                "target": "out1",
                "targetHandle": "exec"
            }
        ]
    })
}

#[test]
fn cli_version_help_and_validate_work() {
    let ver = Command::new(CLI_BIN).arg("--version").output().unwrap();
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).starts_with("loors "));

    let help = Command::new(CLI_BIN).arg("help").output().unwrap();
    assert!(help.status.success());
    let help_txt = String::from_utf8_lossy(&help.stdout);
    for token in [
        "--output",
        "--tokens-file",
        "daemon",
        "validate",
        "/metrics",
    ] {
        assert!(help_txt.contains(token), "help missing '{token}'");
    }

    let dir = tempfile::tempdir().unwrap();
    let valid_cron = dir.path().join("valid-cron.loors.json");
    let invalid_cron = dir.path().join("invalid-cron.loors.json");
    let no_trigger = dir.path().join("no-trigger.loors.json");
    write_json(&valid_cron, &sample_cron_workflow("0 */2 * * *"));
    write_json(&invalid_cron, &sample_cron_workflow("99 99 * * *"));
    write_json(&no_trigger, &sample_run_workflow());

    let ok_out = Command::new(CLI_BIN)
        .args([
            "validate",
            valid_cron.to_str().unwrap(),
            "--service",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(ok_out.status.success());
    let report: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(report["ok"], json!(true));
    assert_eq!(report["trigger"]["type"], json!("cron"));

    let bad_cron = Command::new(CLI_BIN)
        .args([
            "validate",
            invalid_cron.to_str().unwrap(),
            "--service",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(bad_cron.status.code(), Some(1));
    let bad_report: Value = serde_json::from_slice(&bad_cron.stdout).unwrap();
    assert_eq!(bad_report["ok"], json!(false));

    let missing_trigger = Command::new(CLI_BIN)
        .args(["validate", no_trigger.to_str().unwrap(), "--service"])
        .output()
        .unwrap();
    assert_eq!(missing_trigger.status.code(), Some(1));
}

#[test]
fn cli_run_executes_harness_writes_output_file_and_emits_jsonl() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let wf = dir.path().join("echo.loors.json");
    let out_file = dir.path().join("artifacts").join("result.txt");
    write_json(&wf, &sample_run_workflow());

    let run_out = Command::new(CLI_BIN)
        .args([
            "--data-dir",
            data_dir.to_str().unwrap(),
            "run",
            wf.to_str().unwrap(),
            "-p",
            "hello-enterprise",
            "--quiet",
            "--output",
            out_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "run failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&run_out.stdout);
    assert!(stdout.contains("DONE: hello-enterprise"), "stdout={stdout}");
    let written = fs::read_to_string(&out_file).unwrap();
    assert!(written.contains("DONE: hello-enterprise"), "file={written}");

    let jsonl_out = Command::new(CLI_BIN)
        .args([
            "--data-dir",
            data_dir.to_str().unwrap(),
            "run",
            wf.to_str().unwrap(),
            "-p",
            "jsonl-check",
            "--jsonl",
        ])
        .output()
        .unwrap();
    assert!(jsonl_out.status.success());
    let lines: Vec<Value> = String::from_utf8_lossy(&jsonl_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid JSONL line"))
        .collect();
    assert!(!lines.is_empty());
    assert_eq!(lines.last().unwrap()["type"], json!("run_usage"));
}

/// The whole path of a sandboxed command: Loors, its launcher and the shell.
#[cfg(windows)]
#[test]
fn a_command_in_the_windows_sandbox_writes_only_in_its_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let outside = dir.path().join("outside.txt");
    let command = format!(
        "icacls . | Set-Content inside.txt; Write-Output 'said \u{f1}'; Set-Content '{}' x",
        outside.display()
    );
    let wf = dir.path().join("sandbox.loors.json");
    let node = |id: &str, kind: &str, config: Value| json!({"id": id, "data": {"kind": kind, "title": id, "config": config}});
    let edge = |from: &str, to: &str| json!({"id": from, "source": from, "sourceHandle": "exec", "target": to, "targetHandle": "exec"});
    write_json(
        &wf,
        &json!({
            "name": "sandbox",
            "nodes": [
                node("in", "task_input", json!({"prompt": "go", "workspace": project})),
                node("sh", "shell", json!({"command": command, "timeoutSec": 60})),
                node("out", "output", json!({"labelTemplate": "{{exit_code}} {{stdout}} {{stderr}}"})),
            ],
            "edges": [edge("in", "sh"), edge("sh", "out")]
        }),
    );
    let run = |mode: &str| {
        let run = Command::new(CLI_BIN)
            .args(["--data-dir", dir.path().join("data").to_str().unwrap()])
            .args(["run", wf.to_str().unwrap(), "--quiet"])
            .env("LOORS_SHELL_ISOLATION", mode)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stdout) + String::from_utf8_lossy(&run.stderr);
        assert!(project.join("inside.txt").exists(), "{said}");
        said.into_owned()
    };
    let said = run("windows-standard");
    assert!(said.contains("said \u{f1}"), "{said}");
    assert!(!outside.exists(), "{said}");
    // The same command does write there without the sandbox.
    run("host");
    assert!(outside.exists());
}

#[test]
fn cli_daemon_rejects_duplicate_webhook_port_before_starting() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let wf1 = dir.path().join("hook1.loors.json");
    let wf2 = dir.path().join("hook2.loors.json");
    let shared_port = free_port();
    write_json(&wf1, &sample_webhook_workflow("hook-one", shared_port));
    write_json(&wf2, &sample_webhook_workflow("hook-two", shared_port));

    let out = Command::new(CLI_BIN)
        .args([
            "--data-dir",
            data_dir.to_str().unwrap(),
            "daemon",
            wf1.to_str().unwrap(),
            wf2.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("port conflict"), "stderr={stderr}");
}

#[test]
fn cli_up_exposes_health_and_prometheus_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let wf = dir.path().join("hourly.loors.json");
    write_json(&wf, &sample_cron_workflow("0 * * * *"));
    let health_port = free_port();

    let _child = ChildGuard(
        Command::new(CLI_BIN)
            .args([
                "--data-dir",
                data_dir.to_str().unwrap(),
                "up",
                wf.to_str().unwrap(),
                "--id",
                "hourly-check",
                "--health-host",
                "127.0.0.1",
                "--health-port",
                &health_port.to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn loors up"),
    );

    let health = wait_for_health(health_port, "/health");
    assert_eq!(health["ok"], json!(true));
    assert_eq!(health["mode"], json!("service-daemon"));
    assert_eq!(health["services"][0]["id"], json!("hourly-check"));

    let (status, headers, body) = http_request(health_port, "GET", "/metrics", None, None);
    assert_eq!(status, 200);
    assert!(headers.contains("text/plain; version=0.0.4"));
    assert!(body.contains("loors_trigger_services_active 1"));
    assert!(body.contains("loors_llm_calls_total"));
}

#[test]
fn cli_serve_enforces_multi_token_rbac_keep_alive_and_audit_log() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let tokens_path = dir.path().join("tokens.json");
    let viewer_tok = "v".repeat(36);
    let ops_tok = "o".repeat(36);
    write_json(
        &tokens_path,
        &json!({
            "tokens": [
                { "id": "viewer", "token": viewer_tok, "role": "readonly" },
                { "id": "ops", "token": ops_tok, "role": "execute" }
            ]
        }),
    );

    let port = free_port();
    let _child = ChildGuard(
        Command::new(CLI_BIN)
            .env_remove("LOORS_AUDIT_LOG")
            .env_remove("LOORS_HEADLESS_RPC_ACCESS")
            .env_remove("LOORS_TOKEN")
            .env_remove("LOORS_TOKENS_FILE")
            .args([
                "--data-dir",
                data_dir.to_str().unwrap(),
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--tokens-file",
                tokens_path.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn loors serve"),
    );

    let health = wait_for_health(port, "/api/health");
    assert_eq!(health["ok"], json!(true));
    assert_eq!(health["authRequired"], json!(true));

    // Unauthenticated RPC -> 401
    let (status, _, _) = http_request(port, "POST", "/api/rpc/ping_engine", None, Some("{}"));
    assert_eq!(status, 401);

    // Viewer token: allowed on /metrics and ping_engine, forbidden on stop_workflow
    let (status, _, metrics_body) = http_request(port, "GET", "/metrics", Some(&viewer_tok), None);
    assert_eq!(status, 200);
    assert!(metrics_body.contains("loors_http_requests_total"));

    let (status, _, ping_body) = http_request(
        port,
        "POST",
        "/api/rpc/ping_engine",
        Some(&viewer_tok),
        Some("{}"),
    );
    assert_eq!(status, 200);
    assert!(ping_body.contains("loors-core ready"));

    let (status, _, _) = http_request(
        port,
        "POST",
        "/api/rpc/stop_workflow",
        Some(&viewer_tok),
        Some("{}"),
    );
    assert_eq!(status, 403);

    // Ops token: two sequential HTTP/1.1 keep-alive requests over a single TCP socket
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let req1 = format!(
        "POST /api/auth/verify HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {ops_tok}\r\n\
         Content-Length: 0\r\n\
         Connection: keep-alive\r\n\r\n"
    );
    stream.write_all(req1.as_bytes()).unwrap();
    let (s1, h1, b1) = read_http_response(&mut stream);
    assert_eq!(s1, 200);
    assert!(
        h1.to_ascii_lowercase().contains("connection: keep-alive"),
        "h1={h1}"
    );
    let v1: Value = serde_json::from_str(&b1).unwrap();
    assert_eq!(v1["principal"], json!("ops"));
    assert_eq!(v1["role"], json!("execute"));

    let req2 = format!(
        "POST /api/rpc/stop_workflow HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {ops_tok}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: 2\r\n\
         Connection: close\r\n\r\n\
         {{}}"
    );
    stream.write_all(req2.as_bytes()).unwrap();
    let (s2, h2, _) = read_http_response(&mut stream);
    assert_eq!(s2, 200);
    assert!(
        h2.to_ascii_lowercase().contains("connection: close"),
        "h2={h2}"
    );

    // Audit log must contain structured entries for anonymous (401), viewer (403), and ops (200)
    let audit_path = data_dir.join("audit.jsonl");
    let audit_raw = fs::read_to_string(&audit_path).expect("read audit.jsonl");
    let entries: Vec<Value> = audit_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid audit JSONL"))
        .collect();
    assert!(entries
        .iter()
        .any(|e| e["principal"] == json!("anonymous") && e["status"] == json!(401)));
    assert!(entries
        .iter()
        .any(|e| e["principal"] == json!("viewer") && e["status"] == json!(403)));
    assert!(entries.iter().any(|e| {
        e["principal"] == json!("ops")
            && e["cmd"] == json!("stop_workflow")
            && e["status"] == json!(200)
    }));
}
