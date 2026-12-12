//! End-to-end tests of the agent-facing browser actions, run against a real local Chromium.

use super::*;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// These tests drive the same process-wide browser session as `tests.rs`, so they share its lock.
use super::tests::BROWSER_TEST_LOCK as V2_LOCK;

/// A page served by the fixture server: path -> (content type, body, extra headers).
pub(super) type Route = (&'static str, &'static str, String);

/// Serves fixed routes on a free loopback port; returns the port and the server task.
pub(super) async fn serve(routes: Vec<Route>) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind fixture server");
    let port = listener.local_addr().unwrap().port();
    let routes = Arc::new(routes);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                let hit = routes.iter().find(|(p, _, _)| *p == path);
                let (status, ctype, body) = match hit {
                    Some((_, ctype, body)) => ("200 OK", *ctype, body.clone()),
                    None => ("404 Not Found", "text/plain", "not found".to_string()),
                };
                let extra = if ctype == "application/octet-stream" {
                    "Content-Disposition: attachment; filename=report.txt\r\n"
                } else {
                    ""
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}; charset=utf-8\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (port, task)
}

pub(super) fn html(body: &str) -> Route {
    ("/", "text/html", body.to_string())
}

pub(super) struct Workspace {
    pub path: PathBuf,
    pub as_str: String,
}

impl Workspace {
    pub fn new(tag: &str) -> Self {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let path = std::env::temp_dir().join(format!("loors-browser-{tag}-{ts}"));
        fs::create_dir_all(&path).unwrap();
        let as_str = path.to_string_lossy().to_string();
        Self { path, as_str }
    }
    pub async fn run(&self, args: Value) -> Value {
        let raw = run_browser_action(&self.as_str, &args).await;
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("non-JSON result ({e}): {raw}"))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn skip_without_browser() -> bool {
    if find_system_browser().is_none() && find_portable_browser().is_none() {
        eprintln!("Skipping browser e2e test: no local browser installed");
        return true;
    }
    false
}

struct Loopback;
impl Loopback {
    fn on() -> Self {
        ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.store(true, Ordering::SeqCst);
        Self
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.store(false, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn evaluate_async_chords_and_panel_scroll() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r#"<!doctype html><body style="margin:0">
        <input id="field" value="select me" style="margin:10px;width:200px">
        <div id="panel" style="margin:10px;height:120px;width:300px;overflow:auto;border:1px solid #000">
          <div style="height:1500px">tall content</div></div>
        <div style="height:3000px">page filler</div></body>"#;
    let (port, server) = serve(vec![html(page)]).await;
    let ws = Workspace::new("pr0");
    let url = format!("http://127.0.0.1:{port}/");
    let first = ws.run(json!({ "action": "goto", "url": url })).await;
    assert_eq!(first["ok"], true, "{first}");

    // An async script returns its value, and a thrown error is reported as one.
    let value = ws.run(json!({ "action": "evaluate", "script": "await new Promise(r => setTimeout(r, 50)); 6 * 7" })).await;
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["eval_result"], "42");
    let again = ws.run(json!({ "action": "evaluate", "script": "const dup = 1; dup" })).await;
    let again2 = ws.run(json!({ "action": "evaluate", "script": "const dup = 2; dup" })).await;
    assert_eq!(again["eval_result"], "1");
    assert_eq!(again2["eval_result"], "2", "a const may be declared again: {again2}");
    let boom = ws.run(json!({ "action": "evaluate", "script": "throw new Error('nope')" })).await;
    assert_eq!(boom["ok"], false);
    assert!(boom["error"].as_str().unwrap().contains("nope"), "{boom}");

    // Control+A selects the field's text, then typing replaces it.
    let focus = ws.run(json!({ "action": "evaluate", "script": "document.getElementById('field').focus(); 1" })).await;
    assert_eq!(focus["ok"], true);
    let all = ws.run(json!({ "action": "press", "key": "Control+A" })).await;
    assert_eq!(all["ok"], true, "{all}");
    let selected = ws
        .run(json!({ "action": "evaluate", "script": "const f = document.getElementById('field'); f.selectionStart + '-' + f.selectionEnd" }))
        .await;
    assert_eq!(selected["eval_result"], "0-9", "Control+A did not select: {selected}");

    // The wheel scrolls a panel under the pointer and the page elsewhere, and says when it is at the end.
    let panel = ws.run(json!({ "action": "scroll", "direction": "down", "x": 150, "y": 100, "amount": 300 })).await;
    assert!(panel["action_note"].as_str().unwrap().contains("Scrolled down"), "{panel}");
    let top = ws.run(json!({ "action": "evaluate", "script": "document.getElementById('panel').scrollTop" })).await;
    assert!(top["eval_result"].as_str().unwrap().parse::<f64>().unwrap() > 100.0, "panel did not move: {top}");
    let page_y = ws.run(json!({ "action": "evaluate", "script": "window.scrollY" })).await;
    assert_eq!(page_y["eval_result"], "0", "the page must not move when the panel scrolls");
    let page_scroll = ws.run(json!({ "action": "scroll", "direction": "down", "x": 600, "y": 400 })).await;
    assert!(page_scroll["action_note"].as_str().unwrap().contains("page"), "{page_scroll}");
    let end = ws.run(json!({ "action": "scroll", "direction": "down", "amount": 9000, "x": 600, "y": 400 })).await;
    let end2 = ws.run(json!({ "action": "scroll", "direction": "down", "x": 600, "y": 400 })).await;
    assert!(
        end2["action_note"].as_str().unwrap().contains("already at the end"),
        "{end} / {end2}"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}
