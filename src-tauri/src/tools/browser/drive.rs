//! Agent-driven side of the browser: one exclusive CDP connection per `browser_action` call.

use super::*;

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
            text
        };
    })())"##;

impl Cdp {
    /// Evaluates a script the way a console would: top-level `await` works, a returned promise is
    /// awaited, `const` may be declared again on a later call, and a thrown error comes back as `Err`.
    async fn eval_script(&mut self, expression: &str) -> Result<String, String> {
        let res = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "replMode": true,
                    "userGesture": true,
                }),
            )
            .await
            .map_err(|e| {
                if e.contains("Timed out") {
                    "The script did not finish in time (an unresolved promise or an endless loop). Make it return sooner.".to_string()
                } else {
                    e
                }
            })?;
        if let Some(details) = res.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .or_else(|| details.pointer("/exception/value"))
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("script error");
            let first_line: String = text.lines().next().unwrap_or(text).chars().take(300).collect();
            return Err(format!("JavaScript error: {first_line}"));
        }
        Ok(match res.pointer("/result/value") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        })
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

/// Optional extras of an action: a screen point to click, and whether to press Enter after typing.
#[derive(Clone, Copy, Default)]
pub(super) struct ActionExtras {
    pub(super) point: Option<(f64, f64)>,
    pub(super) submit: bool,
    /// Pixels to scroll (default 600).
    pub(super) amount: Option<f64>,
}

/// What the agent asked the page to do.
struct ActionInput<'a> {
    action: &'a str,
    selector: &'a str,
    text: &'a str,
    key: &'a str,
    script: &'a str,
    direction: &'a str,
    extras: ActionExtras,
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

/// Everything one `browser_action` call asks of the page.
pub(super) struct DriveRequest<'a> {
    /// The conversation the call belongs to.
    pub(super) session_key: &'a str,
    pub(super) action: &'a str,
    pub(super) url: Option<&'a str>,
    pub(super) selector: &'a str,
    pub(super) text: &'a str,
    pub(super) key: &'a str,
    pub(super) script: &'a str,
    pub(super) direction: &'a str,
    pub(super) extras: ActionExtras,
    /// The raw arguments, for the parameters only some actions use.
    pub(super) args: &'a Value,
    pub(super) screenshot_path: &'a Path,
    pub(super) state_path: &'a Path,
}

/// What the page told the agent besides the action's own effect.
fn dialog_json(dialog: &DialogInfo) -> Value {
    json!({ "type": dialog.kind, "message": dialog.message, "default_prompt": dialog.default_prompt })
}

fn dialog_blocked(url: &str, dialog: &DialogInfo) -> Value {
    let prompt_hint = if dialog.kind == "prompt" {
        " For a prompt, also pass text with the answer."
    } else {
        ""
    };
    json!({
        "ok": false,
        "error": format!(
            "A JavaScript {} dialog is open ({:?}) and blocks the page. Call browser_action with dialog=\"accept\" or dialog=\"dismiss\" (action \"snapshot\") before anything else.{prompt_hint}",
            dialog.kind, dialog.message
        ),
        "dialog": dialog_json(dialog),
        "url": url,
    })
}

/// File name safe to create inside the workspace.
fn safe_download_name(suggested: &str) -> String {
    let name: String = Path::new(suggested)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download")
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' })
        .collect();
    let trimmed = name.trim_matches(|c| c == '.' || c == ' ');
    if trimmed.is_empty() { "download".to_string() } else { trimmed.to_string() }
}

/// Waits for the downloads an action started, copies finished ones into the workspace and describes them.
async fn collect_downloads(watch: &WatchView, mark: u64, state_path: &Path) -> Vec<Value> {
    let mut list = watch.downloads_since(mark);
    for _ in 0..30 {
        if !list.iter().any(|d| d.state == "inProgress") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        list = watch.downloads_since(mark);
    }
    let dir = state_path.parent().map(|p| p.join("downloads"));
    let mut out = Vec::new();
    for d in list {
        let mut entry = json!({ "url": d.url, "state": d.state, "bytes": d.bytes });
        if d.state == "completed" {
            if let Some(dir) = &dir {
                let _ = fs::create_dir_all(dir);
                let base = safe_download_name(&d.suggested);
                let mut dest = dir.join(&base);
                let mut n = 1;
                while dest.exists() {
                    n += 1;
                    dest = dir.join(format!("{n}-{base}"));
                }
                if fs::copy(watch.download_path(&d.guid), &dest).is_ok() {
                    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or(&base).to_string();
                    entry["file"] = json!(format!(".loors/downloads/{name}"));
                }
            }
        }
        out.push(entry);
    }
    out
}

macro_rules! step {
    ($label:lifetime, $e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) if e == DIALOG_OPEN => break $label true,
            Err(e) => return Err(e),
        }
    };
}

pub(super) async fn drive_cdp_action(
    session: &mut PersistentBrowser,
    req: &DriveRequest<'_>,
) -> Result<Value, String> {
    let (session_id, action) = (req.session_key, req.action);
    // Release any UI screencast actor before the AI agent opens its exclusive CDP connection
    session.actor = None;
    let target_id = session.active_target_id.clone();
    let watch = session.watcher.as_ref().map(Watcher::view);
    if let Some(w) = &watch {
        w.wait_attached(&target_id).await;
        if let Some(dialog) = w.pending_dialog(&target_id) {
            let choice = req.args.get("dialog").and_then(Value::as_str);
            match choice {
                Some("accept") | Some("dismiss") => {
                    let answer = req.args.get("text").and_then(Value::as_str).filter(|_| action == "snapshot");
                    w.handle_dialog(&target_id, choice == Some("accept"), answer).await?;
                }
                _ => return Ok(dialog_blocked(&session.current_url, &dialog)),
            }
        }
    }
    validate_cdp_endpoint(&session.ws_url, session.port)?;
    let (ws, _) = connect_async(&session.ws_url)
        .await
        .map_err(|e| format!("Error WebSocket CDP: {e}"))?;
    let mut cdp = Cdp::new(ws, session_id, watch.clone().map(|w| (w, target_id.clone())));

    let mark = watch.as_ref().map(WatchView::mark).unwrap_or(0);
    let previous_url = session.last_page_url.clone();
    let input = ActionInput {
        action,
        selector: req.selector,
        text: req.text,
        key: req.key,
        script: req.script,
        direction: req.direction,
        extras: req.extras,
    };
    let mut outcome = ActionOutcome::default();
    let mut recovered: Option<String> = None;
    let dialog_hit = 'flow: {
        step!('flow, prepare_page(&mut cdp, session).await);
        if let Some(url) = req.url {
            step!('flow, navigate_if_needed(&mut cdp, session, action, url).await);
        }
        recovered = step!('flow, recover_lost_page(&mut cdp, session, action, &previous_url).await);
        outcome = match &recovered {
            // The element numbers the agent holds belong to the page that was lost: do not click a stranger.
            Some(url) if matches!(action, "click" | "hover" | "type" | "select") && input.extras.point.is_none() => ActionOutcome {
                action_error: Some(format!(
                    "The browser had lost the page (it was blank). Reloaded {url}; scroll position and typed text were reset. Read the new list of controls and repeat the action."
                )),
                ..ActionOutcome::default()
            },
            _ => step!('flow, perform_action(&mut cdp, &session.current_url, &input).await),
        };
        false
    };
    if let Some(url) = &recovered {
        if outcome.action_note.is_empty() {
            outcome.action_note = format!("Page was blank; reloaded {url}");
        }
    }

    // A dialog that opened during the action blocks every further command: report it and stop here.
    let open_dialog = if dialog_hit {
        watch.as_ref().and_then(|w| w.pending_dialog(&target_id)).or_else(|| cdp.open_dialog())
    } else {
        cdp.open_dialog()
    };
    if let Some(dialog) = open_dialog {
        let mut v = dialog_blocked(&session.current_url, &dialog);
        v["ok"] = json!(outcome.action_error.is_none());
        v["error"] = json!(outcome.action_error);
        v["action_note"] = json!(format!(
            "{} A JavaScript {} dialog opened ({:?}). Answer it with dialog=\"accept\" or dialog=\"dismiss\".",
            outcome.action_note, dialog.kind, dialog.message
        ).trim().to_string());
        v["warning"] = json!("The page is blocked by a JavaScript dialog until you answer it.");
        return Ok(v);
    }

    // Always capture final screenshot of the action so live viewer updates smoothly
    let (saved_screenshot, b64_frame) = capture_and_emit(
        session_id,
        &mut cdp.ws,
        &mut cdp.next_id,
        req.screenshot_path,
        action,
        outcome.target_label.clone(),
        outcome.cursor_x,
        outcome.cursor_y,
    )
    .await;

    // Capture structured DOM snapshot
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
    let (console_errors, network_errors) = match &watch {
        Some(w) => (w.console_errors(&target_id), w.network_errors(&target_id)),
        None => (Vec::new(), Vec::new()),
    };

    session.current_url = final_url.clone();
    if final_url != "about:blank" {
        session.last_page_url = final_url.clone();
    }
    if let Some(parent) = req.state_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(
        req.state_path,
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

    let mut interactive_val = snap.get("interactive").cloned().unwrap_or(json!([]));
    let mut text_val = snap.get("text").cloned().unwrap_or(json!(""));
    let (warning, needs_human_takeover) =
        assess_page(&final_url, &final_title, &interactive_val, &text_val);
    if outcome.action_error.is_some() {
        // A failed step should cost a few lines, not a whole page: keep what is needed to try again.
        compact_failure_snapshot(&mut interactive_val, &mut text_val);
    }

    // What the action caused beside its own effect: tabs it opened and files it downloaded.
    let (new_tabs, downloads) = match &watch {
        Some(w) => {
            let popups = w.popups_since(mark, &target_id);
            let tabs = adopt_popups(session, session_id, &popups).await;
            (tabs, collect_downloads(w, mark, req.state_path).await)
        }
        None => (Vec::new(), Vec::new()),
    };
    let mut result = json!({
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
        "viewport": { "width": session.viewport_width, "height": session.viewport_height },
        "screenshot": saved_screenshot,
        "console_errors": console_errors,
        "network_errors": network_errors,
        "eval_result": outcome.eval_result,
        "interactive": interactive_val,
        "text": text_val
    });
    if !new_tabs.is_empty() {
        result["new_tabs"] = json!(new_tabs
            .iter()
            .map(|(tab, url)| json!({ "tab": tab, "url": url }))
            .collect::<Vec<_>>());
        result["new_tabs_note"] = json!("These tabs were opened by the action; you are still in the previous tab. Use switch_tab to work in one.");
    }
    if !downloads.is_empty() {
        result["downloads"] = json!(downloads);
    }
    let tabs = agent_tabs(session, session_id).await;
    if tabs.len() > 1 {
        result["tabs"] = json!(tabs);
    }
    Ok(result)
}

const FAILURE_CONTROLS: usize = 30;
const FAILURE_TEXT_CHARS: usize = 500;

/// Trims the page snapshot that travels with a failed action.
fn compact_failure_snapshot(interactive: &mut Value, text: &mut Value) {
    if let Some(list) = interactive.as_array_mut() {
        if list.len() > FAILURE_CONTROLS {
            let hidden = list.len() - FAILURE_CONTROLS;
            list.truncate(FAILURE_CONTROLS);
            list.push(json!(format!(
                "(+{hidden} more controls; run snapshot to list them all)"
            )));
        }
    }
    if let Some(body) = text.as_str() {
        if body.chars().count() > FAILURE_TEXT_CHARS {
            let short: String = body.chars().take(FAILURE_TEXT_CHARS).collect();
            *text = json!(format!("{short}… (run snapshot for the full text)"));
        }
    }
}

/// When the tab came back blank (browser restarted, tab replaced) after the agent had a page open,
/// go back to that page and say so, instead of letting the agent search a blank page.
async fn recover_lost_page(
    cdp: &mut Cdp,
    session: &mut PersistentBrowser,
    action: &str,
    previous_url: &str,
) -> Result<Option<String>, String> {
    if action == "goto" || previous_url.is_empty() || previous_url.starts_with("about:") {
        return Ok(None);
    }
    let now = cdp.eval("location.href").await.unwrap_or_default();
    if now != "about:blank" {
        return Ok(None);
    }
    check_navigation(
        cdp.call("Page.navigate", json!({ "url": previous_url }))
            .await?,
    )?;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    session.current_url = previous_url.to_string();
    Ok(Some(previous_url.to_string()))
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
        "click" | "hover" if input.extras.point.is_some() => {
            click_at_point(cdp, current_url, input, &mut out).await?
        }
        "type" if !input.selector.is_empty() => {
            type_into(cdp, current_url, input, &mut out).await?;
            if input.extras.submit && out.action_error.is_none() {
                press_key(cdp, "Enter").await;
                tokio::time::sleep(Duration::from_millis(700)).await;
                out.action_note.push_str(" and pressed Enter");
            }
        }
        "select" if !input.selector.is_empty() && !input.text.is_empty() => {
            select_option(cdp, current_url, input, &mut out).await?
        }
        "select" => {
            out.action_error = Some(
                "select needs a selector (the <select>) and text (the option to choose)"
                    .to_string(),
            )
        }
        "click" | "hover" | "type" => out.action_error = Some("A selector is required".to_string()),
        "press" if !input.key.is_empty() => {
            let key = input.key;
            press_key(cdp, key).await;
            tokio::time::sleep(Duration::from_millis(650)).await;
            out.action_note = format!("Pressed key {key}");
        }
        "scroll" => scroll(cdp, current_url, input, &mut out).await?,
        "evaluate" if !input.script.is_empty() => match cdp.eval_script(input.script).await {
            Ok(value) => {
                out.eval_result = Some(value);
                out.action_note = "Script evaluated".to_string();
            }
            Err(error) => out.action_error = Some(error),
        },
        _ => {}
    }
    Ok(out)
}

/// Where the wheel would scroll at a point: the nearest scrollable ancestor, or the page itself.
const SCROLL_PROBE_JS: &str = r##"((x, y) => {
    const scrollable = (el, style) => (
        (/(auto|scroll|overlay)/.test(style.overflowY) && el.scrollHeight > el.clientHeight + 1) ||
        (/(auto|scroll|overlay)/.test(style.overflowX) && el.scrollWidth > el.clientWidth + 1));
    let el = document.elementFromPoint(x, y);
    while (el && el !== document.body && el !== document.documentElement) {
        if (scrollable(el, getComputedStyle(el))) {
            const label = (el.getAttribute("aria-label") || el.id || el.tagName.toLowerCase()).slice(0, 30);
            return JSON.stringify({ kind: "container", label, top: Math.round(el.scrollTop), left: Math.round(el.scrollLeft),
                maxTop: Math.round(el.scrollHeight - el.clientHeight), maxLeft: Math.round(el.scrollWidth - el.clientWidth) });
        }
        el = el.parentElement;
    }
    const root = document.scrollingElement || document.documentElement;
    return JSON.stringify({ kind: "page", label: "page", top: Math.round(root.scrollTop), left: Math.round(root.scrollLeft),
        maxTop: Math.round(root.scrollHeight - innerHeight), maxLeft: Math.round(root.scrollWidth - innerWidth) });
})"##;

/// Scrolls with real wheel input at a point (default: the middle of the page), so scrollable panels and
/// modals move too, not only the window. Reports where it ended up and whether it hit the end.
async fn scroll(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (vw, vh) = {
        let (w, h, _) = get_preferred_viewport();
        (w as f64, h as f64)
    };
    let (x, y) = input.extras.point.unwrap_or((vw / 2.0, vh / 2.0));
    let amount = input.extras.amount.unwrap_or(600.0).clamp(10.0, 5000.0);
    let (dx, dy) = match input.direction {
        "up" => (0.0, -amount),
        "left" => (-amount, 0.0),
        "right" => (amount, 0.0),
        _ => (0.0, amount),
    };
    let probe = format!("{SCROLL_PROBE_JS}({x}, {y})");
    let read = |raw: String| serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    let before = read(cdp.eval(&probe).await?);
    out.cursor_x = Some(x);
    out.cursor_y = Some(y);
    let steps = 3;
    for _ in 0..steps {
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx / steps as f64, "deltaY": dy / steps as f64 }),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        cdp.live_jpeg(
            current_url,
            "scroll",
            Some(format!("Scroll {}", input.direction)),
            (None, None),
        )
        .await;
    }
    // Smooth scrolling keeps moving for a moment after the last wheel event.
    tokio::time::sleep(Duration::from_millis(220)).await;
    let after = read(cdp.eval(&probe).await?);
    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let vertical = dy != 0.0;
    let (key, max_key) = if vertical { ("top", "maxTop") } else { ("left", "maxLeft") };
    let (from, to, max) = (number(&before, key), number(&after, key), number(&after, max_key));
    let place = after.get("label").and_then(Value::as_str).unwrap_or("page");
    let at_end = if dy > 0.0 || dx > 0.0 { to >= max - 1.0 } else { to <= 1.0 };
    out.action_note = if (to - from).abs() < 1.0 {
        let edge = if at_end { "already at the end" } else { "nothing here can scroll" };
        format!("Did not scroll {}: {edge} of the {place}", input.direction)
    } else {
        format!(
            "Scrolled {} {}px in the {place} (now at {} of {}{})",
            input.direction,
            (to - from).abs().round(),
            to.round(),
            max.round(),
            if at_end { ", the end" } else { "" }
        )
    };
    Ok(())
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
                    if (!el) {{
                        const words = q.toLowerCase().split(/\s+/).filter(w => w.length > 2);
                        const seen = window.__loorsObservedControls || [];
                        const close = [];
                        seen.forEach((e, i) => {{
                            const t = (e.innerText || e.getAttribute("aria-label") || e.getAttribute("placeholder") || "").replace(/\s+/g, " ").trim();
                            const score = words.filter(w => t.toLowerCase().includes(w)).length;
                            if (score) close.push({{ i: i + 1, score, t: t.slice(0, 50) }});
                        }});
                        close.sort((a, b) => b.score - a.score);
                        const hint = close.slice(0, 3).map(c => "[" + c.i + "] " + c.t).join("; ");
                        return {{ found: false, error: "Element not found: " + q + (hint ? ". Closest controls: " + hint : ". Use a [n] index from the list, or snapshot to refresh it.") }};
                    }}
                    el.scrollIntoView({{ block: "center", behavior: "instant" }});
                    const r = el.getBoundingClientRect();
                    const cx = Math.round(r.left + r.width / 2);
                    const cy = Math.round(r.top + r.height / 2);
                    const what = (el.innerText || el.getAttribute("aria-label") || el.tagName).replace(/\s+/g, " ").trim().slice(0, 40);
                    if (el.matches(':disabled, [aria-disabled="true"]')) {{
                        return {{ error: "Control is disabled: '" + what + "'" }};
                    }}
                    if (!el.contains(document.elementFromPoint(cx, cy))) {{
                        const over = document.elementFromPoint(cx, cy);
                        const overWhat = over ? over.tagName.toLowerCase() + " " + (over.innerText || over.getAttribute("aria-label") || "").replace(/\s+/g, " ").trim().slice(0, 40) : "nothing";
                        return {{ error: "Control '" + what + "' is covered by " + overWhat + " (a banner, popup or menu?). Close it or scroll, then observe the page again." }};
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

    // A page that is still settling (lazy lists, sliding banners) can shift the control once: look again
    // before giving up.
    let (mut cx, mut cy) = (0.0, 0.0);
    let mut hit = String::new();
    for attempt in 0..2 {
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
        cx = loc.get("cx").and_then(|v| v.as_f64()).unwrap_or(0.0);
        cy = loc.get("cy").and_then(|v| v.as_f64()).unwrap_or(0.0);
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
        hit = cdp
            .eval(&format!("(() => {{ const el = window.__loorsPointerTarget; delete window.__loorsPointerTarget; return !!el?.isConnected && !el.matches(':disabled, [aria-disabled=true]') && el.contains(document.elementFromPoint({cx}, {cy})); }})()"))
            .await?;
        if hit == "true" || attempt == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
    if hit != "true" {
        out.action_error = Some(format!(
            "The control '{}' moved or became covered after moving the pointer. Observe the page again.",
            out.target_label.clone().unwrap_or_default()
        ));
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

/// Key, code and virtual key code a page needs to treat a key press as a real one (Enter submits,
/// Tab moves focus...). A bare `key` name is ignored by many pages.
fn key_event_fields(key: &str) -> (String, String, u32, Option<String>) {
    let named = |code: &str, vk: u32, text: Option<&str>| {
        (
            key.to_string(),
            code.to_string(),
            vk,
            text.map(str::to_string),
        )
    };
    match key {
        "Enter" => named("Enter", 13, Some("\r")),
        "Tab" => named("Tab", 9, None),
        "Escape" | "Esc" => ("Escape".into(), "Escape".into(), 27, None),
        "Backspace" => named("Backspace", 8, None),
        "Delete" => named("Delete", 46, None),
        "ArrowUp" => named("ArrowUp", 38, None),
        "ArrowDown" => named("ArrowDown", 40, None),
        "ArrowLeft" => named("ArrowLeft", 37, None),
        "ArrowRight" => named("ArrowRight", 39, None),
        "Home" => named("Home", 36, None),
        "End" => named("End", 35, None),
        "PageUp" => named("PageUp", 33, None),
        "PageDown" => named("PageDown", 34, None),
        " " | "Space" => (" ".into(), "Space".into(), 32, Some(" ".into())),
        "Insert" => named("Insert", 45, None),
        f if f.len() >= 2
            && f.starts_with('F')
            && f[1..].parse::<u32>().map(|n| (1..=12).contains(&n)).unwrap_or(false) =>
        {
            let n: u32 = f[1..].parse().unwrap_or(1);
            named(f, 111 + n, None)
        }
        single if single.chars().count() == 1 => {
            let c = single.chars().next().unwrap_or(' ');
            let upper = c.to_ascii_uppercase();
            let code = if c.is_ascii_alphabetic() {
                format!("Key{upper}")
            } else if c.is_ascii_digit() {
                format!("Digit{c}")
            } else {
                String::new()
            };
            let vk = if c.is_ascii_alphanumeric() {
                upper as u32
            } else {
                0
            };
            (single.to_string(), code, vk, Some(single.to_string()))
        }
        other => (other.to_string(), other.to_string(), 0, None),
    }
}

const MOD_ALT: u32 = 1;
const MOD_CTRL: u32 = 2;
const MOD_META: u32 = 4;
const MOD_SHIFT: u32 = 8;

/// Splits a combination such as `Control+Shift+A` or `ControlOrMeta+a` into its modifier mask and
/// the key that is pressed with them. A lone `+` is the plus key.
fn parse_key_combo(combo: &str) -> (u32, String) {
    let combo = combo.trim();
    if combo == "+" || !combo.contains('+') {
        return (0, combo.to_string());
    }
    let (head, last) = match combo.strip_suffix('+') {
        Some(rest) => (rest.trim_end_matches('+'), "+"),
        None => match combo.rsplit_once('+') {
            Some((h, l)) => (h, l),
            None => ("", combo),
        },
    };
    let mut mask = 0;
    for part in head.split('+').filter(|p| !p.is_empty()) {
        mask |= match part.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => MOD_CTRL,
            "shift" => MOD_SHIFT,
            "alt" | "option" => MOD_ALT,
            "meta" | "cmd" | "command" | "super" => MOD_META,
            "controlormeta" | "cmdorctrl" => {
                if cfg!(target_os = "macos") {
                    MOD_META
                } else {
                    MOD_CTRL
                }
            }
            _ => 0,
        };
    }
    (mask, last.to_string())
}

/// Editing commands the browser runs for a shortcut; headless Chromium does not map the key chord to
/// them by itself.
fn shortcut_commands(key: &str, modifiers: u32) -> Vec<&'static str> {
    if modifiers & (MOD_CTRL | MOD_META) == 0 {
        return Vec::new();
    }
    let shift = modifiers & MOD_SHIFT != 0;
    match key.to_ascii_lowercase().as_str() {
        "a" => vec!["selectAll"],
        "c" => vec!["copy"],
        "x" => vec!["cut"],
        "v" => vec!["paste"],
        "z" if shift => vec!["redo"],
        "z" => vec!["undo"],
        "y" => vec!["redo"],
        _ => Vec::new(),
    }
}

/// A real key press (down and up) with the codes pages expect, including chords like `Control+A`.
async fn press_key(cdp: &mut Cdp, combo: &str) {
    let (modifiers, key) = parse_key_combo(combo);
    let (key, code, vk, text) = key_event_fields(&key);
    // A chord with Control or Meta is a command, not typed text.
    let text = if modifiers & (MOD_CTRL | MOD_META | MOD_ALT) != 0 {
        None
    } else {
        text
    };
    let mut down = json!({
        "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
        "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk,
        "modifiers": modifiers,
    });
    if let Some(text) = &text {
        down["text"] = json!(text);
        down["unmodifiedText"] = json!(text);
    }
    let commands = shortcut_commands(&key, modifiers);
    if !commands.is_empty() {
        down["commands"] = json!(commands);
    }
    let _ = cdp.call("Input.dispatchKeyEvent", down).await;
    let _ = cdp
        .call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk, "modifiers": modifiers }),
        )
        .await;
}

/// Click or hover at a point of the page (CSS pixels from the top-left of the viewport), the way a
/// person does by looking at the screen: for pages whose controls the list of elements cannot name.
async fn click_at_point(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (x, y) = input.extras.point.unwrap_or((0.0, 0.0));
    let (width, height) = {
        let (w, h, _) = get_preferred_viewport();
        (w as f64, h as f64)
    };
    if x < 0.0 || y < 0.0 || x >= width || y >= height {
        out.action_error = Some(format!(
            "The point ({x}, {y}) is outside the visible page ({width} x {height}). Use coordinates inside it."
        ));
        return Ok(());
    }
    let under = cdp
        .eval(&format!(
            "(() => {{ const e = document.elementFromPoint({x}, {y}); if (!e) return ''; const t = (e.innerText || e.getAttribute('aria-label') || e.getAttribute('placeholder') || '').replace(/\\s+/g, ' ').trim().slice(0, 48); return e.tagName.toLowerCase() + (t ? ' ' + t : ''); }})()"
        ))
        .await
        .unwrap_or_default();
    out.cursor_x = Some(x);
    out.cursor_y = Some(y);
    out.target_label = Some(if under.is_empty() {
        format!("({x}, {y})")
    } else {
        under.clone()
    });
    cdp.live_jpeg(
        current_url,
        input.action,
        out.target_label.clone(),
        (Some(x), Some(y)),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": x, "y": y }),
    )
    .await?;
    if input.action == "click" {
        for kind in ["mousePressed", "mouseReleased"] {
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }),
            )
            .await?;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    out.action_note = format!(
        "{} at ({x}, {y}) on {}",
        if input.action == "click" {
            "Click"
        } else {
            "Hover"
        },
        if under.is_empty() {
            "an empty area"
        } else {
            under.as_str()
        }
    );
    Ok(())
}

/// Chooses an option of a native `<select>` by its visible text or value: a click cannot do it.
async fn select_option(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let resolve_index = RESOLVE_INDEX_JS;
    let sel_json = serde_json::to_string(input.selector).unwrap_or_else(|_| "\"\"".into());
    let want_json = serde_json::to_string(input.text).unwrap_or_else(|_| "\"\"".into());
    let js = format!(
        r##"JSON.stringify((() => {{
                    const q = {sel_json}.trim();
                    const els = Array.from(document.querySelectorAll("a, button, input, textarea, select, [role='button']"));
                    let el = null;
                    {resolve_index}
                    if (!el) {{ try {{ el = document.querySelector(q); }} catch {{}} }}
                    if (!el) {{
                        const ql = q.toLowerCase();
                        el = els.find(e => e.tagName === 'SELECT' && ((e.getAttribute("aria-label") || e.getAttribute("name") || e.id || "").toLowerCase().includes(ql)));
                    }}
                    if (!el) return {{ ok: false, error: "Select not found: " + q }};
                    if (el.tagName !== 'SELECT') return {{ ok: false, error: "Not a <select>: " + q + ". Use click for other controls." }};
                    if (el.disabled) return {{ ok: false, error: "The <select> is disabled: " + q }};
                    const want = {want_json}.trim().toLowerCase();
                    const norm = s => (s || "").replace(/\s+/g, " ").trim().toLowerCase();
                    const options = Array.from(el.options);
                    const option = options.find(o => norm(o.text) === want || o.value.toLowerCase() === want)
                        || options.find(o => norm(o.text).includes(want));
                    if (!option) return {{ ok: false, error: "No option matches '" + {want_json} + "'. Options: " + options.slice(0, 12).map(o => norm(o.text)).join(" | ") }};
                    el.scrollIntoView({{ block: "center", behavior: "instant" }});
                    const before = el.value;
                    el.value = option.value;
                    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                    el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    const r = el.getBoundingClientRect();
                    return {{ ok: true, changed: before !== el.value, chosen: norm(option.text), cx: Math.round(r.left + r.width / 2), cy: Math.round(r.top + r.height / 2) }};
                }})())"##
    );
    let raw = cdp.eval(&js).await?;
    let v: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    if v["ok"] != true {
        out.action_error = Some(
            v["error"]
                .as_str()
                .unwrap_or("Could not choose that option")
                .to_string(),
        );
        return Ok(());
    }
    out.cursor_x = v.get("cx").and_then(|x| x.as_f64());
    out.cursor_y = v.get("cy").and_then(|y| y.as_f64());
    let chosen = v["chosen"].as_str().unwrap_or("").to_string();
    out.target_label = Some(format!("Select {chosen}"));
    // Sorting and filtering selects reload the results: give the page a moment before observing it.
    tokio::time::sleep(Duration::from_millis(900)).await;
    cdp.live_jpeg(
        current_url,
        input.action,
        out.target_label.clone(),
        (out.cursor_x, out.cursor_y),
    )
    .await;
    out.action_note = if v["changed"] == true {
        format!("Selected '{chosen}'")
    } else {
        format!("'{chosen}' was already selected; nothing changed")
    };
    Ok(())
}

/// Types the way a person does: click the field, select what is there, type. Complex front ends
/// (search boxes with suggestions, controlled inputs) react to that where a silent value change is
/// ignored; if the field still does not hold the text, it is set directly as a fallback.
async fn type_into(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    type_into_field(cdp, current_url, input, out, false).await?;
    if out.action_error.is_some() {
        return Ok(());
    }
    let (cx, cy) = (out.cursor_x.unwrap_or(0.0), out.cursor_y.unwrap_or(0.0));
    for kind in ["mousePressed", "mouseReleased"] {
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": cx, "y": cy, "button": "left", "clickCount": 1 }),
        )
        .await?;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = cdp
        .call(
            "Input.dispatchKeyEvent",
            json!({ "type": "rawKeyDown", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 2, "commands": ["selectAll"] }),
        )
        .await;
    let _ = cdp
        .call(
            "Input.dispatchKeyEvent",
            json!({ "type": "keyUp", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 2 }),
        )
        .await;
    let typed = cdp
        .call("Input.insertText", json!({ "text": input.text }))
        .await
        .is_ok();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let want = serde_json::to_string(input.text).unwrap_or_else(|_| "\"\"".into());
    let holds = typed
        && cdp
            .eval(&format!(
                "(() => {{ const a = document.activeElement; return !!a && (a.value ?? a.textContent ?? '') === {want}; }})()"
            ))
            .await
            .map(|v| v == "true")
            .unwrap_or(false);
    if !holds {
        type_into_field(cdp, current_url, input, out, true).await?;
    }
    Ok(())
}

async fn type_into_field(
    cdp: &mut Cdp,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
    apply: bool,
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
                    if ({apply}) {{
                        if (nativeSetter) {{
                            nativeSetter.call(el, {txt_json});
                        }} else {{
                            el.value = {txt_json};
                        }}
                        el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                        el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                    }}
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
    if apply || !out.action_note.is_empty() {
        cdp.live_jpeg(
            current_url,
            action,
            out.target_label.clone(),
            (out.cursor_x, out.cursor_y),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(180)).await;
        cdp.remove_cursor_overlay().await;
    }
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

    let warning = if final_url == "about:blank" {
        Some("The browser tab is blank (no page is open). Use goto with the URL you want; do not search this page.".to_string())
    } else if needs_human_takeover {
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
