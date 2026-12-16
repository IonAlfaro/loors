//! Linux: bring the window back when the WebKit web process dies.
//!
//! The web process renders the whole interface and runs separately from Loors. When it aborts
//! (an out-of-memory condition, a WebKit bug after many hours) the app keeps running but the
//! window stays black. WebKitGTK reports it with `web-process-terminated`, and reloading the
//! view starts a fresh web process.
use std::time::{Duration, Instant};

/// Reloads allowed inside `WINDOW`; past it a crash on every load is left alone instead of
/// spinning forever.
const MAX_RELOADS: usize = 3;
const WINDOW: Duration = Duration::from_secs(60);

/// Records an attempt at `now` and says whether it may go ahead.
fn allow_reload(history: &mut Vec<Instant>, now: Instant) -> bool {
    history.retain(|at| now.saturating_duration_since(*at) < WINDOW);
    if history.len() >= MAX_RELOADS {
        return false;
    }
    history.push(now);
    true
}

pub(super) fn install(app: &tauri::App) {
    use tauri::Manager;
    use webkit2gtk::{WebProcessTerminationReason, WebViewExt};
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let installed = window.with_webview(|platform| {
        let history = std::cell::RefCell::new(Vec::new());
        platform
            .inner()
            .connect_web_process_terminated(move |view, reason| {
                // The app asked for this one (for example while closing).
                if matches!(reason, WebProcessTerminationReason::TerminatedByApi) {
                    return;
                }
                let allowed = allow_reload(&mut history.borrow_mut(), Instant::now());
                let _ = crate::diagnostics::record(
                    if allowed { "WARN" } else { "ERROR" },
                    "desktop",
                    &format!(
                        "Web process terminated ({reason:?}); {}",
                        if allowed {
                            "reloading the window"
                        } else {
                            "not reloading: it keeps crashing"
                        }
                    ),
                );
                if allowed {
                    view.reload();
                }
            });
    });
    if let Err(e) = installed {
        let _ = crate::diagnostics::record(
            "WARN",
            "desktop",
            &format!("Web process recovery unavailable: {e}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_loop_stops_reloading_and_resumes_later() {
        let start = Instant::now();
        let mut history = Vec::new();
        for second in 0..MAX_RELOADS as u64 {
            assert!(allow_reload(
                &mut history,
                start + Duration::from_secs(second)
            ));
        }
        assert!(!allow_reload(&mut history, start + Duration::from_secs(10)));
        assert!(allow_reload(
            &mut history,
            start + WINDOW + Duration::from_secs(1)
        ));
    }

    #[test]
    fn isolated_crashes_are_always_recovered() {
        let start = Instant::now();
        let mut history = Vec::new();
        for crash in 0..10u64 {
            assert!(allow_reload(&mut history, start + WINDOW * crash as u32));
        }
    }
}
