//! Connections used by mail servers and by MCP servers over HTTP.

use super::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A scripted mail server: every line the client sends is passed to `reply`,
/// which returns what to write back (empty = nothing). Lines seen are recorded.
pub(super) async fn mail_server(
    greeting: &'static str,
    reply: fn(&str) -> String,
) -> (u16, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(socket);
                reader
                    .get_mut()
                    .write_all(greeting.as_bytes())
                    .await
                    .unwrap();
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim_end().to_string();
                    log.lock().unwrap().push(trimmed.clone());
                    let out = reply(&trimmed);
                    if !out.is_empty() {
                        reader.get_mut().write_all(out.as_bytes()).await.unwrap();
                    }
                }
            });
        }
    });
    (port, seen)
}

pub(super) fn decode_xoauth2(b64: &str) -> String {
    use base64::Engine;
    String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
pub(super) async fn imap_authenticates_with_xoauth2_and_reports_a_refused_token() {
    let (idp, _count, _seen) = token_server(Arc::new(|_p, _b, _n| {
        (200, json!({"access_token": "token-1", "expires_in": 3600}))
    }))
    .await;
    let imap = |port: u16| crate::email::ImapConfig {
        host: "127.0.0.1".into(),
        port,
        tls: false,
        username: "ana@example.com".into(),
        password: String::new(),
        connection: "test-conn".into(),
    };
    with_connection(connection(&idp, "client_credentials"), || async {
        let (port, seen) = mail_server("* OK ready\r\n", |line| {
            let tag = line.split_whitespace().next().unwrap_or("A");
            if line.contains("AUTHENTICATE XOAUTH2") {
                format!("{tag} OK authenticated\r\n")
            } else {
                format!("{tag} OK done\r\n")
            }
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let got = crate::email::fetch_imap_messages(
            &imap(port),
            crate::email::ImapFetch {
                mailbox: "INBOX",
                search_query: "UNSEEN",
                max_messages: 5,
                mark_seen: false,
                attachment_dir: dir.path(),
                workspace_root: dir.path(),
            },
            None,
            |_, _| true,
        )
        .await
        .unwrap();
        assert!(got.is_empty());
        let auth = seen
            .lock()
            .unwrap()
            .iter()
            .find(|l| l.contains("AUTHENTICATE"))
            .cloned()
            .unwrap();
        assert!(!auth.contains("LOGIN"));
        assert_eq!(
            decode_xoauth2(auth.rsplit(' ').next().unwrap()),
            "user=ana@example.com\u{1}auth=Bearer token-1\u{1}\u{1}"
        );

        // A refused token: the server sends a challenge, the client answers with an empty line.
        let (port, seen) = mail_server("* OK ready\r\n", |line| {
            if line.contains("AUTHENTICATE") {
                "+ eyJzdGF0dXMiOiI0MDEifQ==\r\n".into()
            } else if line.is_empty() {
                "A0001 NO AUTHENTICATE failed\r\n".into()
            } else {
                String::new()
            }
        })
        .await;
        let err = crate::email::fetch_imap_messages(
            &imap(port),
            crate::email::ImapFetch {
                mailbox: "INBOX",
                search_query: "UNSEEN",
                max_messages: 5,
                mark_seen: false,
                attachment_dir: dir.path(),
                workspace_root: dir.path(),
            },
            None,
            |_, _| true,
        )
        .await
        .unwrap_err();
        assert!(err.contains("XOAUTH2 failed"), "{err}");
        assert!(
            seen.lock().unwrap().iter().any(|l| l.is_empty()),
            "the client must answer the challenge"
        );

        // A host the connection may not talk to never gets the token.
        let err = access_token_for_host("test-conn", "mail.other.test")
            .await
            .unwrap_err();
        assert!(err.contains("not allowed"), "{err}");
    })
    .await;
}

#[tokio::test]
pub(super) async fn smtp_authenticates_with_xoauth2() {
    let (idp, _count, _seen) = token_server(Arc::new(|_p, _b, _n| {
        (200, json!({"access_token": "token-1", "expires_in": 3600}))
    }))
    .await;
    with_connection(connection(&idp, "client_credentials"), || async {
        let (port, seen) = mail_server("220 ready\r\n", |line| {
            if line.starts_with("EHLO") {
                "250 ok\r\n".into()
            } else if line.starts_with("AUTH XOAUTH2") {
                "235 authenticated\r\n".into()
            } else if line.starts_with("MAIL FROM") {
                "550 stop here\r\n".into()
            } else {
                String::new()
            }
        })
        .await;
        let cfg = crate::email::SmtpConfig {
            host: "127.0.0.1".into(),
            port,
            tls_mode: "none".into(),
            username: "ana@example.com".into(),
            password: String::new(),
            connection: "test-conn".into(),
        };
        let outbound = crate::email::OutboundEmail {
            from: "ana@example.com".into(),
            to: vec!["b@example.com".into()],
            cc: vec![],
            subject: "s".into(),
            body: "b".into(),
            html: false,
            in_reply_to: None,
            attachment_paths: vec![],
        };
        let raw = crate::email::build_rfc5322_email(&outbound).unwrap();
        let err = crate::email::send_smtp_email(&cfg, &outbound, &raw)
            .await
            .unwrap_err();
        assert!(
            err.contains("550"),
            "authentication passed and the mock refuses the sender: {err}"
        );
        let auth = seen
            .lock()
            .unwrap()
            .iter()
            .find(|l| l.starts_with("AUTH"))
            .cloned()
            .unwrap();
        assert_eq!(
            decode_xoauth2(auth.rsplit(' ').next().unwrap()),
            "user=ana@example.com\u{1}auth=Bearer token-1\u{1}\u{1}"
        );
    })
    .await;
}

/// A Streamable HTTP MCP server. `mode` decides how `tools/call` answers: "json" or "sse".
/// It requires `Bearer token-2` (token-1 is refused with 401) and records what it saw.
pub(super) async fn mcp_server(mode: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut read = 0;
                loop {
                    let n = socket.read(&mut buf[read..]).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    read += n;
                    let text = String::from_utf8_lossy(&buf[..read]).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text[..split]
                            .to_ascii_lowercase()
                            .lines()
                            .find_map(|l| {
                                l.strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if read >= split + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf[..read]).to_string();
                let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                let header = |name: &str| {
                    head.lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .starts_with(&format!("{name}:"))
                                .then(|| l[name.len() + 1..].trim().to_string())
                        })
                        .unwrap_or_default()
                };
                let method = body
                    .split("\"method\":\"")
                    .nth(1)
                    .and_then(|r| r.split('"').next())
                    .unwrap_or("")
                    .to_string();
                let id = body
                    .split("\"id\":")
                    .nth(1)
                    .and_then(|r| r.split([',', '}']).next())
                    .unwrap_or("0")
                    .trim()
                    .to_string();
                log.lock().unwrap().push(format!(
                    "{} auth={} session={} version={} extra={}",
                    if head.starts_with("DELETE") {
                        "DELETE"
                    } else {
                        &method
                    },
                    header("authorization"),
                    header("mcp-session-id"),
                    header("mcp-protocol-version"),
                    header("x-team")
                ));
                let reply = |status: &str, extra: &str, ctype: &str, payload: &str| {
                    format!("HTTP/1.1 {status}\r\n{extra}Content-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len())
                };
                let out = if header("authorization") != "Bearer token-2" {
                    reply("401 Unauthorized", "", "application/json", "{}")
                } else if head.starts_with("DELETE") {
                    reply("204 No Content", "", "text/plain", "")
                } else {
                    match method.as_str() {
                            "initialize" => reply("200 OK", "Mcp-Session-Id: sess-1\r\n", "application/json", &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{{}},\"serverInfo\":{{\"name\":\"t\",\"version\":\"1\"}}}}}}")),
                            "notifications/initialized" => reply("202 Accepted", "", "text/plain", ""),
                            "tools/list" => reply("200 OK", "", "application/json", &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"echo\",\"description\":\"d\",\"inputSchema\":{{\"type\":\"object\"}}}}]}}}}")),
                            "tools/call" if mode == "sse" => reply("200 OK", "", "text/event-stream", &format!("event: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{}}}}\r\n\r\nevent: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"id\":{id},\r\ndata: \"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"pong\"}}]}}}}\r\n\r\n")),
                            "tools/call" => reply("200 OK", "", "application/json", &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"pong\"}}]}}}}")),
                            _ => reply("400 Bad Request", "", "text/plain", "?"),
                        }
                };
                let _ = socket.write_all(out.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (base, seen)
}

#[tokio::test]
pub(super) async fn an_mcp_server_over_http_authenticates_keeps_its_session_and_reads_json_and_sse()
{
    std::env::set_var("LOORS_TEST_TEAM", "ops");
    for mode in ["json", "sse"] {
        let (idp, _count, _seen) = token_server(Arc::new(|_p, _b, n| {
            (
                200,
                json!({"access_token": format!("token-{}", n + 1), "expires_in": 3600}),
            )
        }))
        .await;
        let (mcp, seen) = mcp_server(mode).await;
        with_connection(connection(&idp, "client_credentials"), || async {
            let config = crate::mcp::McpServerConfig {
                name: "remote".into(),
                url: format!("{mcp}/mcp"),
                connection: "test-conn".into(),
                allow_private_network: true,
                headers: std::collections::HashMap::from([(
                    "X-Team".to_string(),
                    "${LOORS_TEST_TEAM}".to_string(),
                )]),
                ..Default::default()
            };
            let mut session = crate::mcp::McpSession::connect(&config, ".").await.unwrap();
            let tools = session.list_tools(&[]).await.unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(
                session
                    .call_tool("echo", json!({"text": "ping"}))
                    .await
                    .unwrap(),
                "pong",
                "{mode}"
            );
            session.abort();
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let log = seen.lock().unwrap().clone();
            assert!(
                log[0].starts_with("initialize auth=Bearer token-1"),
                "first token refused: {log:?}"
            );
            assert!(
                log[1].starts_with("initialize auth=Bearer token-2"),
                "renewed once: {log:?}"
            );
            assert!(
                log.iter().any(|l| l.starts_with("tools/call")
                    && l.contains("session=sess-1")
                    && l.contains("version=2025-03-26")
                    && l.contains("extra=ops")),
                "{log:?}"
            );
            assert!(
                log.iter()
                    .any(|l| l.starts_with("DELETE") && l.contains("session=sess-1")),
                "session closed: {log:?}"
            );
        })
        .await;
    }
}

#[tokio::test]
pub(super) async fn an_mcp_server_over_http_is_guarded() {
    let _serial = ENV_LOCK.lock().await;
    let base = crate::mcp::McpServerConfig {
        name: "remote".into(),
        ..Default::default()
    };
    let connect = |config: crate::mcp::McpServerConfig| async move {
        crate::mcp::McpSession::connect(&config, ".")
            .await
            .err()
            .unwrap_or_default()
    };
    // Private and loopback targets are blocked unless that server is explicitly allowed.
    let err = connect(crate::mcp::McpServerConfig {
        url: "https://localhost:9/mcp".into(),
        ..base.clone()
    })
    .await;
    assert!(err.contains("SSRF"), "{err}");
    let err = connect(crate::mcp::McpServerConfig {
        url: "http://10.1.2.3/mcp".into(),
        ..base.clone()
    })
    .await;
    assert!(err.contains("SSRF"), "{err}");
    // A private server over plain http never gets an OAuth token.
    let err = connect(crate::mcp::McpServerConfig {
        url: "http://10.1.2.3/mcp".into(),
        allow_private_network: true,
        connection: "c".into(),
        ..base.clone()
    })
    .await;
    assert!(err.contains("plain http"), "{err}");
    // Credentials in headers must come from the environment, and managed headers are refused.
    let err = connect(crate::mcp::McpServerConfig {
        url: "https://mcp.example.com/".into(),
        headers: [("X-Api-Key".to_string(), "hunter2".to_string())].into(),
        ..base.clone()
    })
    .await;
    assert!(err.contains("ENV_VAR"), "{err}");
    let err = connect(crate::mcp::McpServerConfig {
        url: "https://mcp.example.com/".into(),
        headers: [("Mcp-Session-Id".to_string(), "x".to_string())].into(),
        ..base.clone()
    })
    .await;
    assert!(err.contains("managed by Loors"), "{err}");
}
