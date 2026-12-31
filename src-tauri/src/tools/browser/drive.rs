//! Agent-driven side of the browser: one exclusive CDP connection per `browser_action` call.

use super::capture::{capture_and_emit, emit_live_jpeg, Pointer};
use super::cdp::{validate_cdp_endpoint, PersistentBrowser};
use super::conn::Cdp;
use super::events::{emit_browser_frame, BrowserFrameEvent};
use super::resolve::{parse_selector, PageCtx, Selector};
use super::snapshot::{take_snapshot, Scope, Snapshot};
use super::tabs::{adopt_pending_popups, adopt_popups, agent_tabs, tab_summary};
use super::watcher::{DialogInfo, WatchView, Watcher, DIALOG_OPEN};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::time::Duration;
use tokio_tungstenite::connect_async;

mod form;
mod keyboard;
mod pointer;
use form::{select_option, set_files, type_into};
use keyboard::press_key;
use pointer::{click_at_point, click_or_hover, drag, scroll};

mod page;
use page::{navigate_if_needed, prepare_page, recover_lost_page, wait_for};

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
            Pointer {
                label,
                x: cursor.0,
                y: cursor.1,
            },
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
        Pointer {
            label: outcome.target_label.clone(),
            x: outcome.cursor_x,
            y: outcome.cursor_y,
        },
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

#[cfg(test)]
mod hint_tests {
    use super::form::{classify_fill, FillOutcome};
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
