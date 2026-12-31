//! The frames of a page for one agent call: which document each runs, and how to reach the ones that
//! live in another process (cross-site iframes), which need their own CDP session.

use super::conn::Cdp;
use super::refs::FrameKey;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

pub(super) struct Frames {
    pub(super) main_id: String,
    /// Loader id (the identity of the loaded document) of every frame known so far.
    loaders: HashMap<FrameKey, String>,
    /// Cross-process frames: target id (equal to the frame id) -> CDP session id.
    oopif: HashMap<String, String>,
}

impl Frames {
    /// Reads the frame tree and starts watching for cross-process frames.
    pub(super) async fn load(cdp: &mut Cdp) -> Result<Self, String> {
        let tree = cdp.call("Page.getFrameTree", json!({})).await?;
        let root = tree
            .pointer("/frameTree")
            .ok_or("The page has no frame tree")?;
        let main_id = root
            .pointer("/frame/id")
            .and_then(Value::as_str)
            .ok_or("The page has no main frame")?
            .to_string();
        let mut frames = Self {
            main_id,
            loaders: HashMap::new(),
            oopif: HashMap::new(),
        };
        frames.read_tree(root);
        // Frames of other sites are reported as attached targets, not in the frame tree.
        cdp.call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
        )
        .await?;
        frames.absorb(cdp);
        Ok(frames)
    }

    fn read_tree(&mut self, node: &Value) {
        if let Some(id) = node.pointer("/frame/id").and_then(Value::as_str) {
            let key = self.key_of(id);
            let loader = node
                .pointer("/frame/loaderId")
                .and_then(Value::as_str)
                .unwrap_or("");
            self.loaders.insert(key, loader.to_string());
        }
        for child in node
            .get("childFrames")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.read_tree(child);
        }
    }

    /// Learns about frames attached since the last look.
    pub(super) fn absorb(&mut self, cdp: &Cdp) {
        for event in &cdp.events {
            if event.get("method").and_then(Value::as_str) != Some("Target.attachedToTarget") {
                continue;
            }
            let Some(params) = event.get("params") else {
                continue;
            };
            if params.pointer("/targetInfo/type").and_then(Value::as_str) != Some("iframe") {
                continue;
            }
            if let (Some(target), Some(session)) = (
                params
                    .pointer("/targetInfo/targetId")
                    .and_then(Value::as_str),
                params.get("sessionId").and_then(Value::as_str),
            ) {
                self.oopif.insert(target.to_string(), session.to_string());
            }
        }
    }

    pub(super) fn key_of(&self, frame_id: &str) -> FrameKey {
        if frame_id == self.main_id {
            FrameKey::Main
        } else if self.oopif.contains_key(frame_id) {
            FrameKey::Oopif(frame_id.to_string())
        } else {
            FrameKey::Frame(frame_id.to_string())
        }
    }

    /// The frame id a key stands for (`None` for the main frame, which needs no id).
    pub(super) fn frame_id<'a>(&self, key: &'a FrameKey) -> Option<&'a str> {
        match key {
            FrameKey::Main => None,
            FrameKey::Frame(id) | FrameKey::Oopif(id) => Some(id),
        }
    }

    /// Looks for the session of a cross-process frame, waiting briefly for it to attach.
    pub(super) async fn oopif_session(&mut self, cdp: &mut Cdp, target_id: &str) -> Option<String> {
        for _ in 0..12 {
            self.absorb(cdp);
            if let Some(session) = self.oopif.get(target_id) {
                let session = session.clone();
                self.ensure_loader(cdp, target_id, &session).await;
                return Some(session);
            }
            cdp.pump(Duration::from_millis(80)).await;
        }
        None
    }

    async fn ensure_loader(&mut self, cdp: &mut Cdp, target_id: &str, session: &str) {
        let key = FrameKey::Oopif(target_id.to_string());
        if self.loaders.contains_key(&key) {
            return;
        }
        let loader = cdp
            .call_on(Some(session), "Page.getFrameTree", json!({}))
            .await
            .ok()
            .and_then(|t| {
                t.pointer("/frameTree/frame/loaderId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        self.loaders.insert(key, loader);
    }

    /// The CDP session that reaches a frame: `None` for frames served by the page's own session.
    pub(super) async fn session_for(
        &mut self,
        cdp: &mut Cdp,
        key: &FrameKey,
    ) -> Result<Option<String>, String> {
        match key {
            FrameKey::Oopif(id) => self.oopif_session(cdp, id).await.map(Some).ok_or_else(|| {
                "That frame is no longer available. Take a new snapshot.".to_string()
            }),
            _ => Ok(None),
        }
    }

    /// The document currently loaded in a frame, if the frame still exists.
    pub(super) fn doc(&self, key: &FrameKey) -> Option<&str> {
        self.loaders.get(key).map(String::as_str)
    }

    /// Every frame's current document, for retiring refs of documents that were replaced.
    pub(super) fn documents(&self) -> &HashMap<FrameKey, String> {
        &self.loaders
    }

    /// Where a frame's top-left corner sits in the page's viewport (CSS pixels), by its owner element.
    pub(super) async fn offset_of(
        &mut self,
        cdp: &mut Cdp,
        key: &FrameKey,
    ) -> Result<(f64, f64), String> {
        let Some(frame_id) = self.frame_id(key) else {
            return Ok((0.0, 0.0));
        };
        let owner = cdp
            .call("DOM.getFrameOwner", json!({ "frameId": frame_id }))
            .await
            .map_err(|_| {
                "The frame that holds this element is gone. Take a new snapshot.".to_string()
            })?;
        let backend = owner
            .get("backendNodeId")
            .and_then(Value::as_i64)
            .ok_or("The frame has no owner element")?;
        let model = cdp
            .call("DOM.getBoxModel", json!({ "backendNodeId": backend }))
            .await
            .map_err(|_| "The frame is not visible.".to_string())?;
        let quad = model
            .pointer("/model/content")
            .and_then(Value::as_array)
            .ok_or("The frame has no box")?;
        let x = quad.first().and_then(Value::as_f64).unwrap_or(0.0);
        let y = quad.get(1).and_then(Value::as_f64).unwrap_or(0.0);
        Ok((x, y))
    }
}
