//! Writes the accessibility tree as the text the model reads.

use super::ax::{collapse, short, AxNode, FrameAx};
use super::Geometry;
use crate::tools::browser::refs::FrameKey;
use serde_json::Value;

pub(super) fn is_interactive(role: &str) -> bool {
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

pub(super) fn is_landmark(role: &str) -> bool {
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

pub(super) fn is_cell(role: &str) -> bool {
    matches!(role, "cell" | "gridcell" | "columnheader" | "rowheader")
}

pub(super) struct Line {
    pub(super) depth: usize,
    pub(super) text: String,
    pub(super) visible: bool,
    pub(super) reference: Option<RefRequest>,
    pub(super) is_text: bool,
}

pub(super) struct RefRequest {
    pub(super) frame: FrameKey,
    pub(super) backend: i64,
    pub(super) doc: String,
    pub(super) role: String,
    pub(super) name: String,
}

pub(super) struct Renderer<'a> {
    pub(super) frames: &'a [FrameAx],
    pub(super) geo: &'a Geometry,
    pub(super) viewport_only: bool,
    pub(super) lines: Vec<Line>,
    pub(super) pending: Vec<String>,
    pub(super) pending_visible: bool,
    pub(super) pending_depth: usize,
}

impl Renderer<'_> {
    pub(super) fn flush_text(&mut self) {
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

    pub(super) fn walk(&mut self, frame: usize, id: &str, depth: usize, in_leaf: bool) {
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
