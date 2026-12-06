//! Agent-driven side of the browser: one exclusive CDP connection per `browser_action` call.

use super::*;

type CdpWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Lets a selector be a `[n]` index into the controls listed by the last snapshot.
const RESOLVE_INDEX_JS: &str = r"const index = q.match(/^\[?(\d+)\]?$/);
        if (index) {
            el = window.__loorsObservedControls?.[Number(index[1]) - 1];
            if (!el?.isConnected) return { error: 'Control unavailable. Observe the page again.' };
        }";

const SNAPSHOT_JS: &str = r##"JSON.stringify((() => {
        const els = Array.from(document.querySelectorAll("a, button, input, textarea, select, [role='button']"));
        const visible = els.filter(el => el.getClientRects().length &&
            getComputedStyle(el).visibility === "visible" && !el.closest("[inert]"));
        const inViewport = el => {
            const r = el.getBoundingClientRect();
            return r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth;
        };
        const controls = [...visible.filter(inViewport), ...visible.filter(el => !inViewport(el))].slice(0, 75);
        window.__loorsObservedControls = controls;
        const interactive = controls.map((el, i) => {
            const tag = el.tagName.toLowerCase();
            const id = el.id ? "#" + el.id : "";
            const label = (el.innerText || el.getAttribute("aria-label") || el.getAttribute("placeholder") || el.getAttribute("name") || el.getAttribute("href") || "").replace(/\s+/g, " ").trim().slice(0, 70);
            return `[${i + 1}] <${tag}${id}> ${label}`;
        });
        const text = (document.body?.innerText || "").replace(/\s+/g, " ").trim().slice(0, 3200);
        return {
            url: location.href,
            title: document.title,
            interactive,
            text,
            console_errors: window.__loorsConsoleErrors || [],
            network_errors: window.__loorsNetworkErrors || []
        };
    })())"##;

/// One exclusive CDP connection with its message counter.
struct Cdp {
    ws: CdpWs,
    next_id: u64,
    session_id: String,
}

impl Cdp {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        cdp_call(&mut self.ws, &mut self.next_id, method, params).await
    }

    async fn eval(&mut self, expression: &str) -> Result<String, String> {
        cdp_eval(&mut self.ws, &mut self.next_id, expression).await
    }

    async fn live_jpeg(
        &mut self,
        url: &str,
        action: &str,
        label: Option<String>,
        cursor: (Option<f64>, Option<f64>),
    ) {
        emit_live_jpeg(
            &self.session_id,
            &mut self.ws,
            &mut self.next_id,
            url,
            action,
            label,
            cursor.0,
            cursor.1,
        )
        .await;
    }

    async fn remove_cursor_overlay(&mut self) {
        let _ = self
            .eval("document.getElementById('__loors_ai_cursor__')?.remove()")
            .await;
    }
}

/// What the agent asked the page to do.
struct ActionInput<'a> {
    action: &'a str,
    selector: &'a str,
    text: &'a str,
    key: &'a str,
    script: &'a str,
    direction: &'a str,
}

#[derive(Default)]
struct ActionOutcome {
    cursor_x: Option<f64>,
    cursor_y: Option<f64>,
    target_label: Option<String>,
    action_note: String,
    eval_result: Option<String>,
    action_error: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn drive_cdp_action(
    session: &mut PersistentBrowser,
    session_id: &str,
    action: &str,
    req_url: Option<&str>,
    selector: &str,
    text: &str,
    key: &str,
    script: &str,
    direction: &str,
    screenshot_path: &Path,
    state_path: &Path,
) -> Result<Value, String> {
    // Release any UI screencast actor before the AI agent opens its exclusive CDP connection
    session.actor = None;
    validate_cdp_endpoint(&session.ws_url, session.port)?;
    let (ws, _) = connect_async(&session.ws_url)
        .await
        .map_err(|e| format!("Error WebSocket CDP: {e}"))?;
    let mut cdp = Cdp {
        ws,
        next_id: 1,
        session_id: session_id.to_owned(),
    };

    prepare_page(&mut cdp, session).await?;
    if let Some(url) = req_url {
        navigate_if_needed(&mut cdp, session, action, url).await?;
    }
    let _ = cdp.eval(HOOK_SCRIPT).await;

    let input = ActionInput {
        action,
        selector,
        text,
        key,
        script,
        direction,
    };
    let outcome = perform_action(&mut cdp, &session.current_url, &input).await?;

    // Always capture final screenshot of the action so live viewer updates smoothly
    let (saved_screenshot, b64_frame) = capture_and_emit(
        session_id,
        &mut cdp.ws,
        &mut cdp.next_id,
        screenshot_path,
        action,
        outcome.target_label.clone(),
        outcome.cursor_x,
        outcome.cursor_y,
    )
    .await;

    // Capture structured DOM snapshot + JS console / network audit
    let snap_raw = cdp.eval(SNAPSHOT_JS).await?;
    let snap: Value =
        serde_json::from_str(&snap_raw).unwrap_or_else(|_| json!({ "raw": snap_raw }));
    let final_url = snap
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or(&session.current_url)
        .to_string();
    let final_title = snap
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let console_errors = string_array(&snap, "console_errors");
    let network_errors = string_array(&snap, "network_errors");

    session.current_url = final_url.clone();
    if let Some(parent) = state_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(
        state_path,
        serde_json::to_string_pretty(&json!({ "lastUrl": final_url })).unwrap_or_default(),
    );

    if let Some(frame) = b64_frame {
        emit_browser_frame(BrowserFrameEvent {
            session_id: session_id.to_owned(),
            url: final_url.clone(),
            title: final_title.clone(),
            action: action.to_string(),
            target_label: outcome.target_label.clone(),
            cursor_x: outcome.cursor_x,
            cursor_y: outcome.cursor_y,
            frame_base64: frame,
            console_errors: console_errors.clone(),
            network_errors: network_errors.clone(),
        });
    }

    let interactive_val = snap.get("interactive").cloned().unwrap_or(json!([]));
    let text_val = snap.get("text").cloned().unwrap_or(json!(""));
    let (warning, needs_human_takeover) =
        assess_page(&final_url, &final_title, &interactive_val, &text_val);

    Ok(json!({
        "ok": outcome.action_error.is_none(),
        "error": outcome.action_error,
        "engine": "persistent-rust-cdp",
        "port": session.port,
        "url": final_url,
        "title": final_title,
        "action_note": outcome.action_note,
        "human_action_required": needs_human_takeover,
        "warning": warning,
        "cursor": { "x": outcome.cursor_x, "y": outcome.cursor_y, "label": outcome.target_label },
        "screenshot": saved_screenshot,
        "console_errors": console_errors,
        "network_errors": network_errors,
        "eval_result": outcome.eval_result,
        "interactive": interactive_val,
        "text": text_val
    }))
}

fn string_array(snap: &Value, key: &str) -> Vec<String> {
    snap.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

async fn prepare_page(cdp: &mut Cdp, session: &mut PersistentBrowser) -> Result<(), String> {
    cdp.call("Page.enable", json!({})).await?;
    cdp.call("Runtime.enable", json!({})).await?;
    // Match the UI browser pane's exact proportions & DPR during agent navigation so there is no
    // jarring square-then-expand jump when the agent hands off to the user.
    let (pref_w, pref_h, pref_dpr) = get_preferred_viewport();
    session.viewport_width = pref_w;
    session.viewport_height = pref_h;
    session.device_scale_factor = pref_dpr;
    let _ = cdp
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": pref_w,
                "height": pref_h,
                "deviceScaleFactor": pref_dpr,
                "mobile": false
            }),
        )
        .await;
    let _ = cdp
        .call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": HOOK_SCRIPT }),
        )
        .await;
    Ok(())
}

/// Only navigates if action == "goto", on first load, or when the url explicitly changed.
async fn navigate_if_needed(
    cdp: &mut Cdp,
    session: &mut PersistentBrowser,
    action: &str,
    url: &str,
) -> Result<(), String> {
    let should_nav = action == "goto"
        || session.current_url == "about:blank"
        || !same_url(&session.current_url, url);
    if !should_nav {
        return Ok(());
    }
    check_navigation(cdp.call("Page.navigate", json!({ "url": url })).await?)?;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    session.current_url = url.to_string();
    // Emit immediate visual frame so the right Browser pane updates live right away
    if let Ok(shot) = cdp
        .call(
            "Page.captureScreenshot",
            json!({ "format": "jpeg", "quality": 82 }),
        )
        .await
    {
        if let Some(b64) = shot.get("data").and_then(|v| v.as_str()) {
            emit_browser_frame(BrowserFrameEvent {
                session_id: cdp.session_id.clone(),
                url: url.to_string(),
                title: String::new(),
                action: "goto".to_string(),
                target_label: None,
                cursor_x: None,
                cursor_y: None,
                frame_base64: b64.to_string(),
                console_errors: Vec::new(),
                network_errors: Vec::new(),
            });
        }
    }
    Ok(())
}

async fn perform_action(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
) -> Result<ActionOutcome, String> {
    let mut out = ActionOutcome::default();
    match input.action {
        "click" | "hover" if !input.selector.is_empty() => {
            click_or_hover(cdp, current_url, input, &mut out).await?
        }
        "type" if !input.selector.is_empty() => {
            type_into(cdp, current_url, input, &mut out).await?
        }
        "click" | "hover" | "type" => out.action_error = Some("A selector is required".to_string()),
        "press" if !input.key.is_empty() => {
            let key = input.key;
            let _ = cdp
                .call(
                    "Input.dispatchKeyEvent",
                    json!({ "type": "keyDown", "key": key }),
                )
                .await;
            let _ = cdp
                .call(
                    "Input.dispatchKeyEvent",
                    json!({ "type": "keyUp", "key": key }),
                )
                .await;
            tokio::time::sleep(Duration::from_millis(650)).await;
            out.action_note = format!("Pressed key {key}");
        }
        "scroll" => {
            let direction = input.direction;
            let step = if direction == "up" { -220 } else { 220 };
            for _ in 0..3 {
                let _ = cdp.eval(&format!("window.scrollBy(0, {step})")).await;
                tokio::time::sleep(Duration::from_millis(120)).await;
                cdp.live_jpeg(
                    current_url,
                    "scroll",
                    Some(format!("Scroll {direction}")),
                    (None, None),
                )
                .await;
            }
            out.action_note = format!("Scroll {direction}");
        }
        "evaluate" if !input.script.is_empty() => {
            out.eval_result = Some(cdp.eval(input.script).await?);
            out.action_note = "JS evaluado".to_string();
        }
        _ => {}
    }
    Ok(out)
}

async fn click_or_hover(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (action, selector) = (input.action, input.selector);
    let resolve_index = RESOLVE_INDEX_JS;
    let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    let act_label = if action == "hover" { "Hover" } else { "Click" };
    let locate_js = format!(
        r##"JSON.stringify((() => {{
                    const q = {sel_json}.trim();
                    const els = Array.from(document.querySelectorAll("a, button, input, textarea, select, [role='button']"));
                    let el = null;
                    {resolve_index}
                    if (!el) {{
                        try {{ el = document.querySelector(q); }} catch {{}}
                    }}
                    if (!el) {{
                        const ql = q.toLowerCase();
                        el = els.find(e => ((e.innerText || e.getAttribute("aria-label") || e.getAttribute("placeholder") || e.getAttribute("name") || "").toLowerCase().includes(ql)));
                    }}
                    if (!el) return {{ found: false, error: "Element not found: " + q }};
                    el.scrollIntoView({{ block: "center", behavior: "instant" }});
                    const r = el.getBoundingClientRect();
                    const cx = Math.round(r.left + r.width / 2);
                    const cy = Math.round(r.top + r.height / 2);
                    if (el.matches(':disabled, [aria-disabled="true"]') || !el.contains(document.elementFromPoint(cx, cy))) {{
                        return {{ error: "Control is covered, disabled or outside the viewport: " + q }};
                    }}
                    window.__loorsPointerTarget = el;
                    const lbl = (el.innerText || el.getAttribute("aria-label") || el.getAttribute("placeholder") || el.tagName).replace(/\s+/g, " ").trim().slice(0, 48);
                    let ov = document.getElementById("__loors_ai_cursor__");
                    if (ov) ov.remove();
                    ov = document.createElement("div");
                    ov.id = "__loors_ai_cursor__";
                    ov.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483647;";
                    ov.innerHTML = `
                        <div style="position:fixed;left:${{r.left-2}}px;top:${{r.top-2}}px;width:${{r.width+4}}px;height:${{r.height+4}}px;border:2px solid #8b5cf6;background:rgba(139,92,246,0.18);border-radius:6px;box-shadow:0 0 14px rgba(139,92,246,0.55);"></div>
                        <div style="position:fixed;left:${{cx-14}}px;top:${{cy-14}}px;width:28px;height:28px;border:2px solid #f59e0b;border-radius:999px;background:rgba(245,158,11,0.22);"></div>
                        <svg style="position:fixed;left:${{cx}}px;top:${{cy}}px;filter:drop-shadow(0 2px 4px rgba(0,0,0,0.8));" width="22" height="22" viewBox="0 0 24 24" fill="#fff" stroke="#09090b" stroke-width="1.8"><path d="M4 2l15 9-7 2-3 7z"/></svg>
                        <div style="position:fixed;left:${{Math.min(cx+18, window.innerWidth-220)}}px;top:${{Math.max(cy+18, 8)}}px;background:#09090b;color:#f4f4f5;border:1px solid #8b5cf6;border-radius:6px;padding:3px 8px;font:600 11px system-ui,sans-serif;white-space:nowrap;box-shadow:0 6px 16px rgba(0,0,0,0.5);">${{"{act_label}"}}: ${{lbl.replace(/</g,'&lt;')}}</div>
                    `;
                    document.documentElement.appendChild(ov);
                    return {{ found: true, cx, cy, label: lbl }};
                }})())"##
    );

    let loc_raw = cdp.eval(&locate_js).await?;
    let loc: Value = serde_json::from_str(&loc_raw).unwrap_or_else(|_| json!({}));
    if loc.get("found").and_then(|v| v.as_bool()) != Some(true) {
        out.action_error = Some(
            loc.get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("Element not found")
                .to_string(),
        );
        return Ok(());
    }
    let cx = loc.get("cx").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cy = loc.get("cy").and_then(|v| v.as_f64()).unwrap_or(0.0);
    out.cursor_x = Some(cx);
    out.cursor_y = Some(cy);
    out.target_label = loc
        .get("label")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // Emit pre-click visual frame with cursor and highlight in place
    cdp.live_jpeg(
        current_url,
        action,
        out.target_label.clone(),
        (out.cursor_x, out.cursor_y),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(220)).await;

    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": cx, "y": cy }),
    )
    .await?;
    let hit = cdp
        .eval(&format!("(() => {{ const el = window.__loorsPointerTarget; delete window.__loorsPointerTarget; return !!el?.isConnected && !el.matches(':disabled, [aria-disabled=true]') && el.contains(document.elementFromPoint({cx}, {cy})); }})()"))
        .await?;
    if hit != "true" {
        out.action_error = Some(
            "The control moved or became covered after moving the pointer. Observe the page again."
                .to_string(),
        );
    } else if action == "click" {
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mousePressed", "x": cx, "y": cy, "button": "left", "clickCount": 1 }),
        )
        .await?;
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseReleased", "x": cx, "y": cy, "button": "left", "clickCount": 1 }),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(260)).await;
        cdp.live_jpeg(
            current_url,
            action,
            out.target_label.clone(),
            (out.cursor_x, out.cursor_y),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    cdp.remove_cursor_overlay().await;
    if out.action_error.is_none() {
        out.action_note = format!(
            "{act_label} at ({cx}, {cy}) on {}",
            out.target_label.clone().unwrap_or_default()
        );
    }
    Ok(())
}

async fn type_into(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (action, selector) = (input.action, input.selector);
    let resolve_index = RESOLVE_INDEX_JS;
    let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    let txt_json = serde_json::to_string(input.text).unwrap_or_else(|_| "\"\"".into());
    let js = format!(
        r##"JSON.stringify((() => {{
                    const q = {sel_json}.trim();
                    const els = Array.from(document.querySelectorAll("a, button, input, textarea, select, [role='button']"));
                    let el = null;
                    {resolve_index}
                    if (!el) {{ try {{ el = document.querySelector(q); }} catch {{}} }}
                    if (!el) {{
                        const ql = q.toLowerCase();
                        el = els.find(e => ((e.getAttribute("placeholder") || e.getAttribute("aria-label") || e.getAttribute("name") || "").toLowerCase().includes(ql)));
                    }}
                    if (!el) return {{ ok: false, error: "Input not found: " + q }};
                    el.scrollIntoView({{ block: "center", behavior: "instant" }});
                    const prototype = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
                    const nativeSetter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set;
                    if (!el.matches('input:not([type=hidden]), textarea') || el.matches(':disabled, [readonly]')) {{
                        return {{ error: 'Control cannot be edited: ' + q }};
                    }}
                    el.focus();
                    if (document.activeElement !== el) return {{ error: 'Could not focus: ' + q }};
                    if (nativeSetter) {{
                        nativeSetter.call(el, {txt_json});
                    }} else {{
                        el.value = {txt_json};
                    }}
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    const r = el.getBoundingClientRect();
                    const cx = Math.round(r.left + r.width/2);
                    const cy = Math.round(r.top + r.height/2);
                    let ov = document.getElementById("__loors_ai_cursor__");
                    if (ov) ov.remove();
                    ov = document.createElement("div");
                    ov.id = "__loors_ai_cursor__";
                    ov.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483647;";
                    ov.innerHTML = `<div style="position:fixed;left:${{r.left-2}}px;top:${{r.top-2}}px;width:${{r.width+4}}px;height:${{r.height+4}}px;border:2px solid #8b5cf6;background:rgba(139,92,246,0.12);border-radius:6px;box-shadow:0 0 12px rgba(139,92,246,0.45);"></div>`;
                    document.documentElement.appendChild(ov);
                    return {{ ok: true, cx, cy }};
                }})())"##
    );
    let res_raw = cdp.eval(&js).await?;
    let v: Value = serde_json::from_str(&res_raw).unwrap_or(Value::Null);
    if v["ok"] != true {
        out.action_error = Some(
            v["error"]
                .as_str()
                .unwrap_or("Could not write into the control")
                .to_string(),
        );
        return Ok(());
    }
    out.cursor_x = v.get("cx").and_then(|x| x.as_f64());
    out.cursor_y = v.get("cy").and_then(|y| y.as_f64());
    out.target_label = Some(format!("Type into {selector}"));
    cdp.live_jpeg(
        current_url,
        action,
        out.target_label.clone(),
        (out.cursor_x, out.cursor_y),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(180)).await;
    cdp.remove_cursor_overlay().await;
    out.action_note = format!("Typed into {selector}");
    Ok(())
}

/// Warning for the model (blank or parked page, human verification gate) and whether a person
/// has to take over.
fn assess_page(
    final_url: &str,
    final_title: &str,
    interactive: &Value,
    text: &Value,
) -> (Option<String>, bool) {
    let interactive_len = interactive.as_array().map(|a| a.len()).unwrap_or(0);
    let text_str = text.as_str().unwrap_or("");
    let text_trimmed_len = text_str.trim().len();
    let lower_url = final_url.to_ascii_lowercase();
    let lower_title = final_title.to_ascii_lowercase();
    let lower_text = text_str.to_ascii_lowercase();
    let looks_parked_or_blank = (interactive_len <= 1 && text_trimmed_len < 40)
        || lower_url.ends_with("/lander")
        || lower_url.contains("sedoparking")
        || lower_url.contains("parkingcrew");

    let needs_human_takeover = lower_text.contains("verify you are human")
        || lower_text.contains("prove your humanity")
        || lower_text.contains("complete the captcha")
        || lower_text.contains("i'm not a robot")
        || lower_text.contains("blocked by network security")
        || lower_text.contains("checking your browser")
        || lower_title.contains("just a moment")
        || lower_text.contains("log in to continue")
        || lower_text.contains("sign in to continue");

    let warning = if needs_human_takeover {
        Some(format!(
            "HUMAN INTERVENTION REQUIRED: The page '{}' is showing a human verification, CAPTCHA, or login gate. Do NOT attempt to click through or bypass it. Pause and ask the user to sign in or complete the verification directly in Loors's right-side Browser panel, then continue once the user confirms.",
            final_url
        ))
    } else if looks_parked_or_blank {
        Some(format!(
            "WARNING: The page '{}' appears BLANK or a PARKED DOMAIN ({} interactive elements, {} chars of visible text). Do NOT invent buttons or keep scrolling/clicking here — use web_search to find the official URL or navigate to another domain.",
            final_url, interactive_len, text_trimmed_len
        ))
    } else {
        None
    };
    (warning, needs_human_takeover)
}
