//! Getting the page ready: recovering it, going to an address and waiting for it.

use super::{ActionInput, ActionOutcome};
use crate::tools::browser::capture::{check_navigation, same_url};
use crate::tools::browser::cdp::PersistentBrowser;
use crate::tools::browser::conn::Cdp;
use crate::tools::browser::events::{emit_browser_frame, BrowserFrameEvent};
use crate::tools::browser::resolve::{is_visible, PageCtx};
use crate::tools::browser::{get_preferred_viewport, resolve};
use serde_json::{json, Value};
use std::time::Duration;

/// When the tab came back blank (browser restarted, tab replaced) after the agent had a page open,
/// go back to that page and say so, instead of letting the agent search a blank page.
pub(super) async fn recover_lost_page(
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

pub(super) async fn prepare_page(
    cdp: &mut Cdp,
    session: &mut PersistentBrowser,
) -> Result<(), String> {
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
pub(super) async fn navigate_if_needed(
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

/// Waits for something to be true instead of guessing a delay: an element to show up or go away,
/// text to appear, the address to change, or a script to return something true.
pub(super) async fn wait_for(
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
