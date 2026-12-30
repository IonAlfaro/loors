//! What the browser sends to the panel, and what the panel asks of it.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize)]
pub struct BrowserFrameEvent {
    pub session_id: String,
    pub url: String,
    pub title: String,
    pub action: String,
    pub target_label: Option<String>,
    pub cursor_x: Option<f64>,
    pub cursor_y: Option<f64>,
    pub frame_base64: String,
    pub console_errors: Vec<String>,
    pub network_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserScreencastEvent {
    pub session_id: String,
    pub frame_base64: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
}

pub(super) type FrameCallback = Arc<dyn Fn(BrowserFrameEvent) + Send + Sync>;
pub(super) type ScreencastCallback = Arc<dyn Fn(BrowserScreencastEvent) + Send + Sync>;

pub(super) static FRAME_LISTENER: OnceLock<Mutex<Option<FrameCallback>>> = OnceLock::new();
pub(super) static SCREENCAST_LISTENER: OnceLock<Mutex<Option<ScreencastCallback>>> =
    OnceLock::new();

pub fn set_browser_frame_listener<F>(cb: F)
where
    F: Fn(BrowserFrameEvent) + Send + Sync + 'static,
{
    let slot = FRAME_LISTENER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(cb));
    }
}

pub fn set_browser_screencast_listener<F>(cb: F)
where
    F: Fn(BrowserScreencastEvent) + Send + Sync + 'static,
{
    let slot = SCREENCAST_LISTENER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(cb));
    }
}

pub(super) fn emit_browser_frame(ev: BrowserFrameEvent) {
    if let Some(slot) = FRAME_LISTENER.get() {
        if let Ok(guard) = slot.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(ev);
            }
        }
    }
}

pub(super) fn emit_browser_screencast(ev: BrowserScreencastEvent) {
    if let Some(slot) = SCREENCAST_LISTENER.get() {
        if let Ok(guard) = slot.lock() {
            if let Some(cb) = guard.as_ref() {
                cb(ev);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserTabInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    pub active: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInteractRequest {
    pub action: String,
    pub url: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub button: Option<String>,
    pub click_count: Option<u32>,
    pub delta_x: Option<f64>,
    pub delta_y: Option<f64>,
    pub text: Option<String>,
    pub key: Option<String>,
    pub code: Option<String>,
    pub modifiers: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub device_scale_factor: Option<f64>,
    pub tab_id: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInteractResponse {
    pub active: bool,
    pub url: String,
    pub title: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub frame_base64: Option<String>,
    pub frame_mime: String,
    pub tabs: Vec<BrowserTabInfo>,
}
