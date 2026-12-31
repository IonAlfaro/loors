//! Filling in fields, choosing options and attaching files.

use super::keyboard::press_key;
use super::{ActionInput, ActionOutcome};
use crate::tools::browser::conn::Cdp;
use crate::tools::browser::resolve;
use crate::tools::browser::resolve::{call_fn, resolve_ready, show_overlay, PageCtx};
use serde_json::{json, Value};
use std::time::Duration;

pub(super) const SELECT_JS: &str = r##"function(wantRaw) {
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

pub(super) const EDITABLE_JS: &str = r##"function() {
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

pub(super) const READ_JS: &str = r##"function() {
    const tag = this.tagName.toLowerCase();
    const v = (tag === 'input' || tag === 'textarea') ? this.value : (this.innerText ?? this.textContent ?? '');
    return { actual: String(v), type: tag === 'input' ? (this.type || '').toLowerCase() : '' };
}"##;

pub(super) const SET_JS: &str = r##"function(text) {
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

/// What a field holds after text was entered, compared with what was asked for.
#[derive(Debug, PartialEq)]
pub(super) enum FillOutcome {
    /// The text is there.
    Exact,
    /// The page reformatted it in a way that keeps the meaning (a phone number, a number).
    Equivalent,
    /// The page changed it into something else.
    Transformed,
    /// Nothing happened.
    Unchanged,
}

pub(super) fn classify_fill(
    before: &str,
    expected: &str,
    actual: &str,
    input_type: &str,
) -> FillOutcome {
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
pub(super) async fn select_option(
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
pub(super) async fn type_into(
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

/// Gives a file input the files, without opening the system chooser (which cannot be driven).
pub(super) async fn set_files(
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
