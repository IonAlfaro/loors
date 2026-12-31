//! End-to-end tests of the agent-facing browser actions, run against a real local Chromium.

use super::tabs::ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS;
use super::*;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// These tests drive the same process-wide browser session as `tests.rs`, so they share its lock.
use super::tests::BROWSER_TEST_LOCK as V2_LOCK;

/// A page served by the fixture server: path -> (content type, body, extra headers).
pub(super) type Route = (&'static str, &'static str, String);

/// Serves fixed routes on a free loopback port; returns the port and the server task.
pub(super) async fn serve(routes: Vec<Route>) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture server");
    let port = listener.local_addr().unwrap().port();
    let routes = Arc::new(routes);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .to_string();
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
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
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
    let again = ws
        .run(json!({ "action": "evaluate", "script": "const dup = 1; dup" }))
        .await;
    let again2 = ws
        .run(json!({ "action": "evaluate", "script": "const dup = 2; dup" }))
        .await;
    assert_eq!(again["eval_result"], "1");
    assert_eq!(
        again2["eval_result"], "2",
        "a const may be declared again: {again2}"
    );
    let boom = ws
        .run(json!({ "action": "evaluate", "script": "throw new Error('nope')" }))
        .await;
    assert_eq!(boom["ok"], false);
    assert!(boom["error"].as_str().unwrap().contains("nope"), "{boom}");

    // Control+A selects the field's text, then typing replaces it.
    let focus = ws.run(json!({ "action": "evaluate", "script": "document.getElementById('field').focus(); 1" })).await;
    assert_eq!(focus["ok"], true);
    let all = ws
        .run(json!({ "action": "press", "key": "Control+A" }))
        .await;
    assert_eq!(all["ok"], true, "{all}");
    let selected = ws
        .run(json!({ "action": "evaluate", "script": "const f = document.getElementById('field'); f.selectionStart + '-' + f.selectionEnd" }))
        .await;
    assert_eq!(
        selected["eval_result"], "0-9",
        "Control+A did not select: {selected}"
    );

    // The wheel scrolls a panel under the pointer and the page elsewhere, and says when it is at the end.
    let panel = ws
        .run(json!({ "action": "scroll", "direction": "down", "x": 150, "y": 100, "amount": 300 }))
        .await;
    assert!(
        panel["action_note"]
            .as_str()
            .unwrap()
            .contains("Scrolled down"),
        "{panel}"
    );
    let top = ws
        .run(
            json!({ "action": "evaluate", "script": "document.getElementById('panel').scrollTop" }),
        )
        .await;
    assert!(
        top["eval_result"].as_str().unwrap().parse::<f64>().unwrap() > 100.0,
        "panel did not move: {top}"
    );
    let page_y = ws
        .run(json!({ "action": "evaluate", "script": "window.scrollY" }))
        .await;
    assert_eq!(
        page_y["eval_result"], "0",
        "the page must not move when the panel scrolls"
    );
    let page_scroll = ws
        .run(json!({ "action": "scroll", "direction": "down", "x": 600, "y": 400 }))
        .await;
    assert!(
        page_scroll["action_note"]
            .as_str()
            .unwrap()
            .contains("page"),
        "{page_scroll}"
    );
    let end = ws
        .run(json!({ "action": "scroll", "direction": "down", "amount": 9000, "x": 600, "y": 400 }))
        .await;
    let end2 = ws
        .run(json!({ "action": "scroll", "direction": "down", "x": 600, "y": 400 }))
        .await;
    assert!(
        end2["action_note"]
            .as_str()
            .unwrap()
            .contains("already at the end"),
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
        (
            "/second",
            "text/html",
            "<!doctype html><title>Second</title><h1>Second page</h1>".to_string(),
        ),
        (
            "/report",
            "application/octet-stream",
            "col1,col2\n1,2\n".to_string(),
        ),
    ])
    .await;
    let ws = Workspace::new("pr1");
    let url = format!("http://127.0.0.1:{port}/");
    let first = ws.run(json!({ "action": "goto", "url": url })).await;
    assert_eq!(first["ok"], true, "{first}");

    let agent = ws
        .run(json!({ "action": "evaluate", "script": "navigator.userAgent" }))
        .await;
    assert!(
        !agent["eval_result"].as_str().unwrap().contains("Headless"),
        "{agent}"
    );

    // Errors the page raised on its own are recorded by the observer, with no script injected into it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let broke = ws
        .run(json!({ "action": "click", "selector": "#boom" }))
        .await;
    assert_eq!(broke["ok"], true, "{broke}");
    let console = broke["console_errors"].to_string();
    assert!(
        console.contains("custom failure") && console.contains("startup crash"),
        "{broke}"
    );
    assert!(
        broke["network_errors"].to_string().contains("HTTP 404"),
        "{broke}"
    );

    // An alert blocks the page; the call returns at once and says how to answer it.
    let started = std::time::Instant::now();
    let alert = ws
        .run(json!({ "action": "click", "selector": "#alert" }))
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "an open dialog must not stall the call"
    );
    assert_eq!(alert["dialog"]["type"], "alert", "{alert}");
    assert!(alert["dialog"]["message"]
        .as_str()
        .unwrap()
        .contains("Hello from the page"));
    let blocked = ws
        .run(json!({ "action": "click", "selector": "#confirm" }))
        .await;
    assert_eq!(blocked["ok"], false);
    assert!(
        blocked["error"].as_str().unwrap().contains("dialog"),
        "{blocked}"
    );
    let cleared = ws
        .run(json!({ "action": "snapshot", "dialog": "accept" }))
        .await;
    assert_eq!(cleared["ok"], true, "{cleared}");

    // confirm: dismissing answers false; prompt: accepting passes the typed answer.
    let ask = ws
        .run(json!({ "action": "click", "selector": "#confirm" }))
        .await;
    assert_eq!(ask["dialog"]["type"], "confirm", "{ask}");
    let no = ws
        .run(json!({ "action": "snapshot", "dialog": "dismiss" }))
        .await;
    assert_eq!(no["title"], "no", "{no}");
    let ask = ws
        .run(json!({ "action": "click", "selector": "#prompt" }))
        .await;
    assert_eq!(ask["dialog"]["type"], "prompt", "{ask}");
    let named = ws
        .run(json!({ "action": "snapshot", "dialog": "accept", "text": "Loors" }))
        .await;
    assert_eq!(named["title"], "got:Loors", "{named}");

    // A link that opens a new tab is reported, and the agent can move to it and back.
    let opened = ws
        .run(json!({ "action": "click", "selector": "#blank" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let new_tabs = opened["new_tabs"].as_array().expect("new_tabs missing");
    assert_eq!(new_tabs.len(), 1, "{opened}");
    let label = new_tabs[0]["tab"].as_str().unwrap().to_string();
    assert!(opened["tabs"].as_array().unwrap().len() == 2, "{opened}");
    let moved = ws
        .run(json!({ "action": "switch_tab", "tab": label }))
        .await;
    assert_eq!(moved["ok"], true, "{moved}");
    assert_eq!(moved["title"], "Second", "{moved}");
    let closed = ws.run(json!({ "action": "close_tab" })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    let back = ws.run(json!({ "action": "snapshot" })).await;
    assert_eq!(
        back["url"], url,
        "closing a tab returns to the previous one: {back}"
    );
    let alone = ws.run(json!({ "action": "close_tab" })).await;
    assert_eq!(alone["ok"], false, "the last tab cannot be closed: {alone}");
    let fresh = ws
        .run(json!({ "action": "new_tab", "url": format!("http://127.0.0.1:{port}/second") }))
        .await;
    assert_eq!(fresh["title"], "Second", "{fresh}");
    let listed = ws.run(json!({ "action": "tabs" })).await;
    assert_eq!(listed["tabs"].as_array().unwrap().len(), 2, "{listed}");

    // A download is saved into the workspace and reported.
    ws.run(json!({ "action": "switch_tab", "tab": "t1" })).await;
    let got = ws
        .run(json!({ "action": "click", "selector": "#dl" }))
        .await;
    let files = got["downloads"].as_array().expect("downloads missing");
    assert_eq!(files.len(), 1, "{got}");
    let rel = files[0]["file"].as_str().unwrap();
    assert!(rel.starts_with(".loors/downloads/"), "{rel}");
    assert_eq!(
        fs::read_to_string(ws.path.join(rel)).unwrap(),
        "col1,col2\n1,2\n"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn snapshot_refs_frames_shadow_and_stale_errors() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Refs</title><body style="margin:0">
        <h1>Shop</h1>
        <div role="button" id="rb" onclick="document.title='role-button'">Div button</div>
        <div id="cl" style="cursor:pointer" onclick="document.title='clickable'">Click this div</div>
        <p style="width:60px"><a id="wrap" href="#w" onclick="document.title='wrapped'">a long wrapped link text</a></p>
        <div id="host"></div>
        <button onclick="document.title='first'">Save</button>
        <button onclick="document.title='second'">Save</button>
        <iframe id="same" title="Same site" src="/inner" width="300" height="80"></iframe>
        <iframe id="cross" title="Cross site" width="300" height="80"></iframe>
        <div style="height:2500px"></div><button id="far">Far away</button>
        <script>
          document.getElementById('cross').src = 'http://localhost:' + location.port + '/inner';
          const root = document.getElementById('host').attachShadow({mode: 'open'});
          root.innerHTML = '<button id="sb" onclick="document.title=\'shadow\'">Shadow go</button>';
        </script></body>"##;
    let inner = r#"<!doctype html><body><input aria-label="Inner field"><button onclick="document.title='inner'">Inner go</button></body>"#;
    let (served, server) =
        serve(vec![html(page), ("/inner", "text/html", inner.to_string())]).await;
    let ws = Workspace::new("pr2");
    let url = format!("http://127.0.0.1:{served}/");
    let first = ws.run(json!({ "action": "goto", "url": url })).await;
    assert_eq!(first["ok"], true, "{first}");
    tokio::time::sleep(Duration::from_millis(600)).await;
    let snap = ws.run(json!({ "action": "snapshot" })).await;
    let outline = snap["snapshot"].as_str().unwrap().to_string();
    eprintln!("{outline}");
    assert!(outline.contains("heading \"Shop\""), "{outline}");
    assert!(outline.contains("button \"Div button\""), "{outline}");
    assert!(
        outline.contains("clickable \"Click this div\""),
        "{outline}"
    );
    assert!(outline.contains("button \"Shadow go\""), "{outline}");
    assert!(
        outline.contains("textbox \"Inner field\""),
        "same-site frame content: {outline}"
    );
    assert!(
        outline.matches("button \"Inner go\"").count() == 2,
        "both frames are listed: {outline}"
    );
    assert!(
        !outline.contains("Far away"),
        "viewport scope hides what is below: {outline}"
    );

    // Clicks reach the div with a role, the plain clickable div, the wrapped link and the shadow button.
    for (target, title) in [
        ("role=button[name=\"Div button\"]", "role-button"),
        ("text=Click this div", "clickable"),
        ("text=a long wrapped", "wrapped"),
        ("role=button[name=\"Shadow go\"]", "shadow"),
    ] {
        let res = ws
            .run(json!({ "action": "click", "selector": target }))
            .await;
        assert_eq!(res["ok"], true, "{target}: {res}");
        assert!(
            res.get("error").map(|e| e.is_null()).unwrap_or(true),
            "{target}: {res}"
        );
        let t = ws
            .run(json!({ "action": "evaluate", "script": "document.title" }))
            .await;
        assert_eq!(t["eval_result"], title, "{target}: {res}");
    }

    // Two controls with the same name are ambiguous and the error lists refs.
    let amb = ws
        .run(json!({ "action": "click", "selector": "role=button[name=\"Save\"]" }))
        .await;
    assert_eq!(amb["ok"], false, "{amb}");
    assert!(
        amb["error"].as_str().unwrap().contains("matches 2"),
        "{amb}"
    );
    let nth = ws
        .run(json!({ "action": "click", "selector": "role=button[name=\"Save\"] >> nth=1" }))
        .await;
    assert_eq!(nth["ok"], true, "{nth}");
    let t = ws
        .run(json!({ "action": "evaluate", "script": "document.title" }))
        .await;
    assert_eq!(t["eval_result"], "second");

    // Refs inside both kinds of frame can be used, and typing into them works.
    let inner_refs: Vec<u32> = outline
        .lines()
        .filter(|l| l.contains("textbox \"Inner field\""))
        .filter_map(|l| l.trim().strip_prefix('[')?.split(']').next()?.parse().ok())
        .collect();
    assert_eq!(inner_refs.len(), 2, "{outline}");
    for r in &inner_refs {
        let typed = ws
            .run(json!({ "action": "type", "selector": format!("[{r}]"), "text": "hello frame" }))
            .await;
        assert_eq!(typed["ok"], true, "ref {r}: {typed}");
        assert!(typed["error"].is_null(), "ref {r}: {typed}");
    }
    let go_refs: Vec<u32> = outline
        .lines()
        .filter(|l| l.contains("button \"Inner go\""))
        .filter_map(|l| l.trim().strip_prefix('[')?.split(']').next()?.parse().ok())
        .collect();
    for r in &go_refs {
        let clicked = ws
            .run(json!({ "action": "click", "selector": r.to_string() }))
            .await;
        assert_eq!(clicked["ok"], true, "frame ref {r}: {clicked}");
        assert!(clicked["error"].is_null(), "frame ref {r}: {clicked}");
    }

    // Full scope lists the rest of the page; refs keep their numbers.
    let full = ws
        .run(json!({ "action": "snapshot", "scope": "full" }))
        .await;
    let full_text = full["snapshot"].as_str().unwrap();
    assert!(full_text.contains("button \"Far away\""), "{full_text}");
    let div_ref = |text: &str| {
        text.lines()
            .find(|l| l.contains("button \"Div button\""))
            .map(str::to_string)
    };
    assert_eq!(
        div_ref(&outline).map(|l| l.trim().to_string()),
        div_ref(full_text).map(|l| l.trim().to_string()),
        "refs keep their numbers"
    );

    // After navigating, an old ref is stale and the error says so.
    let old = outline
        .lines()
        .find(|l| l.contains("button \"Div button\""))
        .and_then(|l| {
            l.trim()
                .strip_prefix('[')?
                .split(']')
                .next()?
                .parse::<u32>()
                .ok()
        })
        .unwrap();
    ws.run(json!({ "action": "goto", "url": format!("http://127.0.0.1:{served}/inner") }))
        .await;
    let stale = ws
        .run(json!({ "action": "click", "selector": format!("[{old}]") }))
        .await;
    assert_eq!(stale["ok"], false, "{stale}");
    assert!(
        stale["error"].as_str().unwrap().contains("stale"),
        "{stale}"
    );
    let unknown = ws
        .run(json!({ "action": "click", "selector": "[9999]" }))
        .await;
    assert!(
        unknown["error"].as_str().unwrap().contains("Unknown ref"),
        "{unknown}"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn dblclick_drag_upload_and_scroll_on_a_ref() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Actions</title><body style="margin:0">
        <button id="dbl" ondblclick="document.title='double'">Double me</button>
        <div id="src" style="width:80px;height:40px;background:#ccc;user-select:none">Piece</div>
        <div id="dst" style="width:120px;height:60px;background:#9cf;margin-top:20px">Drop here</div>
        <input id="up" type="file" aria-label="Upload report" onchange="document.getElementById('names').textContent = Array.from(this.files).map(f => f.name).join(',')">
        <p id="names"></p>
        <div id="panel" aria-label="Log" style="height:80px;overflow:auto;border:1px solid #000">
          <div style="height:900px">tall</div><button id="deep">Deep button</button></div>
        <script>
          const src = document.getElementById('src'), dst = document.getElementById('dst');
          let down = false;
          src.addEventListener('mousedown', () => down = true);
          dst.addEventListener('mouseup', () => { if (down) document.title = 'dropped'; down = false; });
          window.addEventListener('mouseup', () => down = false);
        </script></body>"##;
    let (port, server) = serve(vec![html(page)]).await;
    let ws = Workspace::new("pr3");
    std::fs::write(ws.path.join("report.txt"), "hello").unwrap();
    let url = format!("http://127.0.0.1:{port}/");
    let first = ws.run(json!({ "action": "goto", "url": url })).await;
    assert_eq!(first["ok"], true, "{first}");
    let title = |r: Value| r["title"].as_str().unwrap_or("").to_string();

    let dbl = ws
        .run(json!({ "action": "dblclick", "selector": "text=Double me" }))
        .await;
    assert_eq!(dbl["ok"], true, "{dbl}");
    assert_eq!(title(dbl), "double");

    let drag = ws
        .run(json!({ "action": "drag", "selector": "text=Piece", "to": "text=Drop here" }))
        .await;
    assert_eq!(drag["ok"], true, "{drag}");
    assert_eq!(title(drag.clone()), "dropped", "{drag}");

    let up = ws
        .run(json!({ "action": "set_files", "selector": "#up", "files": ["report.txt"] }))
        .await;
    assert_eq!(up["ok"], true, "{up}");
    assert!(
        up["action_note"].as_str().unwrap().contains("Attached 1"),
        "{up}"
    );
    let names = ws.run(json!({ "action": "evaluate", "script": "document.getElementById('names').textContent" })).await;
    assert_eq!(names["eval_result"], "report.txt");
    let outside = ws
        .run(json!({ "action": "set_files", "selector": "#up", "files": ["../secret.txt"] }))
        .await;
    assert_eq!(outside["ok"], false, "{outside}");
    let not_input = ws
        .run(
            json!({ "action": "set_files", "selector": "text=Double me", "files": ["report.txt"] }),
        )
        .await;
    assert!(
        not_input["error"]
            .as_str()
            .unwrap()
            .contains("not a file input"),
        "{not_input}"
    );

    // Scrolling "on" an element scrolls the panel that holds it, not the page.
    let panel = ws
        .run(
            json!({ "action": "scroll", "selector": "#panel", "direction": "down", "amount": 400 }),
        )
        .await;
    assert!(
        panel["action_note"]
            .as_str()
            .unwrap()
            .contains("Scrolled down"),
        "{panel}"
    );
    let top = ws
        .run(
            json!({ "action": "evaluate", "script": "document.getElementById('panel').scrollTop" }),
        )
        .await;
    assert!(
        top["eval_result"].as_str().unwrap().parse::<f64>().unwrap() > 100.0,
        "{top}"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn waits_are_driven_by_conditions_not_delays() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Waits</title><body>
        <button id="go" onclick="setTimeout(() => { const b = document.createElement('button'); b.textContent = 'Late button'; document.body.appendChild(b); document.getElementById('spin').remove(); }, 900)">Start</button>
        <p id="spin">Loading…</p>
        <button id="redir" onclick="setTimeout(() => location.href = '/done', 500)">Redirect</button></body>"##;
    let (port, server) = serve(vec![
        html(page),
        (
            "/done",
            "text/html",
            "<!doctype html><title>Done</title><h1>All done</h1>".to_string(),
        ),
    ])
    .await;
    let ws = Workspace::new("pr4");
    let url = format!("http://127.0.0.1:{port}/");
    assert_eq!(
        ws.run(json!({ "action": "goto", "url": url })).await["ok"],
        true
    );

    let started = std::time::Instant::now();
    ws.run(json!({ "action": "click", "selector": "text=Start" }))
        .await;
    let appear = ws
        .run(json!({ "action": "wait", "selector": "text=Late button", "timeout": 8000 }))
        .await;
    assert_eq!(appear["ok"], true, "{appear}");
    assert!(
        appear["snapshot"].as_str().unwrap().contains("Late button"),
        "{appear}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "waited far too long"
    );

    let gone = ws
        .run(json!({ "action": "wait", "text": "Loading", "state": "hidden", "timeout": 3000 }))
        .await;
    assert_eq!(gone["ok"], true, "{gone}");

    ws.run(json!({ "action": "click", "selector": "text=Redirect" }))
        .await;
    let moved = ws
        .run(json!({ "action": "wait", "until_url": "/done", "timeout": 8000 }))
        .await;
    assert_eq!(moved["ok"], true, "{moved}");
    assert!(
        moved["snapshot"].as_str().unwrap().contains("All done"),
        "{moved}"
    );

    let by_script = ws
        .run(json!({ "action": "wait", "script": "document.title === 'Done'" }))
        .await;
    assert_eq!(by_script["ok"], true, "{by_script}");

    let timeout = ws
        .run(json!({ "action": "wait", "selector": "text=Never exists", "timeout": 700 }))
        .await;
    assert_eq!(timeout["ok"], false, "{timeout}");
    assert!(
        timeout["error"].as_str().unwrap().contains("Timed out"),
        "{timeout}"
    );
    let none = ws.run(json!({ "action": "wait" })).await;
    assert!(
        none["error"]
            .as_str()
            .unwrap()
            .contains("exactly one condition"),
        "{none}"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn a_batch_of_steps_runs_in_order_and_stops_at_the_first_failure() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Batch</title><body>
        <label>Email <input id="email"></label>
        <button onclick="document.title = 'sent:' + document.getElementById('email').value">Send</button></body>"##;
    let (port, server) = serve(vec![html(page)]).await;
    let ws = Workspace::new("pr5");
    let url = format!("http://127.0.0.1:{port}/");
    let snap = ws.run(json!({ "action": "goto", "url": url })).await;
    let outline = snap["snapshot"].as_str().unwrap().to_string();
    let ref_of = |needle: &str| -> String {
        let line = outline
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle} in {outline}"));
        line.trim()
            .split(']')
            .next()
            .unwrap()
            .trim_start_matches('[')
            .to_string()
    };
    let (email, send) = (ref_of("textbox"), ref_of("button \"Send\""));

    // Refs from the snapshot work through the whole batch, and only the last step is observed.
    let batch = ws
        .run(json!({ "steps": [
            { "action": "type", "selector": email, "text": "ana@example.com" },
            { "action": "click", "selector": send },
        ]}))
        .await;
    assert_eq!(batch["ok"], true, "{batch}");
    assert_eq!(batch["steps_done"], 2, "{batch}");
    assert_eq!(batch["title"], "sent:ana@example.com", "{batch}");
    assert_eq!(batch["steps"].as_array().unwrap().len(), 1, "{batch}");
    assert!(
        batch["snapshot"].as_str().unwrap().contains("Send"),
        "{batch}"
    );

    // A failing step stops the batch; the steps after it do not run.
    let failing = ws
        .run(json!({ "steps": [
            { "action": "click", "selector": "text=No such control" },
            { "action": "evaluate", "script": "document.title = 'must not run'" },
        ]}))
        .await;
    assert_eq!(failing["ok"], false, "{failing}");
    assert_eq!(failing["failed_step"], 1, "{failing}");
    assert_eq!(failing["steps_done"], 0, "{failing}");
    let title = ws
        .run(json!({ "action": "evaluate", "script": "document.title" }))
        .await;
    assert_eq!(title["eval_result"], "sent:ana@example.com", "{title}");

    let too_many = ws
        .run(json!({ "steps": vec![json!({ "action": "snapshot" }); 13] }))
        .await;
    assert_eq!(too_many["ok"], false);
    let nested = ws.run(json!({ "steps": [{ "steps": [] }] })).await;
    assert_eq!(nested["ok"], false);

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn handoff_waits_for_the_user_and_leaves_the_browser_free() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Login</title><body><h1>Sign in to continue</h1>
        <button onclick="document.title='signed-in'">Pretend sign in</button></body>"##;
    let (port, server) = serve(vec![html(page)]).await;
    let ws = Workspace::new("pr6");
    let url = format!("http://127.0.0.1:{port}/");
    assert_eq!(
        ws.run(json!({ "action": "goto", "url": url, "__session_id": "s-handoff" }))
            .await["ok"],
        true
    );

    type Seen = Vec<(String, Option<String>)>;
    let events: Arc<Mutex<Seen>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    set_browser_frame_listener(move |ev| {
        if ev.action == "handoff" {
            sink.lock()
                .unwrap()
                .push((ev.session_id.clone(), ev.target_label.clone()));
        }
    });

    let workspace = ws.as_str.clone();
    let waiting = tokio::spawn(async move {
        run_browser_action(
            &workspace,
            &json!({ "action": "handoff", "text": "Please sign in", "timeout": 60000, "__session_id": "s-handoff" }),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!waiting.is_finished(), "the call must wait for the user");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[("s-handoff".to_string(), Some("Please sign in".to_string()))]
    );

    // The user works in the panel meanwhile: the panel's own commands are not blocked.
    let ui = browser_interact(BrowserInteractRequest {
        action: "status".into(),
        url: None,
        x: None,
        y: None,
        button: None,
        click_count: None,
        delta_x: None,
        delta_y: None,
        text: None,
        key: None,
        code: None,
        modifiers: None,
        width: None,
        height: None,
        device_scale_factor: None,
        tab_id: None,
        session_id: Some("s-handoff".into()),
    })
    .await;
    assert!(
        ui.is_ok(),
        "the panel must stay usable during a handoff: {ui:?}"
    );

    // A second handoff cannot be opened on top of the first.
    let second = ws
        .run(json!({ "action": "handoff", "__session_id": "s-handoff" }))
        .await;
    assert_eq!(second["ok"], false, "{second}");

    let done = browser_interact(BrowserInteractRequest {
        action: "resume".into(),
        url: None,
        x: None,
        y: None,
        button: None,
        click_count: None,
        delta_x: None,
        delta_y: None,
        text: None,
        key: None,
        code: None,
        modifiers: None,
        width: None,
        height: None,
        device_scale_factor: None,
        tab_id: None,
        session_id: Some("s-handoff".into()),
    })
    .await;
    assert!(done.is_ok());
    let result: Value = serde_json::from_str(
        &tokio::time::timeout(Duration::from_secs(20), waiting)
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result["handoff"], "resumed", "{result}");
    assert!(
        result["snapshot"]
            .as_str()
            .unwrap()
            .contains("Pretend sign in"),
        "{result}"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn answering_a_dialog_and_acting_in_the_same_call_does_not_hang() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Support</title><body>
        <button onclick="window.open('/help','_blank'); document.title = confirm('Keep this page?') ? 'kept' : 'left'">Get help code</button></body>"##;
    let (port, server) = serve(vec![
        html(page),
        (
            "/help",
            "text/html",
            "<!doctype html><title>Help</title><p>code HLP-8842</p>".to_string(),
        ),
    ])
    .await;
    let ws = Workspace::new("dialog-click");
    let url = format!("http://127.0.0.1:{port}/");
    let first = ws.run(json!({ "action": "goto", "url": url })).await;
    assert_eq!(first["ok"], true, "{first}");
    let target = first["snapshot"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("Get help code"))
        .unwrap()
        .trim()
        .split(']')
        .next()
        .unwrap()
        .trim_start_matches('[')
        .to_string();

    let opened = ws
        .run(json!({ "action": "click", "selector": &target }))
        .await;
    assert!(opened["dialog"].is_object(), "{opened}");

    let started = std::time::Instant::now();
    let both = ws
        .run(json!({ "action": "click", "selector": &target, "dialog": "accept" }))
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "answering and acting together must not hang: {both}"
    );
    // The accepted confirm opened the help page, and the click that came with it opened another dialog.
    assert!(
        both["dialog"].is_object(),
        "the second click asks again: {both}"
    );
    let after = ws.run(json!({ "action": "tabs" })).await;
    assert!(
        after["tabs"].to_string().contains("/help"),
        "the popup must be listed: {after}"
    );
    let answered = ws
        .run(json!({ "action": "snapshot", "dialog": "dismiss" }))
        .await;
    assert_eq!(answered["ok"], true, "{answered}");
    let title = ws
        .run(json!({ "action": "evaluate", "script": "document.title" }))
        .await;
    assert_eq!(
        title["eval_result"], "left",
        "the page must answer once the dialog is dismissed: {title}"
    );
    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn window_open_from_a_click_leaves_the_page_responsive() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Opener</title><body>
        <button onclick="window.open('/help','_blank')">Open help</button></body>"##;
    let (port, server) = serve(vec![
        html(page),
        (
            "/help",
            "text/html",
            "<!doctype html><title>Help</title><p>code HLP-8842</p>".to_string(),
        ),
    ])
    .await;
    let ws = Workspace::new("window-open");
    let first = ws
        .run(json!({ "action": "goto", "url": format!("http://127.0.0.1:{port}/") }))
        .await;
    let target = first["snapshot"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("Open help"))
        .unwrap()
        .trim()
        .split(']')
        .next()
        .unwrap()
        .trim_start_matches('[')
        .to_string();
    let clicked = ws
        .run(json!({ "action": "click", "selector": &target }))
        .await;
    eprintln!(
        "OPEN click ok={} err={} tabs={} new={}",
        clicked["ok"], clicked["error"], clicked["tabs"], clicked["new_tabs"]
    );
    let t0 = std::time::Instant::now();
    let ev = ws
        .run(json!({ "action": "evaluate", "script": "1 + 1" }))
        .await;
    eprintln!(
        "OPEN eval {:?} in {:?} err={}",
        ev["eval_result"],
        t0.elapsed(),
        ev["error"]
    );
    assert!(
        t0.elapsed() < Duration::from_secs(10),
        "the opener hangs after window.open"
    );
    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

#[tokio::test]
async fn tab_status_limit_subtree_and_next_step_hints() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let page = r##"<!doctype html><title>Hints</title><body>
        <nav><button>Menu item</button></nav>
        <section aria-label="Cart"><button>Pay now</button><button disabled>Place order</button></section>
        <iframe srcdoc="<button>Inside frame</button>"></iframe></body>"##;
    let (port, server) = serve(vec![html(page)]).await;
    let ws = Workspace::new("tab-status");
    let first = ws
        .run(json!({ "action": "goto", "url": format!("http://127.0.0.1:{port}/") }))
        .await;
    let outline = first["snapshot"].as_str().unwrap().to_string();
    let ref_of = |text: &str, needle: &str| -> String {
        text.lines()
            .find(|l| l.contains(needle))
            .and_then(|l| l.trim().strip_prefix('['))
            .and_then(|l| l.split(']').next())
            .unwrap_or_else(|| panic!("no {needle} in {text}"))
            .to_string()
    };

    // A subtree snapshot of a ref inside the frame lists that frame's content only.
    let inner = ref_of(&outline, "Inside frame");
    let sub = ws
        .run(json!({ "action": "snapshot", "selector": &inner }))
        .await;
    let sub_text = sub["snapshot"].as_str().unwrap();
    assert!(sub_text.contains("Inside frame"), "{sub_text}");
    assert!(!sub_text.contains("Menu item"), "{sub_text}");

    // Hints that say what to do next.
    let disabled = ws
        .run(json!({ "action": "click", "selector": "text=Place order" }))
        .await;
    let msg = disabled["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains("disabled") && msg.contains("fill"),
        "{disabled}"
    );
    let missing = ws
        .run(json!({ "action": "click", "selector": "text=Nothing like this" }))
        .await;
    assert!(
        missing["error"]
            .as_str()
            .unwrap_or_default()
            .contains("use wait"),
        "{missing}"
    );

    // The tab list comes with a one-line status, and the number of tabs is capped.
    let mut last = json!({});
    for _ in 0..12 {
        last = ws.run(json!({ "action": "new_tab" })).await;
        if last["ok"] == false {
            break;
        }
    }
    assert_eq!(last["ok"], false, "the limit must stop new tabs: {last}");
    assert!(
        last["error"].as_str().unwrap().contains("Tab limit"),
        "{last}"
    );
    let tabs = ws.run(json!({ "action": "tabs" })).await;
    let status = tabs["tabs_status"].as_str().unwrap();
    assert!(
        status.contains("8 tabs open") && status.contains("close_tab"),
        "{status}"
    );

    ws.run(json!({ "action": "close" })).await;
    server.abort();
}

/// A window size lasts one call: the next one, maybe of another agent, sees the normal window.
#[tokio::test]
async fn a_call_can_see_the_page_in_a_small_window() {
    if skip_without_browser() {
        return;
    }
    let _lock = V2_LOCK.lock().await;
    let _loop = Loopback::on();
    let (port, server) = serve(vec![html("<!doctype html><title>Small</title><style>#menu{display:none}@media(max-width:800px){#menu{display:block}}</style><button id=menu>Menu</button><p>Text</p>")]).await;
    let url = format!("http://127.0.0.1:{port}/");
    let ws = Workspace::new("window-size");
    let normal = ws.run(json!({ "action": "goto", "url": url })).await;
    let small = ws
        .run(json!({ "action": "screenshot", "width": 768 }))
        .await;
    let batch = ws
        .run(json!({ "width": 390, "height": 700, "steps": [{ "action": "snapshot" }, { "action": "evaluate", "script": "innerWidth + 'x' + innerHeight" }] }))
        .await;
    let after = ws
        .run(json!({ "action": "evaluate", "script": "innerWidth" }))
        .await;
    shutdown_browser().await;
    server.abort();

    assert!(
        !normal["snapshot"].as_str().unwrap().contains("Menu"),
        "{normal}"
    );
    assert!(
        small["snapshot"].as_str().unwrap().contains("Menu"),
        "{small}"
    );
    assert_eq!(small["viewport"]["width"], 768);
    assert!(
        batch["eval_result"].to_string().contains("390x700"),
        "{batch}"
    );
    assert!(
        after["eval_result"]
            .to_string()
            .contains(&normal["viewport"]["width"].to_string()),
        "{after}"
    );
}

/// The pane reports its size while the agent holds the browser: the report must not wait for it,
/// and the agent's next action must use that size.
#[tokio::test]
async fn the_pane_size_is_stored_while_the_agent_drives() {
    let _browser = V2_LOCK.lock().await;
    let before = get_preferred_viewport();
    let driving = session_mutex().lock().await;
    let report = tokio::time::timeout(
        Duration::from_secs(2),
        browser_interact(BrowserInteractRequest {
            action: "viewport".into(),
            url: None,
            x: None,
            y: None,
            button: None,
            click_count: None,
            delta_x: None,
            delta_y: None,
            text: None,
            key: None,
            code: None,
            modifiers: None,
            width: Some(1111),
            height: Some(777),
            device_scale_factor: Some(1.25),
            tab_id: None,
            session_id: Some("s-viewport".into()),
        }),
    )
    .await
    .expect("the report must not wait for the browser");
    drop(driving);
    let stored = get_preferred_viewport();
    set_preferred_viewport(before.0, before.1, before.2);
    assert!(report.is_ok());
    assert_eq!(stored, (1111, 777, 1.25));
}
