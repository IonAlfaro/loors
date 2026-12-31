//! Handing the browser to the person: a login, a CAPTCHA, a payment, a choice only they can make.
//!
//! The `handoff` action does not hold the browser while it waits, so the person drives it from the
//! panel with the same logged-in profile, and says they are done with the panel's button (the
//! `resume` command). Then the agent carries on from the page as they left it.

use super::events::{emit_browser_frame, BrowserFrameEvent};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// The call that is waiting for the person, if any.
static PENDING: OnceLock<Mutex<Option<Arc<tokio::sync::Notify>>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Arc<tokio::sync::Notify>>> {
    PENDING.get_or_init(|| Mutex::new(None))
}

/// Clears the waiting call even when it is cancelled (the person stops the agent).
struct Waiting(Arc<tokio::sync::Notify>);

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Ok(mut pending) = slot().lock() {
            if pending
                .as_ref()
                .map(|n| Arc::ptr_eq(n, &self.0))
                .unwrap_or(false)
            {
                *pending = None;
            }
        }
    }
}

/// The person pressed "Done". Returns whether a call was waiting.
pub(super) fn resume() -> bool {
    match slot().lock() {
        Ok(pending) => match pending.as_ref() {
            Some(waiter) => {
                waiter.notify_one();
                true
            }
            None => false,
        },
        Err(_) => false,
    }
}

pub(super) enum Ended {
    Resumed,
    TimedOut(Duration),
}

/// Tells the panel the person is wanted, then waits for them.
pub(super) async fn wait_for_person(
    session_key: &str,
    message: &str,
    url: &str,
    timeout: Duration,
) -> Result<Ended, String> {
    let waiter = Arc::new(tokio::sync::Notify::new());
    {
        let mut pending = slot()
            .lock()
            .map_err(|_| "handoff state unavailable".to_string())?;
        if pending.is_some() {
            return Err(
                "The browser is already handed to the user. Wait for them to finish.".to_string(),
            );
        }
        *pending = Some(waiter.clone());
    }
    let _guard = Waiting(waiter.clone());
    emit_browser_frame(BrowserFrameEvent {
        session_id: session_key.to_string(),
        url: url.to_string(),
        title: String::new(),
        action: "handoff".to_string(),
        target_label: Some(message.to_string()),
        cursor_x: None,
        cursor_y: None,
        frame_base64: String::new(),
        console_errors: Vec::new(),
        network_errors: Vec::new(),
    });
    match tokio::time::timeout(timeout, waiter.notified()).await {
        Ok(()) => Ok(Ended::Resumed),
        Err(_) => Ok(Ended::TimedOut(timeout)),
    }
}
