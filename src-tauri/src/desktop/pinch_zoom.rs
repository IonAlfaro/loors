//! Linux: a touchpad pinch must not zoom the whole window as if it were a web page.
//!
//! WebKitGTK magnifies the page by itself, without telling the page first. The pinch is taken
//! before it gets there and handed to the interface as what other browsers send for it, a wheel
//! event with Ctrl held, so the Studio canvas still zooms with two fingers.
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

/// The wheel distance that makes the canvas zoom by `ratio`: on Linux React Flow scales by
/// 2^(-delta * 0.002).
fn wheel_delta(ratio: f64) -> f64 {
    if ratio.is_finite() && ratio > 0.0 {
        (-ratio.log2() * 500.0).clamp(-250.0, 250.0)
    } else {
        0.0
    }
}

pub(super) fn install(app: &tauri::App) {
    use tauri::Manager;
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let page = window.clone();
    let installed = window.with_webview(move |platform| {
        let view = platform.inner();
        // Touch screens reach the zoom through this gesture; WebKit keeps it under this name.
        // SAFETY: WebKit stores a GtkGesture there and the view owns it while it lives.
        unsafe {
            if let Some(gesture) = view.data::<gtk::ffi::GtkEventController>("wk-view-zoom-gesture")
            {
                gtk::ffi::gtk_event_controller_set_propagation_phase(
                    gesture.as_ptr(),
                    gtk::ffi::GTK_PHASE_NONE,
                );
            }
        }
        let last = std::cell::Cell::new(1.0_f64);
        view.connect_event(move |_, event| {
            let Some(pinch) = event.downcast_ref::<gdk::EventTouchpadPinch>() else {
                return glib::Propagation::Proceed;
            };
            let phase = pinch.as_ref().phase as i32;
            if phase == gdk::ffi::GDK_TOUCHPAD_GESTURE_PHASE_BEGIN {
                last.set(1.0);
            } else if phase == gdk::ffi::GDK_TOUCHPAD_GESTURE_PHASE_UPDATE {
                // The scale counts from the start of the gesture.
                let scale = pinch.scale();
                let delta = wheel_delta(scale / last.replace(scale));
                let (x, y) = pinch.position();
                if delta != 0.0 && x.is_finite() && y.is_finite() {
                    let _ = page.eval(format!(
                        "document.elementFromPoint({x},{y})?.dispatchEvent(new WheelEvent('wheel',\
                         {{deltaY:{delta},ctrlKey:true,clientX:{x},clientY:{y},bubbles:true,cancelable:true}}))"
                    ));
                }
            }
            glib::Propagation::Stop
        });
    });
    if let Err(e) = installed {
        let _ = crate::diagnostics::record(
            "WARN",
            "desktop",
            &format!("Page zoom by pinch could not be turned off: {e}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::wheel_delta;

    #[test]
    fn spreading_the_fingers_zooms_in_and_bad_scales_do_nothing() {
        assert!(wheel_delta(1.1) < 0.0);
        assert!(wheel_delta(0.9) > 0.0);
        // React Flow undoes it with 2^(-delta * 0.002).
        assert!((2f64.powf(-wheel_delta(1.1) * 0.002) - 1.1).abs() < 1e-9);
        assert_eq!(wheel_delta(1.0), 0.0);
        assert_eq!(wheel_delta(0.0), 0.0);
        assert_eq!(wheel_delta(f64::NAN), 0.0);
    }
}
