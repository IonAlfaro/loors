//! Human-driven side of the live browser pane: tab lifecycle, input events and the frame that
//! goes back to the UI, all on the same CDP session the agent uses.

use super::capture::{cdp_call, check_navigation};
use super::cdp::{ensure_actor, validate_cdp_endpoint, CdpActor, PersistentBrowser};
use super::events::{BrowserInteractRequest, BrowserInteractResponse};
use super::launch::{normalize_browser_url, start_persistent_browser};
use super::tabs::{ensure_session_tab, ensure_watcher, list_cdp_tabs, list_cdp_tabs_for_session};
use super::{handoff, http_client, session_mutex, set_preferred_viewport};
use serde_json::{json, Value};
use std::fs;
use std::time::Duration;
use tokio_tungstenite::connect_async;

fn inactive_response(width: u32, height: u32) -> BrowserInteractResponse {
    BrowserInteractResponse {
        active: false,
        url: String::new(),
        title: String::new(),
        can_go_back: false,
        can_go_forward: false,
        viewport_width: width,
        viewport_height: height,
        frame_base64: None,
        frame_mime: "image/jpeg".to_string(),
        tabs: Vec::new(),
    }
}

fn open_in_system_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = crate::host_env::host(std::process::Command::new("cmd"));
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000)
            .args(["/C", "start", "", url]);
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = crate::host_env::host(std::process::Command::new("open"))
            .arg(url)
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = crate::host_env::host(std::process::Command::new("xdg-open"))
            .arg(url)
            .spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    let _ = url;
}

/// Interactive human-controlled browser command sharing the exact same persistent
/// Chromium CDP session and cookies as the AI agent's `browser_action` tool.
pub async fn browser_interact(
    req: BrowserInteractRequest,
) -> Result<BrowserInteractResponse, String> {
    let action = req.action.as_str();
    let session_key = req
        .session_id
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string();

    // Always remember the UI pane's preferred logical viewport so when the AI agent launches Chromium,
    // it opens immediately at the exact pane proportions instead of jumping from a square to full size.
    if let (Some(w), Some(h)) = (req.width, req.height) {
        let dpr = req.device_scale_factor.unwrap_or(1.0);
        set_preferred_viewport(w, h, dpr);
    }

    // The pane only reports its size, already stored above: the agent may be driving the browser,
    // and its next action applies it. This must not wait for the browser lock.
    if action == "viewport" {
        return Ok(inactive_response(
            req.width.unwrap_or(0),
            req.height.unwrap_or(0),
        ));
    }

    // The person is done with a task the agent handed over: wake the agent. This must not wait for
    // the browser lock, which the panel's own clicks use.
    if action == "resume" {
        handoff::resume();
        return Ok(inactive_response(
            req.width.unwrap_or(0),
            req.height.unwrap_or(0),
        ));
    }

    if action == "open_external" {
        if let Some(url) = req.url.as_deref().map(normalize_browser_url) {
            open_in_system_browser(&url);
        }
    }

    // For passive polling/status/resize, never block or collide if the AI agent is actively driving Chromium
    let mut guard = if matches!(action, "status" | "refresh" | "resize") {
        match session_mutex().try_lock() {
            Ok(g) => g,
            Err(_) => return Err("__BROWSER_BUSY__".to_string()),
        }
    } else {
        session_mutex().lock().await
    };

    let is_alive = match guard.as_mut() {
        Some(b) => b.is_alive().await,
        None => false,
    };

    if !is_alive {
        if let Some(mut old) = guard.take() {
            old.terminate().await;
            if !old.persistent_profile {
                let _ = fs::remove_dir_all(&old.profile_dir);
            }
        }
        // For passive status/refresh/resize when no browser is open yet, don't eagerly spawn Chrome
        if matches!(action, "status" | "refresh" | "resize" | "open_external") {
            return Ok(inactive_response(
                req.width.unwrap_or(1024),
                req.height.unwrap_or(760),
            ));
        }
        let w = req.width.unwrap_or(1024);
        let h = req.height.unwrap_or(760);
        let browser = start_persistent_browser(w, h).await?;
        *guard = Some(browser);
    }

    let session = guard
        .as_mut()
        .expect("browser session was initialised above");
    ensure_watcher(session).await;
    let is_fast_input = matches!(action, "click" | "wheel" | "text" | "key");
    let is_light_input = matches!(action, "wheel" | "text" | "key");

    // Handle tab lifecycle actions scoped strictly to this conversation (`session_key`)
    let early = match action {
        "new_tab" => {
            open_new_tab(session, &session_key, &req).await?;
            None
        }
        "switch_tab" => {
            switch_tab(session, &session_key, &req).await;
            None
        }
        "close_tab" => close_tab(session, &session_key, &req).await,
        _ => bind_active_tab(session, &session_key, &req, is_fast_input).await?,
    };
    if let Some(response) = early {
        return Ok(response);
    }

    let dims_updated = update_viewport(session, &req);

    let target_id_for_bounds = session.active_target_id.clone();
    let mut current_url_after = session.current_url.clone();
    let vw_now = session.viewport_width;
    let vh_now = session.viewport_height;
    let dpr_now = session.device_scale_factor;

    let (actor, freshly_connected) = ensure_actor(session, &session_key).await?;

    if dims_updated {
        persist_window_bounds(actor, &target_id_for_bounds, vw_now, vh_now).await;
    }

    // Apply Emulation.setDeviceMetricsOverride ONLY when dimensions changed or WS freshly connected
    if dims_updated || freshly_connected {
        let _ = actor
            .call(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": vw_now,
                    "height": vh_now,
                    "deviceScaleFactor": dpr_now,
                    "mobile": false
                }),
            )
            .await;
    }

    dispatch_input(actor, &req, (vw_now, vh_now), &mut current_url_after).await?;

    // Skip navigation history / innerWidth / tab-list queries on rapid wheel/text/key inputs
    let (can_go_back, can_go_forward, hist_url, hist_title) = if is_light_input {
        (false, false, current_url_after.clone(), String::new())
    } else {
        read_navigation_state(actor).await
    };

    // Read actual CSS viewport dimensions on layout/navigation actions so click coordinates match 1:1
    let (actual_vw, actual_vh) = if is_fast_input {
        (vw_now, vh_now)
    } else {
        measure_viewport(actor, (vw_now, vh_now)).await
    };

    let next_url = if !hist_url.is_empty() {
        hist_url.clone()
    } else {
        current_url_after
    };

    let screencast_running =
        sync_screencast(actor, &next_url, (actual_vw, actual_vh), dpr_now).await;

    // When Page.startScreencast is pushing live frames on this WebSocket, skip synchronous
    // Page.captureScreenshot on rapid click/wheel/text/key inputs (~2-5ms round-trip!).
    let mut drop_actor = false;
    let frame_base64 = if is_fast_input && screencast_running {
        None
    } else {
        match actor
            .call(
                "Page.captureScreenshot",
                json!({ "format": "jpeg", "quality": 72, "optimizeForSpeed": true }),
            )
            .await
        {
            Ok(v) => v
                .get("data")
                .and_then(|d| d.as_str())
                .map(|s| s.to_string()),
            Err(_) => {
                drop_actor = true;
                None
            }
        }
    };

    if drop_actor {
        session.actor = None;
    }
    if next_url != "about:blank" {
        session.last_page_url = next_url.clone();
    }
    session.current_url = next_url;

    let tabs = if is_light_input {
        Vec::new()
    } else {
        list_cdp_tabs_for_session(session, &session_key).await
    };

    Ok(BrowserInteractResponse {
        active: true,
        url: if !hist_url.is_empty() {
            hist_url
        } else {
            session.current_url.clone()
        },
        title: hist_title,
        can_go_back,
        can_go_forward,
        viewport_width: actual_vw,
        viewport_height: actual_vh,
        frame_base64,
        frame_mime: "image/jpeg".to_string(),
        tabs,
    })
}

async fn open_new_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    req: &BrowserInteractRequest,
) -> Result<(), String> {
    let client = http_client();
    let target_url = req
        .url
        .as_deref()
        .map(normalize_browser_url)
        .unwrap_or_else(|| "about:blank".to_string());
    let endpoint = format!("http://127.0.0.1:{}/json/new?{}", session.port, target_url);
    let resp = client
        .put(&endpoint)
        .send()
        .await
        .or(client.get(&endpoint).send().await)
        .map_err(|e| format!("Failed to create tab: {e}"))?;
    if let Ok(tab_val) = resp.json::<Value>().await {
        if let (Some(id), Some(ws)) = (
            tab_val.get("id").and_then(|v| v.as_str()),
            tab_val.get("webSocketDebuggerUrl").and_then(|v| v.as_str()),
        ) {
            session
                .session_tabs
                .entry(session_key.to_string())
                .or_default()
                .push(id.to_string());
            session
                .session_active_tab
                .insert(session_key.to_string(), id.to_string());
            session.active_target_id = id.to_string();
            session.ws_url = ws.to_string();
            session.current_url = target_url;
        }
    }
    tokio::time::sleep(Duration::from_millis(350)).await;
    Ok(())
}

async fn switch_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    req: &BrowserInteractRequest,
) {
    let Some(tid) = req.tab_id.as_deref() else {
        return;
    };
    let client = http_client();
    let list_url = format!("http://127.0.0.1:{}/json/list", session.port);
    let Ok(resp) = client.get(&list_url).send().await else {
        return;
    };
    let Ok(pages) = resp.json::<Vec<Value>>().await else {
        return;
    };
    let Some(found) = pages
        .into_iter()
        .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(tid))
    else {
        return;
    };
    let Some(ws) = found.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) else {
        return;
    };
    session.active_target_id = tid.to_string();
    session
        .session_active_tab
        .insert(session_key.to_string(), tid.to_string());
    session.ws_url = ws.to_string();
    session.current_url = found
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("about:blank")
        .to_string();
    let _ = client
        .get(format!(
            "http://127.0.0.1:{}/json/activate/{}",
            session.port, tid
        ))
        .send()
        .await;
}

/// Closes a tab of this conversation. Returns the "no browser" response when it was the last one.
async fn close_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    req: &BrowserInteractRequest,
) -> Option<BrowserInteractResponse> {
    let client = http_client();
    // Support closing either an explicit CDP tab id or the synthetic "agent-active" placeholder
    let target_id = req
        .tab_id
        .as_deref()
        .filter(|id| !id.is_empty() && *id != "agent-active")
        .map(|s| s.to_string())
        .or_else(|| session.session_active_tab.get(session_key).cloned())
        .or_else(|| {
            session
                .session_tabs
                .get(session_key)
                .and_then(|v| v.first().cloned())
        });
    let tid = target_id?;
    // Only call /json/close if other tabs exist in Chromium; closing the sole remaining page target
    // in headless Chromium terminates or stalls the whole browser process.
    let all_pages = list_cdp_tabs(session.port, &session.active_target_id).await;
    if all_pages.len() > 1 {
        let _ = client
            .get(format!(
                "http://127.0.0.1:{}/json/close/{}",
                session.port, tid
            ))
            .send()
            .await;
    } else if validate_cdp_endpoint(&session.ws_url, session.port).is_ok() {
        if let Ok((mut cws, _)) = connect_async(&session.ws_url).await {
            let mut cid: u64 = 1;
            let _ = cdp_call(
                &mut cws,
                &mut cid,
                "Page.navigate",
                json!({ "url": "about:blank" }),
            )
            .await;
            session.current_url = "about:blank".to_string();
            session.last_page_url.clear();
        }
    }
    if let Some(owned) = session.session_tabs.get_mut(session_key) {
        owned.retain(|id| id != &tid);
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    let sess_tabs = list_cdp_tabs_for_session(session, session_key).await;
    if sess_tabs.is_empty() {
        session.session_active_tab.remove(session_key);
        session.actor = None;
        return Some(inactive_response(
            session.viewport_width,
            session.viewport_height,
        ));
    }
    let _ = ensure_session_tab(session, session_key, false).await;
    None
}

/// Makes sure this conversation has a tab bound to the session; `Some` when it has none.
async fn bind_active_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    req: &BrowserInteractRequest,
    is_fast_input: bool,
) -> Result<Option<BrowserInteractResponse>, String> {
    // Fast path: if this conversation already owns the active ws_url, skip HTTP /json/list on rapid inputs
    let already_bound = is_fast_input
        && !session.ws_url.is_empty()
        && session
            .session_active_tab
            .get(session_key)
            .map(|id| id == &session.active_target_id)
            .unwrap_or(false);
    if already_bound {
        return Ok(None);
    }
    let create_if_missing = req.action == "navigate";
    if ensure_session_tab(session, session_key, create_if_missing).await? {
        return Ok(None);
    }
    Ok(Some(inactive_response(
        req.width.unwrap_or(1024),
        req.height.unwrap_or(760),
    )))
}

/// Updates target viewport dimensions ONLY on layout/navigation actions (never on click/wheel/key).
/// True when the page must be told about the new size.
fn update_viewport(session: &mut PersistentBrowser, req: &BrowserInteractRequest) -> bool {
    let action = req.action.as_str();
    if !matches!(action, "resize" | "navigate" | "new_tab" | "status") {
        return false;
    }
    let mut changed = false;
    if let (Some(w), Some(h)) = (req.width, req.height) {
        let vw = w.clamp(360, 2400);
        let vh = h.clamp(300, 1600);
        if vw != session.viewport_width || vh != session.viewport_height {
            session.viewport_width = vw;
            session.viewport_height = vh;
            changed = true;
        }
    }
    if let Some(dpr) = req.device_scale_factor {
        let clamped = dpr.clamp(1.0, 1.5);
        if (clamped - session.device_scale_factor).abs() > 0.01 {
            session.device_scale_factor = clamped;
            changed = true;
        }
    }
    changed || action == "resize"
}

/// Persists window bounds on Chromium when layout changes so closing/reconnecting keeps exact size.
async fn persist_window_bounds(actor: &CdpActor, target_id: &str, width: u32, height: u32) {
    let Ok(win) = actor
        .call(
            "Browser.getWindowForTarget",
            json!({ "targetId": target_id }),
        )
        .await
    else {
        return;
    };
    if let Some(window_id) = win.get("windowId").and_then(|v| v.as_i64()) {
        let _ = actor
            .call(
                "Browser.setWindowBounds",
                json!({
                    "windowId": window_id,
                    "bounds": {
                        "width": width,
                        "height": height,
                        "windowState": "normal"
                    }
                }),
            )
            .await;
    }
}

async fn dispatch_input(
    actor: &CdpActor,
    req: &BrowserInteractRequest,
    (vw, vh): (u32, u32),
    current_url_after: &mut String,
) -> Result<(), String> {
    let action = req.action.as_str();
    match action {
        "navigate" => {
            if let Some(raw_url) = req.url.as_deref() {
                let norm = normalize_browser_url(raw_url);
                check_navigation(actor.call("Page.navigate", json!({ "url": norm })).await?)?;
                *current_url_after = norm;
                tokio::time::sleep(Duration::from_millis(650)).await;
            }
        }
        "reload" => {
            let _ = actor
                .call("Page.reload", json!({ "ignoreCache": false }))
                .await;
            tokio::time::sleep(Duration::from_millis(550)).await;
        }
        "back" | "forward" => step_history(actor, action == "back").await,
        "click" => click(actor, req).await,
        "wheel" => {
            let cx = req.x.unwrap_or((vw / 2) as f64);
            let cy = req.y.unwrap_or((vh / 2) as f64);
            let dx = req.delta_x.unwrap_or(0.0);
            let dy = req.delta_y.unwrap_or(0.0);
            let _ = actor
                .call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": cx, "y": cy, "deltaX": dx, "deltaY": dy }),
                )
                .await;
        }
        "text" => {
            if let Some(txt) = req.text.as_deref() {
                if !txt.is_empty() {
                    let _ = actor.call("Input.insertText", json!({ "text": txt })).await;
                }
            }
        }
        "key" => {
            if let Some(k) = req.key.as_deref() {
                press_key(
                    actor,
                    k,
                    req.code.as_deref().unwrap_or(""),
                    req.modifiers.unwrap_or(0),
                )
                .await;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn step_history(actor: &CdpActor, back: bool) {
    let Ok(hist) = actor.call("Page.getNavigationHistory", json!({})).await else {
        return;
    };
    let idx = hist
        .get("currentIndex")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let entries = hist.get("entries").and_then(|v| v.as_array());
    let target_idx = if back { idx - 1 } else { idx + 1 };
    if let Some(entry_id) = entries
        .and_then(|arr| arr.get(target_idx as usize))
        .and_then(|e| e.get("id"))
        .and_then(|v| v.as_i64())
    {
        let _ = actor
            .call(
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

async fn click(actor: &CdpActor, req: &BrowserInteractRequest) {
    let cx = req.x.unwrap_or(0.0);
    let cy = req.y.unwrap_or(0.0);
    let btn = req.button.as_deref().unwrap_or("left");
    let clicks = req.click_count.unwrap_or(1);
    let _ = actor
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": cx, "y": cy }),
        )
        .await;
    let _ = actor
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mousePressed", "x": cx, "y": cy, "button": btn, "clickCount": clicks }),
        )
        .await;
    let _ = actor
        .call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseReleased", "x": cx, "y": cy, "button": btn, "clickCount": clicks }),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
}

async fn press_key(actor: &CdpActor, key: &str, code: &str, modifiers: u32) {
    let mut payload_down = json!({ "type": "keyDown", "key": key, "modifiers": modifiers });
    let mut payload_up = json!({ "type": "keyUp", "key": key, "modifiers": modifiers });
    if !code.is_empty() {
        payload_down["code"] = json!(code);
        payload_up["code"] = json!(code);
    }
    let virtual_key = match key {
        "Enter" => Some(13),
        "Backspace" => Some(8),
        "Tab" => Some(9),
        "Escape" => Some(27),
        _ => None,
    };
    if let Some(vk) = virtual_key {
        payload_down["windowsVirtualKeyCode"] = json!(vk);
        payload_up["windowsVirtualKeyCode"] = json!(vk);
    }
    if key == "Enter" {
        payload_down["nativeVirtualKeyCode"] = json!(13);
        payload_down["text"] = json!("\r");
    }
    let _ = actor.call("Input.dispatchKeyEvent", payload_down).await;
    let _ = actor.call("Input.dispatchKeyEvent", payload_up).await;
    if key == "Enter" {
        tokio::time::sleep(Duration::from_millis(140)).await;
    }
}

/// (can go back, can go forward, current url, current title) from the page's history.
async fn read_navigation_state(actor: &CdpActor) -> (bool, bool, String, String) {
    match actor.call("Page.getNavigationHistory", json!({})).await {
        Ok(hist) => {
            let idx = hist
                .get("currentIndex")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let entries = hist.get("entries").and_then(|v| v.as_array());
            let len = entries.map(|a| a.len() as i64).unwrap_or(0);
            let cur = entries.and_then(|a| a.get(idx as usize));
            let field = |name: &str| {
                cur.and_then(|e| e.get(name))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            (idx > 0, idx + 1 < len, field("url"), field("title"))
        }
        Err(_) => (false, false, String::new(), String::new()),
    }
}

async fn measure_viewport(actor: &CdpActor, fallback: (u32, u32)) -> (u32, u32) {
    match actor
        .eval("JSON.stringify([Math.round(window.innerWidth || 0), Math.round(window.innerHeight || 0)])")
        .await
    {
        Ok(raw) => serde_json::from_str::<[u32; 2]>(&raw)
            .ok()
            .filter(|[w, h]| *w >= 200 && *h >= 200)
            .map(|[w, h]| (w, h))
            .unwrap_or(fallback),
        Err(_) => fallback,
    }
}

/// Starts or updates Page.startScreencast on the SAME multiplexed WebSocket; true while running.
async fn sync_screencast(actor: &mut CdpActor, url: &str, (vw, vh): (u32, u32), dpr: f64) -> bool {
    if url == "about:blank" {
        if actor.screencast_dims.is_some() {
            let _ = actor.call("Page.stopScreencast", json!({})).await;
            actor.screencast_dims = None;
        }
        return false;
    }
    let max_w = ((vw as f64) * dpr).round().clamp(360.0, 2400.0) as u32;
    let max_h = ((vh as f64) * dpr).round().clamp(300.0, 1600.0) as u32;
    if actor.screencast_dims != Some((max_w, max_h)) {
        let _ = actor.call("Page.stopScreencast", json!({})).await;
        if actor
            .call(
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": 72,
                    "maxWidth": max_w,
                    "maxHeight": max_h,
                    "everyNthFrame": 1
                }),
            )
            .await
            .is_ok()
        {
            actor.screencast_dims = Some((max_w, max_h));
        }
    }
    actor.screencast_dims.is_some()
}
