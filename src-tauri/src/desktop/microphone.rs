//! Linux: let the interface use the microphone, for dictation.
//!
//! WebKitGTK ships with media capture off and refuses every permission request nobody answers.
//! The page is Loors' own interface and only records after a click on the microphone button.
use webkit2gtk::glib::prelude::Cast;
use webkit2gtk::{
    PermissionRequestExt, SettingsExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt,
    WebViewExt,
};

pub(super) fn install(app: &tauri::App) {
    use tauri::Manager;
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let installed = window.with_webview(|platform| {
        let view = platform.inner();
        if let Some(settings) = WebViewExt::settings(&view) {
            settings.set_enable_media_stream(true);
        }
        view.connect_permission_request(|_, request| {
            let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
                return false;
            };
            if media.is_for_audio_device() && !media.is_for_video_device() {
                request.allow();
            } else {
                request.deny();
            }
            true
        });
    });
    if let Err(e) = installed {
        let _ = crate::diagnostics::record(
            "WARN",
            "desktop",
            &format!("The microphone could not be enabled: {e}"),
        );
    }
}
