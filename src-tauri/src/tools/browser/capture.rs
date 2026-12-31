//! Screenshots and live frames of the page, and where the agent may navigate.

use super::*;

/// Where the agent points on the page, and the name of what is there.
pub(super) struct Pointer {
    pub(super) label: Option<String>,
    pub(super) x: Option<f64>,
    pub(super) y: Option<f64>,
}

pub(super) async fn emit_live_jpeg<S>(
    session_id: &str,
    ws: &mut S,
    next_id: &mut u64,
    url: &str,
    action: &str,
    pointer: Pointer,
) where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    if let Ok(shot) = cdp_call(
        ws,
        next_id,
        "Page.captureScreenshot",
        json!({ "format": "jpeg", "quality": 80 }),
    )
    .await
    {
        if let Some(b64) = shot.get("data").and_then(|v| v.as_str()) {
            emit_browser_frame(BrowserFrameEvent {
                session_id: session_id.to_owned(),
                url: url.to_string(),
                title: String::new(),
                action: action.to_string(),
                target_label: pointer.label,
                cursor_x: pointer.x,
                cursor_y: pointer.y,
                frame_base64: b64.to_string(),
                console_errors: Vec::new(),
                network_errors: Vec::new(),
            });
        }
    }
}

pub(super) async fn capture_and_emit<S>(
    session_id: &str,
    ws: &mut S,
    next_id: &mut u64,
    screenshot_path: &Path,
    action: &str,
    pointer: Pointer,
) -> (Option<String>, Option<String>)
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let Ok(shot) = cdp_call(
        ws,
        next_id,
        "Page.captureScreenshot",
        json!({ "format": "png" }),
    )
    .await
    else {
        return (None, None);
    };

    let Some(b64) = shot.get("data").and_then(|v| v.as_str()) else {
        return (None, None);
    };

    let mut saved_path = None;
    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
        if let Some(parent) = screenshot_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(screenshot_path, bytes).is_ok() {
            saved_path = Some(screenshot_path.to_string_lossy().to_string());
        }
    }

    if pointer.x.is_some() {
        emit_browser_frame(BrowserFrameEvent {
            session_id: session_id.to_owned(),
            url: String::new(),
            title: String::new(),
            action: format!("{action} (cursor)"),
            target_label: pointer.label,
            cursor_x: pointer.x,
            cursor_y: pointer.y,
            frame_base64: b64.to_string(),
            console_errors: Vec::new(),
            network_errors: Vec::new(),
        });
    }

    (saved_path, Some(b64.to_string()))
}

pub(super) fn check_navigation(result: Value) -> Result<(), String> {
    match result.get("errorText").and_then(Value::as_str) {
        Some(error) => Err(format!("Could not navigate: {error}")),
        None => Ok(()),
    }
}

pub(super) fn same_url(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

pub(super) async fn cdp_call<S>(
    ws: &mut S,
    next_id: &mut u64,
    method: &str,
    params: Value,
) -> Result<Value, String>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let id = *next_id;
    *next_id += 1;

    let payload = json!({
        "id": id,
        "method": method,
        "params": params
    });

    tokio::time::timeout(
        Duration::from_secs(5),
        ws.send(Message::Text(payload.to_string())),
    )
    .await
    .map_err(|_| "CDP send timeout".to_string())?
    .map_err(|e| format!("Could not send CDP '{method}': {e}"))?;

    let fut = async {
        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| format!("Could not read from CDP: {e}"))?;
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = val.get("error") {
                            return Err(format!("Error CDP '{method}': {err}"));
                        }
                        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
            }
        }
        Err("CDP connection closed unexpectedly.".to_string())
    };

    tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .map_err(|_| format!("Timed out waiting for CDP response '{method}'."))?
}
