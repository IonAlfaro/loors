//! The page as the agent reads it: a compact outline built from the browser's accessibility tree,
//! one line per thing worth knowing, with a number (`[12]`) on everything the agent can act on.
//!
//! ```text
//! heading "Checkout" (h1)
//! [3] textbox "Email" value="ana@example.com" (required)
//! [4] button "Pay now" (disabled)
//! iframe "Payment"
//!   [7] textbox "Card number"
//! ```

use super::conn::Cdp;
use super::frames::Frames;
use super::refs::{FrameKey, TabRefs};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Mutex;

mod ax;
mod render;
use ax::{collapse, collect_frames};
use render::{is_interactive, Line, Renderer};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Scope {
    /// What is on screen now.
    Viewport,
    /// The whole page.
    Full,
    /// Everything under one numbered element.
    Subtree(u32),
}

impl Scope {
    fn limits(self) -> (usize, usize) {
        match self {
            Scope::Viewport => (160, 9_000),
            Scope::Full => (700, 32_000),
            Scope::Subtree(_) => (450, 22_000),
        }
    }
}

pub(super) struct Snapshot {
    pub(super) text: String,
    /// Elements the agent can act on that the outline lists.
    pub(super) refs: usize,
    /// Characters of page text the outline shows.
    pub(super) text_chars: usize,
}

/// Where things are on the page, for telling what is on screen. Only the top document is measured.
#[derive(Default)]
pub(super) struct Geometry {
    scroll: (f64, f64),
    viewport: (f64, f64),
    content_height: f64,
    bounds: HashMap<i64, [f64; 4]>,
    clickable: HashSet<i64>,
}

impl Geometry {
    /// `Some(true)` if the node is on screen, `Some(false)` if it is not, `None` if it is unknown.
    fn on_screen(&self, backend: i64) -> Option<bool> {
        let [x, y, w, h] = *self.bounds.get(&backend)?;
        let (left, top) = (x - self.scroll.0, y - self.scroll.1);
        Some(left + w > 0.0 && top + h > 0.0 && left < self.viewport.0 && top < self.viewport.1)
    }
}

pub(super) async fn load_geometry(cdp: &mut Cdp) -> Geometry {
    let mut geo = Geometry::default();
    if let Ok(metrics) = cdp.call("Page.getLayoutMetrics", json!({})).await {
        let num = |p: &str| metrics.pointer(p).and_then(Value::as_f64).unwrap_or(0.0);
        geo.scroll = (
            num("/cssVisualViewport/pageX"),
            num("/cssVisualViewport/pageY"),
        );
        geo.viewport = (
            num("/cssVisualViewport/clientWidth"),
            num("/cssVisualViewport/clientHeight"),
        );
        geo.content_height = num("/cssContentSize/height");
    }
    if let Ok(snap) = cdp
        .call(
            "DOMSnapshot.captureSnapshot",
            json!({ "computedStyles": [] }),
        )
        .await
    {
        if let Some(doc) = snap.pointer("/documents/0") {
            let ints = |p: &str| -> Vec<i64> {
                doc.pointer(p)
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default()
            };
            let backend_ids = ints("/nodes/backendNodeId");
            for index in ints("/nodes/isClickable/index") {
                if let Some(id) = backend_ids.get(index as usize) {
                    geo.clickable.insert(*id);
                }
            }
            let layout_nodes = ints("/layout/nodeIndex");
            if let Some(bounds) = doc.pointer("/layout/bounds").and_then(Value::as_array) {
                for (slot, node_index) in layout_nodes.iter().enumerate() {
                    let (Some(id), Some(b)) =
                        (backend_ids.get(*node_index as usize), bounds.get(slot))
                    else {
                        continue;
                    };
                    let v: Vec<f64> = b
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_f64).collect())
                        .unwrap_or_default();
                    if v.len() == 4 {
                        geo.bounds.insert(*id, [v[0], v[1], v[2], v[3]]);
                    }
                }
            }
        }
    }
    geo
}

/// Reads the page into an outline. Numbers (`[n]`) are given to the lines the agent can act on.
pub(super) async fn take_snapshot(
    cdp: &mut Cdp,
    frames: &mut Frames,
    refs: &Mutex<TabRefs>,
    scope: Scope,
    max: Option<(usize, usize)>,
) -> Result<Snapshot, String> {
    let geo = load_geometry(cdp).await;
    let viewport_only = scope == Scope::Viewport;
    // Reading one element only needs the frame it lives in, and the frames below it.
    let start = match scope {
        Scope::Subtree(id) => refs
            .lock()
            .ok()
            .and_then(|r| r.get(id).map(|e| e.frame.clone()))
            .unwrap_or(FrameKey::Main),
        _ => FrameKey::Main,
    };
    let tree = collect_frames(cdp, frames, &geo, viewport_only, start).await?;
    {
        let mut refs = refs
            .lock()
            .map_err(|_| "ref table unavailable".to_string())?;
        refs.retire_changed(frames.documents());
        if scope == Scope::Full {
            refs.deactivate_all();
        }
    }

    let mut renderer = Renderer {
        frames: &tree,
        geo: &geo,
        viewport_only,
        lines: Vec::new(),
        pending: Vec::new(),
        pending_visible: false,
        pending_depth: 0,
    };
    match scope {
        Scope::Subtree(id) => {
            let (frame_key, backend) = {
                let refs = refs
                    .lock()
                    .map_err(|_| "ref table unavailable".to_string())?;
                let entry = refs.get(id).ok_or_else(|| {
                    format!("Unknown ref {id}. Take a snapshot to see the current refs.")
                })?;
                if !entry.active {
                    return Err(format!(
                        "Ref {id} is stale (the page changed). Take a new snapshot."
                    ));
                }
                (entry.frame.clone(), entry.backend)
            };
            let (frame, node) = tree
                .iter()
                .enumerate()
                .find_map(|(i, f)| {
                    (f.key == frame_key).then(|| {
                        f.nodes
                            .iter()
                            .find(|(_, n)| n.backend == Some(backend))
                            .map(|(nid, _)| (i, nid.clone()))
                    })?
                })
                .ok_or_else(|| {
                    format!("Ref {id} is no longer on the page. Take a new snapshot.")
                })?;
            renderer.walk(frame, &node, 0, false);
            // A frame's content hangs below its `iframe` line; asking for the frame itself shows it.
        }
        _ => {
            let roots = tree[0].roots.clone();
            for root in roots {
                renderer.walk(0, &root, 0, false);
            }
        }
    }
    renderer.flush_text();
    let mut lines = renderer.lines;

    // Keep what is on screen and the headings and containers above it.
    let mut keep = vec![false; lines.len()];
    let mut need_above: Option<usize> = None;
    for i in (0..lines.len()).rev() {
        let ancestor = need_above.map(|d| lines[i].depth < d).unwrap_or(false);
        if lines[i].visible || ancestor {
            keep[i] = true;
            need_above = Some(need_above.map_or(lines[i].depth, |d| d.min(lines[i].depth)));
        }
    }
    let mut kept: Vec<Line> = Vec::new();
    for (line, k) in lines.drain(..).zip(keep) {
        if k {
            kept.push(line);
        }
    }

    let (max_lines, max_chars) = max.unwrap_or_else(|| scope.limits());
    let mut chars = 0usize;
    let mut cut = kept.len();
    for (i, line) in kept.iter().enumerate() {
        chars += line.text.len() + line.depth * 2 + 6;
        if i >= max_lines || chars > max_chars {
            cut = i;
            break;
        }
    }
    let hidden = kept.len() - cut;
    kept.truncate(cut);

    let mut out = String::new();
    let mut ref_count = 0;
    let mut text_chars = 0;
    {
        let mut refs = refs
            .lock()
            .map_err(|_| "ref table unavailable".to_string())?;
        for line in &kept {
            for _ in 0..line.depth.min(8) {
                out.push_str("  ");
            }
            if let Some(r) = &line.reference {
                let number = refs.register(&r.frame, r.backend, &r.doc, &r.role, &r.name);
                out.push_str(&format!("[{number}] "));
                ref_count += 1;
            }
            if line.is_text {
                text_chars += line.text.len();
            }
            out.push_str(&line.text);
            out.push('\n');
        }
    }
    let mut header = String::new();
    if geo.content_height > geo.viewport.1 + 4.0 && scope == Scope::Viewport {
        let below = (geo.content_height - geo.scroll.1 - geo.viewport.1).max(0.0);
        header = format!(
            "(viewport only: scrolled {} px; {} px more below. Use scope \"full\" for the whole page.)\n",
            geo.scroll.1.round(),
            below.round()
        );
    }
    if hidden > 0 {
        out.push_str(&format!(
            "(+{hidden} more lines not shown. Scroll, scope \"full\", or a selector to see them.)\n"
        ));
    }
    Ok(Snapshot {
        text: format!("{header}{out}"),
        refs: ref_count,
        text_chars,
    })
}

/// A named thing on the page that an agent might mean, found by role or text.
#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) frame: FrameKey,
    pub(super) doc: String,
    pub(super) backend: i64,
    pub(super) role: String,
    pub(super) name: String,
}

/// Every named node of the page and its frames, in document order.
pub(super) async fn candidates(
    cdp: &mut Cdp,
    frames: &mut Frames,
) -> Result<Vec<Candidate>, String> {
    let tree = collect_frames(cdp, frames, &Geometry::default(), false, FrameKey::Main).await?;
    let mut out = Vec::new();
    for frame in &tree {
        for id in &frame.order {
            let Some(node) = frame.nodes.get(id) else {
                continue;
            };
            let Some(backend) = node.backend else {
                continue;
            };
            let name = collapse(&node.name);
            if node.ignored
                || matches!(
                    node.role.as_str(),
                    "InlineTextBox" | "RootWebArea" | "none" | "presentation"
                )
                || (name.is_empty() && !is_interactive(&node.role))
            {
                continue;
            }
            out.push(Candidate {
                frame: frame.key.clone(),
                doc: frame.doc.clone(),
                backend,
                role: node.role.clone(),
                name,
            });
            if out.len() >= 6000 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

pub(super) fn interactive_role(role: &str) -> bool {
    is_interactive(role)
}
