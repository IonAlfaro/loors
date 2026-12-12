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

#[tokio::test]
async fn dialogs_popups_downloads_and_errors_are_observed() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r#"<!doctype html><title>Observed</title><body>
        <button id="alert" onclick="alert('Hello from the page')">Show alert</button>
        <button id="confirm" onclick="document.title = confirm('Sure?') ? 'yes' : 'no'">Ask</button>
        <button id="prompt" onclick="document.title = 'got:' + prompt('Name?', 'anon')">Prompt</button>
        <a id="blank" href="/second" target="_blank">Open second</a>
        <button id="dl" onclick="location.href='/report'">Download</button>
        <button id="boom" onclick="console.error('custom failure'); fetch('/missing')">Break</button>
        <script>setTimeout(() => { throw new Error('startup crash'); }, 50);</script></body>"#;
    let (port, server) = serve(vec![
        html(page),
        ("/second", "text/html", "<!doctype html><title>Second</title><h1>Second page</h1>".to_string()),
        ("/report", "application/octet-stream", "col1,col2\n1,2\n".to_string()),
    ])
    .await;
    let ws = Workspace::new("pr1");
    let url = format!("http://127.0.0.1:{port}/");
    let first = ws.run(json!({ "action": "goto", "url": url })).await;
    assert_eq!(first["ok"], true, "{first}");

    let agent = ws.run(json!({ "action": "evaluate", "script": "navigator.userAgent" })).await;
    assert!(!agent["eval_result"].as_str().unwrap().contains("Headless"), "{agent}");

    // Errors the page raised on its own are recorded by the observer, with no script injected into it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let broke = ws.run(json!({ "action": "click", "selector": "#boom" })).await;
    assert_eq!(broke["ok"], true, "{broke}");
    let console = broke["console_errors"].to_string();
    assert!(console.contains("custom failure") && console.contains("startup crash"), "{broke}");
    assert!(broke["network_errors"].to_string().contains("HTTP 404"), "{broke}");

    // An alert blocks the page; the call returns at once and says how to answer it.
    let started = std::time::Instant::now();
    let alert = ws.run(json!({ "action": "click", "selector": "#alert" })).await;
    assert!(started.elapsed() < Duration::from_secs(10), "an open dialog must not stall the call");
    assert_eq!(alert["dialog"]["type"], "alert", "{alert}");
    assert!(alert["dialog"]["message"].as_str().unwrap().contains("Hello from the page"));
    let blocked = ws.run(json!({ "action": "click", "selector": "#confirm" })).await;
    assert_eq!(blocked["ok"], false);
    assert!(blocked["error"].as_str().unwrap().contains("dialog"), "{blocked}");
    let cleared = ws.run(json!({ "action": "snapshot", "dialog": "accept" })).await;
    assert_eq!(cleared["ok"], true, "{cleared}");

    // confirm: dismissing answers false; prompt: accepting passes the typed answer.
    let ask = ws.run(json!({ "action": "click", "selector": "#confirm" })).await;
    assert_eq!(ask["dialog"]["type"], "confirm", "{ask}");
    let no = ws.run(json!({ "action": "snapshot", "dialog": "dismiss" })).await;
    assert_eq!(no["title"], "no", "{no}");
    let ask = ws.run(json!({ "action": "click", "selector": "#prompt" })).await;
    assert_eq!(ask["dialog"]["type"], "prompt", "{ask}");
    let named = ws.run(json!({ "action": "snapshot", "dialog": "accept", "text": "Loors" })).await;
    assert_eq!(named["title"], "got:Loors", "{named}");

    // A link that opens a new tab is reported, and the agent can move to it and back.
    let opened = ws.run(json!({ "action": "click", "selector": "#blank" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let new_tabs = opened["new_tabs"].as_array().expect("new_tabs missing");
    assert_eq!(new_tabs.len(), 1, "{opened}");
    let label = new_tabs[0]["tab"].as_str().unwrap().to_string();
    assert!(opened["tabs"].as_array().unwrap().len() == 2, "{opened}");
    let moved = ws.run(json!({ "action": "switch_tab", "tab": label })).await;
    assert_eq!(moved["ok"], true, "{moved}");
    assert_eq!(moved["title"], "Second", "{moved}");
    let closed = ws.run(json!({ "action": "close_tab" })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    let back = ws.run(json!({ "action": "snapshot" })).await;
    assert_eq!(back["url"], url, "closing a tab returns to the previous one: {back}");
    let alone = ws.run(json!({ "action": "close_tab" })).await;
    assert_eq!(alone["ok"], false, "the last tab cannot be closed: {alone}");
    let fresh = ws.run(json!({ "action": "new_tab", "url": format!("http://127.0.0.1:{port}/second") })).await;
    assert_eq!(fresh["title"], "Second", "{fresh}");
    let listed = ws.run(json!({ "action": "tabs" })).await;
    assert_eq!(listed["tabs"].as_array().unwrap().len(), 2, "{listed}");

    // A download is saved into the workspace and reported.
    ws.run(json!({ "action": "switch_tab", "tab": "t1" })).await;
    let got = ws.run(json!({ "action": "click", "selector": "#dl" })).await;
    let files = got["downloads"].as_array().expect("downloads missing");
    assert_eq!(files.len(), 1, "{got}");
    let rel = files[0]["file"].as_str().unwrap();
    assert!(rel.starts_with(".loors/downloads/"), "{rel}");
    assert_eq!(fs::read_to_string(ws.path.join(rel)).unwrap(), "col1,col2\n1,2\n");

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}
