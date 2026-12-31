//! Reads the browser's accessibility tree, frame by frame.

use super::Geometry;
use crate::tools::browser::conn::Cdp;
use crate::tools::browser::frames::Frames;
use crate::tools::browser::refs::FrameKey;
use serde_json::{json, Value};
use std::collections::HashMap;

pub(super) struct AxNode {
    pub(super) role: String,
    pub(super) name: String,
    pub(super) value: String,
    pub(super) ignored: bool,
    pub(super) backend: Option<i64>,
    pub(super) children: Vec<String>,
    pub(super) props: HashMap<String, Value>,
}

/// The accessibility tree of one frame, and which of its nodes hold other frames.
pub(super) struct FrameAx {
    pub(super) key: FrameKey,
    pub(super) doc: String,
    pub(super) nodes: HashMap<String, AxNode>,
    /// Node ids in document order.
    pub(super) order: Vec<String>,
    pub(super) roots: Vec<String>,
    /// AX node id of an `Iframe` node -> index of its content in the list of frames.
    pub(super) inner: HashMap<String, usize>,
}

pub(super) fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn short(text: &str, max: usize) -> String {
    let text = collapse(text);
    if text.chars().count() <= max {
        text
    } else {
        let cut: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

pub(super) fn parse_ax(raw: &Value) -> (HashMap<String, AxNode>, Vec<String>, Vec<String>) {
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
pub(super) async fn collect_frames(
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
