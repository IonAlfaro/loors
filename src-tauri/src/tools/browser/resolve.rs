//! From what the agent wrote ("[12]", `role=button[name="Pay"]`, `text=Next`, a CSS selector) to one
//! element of one frame, and from there to a point that a real click can hit.
//!
//! A failure says whether waiting could help (`transient`: not drawn yet, covered, disabled for now)
//! or not (`permanent`: ambiguous, stale, gone), and always what to do next.

use super::conn::Cdp;
use super::frames::Frames;
use super::refs::{FrameKey, TabRefs};
use super::snapshot::{candidates, interactive_role, Candidate};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) struct ResolveError {
    pub(super) message: String,
    /// Waiting and trying again may succeed.
    pub(super) transient: bool,
}

impl ResolveError {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transient: false,
        }
    }
    fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transient: true,
        }
    }
}

/// State of one tab shared by the actions of a call.
pub(super) struct PageCtx {
    frames: Option<Frames>,
    pub(super) refs: Arc<Mutex<TabRefs>>,
}

impl PageCtx {
    pub(super) fn new(refs: Arc<Mutex<TabRefs>>) -> Self {
        Self { frames: None, refs }
    }

    /// The page may have navigated: read its frames again next time.
    pub(super) fn reset_frames(&mut self) {
        self.frames = None;
    }

    pub(super) async fn frames(&mut self, cdp: &mut Cdp) -> Result<&mut Frames, String> {
        if self.frames.is_none() {
            self.frames = Some(Frames::load(cdp).await?);
        }
        self.frames
            .as_mut()
            .ok_or_else(|| "frames unavailable".to_string())
    }
}

/// One element, reachable through `session` (`None`: the page's own session).
pub(super) struct Target {
    pub(super) session: Option<String>,
    pub(super) object_id: String,
    pub(super) frame: FrameKey,
    /// How the element is described to the agent: `button "Pay now"`.
    pub(super) label: String,
}

#[derive(Debug, PartialEq)]
pub(super) enum Selector {
    Ref(u32),
    Role {
        role: String,
        name: Option<(String, bool)>,
        nth: Option<i64>,
    },
    Text {
        text: String,
        exact: bool,
    },
    Css(String),
    /// Whatever the agent typed: a CSS selector if it is one, else the text of a control.
    Plain(String),
}

fn unquote(value: &str) -> String {
    let v = value.trim();
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

pub(super) fn parse_selector(raw: &str) -> Selector {
    let s = raw.trim();
    let digits = s
        .trim_start_matches("ref=")
        .trim_start_matches('@')
        .trim_start_matches('[')
        .trim_end_matches(']');
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = digits.parse::<u32>() {
            return Selector::Ref(n);
        }
    }
    let (body, nth) = match s.rsplit_once(">>") {
        Some((head, tail)) if tail.trim().starts_with("nth=") => (
            head.trim(),
            tail.trim()
                .trim_start_matches("nth=")
                .trim()
                .parse::<i64>()
                .ok(),
        ),
        _ => (s, None),
    };
    let role_body = body
        .strip_prefix("loc=role:")
        .or_else(|| body.strip_prefix("role="));
    if let Some(rest) = role_body {
        let (role, attrs) = match rest.find('[') {
            Some(i) => (rest[..i].trim(), &rest[i..]),
            None => (rest.trim(), ""),
        };
        let name = attrs
            .strip_prefix("[name*=")
            .map(|v| (v.trim_end_matches(']'), false))
            .or_else(|| {
                attrs
                    .strip_prefix("[name=")
                    .map(|v| (v.trim_end_matches(']'), true))
            })
            .map(|(v, exact)| (unquote(v), exact));
        return Selector::Role {
            role: role.to_lowercase(),
            name,
            nth,
        };
    }
    if let Some(rest) = body.strip_prefix("text=") {
        let quoted = rest.trim().starts_with('"') || rest.trim().starts_with('\'');
        return Selector::Text {
            text: unquote(rest),
            exact: quoted,
        };
    }
    if let Some(rest) = body.strip_prefix("css=") {
        return Selector::Css(rest.trim().to_string());
    }
    Selector::Plain(s.to_string())
}

fn norm(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn describe(role: &str, name: &str) -> String {
    let name: String = name.chars().take(60).collect();
    if name.is_empty() {
        role.to_string()
    } else {
        format!("{role} \"{name}\"")
    }
}

async fn object_of(
    cdp: &mut Cdp,
    session: Option<&str>,
    backend: i64,
) -> Result<String, ResolveError> {
    let node = cdp
        .call_on(
            session,
            "DOM.resolveNode",
            json!({ "backendNodeId": backend }),
        )
        .await
        .map_err(|_| {
            ResolveError::permanent("The element is gone from the page. Take a new snapshot.")
        })?;
    let object_id = node
        .pointer("/object/objectId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ResolveError::permanent("The element is gone from the page. Take a new snapshot.")
        })?
        .to_string();
    // Text of an element is a text node; act on the element that holds it.
    if node.pointer("/object/description").and_then(Value::as_str) == Some("#text") {
        let parent = cdp
            .call_on(
                session,
                "Runtime.callFunctionOn",
                json!({ "objectId": object_id, "functionDeclaration": "function() { return this.parentElement; }" }),
            )
            .await
            .map_err(ResolveError::permanent)?;
        return parent
            .pointer("/result/objectId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ResolveError::permanent("That text does not belong to an element."));
    }
    Ok(object_id)
}

async fn target_of_candidate(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    c: &Candidate,
) -> Result<Target, ResolveError> {
    let frames = ctx.frames(cdp).await.map_err(ResolveError::permanent)?;
    // The frames were read when the candidates were: a cross-process frame still needs its session.
    let session = frames
        .session_for(cdp, &c.frame)
        .await
        .map_err(ResolveError::permanent)?;
    let object_id = object_of(cdp, session.as_deref(), c.backend).await?;
    if interactive_role(&c.role) {
        if let Ok(mut refs) = ctx.refs.lock() {
            refs.register(&c.frame, c.backend, &c.doc, &c.role, &c.name);
        }
    }
    Ok(Target {
        session,
        object_id,
        frame: c.frame.clone(),
        label: describe(&c.role, &c.name),
    })
}

/// Lists a few candidates, with numbers the agent can use right away.
fn list_candidates(ctx: &PageCtx, list: &[&Candidate]) -> String {
    let mut refs = match ctx.refs.lock() {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    list.iter()
        .take(6)
        .map(|c| {
            let n = refs.register(&c.frame, c.backend, &c.doc, &c.role, &c.name);
            format!("[{n}] {}", describe(&c.role, &c.name))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The controls whose names share words with what the agent asked for.
fn closest<'a>(all: &'a [Candidate], wanted: &str) -> Vec<&'a Candidate> {
    let words: Vec<String> = norm(wanted)
        .split(' ')
        .filter(|w| w.len() > 2)
        .map(str::to_string)
        .collect();
    let mut scored: Vec<(usize, &Candidate)> = all
        .iter()
        .filter(|c| interactive_role(&c.role))
        .filter_map(|c| {
            let name = norm(&c.name);
            let score = words.iter().filter(|w| name.contains(w.as_str())).count();
            (score > 0).then_some((score, c))
        })
        .collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    scored.into_iter().map(|(_, c)| c).take(3).collect()
}

async fn by_css(cdp: &mut Cdp, css: &str) -> Result<Option<String>, String> {
    let expr = format!(
        "(() => {{ try {{ return document.querySelector({}); }} catch (e) {{ return null; }} }})()",
        serde_json::to_string(css).unwrap_or_default()
    );
    let res = cdp
        .call(
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": false }),
        )
        .await?;
    Ok(res
        .pointer("/result/objectId")
        .and_then(Value::as_str)
        .map(str::to_string))
}

async fn css_label(cdp: &mut Cdp, object_id: &str) -> String {
    let res = cdp
        .call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "returnByValue": true,
                "functionDeclaration": "function() { const t = (this.innerText || this.getAttribute('aria-label') || this.getAttribute('placeholder') || this.value || '').replace(/\\s+/g, ' ').trim().slice(0, 48); return this.tagName.toLowerCase() + (t ? ' \"' + t + '\"' : ''); }"
            }),
        )
        .await;
    res.ok()
        .and_then(|r| {
            r.pointer("/result/value")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "element".to_string())
}

async fn by_ref(cdp: &mut Cdp, ctx: &mut PageCtx, id: u32) -> Result<Target, ResolveError> {
    let entry = ctx
        .refs
        .lock()
        .map_err(|_| ResolveError::permanent("ref table unavailable"))?
        .get(id)
        .cloned()
        .ok_or_else(|| {
            ResolveError::permanent(format!(
                "Unknown ref {id}. Take a snapshot to see the current refs."
            ))
        })?;
    let stale = || {
        ResolveError::permanent(format!(
            "Ref {id} ({}) is stale: the page changed since it was listed. Take a new snapshot and use its refs.",
            describe(&entry.role, &entry.name)
        ))
    };
    if !entry.active {
        return Err(stale());
    }
    let table = ctx.refs.clone();
    let frames = ctx.frames(cdp).await.map_err(ResolveError::permanent)?;
    let session = frames
        .session_for(cdp, &entry.frame)
        .await
        .map_err(|_| stale())?;
    if frames.doc(&entry.frame) != Some(entry.doc.as_str()) {
        if let Ok(mut refs) = table.lock() {
            refs.retire_changed(frames.documents());
        }
        return Err(stale());
    }
    let object_id = object_of(cdp, session.as_deref(), entry.backend)
        .await
        .map_err(|_| {
            ResolveError::permanent(format!(
                "Ref {id} ({}) is no longer on the page. Take a new snapshot.",
                describe(&entry.role, &entry.name)
            ))
        })?;
    Ok(Target {
        session,
        object_id,
        frame: entry.frame.clone(),
        label: describe(&entry.role, &entry.name),
    })
}

pub(super) async fn resolve(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    selector: &str,
) -> Result<Target, ResolveError> {
    let parsed = parse_selector(selector);
    match &parsed {
        Selector::Ref(id) => return by_ref(cdp, ctx, *id).await,
        Selector::Css(css) => {
            return match by_css(cdp, css).await.map_err(ResolveError::permanent)? {
                Some(object_id) => {
                    let label = css_label(cdp, &object_id).await;
                    Ok(Target {
                        session: None,
                        object_id,
                        frame: FrameKey::Main,
                        label,
                    })
                }
                None => Err(ResolveError::transient(format!(
                    "No element matches the selector {css}."
                ))),
            };
        }
        Selector::Plain(raw) => {
            if let Some(object_id) = by_css(cdp, raw).await.map_err(ResolveError::permanent)? {
                let label = css_label(cdp, &object_id).await;
                return Ok(Target {
                    session: None,
                    object_id,
                    frame: FrameKey::Main,
                    label,
                });
            }
        }
        _ => {}
    }

    let frames = ctx.frames(cdp).await.map_err(ResolveError::permanent)?;
    let all = candidates(cdp, frames)
        .await
        .map_err(ResolveError::permanent)?;
    let (matches, wanted): (Vec<&Candidate>, String) = match &parsed {
        Selector::Role { role, name, nth } => {
            let mut found: Vec<&Candidate> = all
                .iter()
                .filter(|c| c.role.eq_ignore_ascii_case(role))
                .filter(|c| match name {
                    Some((n, true)) => norm(&c.name) == norm(n),
                    Some((n, false)) => norm(&c.name).contains(&norm(n)),
                    None => true,
                })
                .collect();
            if let Some(n) = nth {
                let index = if *n < 0 { found.len() as i64 + n } else { *n };
                found = usize::try_from(index)
                    .ok()
                    .and_then(|i| found.get(i).copied())
                    .into_iter()
                    .collect();
            }
            (
                found,
                name.as_ref().map(|(n, _)| n.clone()).unwrap_or_default(),
            )
        }
        Selector::Text { text, .. } | Selector::Plain(text) => {
            let wanted = norm(text);
            let exact_only = matches!(&parsed, Selector::Text { exact: true, .. });
            let interactive: Vec<&Candidate> =
                all.iter().filter(|c| interactive_role(&c.role)).collect();
            let pool = |list: &[&Candidate]| -> Vec<usize> {
                // Best match first: the whole name, then its start, then any part of it.
                for rank in 0..3 {
                    let hits: Vec<usize> = list
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| {
                            let n = norm(&c.name);
                            match rank {
                                0 => n == wanted,
                                1 => !exact_only && n.starts_with(&wanted),
                                _ => !exact_only && n.contains(&wanted),
                            }
                        })
                        .map(|(i, _)| i)
                        .collect();
                    if !hits.is_empty() {
                        return hits;
                    }
                }
                Vec::new()
            };
            let hits = pool(&interactive);
            if !hits.is_empty() {
                (
                    hits.into_iter().map(|i| interactive[i]).collect(),
                    text.clone(),
                )
            } else {
                // No control says it: any element that shows the text.
                let rest: Vec<&Candidate> =
                    all.iter().filter(|c| !interactive_role(&c.role)).collect();
                let hits = pool(&rest);
                (hits.into_iter().map(|i| rest[i]).collect(), text.clone())
            }
        }
        _ => (Vec::new(), String::new()),
    };

    match matches.len() {
        1 => target_of_candidate(cdp, ctx, matches[0]).await,
        0 => {
            let near = closest(&all, if wanted.is_empty() { selector } else { &wanted });
            let hint = if near.is_empty() {
                " Take a snapshot to see what the page offers.".to_string()
            } else {
                format!(" Closest controls: {}", list_candidates(ctx, &near))
            };
            Err(ResolveError::transient(format!("Element not found: {selector}.{hint} If the page is still loading or changing, use wait with this selector; if it is inside a closed menu or another tab, open that first.")))
        }
        n => Err(ResolveError::permanent(format!(
            "{selector} matches {n} elements. Use one of these refs, or make the locator more specific (a name, or `>> nth=0`): {}",
            list_candidates(ctx, &matches)
        ))),
    }
}

const POINT_JS: &str = r##"function() {
    const el = this;
    if (!el.isConnected) return { error: 'The element is no longer attached to the page.', kind: 'permanent' };
    const doc = el.ownerDocument, view = doc.defaultView;
    const parent = n => n.assignedSlot || n.parentElement || (n.getRootNode && n.getRootNode().host) || null;
    const rects = Array.from(el.getClientRects()).filter(r => r.width > 0 && r.height > 0);
    if (!rects.length) return { error: 'The element has no visible area (it is hidden or collapsed).', kind: 'transient' };
    const vw = view.innerWidth, vh = view.innerHeight;
    let best = null;
    for (const r of rects) {
        const l = Math.max(0, r.left), t = Math.max(0, r.top), rr = Math.min(vw, r.right), b = Math.min(vh, r.bottom);
        const area = Math.max(0, rr - l) * Math.max(0, b - t);
        if (!best || area > best.area) best = { l, t, r: rr, b, area, rect: r };
    }
    if (best.area <= 0) return { error: 'The element is outside the visible area.', kind: 'transient' };
    const x = Math.round((best.l + best.r) / 2), y = Math.round((best.t + best.b) / 2);
    let disabled = false;
    for (let n = el; n && !disabled; n = parent(n)) {
        if (n.matches && n.matches(':disabled')) disabled = true;
        else if (n.getAttribute && n.getAttribute('aria-disabled') === 'true') disabled = true;
    }
    const deepAt = (px, py) => {
        let e = doc.elementFromPoint(px, py);
        while (e && e.shadowRoot) { const i = e.shadowRoot.elementFromPoint(px, py); if (!i || i === e) break; e = i; }
        return e;
    };
    const hit = deepAt(x, y);
    let reaches = false;
    for (let n = hit; n; n = parent(n)) if (n === el) { reaches = true; break; }
    let covered = null;
    if (!reaches) {
        covered = hit ? hit.tagName.toLowerCase() + ' ' + (hit.innerText || hit.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().slice(0, 40) : 'nothing';
    }
    return { x, y, rect: { l: best.rect.left, t: best.rect.top, w: best.rect.width, h: best.rect.height }, disabled, covered };
}"##;

const RECHECK_JS: &str = r##"function(px, py) {
    const el = this;
    if (!el.isConnected) return { ok: false, why: 'The element was removed.' };
    const parent = n => n.assignedSlot || n.parentElement || (n.getRootNode && n.getRootNode().host) || null;
    for (let n = el; n; n = parent(n)) {
        if ((n.matches && n.matches(':disabled')) || (n.getAttribute && n.getAttribute('aria-disabled') === 'true')) return { ok: false, why: 'The control became disabled.' };
    }
    const doc = el.ownerDocument;
    let e = doc.elementFromPoint(px, py);
    while (e && e.shadowRoot) { const i = e.shadowRoot.elementFromPoint(px, py); if (!i || i === e) break; e = i; }
    for (let n = e; n; n = parent(n)) if (n === el) return { ok: true };
    return { ok: false, why: 'The control moved or became covered.' };
}"##;

/// Where a click on the element lands, in page coordinates.
pub(super) struct ClickPoint {
    pub(super) x: f64,
    pub(super) y: f64,
    /// The same point in the element's own frame, for re-checking.
    pub(super) local: (f64, f64),
    pub(super) rect: (f64, f64, f64, f64),
}

pub(super) async fn call_fn(
    cdp: &mut Cdp,
    target: &Target,
    declaration: &str,
    args: Vec<Value>,
) -> Result<Value, String> {
    let arguments: Vec<Value> = args.into_iter().map(|v| json!({ "value": v })).collect();
    let res = cdp
        .call_on(
            target.session.as_deref(),
            "Runtime.callFunctionOn",
            json!({
                "objectId": target.object_id,
                "functionDeclaration": declaration,
                "arguments": arguments,
                "returnByValue": true,
                "awaitPromise": true,
            }),
        )
        .await?;
    if let Some(details) = res.get("exceptionDetails") {
        let text = details
            .pointer("/exception/description")
            .and_then(Value::as_str)
            .unwrap_or("script error");
        return Err(text.lines().next().unwrap_or(text).to_string());
    }
    Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
}

/// Scrolls the element into view and works out where to click it. A control that is not ready yet
/// (hidden, off screen, covered, disabled) is a transient failure.
pub(super) async fn click_point(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    target: &Target,
    need_enabled: bool,
) -> Result<ClickPoint, ResolveError> {
    // The browser's own scroll bypasses pages that patch `scrollIntoView` and handles nested panels.
    let _ = cdp
        .call_on(
            target.session.as_deref(),
            "DOM.scrollIntoViewIfNeeded",
            json!({ "objectId": target.object_id }),
        )
        .await;
    let v = call_fn(cdp, target, POINT_JS, vec![])
        .await
        .map_err(ResolveError::permanent)?;
    if let Some(error) = v.get("error").and_then(Value::as_str) {
        let transient = v.get("kind").and_then(Value::as_str) == Some("transient");
        return Err(ResolveError {
            message: format!("{}: {error}", target.label),
            transient,
        });
    }
    if need_enabled && v.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(ResolveError::transient(format!(
            "Control is disabled: {}. It usually enables once the required fields are filled; fill them, or wait for the page to finish loading.",
            target.label
        )));
    }
    if let Some(covered) = v.get("covered").and_then(Value::as_str) {
        return Err(ResolveError::transient(format!(
            "Control '{}' is covered by {covered} (a banner, popup or menu?). Close it or scroll, then observe the page again.",
            target.label
        )));
    }
    let num = |p: &str| v.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
    let local = (num("/x"), num("/y"));
    let frames = ctx.frames(cdp).await.map_err(ResolveError::permanent)?;
    let (ox, oy) = frames
        .offset_of(cdp, &target.frame)
        .await
        .map_err(ResolveError::transient)?;
    Ok(ClickPoint {
        x: local.0 + ox,
        y: local.1 + oy,
        local,
        rect: (
            num("/rect/l") + ox,
            num("/rect/t") + oy,
            num("/rect/w"),
            num("/rect/h"),
        ),
    })
}

/// Is the element drawn with some visible area right now?
pub(super) async fn is_visible(cdp: &mut Cdp, target: &Target) -> bool {
    match call_fn(cdp, target, POINT_JS, vec![]).await {
        Ok(v) => v.get("error").is_none(),
        Err(_) => false,
    }
}

/// After the pointer moved: is the element still there, enabled, and the thing under the pointer?
pub(super) async fn recheck(
    cdp: &mut Cdp,
    target: &Target,
    point: &ClickPoint,
) -> Result<(), ResolveError> {
    let v = call_fn(
        cdp,
        target,
        RECHECK_JS,
        vec![json!(point.local.0), json!(point.local.1)],
    )
    .await
    .map_err(ResolveError::permanent)?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        let why = v
            .get("why")
            .and_then(Value::as_str)
            .unwrap_or("The control changed.");
        Err(ResolveError::transient(format!(
            "{} ({}). Observe the page again.",
            why, target.label
        )))
    }
}

/// Resolves and prepares a click point, waiting a little for a control that is still appearing,
/// moving or covered by something that is about to go away.
pub(super) async fn resolve_ready(
    cdp: &mut Cdp,
    ctx: &mut PageCtx,
    selector: &str,
    need_enabled: bool,
) -> Result<(Target, ClickPoint), String> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(2500);
    loop {
        let failure = match resolve(cdp, ctx, selector).await {
            Ok(target) => match click_point(cdp, ctx, &target, need_enabled).await {
                Ok(point) => return Ok((target, point)),
                Err(e) => e,
            },
            Err(e) => e,
        };
        if !failure.transient || tokio::time::Instant::now() >= deadline {
            return Err(failure.message);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Draws the agent's pointer and a highlight around the target into the page, for the live view.
pub(super) async fn show_overlay(
    cdp: &mut Cdp,
    point: &ClickPoint,
    label: &str,
    verb: &str,
    pointer: bool,
) {
    let (l, t, w, h) = point.rect;
    let text = serde_json::to_string(&format!("{verb}: {label}")).unwrap_or_default();
    let js = format!(
        r##"(() => {{
            document.getElementById("__loors_ai_cursor__")?.remove();
            const cx = {cx}, cy = {cy};
            const ov = document.createElement("div");
            ov.id = "__loors_ai_cursor__";
            ov.style.cssText = "position:fixed;inset:0;pointer-events:none;z-index:2147483647;";
            const box = document.createElement("div");
            box.style.cssText = "position:fixed;left:{bl}px;top:{bt}px;width:{bw}px;height:{bh}px;border:2px solid #8b5cf6;background:rgba(139,92,246,0.16);border-radius:6px;box-shadow:0 0 14px rgba(139,92,246,0.55);";
            ov.appendChild(box);
            if ({pointer}) {{
                const ring = document.createElement("div");
                ring.style.cssText = "position:fixed;left:" + (cx - 14) + "px;top:" + (cy - 14) + "px;width:28px;height:28px;border:2px solid #f59e0b;border-radius:999px;background:rgba(245,158,11,0.22);";
                ov.appendChild(ring);
                const tag = document.createElement("div");
                tag.style.cssText = "position:fixed;left:" + Math.min(cx + 18, window.innerWidth - 220) + "px;top:" + Math.max(cy + 18, 8) + "px;background:#09090b;color:#f4f4f5;border:1px solid #8b5cf6;border-radius:6px;padding:3px 8px;font:600 11px system-ui,sans-serif;white-space:nowrap;box-shadow:0 6px 16px rgba(0,0,0,0.5);";
                tag.textContent = {text};
                ov.appendChild(tag);
            }}
            document.documentElement.appendChild(ov);
        }})()"##,
        cx = point.x,
        cy = point.y,
        bl = l - 2.0,
        bt = t - 2.0,
        bw = w + 4.0,
        bh = h + 4.0,
        pointer = pointer,
        text = text,
    );
    let _ = cdp.eval(&js).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_the_agent_writes() {
        assert_eq!(parse_selector("[12]"), Selector::Ref(12));
        assert_eq!(parse_selector(" @7 "), Selector::Ref(7));
        assert_eq!(parse_selector("ref=3"), Selector::Ref(3));
        assert_eq!(
            parse_selector(r#"role=button[name="Sign in"]"#),
            Selector::Role {
                role: "button".into(),
                name: Some(("Sign in".into(), true)),
                nth: None
            }
        );
        assert_eq!(
            parse_selector(r#"loc=role:link[name*='more'] >> nth=1"#),
            Selector::Role {
                role: "link".into(),
                name: Some(("more".into(), false)),
                nth: Some(1)
            }
        );
        assert_eq!(
            parse_selector("role=textbox"),
            Selector::Role {
                role: "textbox".into(),
                name: None,
                nth: None
            }
        );
        assert_eq!(
            parse_selector("text=Next page"),
            Selector::Text {
                text: "Next page".into(),
                exact: false
            }
        );
        assert_eq!(
            parse_selector(r#"text="Next""#),
            Selector::Text {
                text: "Next".into(),
                exact: true
            }
        );
        assert_eq!(parse_selector("css=#go"), Selector::Css("#go".into()));
        assert_eq!(parse_selector("#go"), Selector::Plain("#go".into()));
        assert_eq!(
            parse_selector("Submit Action"),
            Selector::Plain("Submit Action".into())
        );
    }
}
