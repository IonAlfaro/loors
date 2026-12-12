//! Agent-driven side of the browser: one exclusive CDP connection per `browser_action` call.

use super::*;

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
            let first_line: String = text
                .lines()
                .next()
                .unwrap_or(text)
                .chars()
                .take(300)
                .collect();
            return Err(format!(
                "JavaScript error: {first_line}{}",
                script_error_hint(&first_line)
            ));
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
#[derive(Clone, Default)]
pub(super) struct ActionExtras {
    /// With `wait`: the page URL must contain this.
    pub(super) until_url: String,
    /// With `wait`: how long to wait, in milliseconds.
    pub(super) timeout_ms: u64,
    /// With `wait`: `visible` (default) or `hidden`.
    pub(super) state: String,
    /// Where `drag` ends: a ref or locator.
    pub(super) to: String,
    /// Files for `set_files`, already checked to be inside the workspace.
    pub(super) files: Vec<std::path::PathBuf>,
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
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = name.trim_matches(|c| c == '.' || c == ' ');
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed.to_string()
    }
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
                    let name = dest
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&base)
                        .to_string();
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
                    let answer = req
                        .args
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|_| action == "snapshot");
                    w.handle_dialog(&target_id, choice == Some("accept"), answer)
                        .await?;
                }
                _ => return Ok(dialog_blocked(&session.current_url, &dialog)),
            }
        }
    }
    validate_cdp_endpoint(&session.ws_url, session.port)?;
    let (ws, _) = connect_async(&session.ws_url)
        .await
        .map_err(|e| format!("Error WebSocket CDP: {e}"))?;
    let mut cdp = Cdp::new(
        ws,
        session_id,
        watch.clone().map(|w| (w, target_id.clone())),
    );

    let refs = session
        .tab_refs
        .entry(target_id.clone())
        .or_default()
        .clone();
    let mut ctx = PageCtx::new(refs);
    let mark = watch.as_ref().map(WatchView::mark).unwrap_or(0);
    let previous_url = session.last_page_url.clone();
    let input = ActionInput {
        action,
        selector: req.selector,
        text: req.text,
        key: req.key,
        script: req.script,
        direction: req.direction,
        extras: req.extras.clone(),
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
            Some(url) if matches!(action, "click" | "hover" | "dblclick" | "drag" | "set_files" | "type" | "select") && input.extras.point.is_none() => ActionOutcome {
                action_error: Some(format!(
                    "The browser had lost the page (it was blank). Reloaded {url}; scroll position and typed text were reset. Read the new list of controls and repeat the action."
                )),
                ..ActionOutcome::default()
            },
            _ => step!('flow, perform_action(&mut cdp, &mut ctx, &session.current_url, &input).await),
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
        watch
            .as_ref()
            .and_then(|w| w.pending_dialog(&target_id))
            .or_else(|| cdp.open_dialog())
    } else {
        cdp.open_dialog()
    };
    if let Some(dialog) = open_dialog {
        // A popup the click opened before the dialog still belongs to this conversation.
        adopt_pending_popups(session, session_id).await;
        let mut v = dialog_blocked(&session.current_url, &dialog);
        v["ok"] = json!(outcome.action_error.is_none());
        v["error"] = json!(outcome.action_error);
        v["action_note"] = json!(format!(
            "{} A JavaScript {} dialog opened ({:?}). Answer it with dialog=\"accept\" or dialog=\"dismiss\".",
            outcome.action_note, dialog.kind, dialog.message
        ).trim().to_string());
        v["warning"] = json!("The page is blocked by a JavaScript dialog until you answer it.");
        let tabs = agent_tabs(session, session_id).await;
        if tabs.len() > 1 {
            v["tabs_status"] = json!(tab_summary(&tabs));
            v["tabs"] = json!(tabs);
        }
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

    // Read the page as an outline. Frames are read again: the action may have navigated.
    let page_raw = cdp
        .eval("JSON.stringify({ url: location.href, title: document.title })")
        .await?;
    let page: Value = serde_json::from_str(&page_raw).unwrap_or(Value::Null);
    let final_url = page
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or(&session.current_url)
        .to_string();
    let final_title = page
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    ctx.reset_frames();
    let scope = if action == "snapshot" {
        match parse_selector(req.selector) {
            Selector::Ref(id) => Scope::Subtree(id),
            _ if req.args.get("scope").and_then(Value::as_str) == Some("full") => Scope::Full,
            _ => Scope::Viewport,
        }
    } else {
        Scope::Viewport
    };
    // A failed step should cost a few lines, not a whole page: keep what is needed to try again.
    let limits = outcome.action_error.is_some().then_some((45, 3_000));
    let refs_handle = ctx.refs.clone();
    // Inside a batch the steps in the middle are not observed: only the last one (or a failure) is.
    let skip_outline = req.args.get("_quiet").and_then(Value::as_bool) == Some(true)
        && outcome.action_error.is_none();
    let outline = if skip_outline {
        Ok(Snapshot {
            text: String::new(),
            refs: 0,
            text_chars: 0,
        })
    } else {
        match ctx.frames(&mut cdp).await {
            Ok(frames) => take_snapshot(&mut cdp, frames, &refs_handle, scope, limits).await,
            Err(e) => Err(e),
        }
    };
    let outline = match outline {
        Ok(o) => o,
        Err(message) if action == "snapshot" && outcome.action_error.is_none() => {
            outcome.action_error = Some(message);
            Snapshot {
                text: String::new(),
                refs: 0,
                text_chars: 0,
            }
        }
        Err(_) => Snapshot {
            text: "(the page could not be read; take a snapshot)\n".to_string(),
            refs: 0,
            text_chars: 0,
        },
    };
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

    let (warning, needs_human_takeover) = assess_page(
        &final_url,
        &final_title,
        outline.refs,
        outline.text_chars,
        &outline.text,
    );

    // What the action caused beside its own effect: tabs it opened and files it downloaded.
    let (new_tabs, closed_popups, downloads) = match &watch {
        Some(w) => {
            let popups = w.popups_since(mark, &target_id);
            let (tabs, closed) = adopt_popups(session, session_id, &popups).await;
            (
                tabs,
                closed,
                collect_downloads(w, mark, req.state_path).await,
            )
        }
        None => (Vec::new(), Vec::new(), Vec::new()),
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
        "interactive_count": outline.refs,
        "snapshot": outline.text,
    });
    if !new_tabs.is_empty() {
        result["new_tabs"] = json!(new_tabs
            .iter()
            .map(|(tab, url)| json!({ "tab": tab, "url": url }))
            .collect::<Vec<_>>());
        result["new_tabs_note"] = json!("These tabs were opened by the action; you are still in the previous tab. Use switch_tab to work in one.");
    }
    if !closed_popups.is_empty() {
        result["popups_closed"] = json!(closed_popups);
        result["popups_closed_note"] = json!("The tab limit was reached, so these popups were closed. Close tabs you are done with if you need them.");
    }
    if !downloads.is_empty() {
        result["downloads"] = json!(downloads);
    }
    let tabs = agent_tabs(session, session_id).await;
    if tabs.len() > 1 {
        result["tabs_status"] = json!(tab_summary(&tabs));
        result["tabs"] = json!(tabs);
    }
    Ok(result)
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
    let nav = cdp
        .call("Page.navigate", json!({ "url": previous_url }))
        .await?;
    let loader = nav
        .get("loaderId")
        .and_then(Value::as_str)
        .map(str::to_string);
    check_navigation(nav)?;
    cdp.wait_loaded(loader.as_deref(), Duration::from_secs(15))
        .await;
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
    let nav = cdp.call("Page.navigate", json!({ "url": url })).await?;
    let loader = nav
        .get("loaderId")
        .and_then(Value::as_str)
        .map(str::to_string);
    check_navigation(nav)?;
    cdp.wait_loaded(loader.as_deref(), Duration::from_secs(15))
        .await;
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
    ctx: &mut PageCtx,
    current_url: &str,
    input: &ActionInput<'_>,
) -> Result<ActionOutcome, String> {
    let mut out = ActionOutcome::default();
    match input.action {
        "click" | "hover" | "dblclick" if !input.selector.is_empty() => {
            click_or_hover(cdp, ctx, current_url, input, &mut out).await?
        }
        "click" | "hover" | "dblclick" if input.extras.point.is_some() => {
            click_at_point(cdp, current_url, input, &mut out).await?
        }
        "type" if !input.selector.is_empty() => {
            type_into(cdp, ctx, current_url, input, &mut out).await?;
            if input.extras.submit && out.action_error.is_none() {
                press_key(cdp, "Enter").await;
                cdp.settle(Duration::from_millis(3000)).await;
                out.action_note.push_str(" and pressed Enter");
            }
        }
        "select" if !input.selector.is_empty() && !input.text.is_empty() => {
            select_option(cdp, ctx, current_url, input, &mut out).await?
        }
        "select" => {
            out.action_error = Some(
                "select needs a selector (the <select>) and text (the option to choose)"
                    .to_string(),
            )
        }
        "click" | "hover" | "dblclick" | "type" => {
            out.action_error = Some("This action needs a selector: a ref from the snapshot such as \"12\", or a locator such as text=Sign in. Take a snapshot to see the refs.".to_string())
        }
        "press" if !input.key.is_empty() => {
            let key = input.key;
            press_key(cdp, key).await;
            cdp.settle(Duration::from_millis(2500)).await;
            out.action_note = format!("Pressed key {key}");
        }
        "scroll" => scroll(cdp, ctx, current_url, input, &mut out).await?,
        "wait" => wait_for(cdp, ctx, input, &mut out).await?,
        "drag" if !input.selector.is_empty() && !input.extras.to.is_empty() => {
            drag(cdp, ctx, current_url, input, &mut out).await?
        }
        "drag" => {
            out.action_error = Some("drag needs selector (what to pick up) and to (where to drop it)".to_string())
        }
        "set_files" if !input.selector.is_empty() => set_files(cdp, ctx, input, &mut out).await?,
        "set_files" => {
            out.action_error = Some("set_files needs selector (the file input, or the button that opens the chooser) and files".to_string())
        }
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
    ctx: &mut PageCtx,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (vw, vh) = {
        let (w, h, _) = get_preferred_viewport();
        (w as f64, h as f64)
    };
    let mut at = input.extras.point.unwrap_or((vw / 2.0, vh / 2.0));
    if !input.selector.is_empty() {
        // Scroll the panel that holds this element: aim the wheel at its middle.
        match resolve_ready(cdp, ctx, input.selector, false).await {
            Ok((_, point)) => at = (point.x, point.y),
            Err(message) => {
                out.action_error = Some(message);
                return Ok(());
            }
        }
    }
    let (x, y) = at;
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
    let (key, max_key) = if vertical {
        ("top", "maxTop")
    } else {
        ("left", "maxLeft")
    };
    let (from, to, max) = (
        number(&before, key),
        number(&after, key),
        number(&after, max_key),
    );
    let place = after.get("label").and_then(Value::as_str).unwrap_or("page");
    let at_end = if dy > 0.0 || dx > 0.0 {
        to >= max - 1.0
    } else {
        to <= 1.0
    };
    out.action_note = if (to - from).abs() < 1.0 {
        let edge = if at_end {
            "already at the end"
        } else {
            "nothing here can scroll"
        };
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
    ctx: &mut PageCtx,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let action = input.action;
    let verb = match action {
        "hover" => "Hover",
        "dblclick" => "Double-click",
        _ => "Click",
    };
    let mut moves = 0;
    let (target, point) = loop {
        let (target, point) = match resolve_ready(cdp, ctx, input.selector, action != "hover").await
        {
            Ok(found) => found,
            Err(message) => {
                out.action_error = Some(message);
                return Ok(());
            }
        };
        out.cursor_x = Some(point.x);
        out.cursor_y = Some(point.y);
        out.target_label = Some(target.label.clone());
        show_overlay(cdp, &point, &target.label, verb, true).await;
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
            json!({ "type": "mouseMoved", "x": point.x, "y": point.y }),
        )
        .await?;
        // A page that is still settling (lazy lists, sliding banners) can shift the control once.
        match recheck(cdp, &target, &point).await {
            Ok(()) => break (target, point),
            Err(e) if e.transient && moves < 2 => {
                moves += 1;
                tokio::time::sleep(Duration::from_millis(350)).await;
            }
            Err(e) => {
                out.action_error = Some(e.message);
                cdp.remove_cursor_overlay().await;
                return Ok(());
            }
        }
    };
    if action != "hover" {
        let presses = if action == "dblclick" { 2 } else { 1 };
        for count in 1..=presses {
            for kind in ["mousePressed", "mouseReleased"] {
                cdp.call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": kind, "x": point.x, "y": point.y, "button": "left", "clickCount": count }),
                )
                .await?;
            }
        }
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
    out.action_note = format!(
        "{verb} at ({}, {}) on {}",
        point.x.round(),
        point.y.round(),
        target.label
    );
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
            && f[1..]
                .parse::<u32>()
                .map(|n| (1..=12).contains(&n))
                .unwrap_or(false) =>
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

const SELECT_JS: &str = r##"function(wantRaw) {
    const el = this;
    if (el.tagName !== 'SELECT') return { ok: false, notSelect: true };
    if (el.disabled) return { ok: false, error: 'The <select> is disabled.' };
    const want = String(wantRaw).trim().toLowerCase();
    const norm = s => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
    const options = Array.from(el.options);
    const option = options.find(o => norm(o.text) === want || o.value.toLowerCase() === want)
        || options.find(o => norm(o.text).includes(want));
    if (!option) return { ok: false, error: "No option matches '" + wantRaw + "'. Options: " + options.slice(0, 12).map(o => norm(o.text)).join(' | ') };
    const before = el.value;
    el.value = option.value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return { ok: true, changed: before !== el.value, chosen: norm(option.text) };
}"##;

const EDITABLE_JS: &str = r##"function() {
    const el = this, tag = el.tagName.toLowerCase();
    if (el.isContentEditable) return { editable: true, type: '' };
    if (tag === 'textarea') {
        if (el.disabled || el.readOnly) return { editable: false, reason: el.disabled ? 'it is disabled' : 'it is read-only' };
        return { editable: true, type: '' };
    }
    if (tag === 'input') {
        const t = (el.type || 'text').toLowerCase();
        if (['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'hidden', 'range', 'color'].includes(t))
            return { editable: false, reason: 'it is an input of type ' + t + ' (use click, or upload for files)' };
        if (el.disabled || el.readOnly) return { editable: false, reason: el.disabled ? 'it is disabled' : 'it is read-only' };
        return { editable: true, type: t };
    }
    if (tag === 'select') return { editable: false, reason: 'it is a <select> (use action select)' };
    return { editable: false, reason: 'it is not a text field' };
}"##;

const READ_JS: &str = r##"function() {
    const tag = this.tagName.toLowerCase();
    const v = (tag === 'input' || tag === 'textarea') ? this.value : (this.innerText ?? this.textContent ?? '');
    return { actual: String(v), type: tag === 'input' ? (this.type || '').toLowerCase() : '' };
}"##;

const SET_JS: &str = r##"function(text) {
    const el = this, tag = el.tagName.toLowerCase();
    if (tag === 'input' || tag === 'textarea') {
        const proto = tag === 'textarea' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
        const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
        if (setter) setter.call(el, text); else el.value = text;
    } else {
        el.textContent = text;
    }
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
}"##;

/// A next step for the usual reasons a script fails.
fn script_error_hint(first_line: &str) -> &'static str {
    let line = first_line.to_ascii_lowercase();
    if line.contains("is not defined") {
        " Hint: each evaluate runs on its own, so variables from earlier calls are gone; define what you need inside the script."
    } else if line.contains("cannot read properties of null")
        || line.contains("cannot read properties of undefined")
        || line.contains("is not a function") && line.contains("null")
    {
        " Hint: the element or value is missing. Take a snapshot to check the page, and wait if it is still loading."
    } else if line.contains("illegal return") || line.contains("unexpected token") {
        " Hint: write the script as an expression, or as statements ending in `return value;`; `await` works."
    } else if line.contains("content security policy") || line.contains("trusted type") {
        " Hint: the page blocks this kind of script. Use click, type and snapshot instead."
    } else {
        ""
    }
}

/// What a field holds after text was entered, compared with what was asked for.
#[derive(Debug, PartialEq)]
enum FillOutcome {
    /// The text is there.
    Exact,
    /// The page reformatted it in a way that keeps the meaning (a phone number, a number).
    Equivalent,
    /// The page changed it into something else.
    Transformed,
    /// Nothing happened.
    Unchanged,
}

fn classify_fill(before: &str, expected: &str, actual: &str, input_type: &str) -> FillOutcome {
    let clean = |t: &str| t.replace("\r\n", "\n").replace('\u{200b}', "");
    let (before, expected, actual) = (clean(before), clean(expected), clean(actual));
    let (expected_t, actual_t) = (
        expected.trim_end_matches('\n'),
        actual.trim_end_matches('\n'),
    );
    if actual_t == expected_t {
        return FillOutcome::Exact;
    }
    if input_type == "number" {
        if let (Ok(a), Ok(b)) = (
            actual_t.trim().parse::<f64>(),
            expected_t.trim().parse::<f64>(),
        ) {
            if a == b {
                return FillOutcome::Equivalent;
            }
        }
    }
    let digits = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
    if !expected_t.is_empty()
        && expected_t.chars().all(|c| c.is_ascii_digit())
        && digits(actual_t) == expected_t
    {
        return FillOutcome::Equivalent;
    }
    if actual == before {
        FillOutcome::Unchanged
    } else {
        FillOutcome::Transformed
    }
}

/// Chooses an option of a native `<select>` by its visible text or value: a click cannot do it.
async fn select_option(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (target, point) = match resolve_ready(cdp, ctx, input.selector, false).await {
        Ok(found) => found,
        Err(message) => {
            out.action_error = Some(message);
            return Ok(());
        }
    };
    let v = call_fn(cdp, &target, SELECT_JS, vec![json!(input.text)]).await?;
    if v["notSelect"] == true {
        out.action_error = Some(format!(
            "{} is not a native <select>. Click it to open it, then click the option.",
            target.label
        ));
        return Ok(());
    }
    if v["ok"] != true {
        out.action_error = Some(
            v["error"]
                .as_str()
                .unwrap_or("Could not choose that option")
                .to_string(),
        );
        return Ok(());
    }
    out.cursor_x = Some(point.x);
    out.cursor_y = Some(point.y);
    let chosen = v["chosen"].as_str().unwrap_or("").to_string();
    out.target_label = Some(format!("Select {chosen}"));
    // Sorting and filtering selects reload the results: let the page finish before observing it.
    cdp.settle(Duration::from_millis(3000)).await;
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
/// ignored. What the field holds afterwards is read back; if the page ignored the keystrokes the
/// value is set directly.
async fn type_into(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (target, point) = match resolve_ready(cdp, ctx, input.selector, true).await {
        Ok(found) => found,
        Err(message) => {
            out.action_error = Some(message);
            return Ok(());
        }
    };
    let editable = call_fn(cdp, &target, EDITABLE_JS, vec![]).await?;
    if editable["editable"] != true {
        out.action_error = Some(format!(
            "Cannot type into {}: {}.",
            target.label,
            editable["reason"]
                .as_str()
                .unwrap_or("it is not a text field")
        ));
        return Ok(());
    }
    let input_type = editable["type"].as_str().unwrap_or("").to_string();
    out.cursor_x = Some(point.x);
    out.cursor_y = Some(point.y);
    out.target_label = Some(format!("Type into {}", target.label));
    show_overlay(cdp, &point, &target.label, "Type", false).await;

    let before = call_fn(cdp, &target, READ_JS, vec![]).await?["actual"]
        .as_str()
        .unwrap_or("")
        .to_string();
    for kind in ["mousePressed", "mouseReleased"] {
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": point.x, "y": point.y, "button": "left", "clickCount": 1 }),
        )
        .await?;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    call_fn(
        cdp,
        &target,
        "function() { if (this.ownerDocument.activeElement !== this) this.focus(); return true; }",
        vec![],
    )
    .await?;
    press_key(cdp, "ControlOrMeta+A").await;
    if input.text.is_empty() {
        press_key(cdp, "Delete").await;
    } else {
        let _ = cdp
            .call("Input.insertText", json!({ "text": input.text }))
            .await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;

    let read = |v: &Value| {
        (
            v["actual"].as_str().unwrap_or("").to_string(),
            v["type"].as_str().unwrap_or("").to_string(),
        )
    };
    let (mut actual, _) = read(&call_fn(cdp, &target, READ_JS, vec![]).await?);
    let mut outcome = classify_fill(&before, input.text, &actual, &input_type);
    let mut direct = false;
    if outcome == FillOutcome::Unchanged && !input.text.is_empty() {
        call_fn(cdp, &target, SET_JS, vec![json!(input.text)]).await?;
        direct = true;
        tokio::time::sleep(Duration::from_millis(150)).await;
        actual = read(&call_fn(cdp, &target, READ_JS, vec![]).await?).0;
        outcome = classify_fill(&before, input.text, &actual, &input_type);
    }
    cdp.live_jpeg(
        current_url,
        input.action,
        out.target_label.clone(),
        (out.cursor_x, out.cursor_y),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    cdp.remove_cursor_overlay().await;
    match outcome {
        FillOutcome::Unchanged => {
            out.action_error = Some(format!("{} did not accept the text: the field ignored it. Click it first, or check whether it is read-only or a custom editor; press keys instead of type if it listens to key events.", target.label));
        }
        FillOutcome::Transformed => {
            // A password must not travel back into the conversation.
            out.action_note = if input_type == "password" {
                format!(
                    "Typed into {}; the page changed it ({} characters now; value hidden). Check its rules (length, allowed characters).",
                    target.label,
                    actual.chars().count()
                )
            } else {
                let shown: String = actual.chars().take(80).collect();
                format!(
                    "Typed into {}; the page changed it, the field now holds {shown:?}. If that is a mask or format, it may be fine; otherwise retype it.",
                    target.label
                )
            };
        }
        _ => {
            out.action_note = format!(
                "Typed into {}{}",
                target.label,
                if direct {
                    " (set directly; the page ignored keystrokes)"
                } else {
                    ""
                }
            );
        }
    }
    Ok(())
}

/// Warning for the model (blank or parked page, human verification gate) and whether a person
/// has to take over.
fn assess_page(
    final_url: &str,
    final_title: &str,
    interactive_len: usize,
    text_trimmed_len: usize,
    text_str: &str,
) -> (Option<String>, bool) {
    let lower_url = final_url.to_ascii_lowercase();
    let lower_title = final_title.to_ascii_lowercase();
    let lower_text = text_str.to_ascii_lowercase();
    // Small local pages (files, localhost) are often tiny on purpose; only the address tells parking.
    let local = lower_url.starts_with("file:")
        || lower_url.contains("://localhost")
        || lower_url.contains("://127.0.0.1");
    let looks_parked_or_blank =
        (!local && interactive_len <= 1 && text_trimmed_len < 40 && !text_str.contains("iframe"))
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
            "HUMAN INTERVENTION REQUIRED: The page '{}' is showing a human verification, CAPTCHA, or login gate. Do NOT attempt to click through or bypass it. Use action \"handoff\" (text: what the user should do): the user then does it in Loors's Browser panel and the call returns when they press Done.",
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

/// Picks something up with the mouse and drops it somewhere else: sliders, sortable lists, boards.
async fn drag(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    current_url: &str,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let (from, start) = match resolve_ready(cdp, ctx, input.selector, true).await {
        Ok(found) => found,
        Err(message) => {
            out.action_error = Some(message);
            return Ok(());
        }
    };
    let (to, end) = match resolve_ready(cdp, ctx, &input.extras.to, false).await {
        Ok(found) => found,
        Err(message) => {
            out.action_error = Some(format!("Drop target: {message}"));
            return Ok(());
        }
    };
    out.target_label = Some(format!("Drag {} to {}", from.label, to.label));
    out.cursor_x = Some(start.x);
    out.cursor_y = Some(start.y);
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": start.x, "y": start.y }),
    )
    .await?;
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mousePressed", "x": start.x, "y": start.y, "button": "left", "buttons": 1, "clickCount": 1 }),
    )
    .await?;
    // Several small moves, as a hand makes them: pages start a drag only after the pointer travels.
    let steps = 12;
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        cdp.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": start.x + (end.x - start.x) * t, "y": start.y + (end.y - start.y) * t, "button": "left", "buttons": 1 }),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cdp.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseReleased", "x": end.x, "y": end.y, "button": "left", "buttons": 0, "clickCount": 1 }),
    )
    .await?;
    out.cursor_x = Some(end.x);
    out.cursor_y = Some(end.y);
    cdp.settle(Duration::from_millis(2000)).await;
    cdp.live_jpeg(
        current_url,
        "drag",
        out.target_label.clone(),
        (out.cursor_x, out.cursor_y),
    )
    .await;
    out.action_note = format!("Dragged {} to {}", from.label, to.label);
    Ok(())
}

/// Gives a file input the files, without opening the system chooser (which cannot be driven).
async fn set_files(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    if input.extras.files.is_empty() {
        out.action_error = Some(
            "set_files needs files: workspace-relative paths of the files to attach".to_string(),
        );
        return Ok(());
    }
    let target = match resolve(cdp, ctx, input.selector).await {
        Ok(t) => t,
        Err(e) => {
            out.action_error = Some(e.message);
            return Ok(());
        }
    };
    let is_file_input = call_fn(
        cdp,
        &target,
        "function() { return this.tagName === 'INPUT' && this.type === 'file'; }",
        vec![],
    )
    .await?;
    if is_file_input != true {
        out.action_error = Some(format!(
            "{} is not a file input. Pass the ref of the file input itself (often listed as a button such as \"Choose file\"; a hidden input can be found with a CSS selector like input[type=file]).",
            target.label
        ));
        return Ok(());
    }
    let files: Vec<String> = input
        .extras
        .files
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    cdp.call_on(
        target.session.as_deref(),
        "DOM.setFileInputFiles",
        json!({ "objectId": target.object_id, "files": files }),
    )
    .await?;
    // The page learns of the files through events, like a real choice.
    call_fn(
        cdp,
        &target,
        "function() { this.dispatchEvent(new Event('input', { bubbles: true })); this.dispatchEvent(new Event('change', { bubbles: true })); return true; }",
        vec![],
    )
    .await?;
    cdp.settle(Duration::from_millis(2000)).await;
    out.action_note = format!("Attached {} file(s) to {}", files.len(), target.label);
    Ok(())
}

/// Waits for something to be true instead of guessing a delay: an element to show up or go away,
/// text to appear, the address to change, or a script to return something true.
async fn wait_for(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    input: &ActionInput<'_>,
    out: &mut ActionOutcome,
) -> Result<(), String> {
    let x = &input.extras;
    let gone = x.state == "hidden";
    let condition = [
        !input.selector.is_empty(),
        !input.text.is_empty(),
        !x.until_url.is_empty(),
        !input.script.is_empty(),
    ]
    .iter()
    .filter(|set| **set)
    .count();
    if condition != 1 {
        out.action_error = Some(
            "wait needs exactly one condition: selector (an element), text (visible on the page), until_url (part of the address) or script (returns true). Add state \"hidden\" to wait for an element or text to go away, and timeout in milliseconds (default 10000, at most 60000)."
                .to_string(),
        );
        return Ok(());
    }
    let timeout = Duration::from_millis(if x.timeout_ms == 0 {
        10_000
    } else {
        x.timeout_ms.min(60_000)
    });
    let started = tokio::time::Instant::now();
    let described = if !input.selector.is_empty() {
        format!("element {}", input.selector)
    } else if !input.text.is_empty() {
        format!("text {:?}", input.text)
    } else if !x.until_url.is_empty() {
        format!("the address to contain {:?}", x.until_url)
    } else {
        "the script to return true".to_string()
    };
    loop {
        let met = if !input.selector.is_empty() {
            let found = match resolve(cdp, ctx, input.selector).await {
                Ok(target) => Some(target),
                Err(e) if e.transient => None,
                // Ambiguous or stale: waiting will not fix it.
                Err(e) => {
                    out.action_error = Some(e.message);
                    return Ok(());
                }
            };
            match found {
                Some(target) if gone => !is_visible(cdp, &target).await,
                Some(target) => is_visible(cdp, &target).await,
                None => gone,
            }
        } else if !input.text.is_empty() {
            let probe = format!(
                "document.body && document.body.innerText.toLowerCase().includes({})",
                serde_json::to_string(&input.text.to_lowercase()).unwrap_or_default()
            );
            (cdp.eval(&probe).await? == "true") != gone
        } else if !x.until_url.is_empty() {
            cdp.eval("location.href")
                .await?
                .contains(x.until_url.as_str())
        } else {
            let value = cdp.eval_script(input.script).await.unwrap_or_default();
            !matches!(value.as_str(), "" | "false" | "0" | "null" | "undefined")
        };
        if met {
            cdp.settle(Duration::from_millis(1500)).await;
            out.action_note = format!(
                "Waited {} ms: {}{}",
                started.elapsed().as_millis(),
                described,
                if gone { " is gone" } else { " is there" }
            );
            return Ok(());
        }
        if started.elapsed() >= timeout {
            out.action_error = Some(format!(
                "Timed out after {} ms waiting for {}{}. Read the snapshot below: the page may word it differently. If you are not sure it will appear, wait with a shorter timeout.",
                timeout.as_millis(),
                described,
                if gone { " to go away" } else { "" }
            ));
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod hint_tests {
    use super::*;

    #[test]
    fn script_errors_get_a_next_step() {
        assert!(script_error_hint("ReferenceError: x is not defined").contains("own"));
        assert!(
            script_error_hint("TypeError: Cannot read properties of null (reading 'click')")
                .contains("snapshot")
        );
        assert_eq!(script_error_hint("Error: boom"), "");
    }

    #[test]
    fn a_masked_password_counts_as_changed() {
        assert_eq!(
            classify_fill("", "hunter2", "*******", "password"),
            FillOutcome::Transformed
        );
    }
}
