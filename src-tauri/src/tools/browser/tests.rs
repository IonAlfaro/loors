use super::tabs::ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS;
use super::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// Both tests drive and close the same process-wide browser session.
pub(super) static BROWSER_TEST_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

#[tokio::test]
async fn browser_action_rejects_screenshot_paths_outside_workspace() {
    let workspace = std::env::current_dir().unwrap();
    let absolute = std::env::temp_dir().join("loors-outside.png");
    for path in ["../loors-outside.png", absolute.to_str().unwrap()] {
        let result = run_browser_action(
            workspace.to_str().unwrap(),
            &json!({ "action": "snapshot", "screenshotPath": path }),
        )
        .await;
        let result: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["ok"], false);
        assert!(result["error"].as_str().unwrap().contains("workspace"));
    }
}

#[tokio::test]
async fn agent_navigation_blocks_loopback_and_nonstandard_ports_by_default() {
    let _browser = BROWSER_TEST_LOCK.lock().await;
    assert!(!ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.load(Ordering::SeqCst));
    assert!(validate_agent_navigation("http://127.0.0.1:8080/")
        .await
        .is_err());
    assert!(validate_agent_navigation("http://127.0.0.1/")
        .await
        .is_err());
    assert!(validate_agent_navigation("file:///C:/Windows/win.ini")
        .await
        .is_err());
    assert!(validate_agent_navigation("https://user:pw@example.com/")
        .await
        .is_err());
    assert!(validate_agent_navigation("about:blank").await.is_ok());
}

#[tokio::test]
async fn local_pages_open_only_on_this_computer_and_only_when_allowed() {
    let _browser = BROWSER_TEST_LOCK.lock().await;
    let mine = [
        "http://localhost:8765/",
        "http://127.0.0.1:3000/a?b=c",
        "http://[::1]:5173/",
        "http://app.localhost:8080/",
        "http://localhost/",
    ];
    let never = [
        "http://192.168.1.1/",
        "http://10.0.0.5:8080/",
        "http://169.254.169.254/latest/meta-data/",
        "http://localhost.example.com:8080/",
        "http://user:pw@localhost:8080/",
        "file:///C:/Windows/win.ini",
    ];
    for url in mine {
        assert!(validate_agent_navigation(url).await.is_err(), "{url}");
        assert!(
            with_local_pages(false, validate_agent_navigation(url))
                .await
                .is_err(),
            "{url}"
        );
        assert!(
            with_local_pages(true, validate_agent_navigation(url))
                .await
                .is_ok(),
            "{url}"
        );
        assert!(validate_agent_navigation(url).await.is_err(), "{url}");
    }
    for url in never {
        assert!(
            with_local_pages(true, validate_agent_navigation(url))
                .await
                .is_err(),
            "{url}"
        );
    }
}

struct LoopbackNavigationForTest;
impl LoopbackNavigationForTest {
    fn enable() -> Self {
        ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.store(true, Ordering::SeqCst);
        Self
    }
}
impl Drop for LoopbackNavigationForTest {
    fn drop(&mut self) {
        ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.store(false, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn e2e_browser_goto_type_click_and_screenshot() {
    let _browser = BROWSER_TEST_LOCK.lock().await;
    let _loopback = LoopbackNavigationForTest::enable();
    // Spin up a local test page on 127.0.0.1 with an input and clickable button
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local test server");
    let port = listener.local_addr().unwrap().port();
    let html = r#"<!doctype html><html><body style="font-family:sans-serif;padding:24px;">
            <h1>Loors Browser E2E</h1>
            <textarea id="name-input" placeholder="Type name" style="padding:8px;font-size:16px;"></textarea>
            <button style="display:none">Hidden</button>
            <button id="submit-btn" type="button" style="padding:8px 16px;font-size:16px;"
                onclick="document.getElementById('status-out').textContent = 'Clicked: ' + document.getElementById('name-input').value">
                Submit Action
            </button>
            <div id="status-out" style="margin-top:16px;font-size:18px;">Idle</div>
        </body></html>"#;

    let server_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let body = html.to_string();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ws = std::env::temp_dir().join(format!("loors-browser-e2e-{ts}"));
    fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.to_string_lossy().to_string();
    let url = format!("http://127.0.0.1:{port}/");

    // 1. Navigate (goto) + inspect initial DOM & screenshot
    let goto_raw = run_browser_action(
        &ws_str,
        &json!({ "action": "goto", "url": url, "headless": true }),
    )
    .await;
    let goto_val: Value = serde_json::from_str(&goto_raw)
        .unwrap_or_else(|e| panic!("goto returned non-JSON ({e}): {goto_raw}"));
    assert_eq!(goto_val["ok"], true, "goto failed: {goto_raw}");
    assert_eq!(goto_val["interactive_count"], 2, "{goto_val}");
    let initial_text = goto_val["snapshot"].as_str().unwrap_or("");
    assert!(
        initial_text.contains("Loors Browser E2E") && initial_text.contains("Idle"),
        "Unexpected initial text: {initial_text}"
    );
    let shot1 = goto_val["screenshot"].as_str().unwrap_or("");
    assert!(
        !shot1.is_empty() && Path::new(shot1).exists() && fs::metadata(shot1).unwrap().len() > 1000,
        "Expected valid PNG screenshot, got: {shot1}"
    );

    // 2. Type into #name-input
    let type_raw = run_browser_action(
        &ws_str,
        &json!({ "action": "type", "selector": "#name-input", "text": "Loors Agent" }),
    )
    .await;
    let type_val: Value = serde_json::from_str(&type_raw)
        .unwrap_or_else(|e| panic!("type returned non-JSON ({e}): {type_raw}"));
    assert_eq!(type_val["ok"], true, "type failed: {type_raw}");

    // 3. Click #submit-btn and verify DOM updated + cursor coordinates returned
    let click_raw =
        run_browser_action(&ws_str, &json!({ "action": "click", "selector": "[2]" })).await;
    let click_val: Value = serde_json::from_str(&click_raw)
        .unwrap_or_else(|e| panic!("click returned non-JSON ({e}): {click_raw}"));
    assert_eq!(click_val["ok"], true, "click failed: {click_raw}");
    let after_text = click_val["snapshot"].as_str().unwrap_or("");
    assert!(
        after_text.contains("Clicked: Loors Agent"),
        "Expected click to update DOM to 'Clicked: Loors Agent', got: {after_text}"
    );
    let cx = click_val["cursor"]["x"].as_f64().unwrap_or(0.0);
    let cy = click_val["cursor"]["y"].as_f64().unwrap_or(0.0);
    assert!(
        cx > 0.0 && cy > 0.0,
        "Expected positive cursor coords, got ({cx}, {cy})"
    );

    // A native dropdown cannot be driven by a click: select chooses by visible text.
    run_browser_action(&ws_str, &json!({
            "action": "evaluate",
            "script": "document.body.insertAdjacentHTML('beforeend', '<select id=\"sort\"><option value=\"best\">Best results</option><option value=\"price\">Price: low to high</option></select>'); 1"
        })).await;
    let picked = run_browser_action(
        &ws_str,
        &json!({ "action": "select", "selector": "#sort", "text": "price" }),
    )
    .await;
    let picked: Value = serde_json::from_str(&picked).unwrap();
    assert_eq!(picked["ok"], true, "{picked}");
    assert!(picked["action_note"].as_str().unwrap().contains("Selected"));
    let wrong = run_browser_action(
        &ws_str,
        &json!({ "action": "select", "selector": "#sort", "text": "zzz" }),
    )
    .await;
    let wrong: Value = serde_json::from_str(&wrong).unwrap();
    assert_eq!(wrong["ok"], false);
    assert!(wrong["error"].as_str().unwrap().contains("Options:"));

    // A failed step names the closest controls and does not resend the whole page.
    let near = run_browser_action(
        &ws_str,
        &json!({ "action": "click", "selector": "submit action extra" }),
    )
    .await;
    let near: Value = serde_json::from_str(&near).unwrap();
    assert_eq!(near["ok"], false);
    assert!(
        near["error"].as_str().unwrap().contains("Closest controls"),
        "{near}"
    );

    // Typing is real input and Enter really submits; a point click reaches what the list cannot name.
    run_browser_action(&ws_str, &json!({
            "action": "evaluate",
            "script": r#"const f = document.createElement('form'); f.innerHTML = '<input id="q" placeholder="Search">'; f.addEventListener('submit', e => { e.preventDefault(); document.getElementById('status-out').textContent = 'Submitted: ' + document.getElementById('q').value; }); document.body.append(f); 1"#
        })).await;
    let searched = run_browser_action(
        &ws_str,
        &json!({ "action": "type", "selector": "#q", "text": "toaster", "submit": true }),
    )
    .await;
    let searched: Value = serde_json::from_str(&searched).unwrap();
    assert_eq!(searched["ok"], true, "{searched}");
    assert!(
        searched["snapshot"]
            .as_str()
            .unwrap()
            .contains("Submitted: toaster"),
        "{searched}"
    );
    assert!(searched["viewport"]["width"].as_u64().unwrap_or(0) > 0);
    let center = run_browser_action(&ws_str, &json!({
            "action": "evaluate",
            "script": "(() => { const r = document.getElementById('submit-btn').getBoundingClientRect(); return JSON.stringify({ x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }); })()"
        })).await;
    let center: Value = serde_json::from_str(&center).unwrap();
    let point: Value = serde_json::from_str(center["eval_result"].as_str().unwrap()).unwrap();
    let by_point = run_browser_action(
        &ws_str,
        &json!({ "action": "click", "x": point["x"], "y": point["y"] }),
    )
    .await;
    let by_point: Value = serde_json::from_str(&by_point).unwrap();
    assert_eq!(by_point["ok"], true, "{by_point}");
    assert!(
        by_point["snapshot"].as_str().unwrap().contains("Clicked:"),
        "{by_point}"
    );
    let off = run_browser_action(&ws_str, &json!({ "action": "click", "x": 99999, "y": 5 })).await;
    let off: Value = serde_json::from_str(&off).unwrap();
    assert_eq!(off["ok"], false);

    // A tab that came back blank is reloaded and the stale control number is refused.
    run_browser_action(
        &ws_str,
        &json!({ "action": "evaluate", "script": "location.href = 'about:blank'" }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let lost = run_browser_action(&ws_str, &json!({ "action": "click", "selector": "[2]" })).await;
    let lost: Value = serde_json::from_str(&lost).unwrap();
    assert_eq!(lost["ok"], false, "{lost}");
    assert!(
        lost["error"].as_str().unwrap().contains("lost the page"),
        "{lost}"
    );
    assert_eq!(lost["url"], url, "the page must be back after recovery");

    for action in ["click", "type"] {
        let result = run_browser_action(
            &ws_str,
            &json!({
                "action": action, "selector": "#missing", "text": "Missing"
            }),
        )
        .await;
        let result: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["ok"], false, "{result}");
    }

    run_browser_action(&ws_str, &json!({
            "action": "evaluate",
            "script": "const cover = document.createElement('div'); cover.style = 'position:fixed;inset:0;z-index:10'; document.body.append(cover);"
        })).await;
    let blocked = run_browser_action(
        &ws_str,
        &json!({
            "action": "click", "selector": "#submit-btn"
        }),
    )
    .await;
    let blocked: Value = serde_json::from_str(&blocked).unwrap();
    assert_eq!(blocked["ok"], false, "{blocked}");
    assert!(blocked["error"].as_str().unwrap().contains("covered"));

    // Chromium blocks port 1 before connecting. A navigation failure must
    // be visible to the caller and leave the browser available for recovery.
    let failed = run_browser_action(
        &ws_str,
        &json!({ "action": "goto", "url": "http://127.0.0.1:1/" }),
    )
    .await;
    let failed: Value = serde_json::from_str(&failed).unwrap();
    assert_eq!(failed["ok"], false);
    assert!(failed["error"]
        .as_str()
        .unwrap()
        .contains("ERR_UNSAFE_PORT"));

    let recovered = run_browser_action(&ws_str, &json!({ "action": "goto", "url": url })).await;
    let recovered: Value = serde_json::from_str(&recovered).unwrap();
    assert_eq!(recovered["ok"], true, "{recovered}");
    assert_eq!(recovered["port"], goto_val["port"]);

    // 4. Close browser cleanly
    let close_raw = run_browser_action(&ws_str, &json!({ "action": "close" })).await;
    let close_val: Value = serde_json::from_str(&close_raw).unwrap();
    assert_eq!(close_val["closed"], true);

    server_task.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn e2e_browser_interact_screencast_navigate_click_scroll_and_tabs() {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _browser = BROWSER_TEST_LOCK.lock().await;
    if find_system_browser().is_none() && find_portable_browser().is_none() {
        eprintln!("Skipping E2E browser_interact test: no local browser installed");
        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]);
            let html = if req_str.contains("GET /page2") {
                "<!doctype html><html><head><title>Page Two</title></head><body><h1>Page Two Loaded</h1></body></html>"
            } else {
                r#"<!doctype html>
<html>
<head>
  <title>Interactive Test</title>
  <style>
    body { margin: 0; padding: 0; height: 2400px; font-family: sans-serif; background: #fff; }
    #btn { position: fixed; top: 40px; left: 40px; width: 160px; height: 50px; font-size: 16px; }
    #inp { position: fixed; top: 110px; left: 40px; width: 220px; height: 34px; }
    #status { position: fixed; top: 160px; left: 40px; font-size: 18px; }
  </style>
</head>
<body>
  <button id="btn" onclick="window.__clicks=(window.__clicks||0)+1; document.getElementById('status').textContent='Clicks:'+window.__clicks;">Click Me</button>
  <input id="inp" type="text" placeholder="Type here" />
  <div id="status">Clicks:0</div>
</body>
</html>"#
            };
            let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let cast_frames = Arc::new(AtomicUsize::new(0));
    let cast_frames_cb = cast_frames.clone();
    set_browser_screencast_listener(move |ev| {
        if !ev.frame_base64.is_empty() {
            cast_frames_cb.fetch_add(1, Ordering::Relaxed);
        }
    });

    let base_req = |action: &str| BrowserInteractRequest {
        action: action.to_string(),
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
        width: Some(900),
        height: Some(700),
        device_scale_factor: Some(1.25),
        tab_id: None,
        session_id: Some("sess-e2e-1".to_string()),
    };

    // 1. Navigate to page 1
    let mut nav = base_req("navigate");
    nav.url = Some(format!("http://127.0.0.1:{port}/"));
    let r1 = browser_interact(nav).await.expect("navigate page 1 failed");
    assert!(r1.active);
    assert!(
        r1.url.contains(&format!("127.0.0.1:{port}")),
        "unexpected url: {}",
        r1.url
    );
    assert!(
        r1.frame_base64.is_some(),
        "navigate should return initial frame"
    );
    assert_eq!(r1.tabs.len(), 1, "should have 1 tab for sess-e2e-1");

    // 2. Click exact coordinates of #btn (left: 40..200, top: 40..90 -> center 120, 65)
    let t_click = std::time::Instant::now();
    let mut clk = base_req("click");
    clk.x = Some(120.0);
    clk.y = Some(65.0);
    let _ = browser_interact(clk).await.expect("click #btn failed");
    let click_ms = t_click.elapsed().as_millis();
    eprintln!("[E2E] click latency: {click_ms}ms");

    // 3. Wheel scroll down
    let t_wheel = std::time::Instant::now();
    let mut whl = base_req("wheel");
    whl.x = Some(400.0);
    whl.y = Some(300.0);
    whl.delta_y = Some(420.0);
    let _ = browser_interact(whl).await.expect("wheel failed");
    let wheel_ms = t_wheel.elapsed().as_millis();
    eprintln!("[E2E] wheel latency: {wheel_ms}ms");

    // 4. Focus #inp (left: 40..260, top: 110..144 -> center 120, 127) and type text
    let mut focus_inp = base_req("click");
    focus_inp.x = Some(120.0);
    focus_inp.y = Some(127.0);
    let _ = browser_interact(focus_inp)
        .await
        .expect("click #inp failed");

    let t_text = std::time::Instant::now();
    let mut txt = base_req("text");
    txt.text = Some("Hello Screencast".to_string());
    let _ = browser_interact(txt).await.expect("text failed");
    let text_ms = t_text.elapsed().as_millis();
    eprintln!("[E2E] text latency: {text_ms}ms");

    // Allow screencast to deliver frames & verify DOM state directly via CDP actor
    tokio::time::sleep(Duration::from_millis(200)).await;
    let frames_received = cast_frames.load(Ordering::Relaxed);
    eprintln!("[E2E] live screencast frames pushed: {frames_received}");
    assert!(
        frames_received >= 1,
        "Expected live Page.startScreencast frames, got 0"
    );

    {
        let guard = session_mutex().lock().await;
        let sess = guard.as_ref().unwrap();
        let actor = sess.actor.as_ref().unwrap();
        let state = actor
                .eval("JSON.stringify({ clicks: window.__clicks || 0, scrollY: Math.round(window.scrollY), val: document.getElementById('inp').value })")
                .await
                .unwrap();
        eprintln!("[E2E] DOM state after click+wheel+text: {state}");
        let v: Value = serde_json::from_str(&state).unwrap();
        assert_eq!(
            v["clicks"].as_i64(),
            Some(1),
            "Click missed #btn! state={state}"
        );
        assert!(
            v["scrollY"].as_i64().unwrap_or(0) > 100,
            "Wheel did not scroll! state={state}"
        );
        assert_eq!(
            v["val"].as_str(),
            Some("Hello Screencast"),
            "Text input missed! state={state}"
        );
    }

    // 5. Navigate to /page2, then Back, then Forward
    let mut nav2 = base_req("navigate");
    nav2.url = Some(format!("http://127.0.0.1:{port}/page2"));
    let r2 = browser_interact(nav2).await.expect("navigate page2 failed");
    assert!(r2.url.contains("/page2"), "expected /page2, got {}", r2.url);
    assert!(
        r2.can_go_back,
        "expected can_go_back after navigating to /page2"
    );

    let r_back = browser_interact(base_req("back"))
        .await
        .expect("back failed");
    assert!(
        !r_back.url.contains("/page2"),
        "back did not return to page1: {}",
        r_back.url
    );

    // 6. New tab (about:blank), then close tab
    let mut nt = base_req("new_tab");
    nt.url = Some("about:blank".to_string());
    let r_nt = browser_interact(nt).await.expect("new_tab failed");
    assert_eq!(r_nt.tabs.len(), 2, "expected 2 tabs after new_tab");

    let tab_to_close = r_nt.tabs.iter().find(|t| t.active).unwrap().id.clone();
    let mut ct = base_req("close_tab");
    ct.tab_id = Some(tab_to_close);
    let r_ct = browser_interact(ct).await.expect("close_tab failed");
    assert_eq!(
        r_ct.tabs.len(),
        1,
        "expected 1 tab after closing second tab"
    );

    shutdown_browser().await;
    server_task.abort();
}
