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

use super::frames::Frames;
use super::refs::{FrameKey, TabRefs};
use super::*;
use std::collections::HashSet;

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

struct AxNode {
    role: String,
    name: String,
    value: String,
    ignored: bool,
    backend: Option<i64>,
    children: Vec<String>,
    props: HashMap<String, Value>,
}

/// The accessibility tree of one frame, and which of its nodes hold other frames.
struct FrameAx {
    key: FrameKey,
    doc: String,
    nodes: HashMap<String, AxNode>,
    /// Node ids in document order.
    order: Vec<String>,
    roots: Vec<String>,
    /// AX node id of an `Iframe` node -> index of its content in the list of frames.
    inner: HashMap<String, usize>,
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

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn short(text: &str, max: usize) -> String {
    let text = collapse(text);
    if text.chars().count() <= max {
        text
    } else {
        let cut: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

fn parse_ax(raw: &Value) -> (HashMap<String, AxNode>, Vec<String>, Vec<String>) {
    let mut nodes = HashMap::new();
    let mut roots = Vec::new();
    let mut order = Vec::new();
    for n in raw
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = n.get("nodeId").and_then(Value::as_str) else {
            continue;
        };
        let text = |p: &str| {
            n.pointer(p)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let mut props = HashMap::new();
        for p in n
            .get("properties")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(name), Some(value)) = (
                p.get("name").and_then(Value::as_str),
                p.pointer("/value/value"),
            ) {
                props.insert(name.to_string(), value.clone());
            }
        }
        order.push(id.to_string());
        if n.get("parentId").is_none() {
            roots.push(id.to_string());
        }
        nodes.insert(
            id.to_string(),
            AxNode {
                role: text("/role/value"),
                name: text("/name/value"),
                value: n
                    .pointer("/value/value")
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default(),
                ignored: n.get("ignored").and_then(Value::as_bool).unwrap_or(false),
                backend: n.get("backendDOMNodeId").and_then(Value::as_i64),
                children: n
                    .get("childIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| c.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                props,
            },
        );
    }
    (nodes, roots, order)
}

/// Reads the accessibility trees of the page and, one level at a time, of the frames inside it.
/// `visible_only` skips frames that are off screen.
async fn collect_frames(
    cdp: &mut Cdp,
    frames: &mut Frames,
    geo: &Geometry,
    visible_only: bool,
    start: FrameKey,
) -> Result<Vec<FrameAx>, String> {
    const MAX_FRAMES: usize = 12;
    let mut out: Vec<FrameAx> = Vec::new();
    let mut queue: Vec<(FrameKey, Option<usize>, Option<String>)> = vec![(start, None, None)];
    let mut cursor = 0;
    while cursor < queue.len() {
        let (key, parent, parent_node) = queue[cursor].clone();
        cursor += 1;
        let session = frames.session_for(cdp, &key).await?;
        let params = match &key {
            FrameKey::Frame(id) => json!({ "frameId": id }),
            _ => json!({}),
        };
        let raw = cdp
            .call_on(session.as_deref(), "Accessibility.getFullAXTree", params)
            .await?;
        let (nodes, roots, order) = parse_ax(&raw);
        let index = out.len();
        if let (Some(parent), Some(node_id)) = (parent, parent_node) {
            out[parent].inner.insert(node_id, index);
        }
        let iframes: Vec<(String, i64)> = nodes
            .iter()
            .filter(|(_, n)| n.role == "Iframe" && !n.ignored)
            .filter_map(|(id, n)| n.backend.map(|b| (id.clone(), b)))
            .collect();
        let doc = frames.doc(&key).unwrap_or("").to_string();
        out.push(FrameAx {
            key: key.clone(),
            doc,
            nodes,
            order,
            roots,
            inner: HashMap::new(),
        });
        for (node_id, backend) in iframes {
            if queue.len() >= MAX_FRAMES || out.len() > 3 && matches!(key, FrameKey::Oopif(_)) {
                break;
            }
            if visible_only && key == FrameKey::Main && geo.on_screen(backend) == Some(false) {
                continue;
            }
            let described = cdp
                .call_on(
                    session.as_deref(),
                    "DOM.describeNode",
                    json!({ "backendNodeId": backend }),
                )
                .await;
            let Some(frame_id) = described.ok().and_then(|d| {
                d.pointer("/node/frameId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }) else {
                continue;
            };
            // Wait for a cross-process frame to attach before deciding which kind it is.
            let child = match frames.key_of(&frame_id) {
                FrameKey::Frame(id) => {
                    if frames.doc(&FrameKey::Frame(id.clone())).is_none() {
                        frames.absorb(cdp);
                        if frames.oopif_session(cdp, &id).await.is_some() {
                            FrameKey::Oopif(id)
                        } else {
                            FrameKey::Frame(id)
                        }
                    } else {
                        FrameKey::Frame(id)
                    }
                }
                other => other,
            };
            queue.push((child, Some(index), Some(node_id)));
        }
    }
    Ok(out)
}

fn is_interactive(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "checkbox"
            | "radio"
            | "switch"
            | "slider"
            | "spinbutton"
            | "tab"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "treeitem"
            | "PopUpButton"
            | "DisclosureTriangle"
            | "ColorWell"
            | "TextField"
            | "SearchBox"
            | "ComboBoxSelect"
            | "ListBoxOption"
            | "Button"
            | "Link"
    )
}

fn is_landmark(role: &str) -> bool {
    matches!(
        role,
        "navigation"
            | "main"
            | "banner"
            | "contentinfo"
            | "complementary"
            | "form"
            | "search"
            | "dialog"
            | "alertdialog"
            | "alert"
            | "status"
            | "menu"
            | "menubar"
            | "toolbar"
            | "tablist"
            | "tree"
            | "grid"
            | "table"
            | "row"
            | "listbox"
            | "radiogroup"
    )
}

fn is_cell(role: &str) -> bool {
    matches!(role, "cell" | "gridcell" | "columnheader" | "rowheader")
}

struct Line {
    depth: usize,
    text: String,
    visible: bool,
    reference: Option<RefRequest>,
    is_text: bool,
}

struct RefRequest {
    frame: FrameKey,
    backend: i64,
    doc: String,
    role: String,
    name: String,
}

struct Renderer<'a> {
    frames: &'a [FrameAx],
    geo: &'a Geometry,
    viewport_only: bool,
    lines: Vec<Line>,
    pending: Vec<String>,
    pending_visible: bool,
    pending_depth: usize,
}

impl Renderer<'_> {
    fn flush_text(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let text = short(&self.pending.join(" "), 260);
        if !text.is_empty()
            && self
                .lines
                .last()
                .map(|l| l.text != format!("\"{text}\""))
                .unwrap_or(true)
        {
            self.lines.push(Line {
                depth: self.pending_depth,
                text: format!("\"{text}\""),
                visible: self.pending_visible || !self.viewport_only,
                reference: None,
                is_text: true,
            });
        }
        self.pending.clear();
        self.pending_visible = false;
    }

    fn add_text(&mut self, text: String, depth: usize, visible: bool) {
        if text.is_empty() {
            return;
        }
        if self.pending.is_empty() {
            self.pending_depth = depth;
        }
        let joined: usize = self.pending.iter().map(|t| t.len() + 1).sum();
        if joined > 240 {
            self.flush_text();
            self.pending_depth = depth;
        }
        self.pending.push(text);
        self.pending_visible |= visible;
    }

    fn visible(&self, frame: usize, backend: Option<i64>) -> bool {
        if !self.viewport_only || frame != 0 {
            return true;
        }
        backend.and_then(|b| self.geo.on_screen(b)).unwrap_or(true)
    }

    fn has_interactive_inside(&self, frame: usize, id: &str, limit: &mut usize) -> bool {
        let Some(node) = self.frames[frame].nodes.get(id) else {
            return false;
        };
        for child in &node.children {
            if *limit == 0 {
                return false;
            }
            *limit -= 1;
            let Some(c) = self.frames[frame].nodes.get(child) else {
                continue;
            };
            if !c.ignored && is_interactive(&c.role) {
                return true;
            }
            if self.has_interactive_inside(frame, child, limit) {
                return true;
            }
        }
        false
    }

    fn text_inside(&self, frame: usize, id: &str, out: &mut String, limit: &mut usize) {
        let Some(node) = self.frames[frame].nodes.get(id) else {
            return;
        };
        for child in &node.children {
            if *limit == 0 || out.len() > 90 {
                return;
            }
            *limit -= 1;
            let Some(c) = self.frames[frame].nodes.get(child) else {
                continue;
            };
            if c.role == "StaticText" {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&collapse(&c.name));
            } else {
                self.text_inside(frame, child, out, limit);
            }
        }
    }

    fn walk_children(&mut self, frame: usize, id: &str, depth: usize, in_leaf: bool) {
        let children = match self.frames[frame].nodes.get(id) {
            Some(n) => n.children.clone(),
            None => return,
        };
        for child in children {
            self.walk(frame, &child, depth, in_leaf);
        }
    }

    fn flags(node: &AxNode) -> String {
        let truthy = |k: &str| match node.props.get(k) {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => s == "true",
            _ => false,
        };
        let mut out: Vec<&str> = Vec::new();
        match node.props.get("checked").and_then(Value::as_str) {
            Some("true") => out.push("checked"),
            Some("mixed") => out.push("mixed"),
            _ => {}
        }
        if truthy("disabled") {
            out.push("disabled");
        }
        match node.props.get("expanded") {
            Some(Value::Bool(true)) => out.push("expanded"),
            Some(Value::Bool(false)) => out.push("collapsed"),
            _ => {}
        }
        if truthy("selected") {
            out.push("selected");
        }
        if truthy("pressed") {
            out.push("pressed");
        }
        if truthy("required") {
            out.push("required");
        }
        if truthy("readonly") {
            out.push("readonly");
        }
        if truthy("focused") {
            out.push("focused");
        }
        if node
            .props
            .get("invalid")
            .and_then(Value::as_str)
            .map(|s| s != "false")
            .unwrap_or(false)
        {
            out.push("invalid");
        }
        if out.is_empty() {
            String::new()
        } else {
            format!(" ({})", out.join(", "))
        }
    }

    fn push_line(
        &mut self,
        depth: usize,
        text: String,
        visible: bool,
        reference: Option<RefRequest>,
    ) {
        self.flush_text();
        self.lines.push(Line {
            depth,
            text,
            visible,
            reference,
            is_text: false,
        });
    }

    fn walk(&mut self, frame: usize, id: &str, depth: usize, in_leaf: bool) {
        let (role, name, value, ignored, backend, node_flags, url, level) =
            match self.frames[frame].nodes.get(id) {
                Some(n) => (
                    n.role.clone(),
                    collapse(&n.name),
                    collapse(&n.value),
                    n.ignored,
                    n.backend,
                    Self::flags(n),
                    n.props
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    n.props.get("level").and_then(Value::as_i64),
                ),
                None => return,
            };
        let visible = self.visible(frame, backend);
        let key = self.frames[frame].key.clone();
        let doc = self.frames[frame].doc.clone();
        let request = |role: &str, name: &str| {
            backend.map(|b| RefRequest {
                frame: key.clone(),
                backend: b,
                doc: doc.clone(),
                role: role.to_string(),
                name: name.to_string(),
            })
        };

        if ignored {
            self.walk_children(frame, id, depth, in_leaf);
            return;
        }
        match role.as_str() {
            "StaticText" => {
                if !in_leaf {
                    self.add_text(name, depth, visible);
                }
            }
            "InlineTextBox" | "LineBreak" | "none" | "presentation" => {
                self.walk_children(frame, id, depth, in_leaf);
            }
            "RootWebArea" | "WebArea" => self.walk_children(frame, id, depth, in_leaf),
            "Iframe" => {
                let title = short(&name, 60);
                let label = if title.is_empty() {
                    "iframe".to_string()
                } else {
                    format!("iframe \"{title}\"")
                };
                let content = self.frames[frame].inner.get(id).copied();
                let shown = if content.is_none() {
                    format!("{label} (content not shown)")
                } else {
                    label
                };
                self.push_line(depth, shown, visible, request("iframe", &title));
                if let Some(child) = content {
                    let roots = self.frames[child].roots.clone();
                    for root in roots {
                        self.walk(child, &root, depth + 1, false);
                    }
                    self.flush_text();
                }
            }
            r if is_interactive(r) => {
                let label = short(&name, 110);
                let mut text = format!("{} \"{}\"", r.to_lowercase(), label);
                if matches!(
                    r,
                    "textbox"
                        | "searchbox"
                        | "combobox"
                        | "TextField"
                        | "SearchBox"
                        | "ComboBoxSelect"
                        | "PopUpButton"
                ) && !value.is_empty()
                {
                    text.push_str(&format!(" value=\"{}\"", short(&value, 60)));
                }
                if r == "link" && !url.is_empty() {
                    text.push_str(&format!(" -> {}", short(&url, 90)));
                }
                text.push_str(&node_flags);
                self.push_line(depth, text, visible, request(r, &label));
                self.walk_children(frame, id, depth + 1, true);
            }
            "heading" => {
                let label = short(&name, 140);
                if !label.is_empty() {
                    let lvl = level.map(|l| format!(" (h{l})")).unwrap_or_default();
                    self.push_line(depth, format!("heading \"{label}\"{lvl}"), visible, None);
                }
                self.walk_children(frame, id, depth + 1, true);
            }
            "image" | "img" | "Image" => {
                let label = short(&name, 100);
                if !label.is_empty() {
                    self.push_line(depth, format!("img \"{label}\""), visible, None);
                }
            }
            r if is_cell(r) => {
                self.flush_text();
                self.walk_children(frame, id, depth, in_leaf);
                self.flush_text();
            }
            r if is_landmark(r) => {
                let label = short(&name, 80);
                let text = if label.is_empty() {
                    r.to_string()
                } else {
                    format!("{r} \"{label}\"")
                };
                self.push_line(depth, text, visible, None);
                self.walk_children(frame, id, depth + 1, in_leaf);
                self.flush_text();
            }
            _ => {
                // A plain container. It is only worth a line if the page wired a click handler to it.
                let clicks = backend
                    .map(|b| self.geo.clickable.contains(&b))
                    .unwrap_or(false)
                    && frame == 0;
                if clicks {
                    let mut budget = 400;
                    if !self.has_interactive_inside(frame, id, &mut budget) {
                        let mut label = String::new();
                        let mut limit = 60;
                        self.text_inside(frame, id, &mut label, &mut limit);
                        let label = short(if name.is_empty() { &label } else { &name }, 90);
                        if !label.is_empty() {
                            self.push_line(
                                depth,
                                format!("clickable \"{label}\""),
                                visible,
                                request("clickable", &label),
                            );
                            return;
                        }
                    }
                }
                self.walk_children(frame, id, depth, in_leaf);
            }
        }
    }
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
