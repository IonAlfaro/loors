//! Scrolling, clicking, hovering and dragging.

use super::{ActionInput, ActionOutcome};
use crate::tools::browser::conn::Cdp;
use crate::tools::browser::get_preferred_viewport;
use crate::tools::browser::resolve::{recheck, resolve_ready, show_overlay, PageCtx};
use serde_json::{json, Value};
use std::time::Duration;

/// Where the wheel would scroll at a point: the nearest scrollable ancestor, or the page itself.
pub(super) const SCROLL_PROBE_JS: &str = r##"((x, y) => {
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
pub(super) async fn scroll(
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

pub(super) async fn click_or_hover(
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

/// Click or hover at a point of the page (CSS pixels from the top-left of the viewport), the way a
/// person does by looking at the screen: for pages whose controls the list of elements cannot name.
pub(super) async fn click_at_point(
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

/// Picks something up with the mouse and drops it somewhere else: sliders, sortable lists, boards.
pub(super) async fn drag(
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
