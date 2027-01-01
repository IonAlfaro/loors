//! Lets only one native file picker be open at a time.

use std::sync::atomic::{AtomicBool, Ordering};

static PICKER_OPEN: AtomicBool = AtomicBool::new(false);

/// Held while a native file or folder dialog is open. Only one dialog is ever
/// shown at a time: repeated clicks while one is open get `None` instead of
/// stacking more windows.
pub(super) struct PickerOpen;

impl PickerOpen {
    pub(super) fn acquire() -> Option<Self> {
        PICKER_OPEN
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for PickerOpen {
    fn drop(&mut self) {
        PICKER_OPEN.store(false, Ordering::SeqCst);
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn pick_with_gtk(
    title: String,
    action: gtk::FileChooserAction,
    initial_dir: Option<String>,
    default_name: Option<String>,
    pattern: Option<&'static str>,
    multiple: bool,
) -> Result<Vec<std::path::PathBuf>, String> {
    use gtk::prelude::*;

    let (send, receive) = tokio::sync::oneshot::channel();
    gtk::glib::idle_add_once(move || {
        let parent = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
            .find(|window| window.is_active());
        let dialog = gtk::FileChooserNative::new(Some(&title), parent.as_ref(), action, None, None);
        dialog.set_modal(true);
        dialog.set_select_multiple(multiple);
        if let Some(dir) = initial_dir.filter(|dir| std::path::Path::new(dir).is_absolute()) {
            dialog.set_current_folder(dir);
        }
        if let Some(name) = default_name {
            dialog.set_current_name(&name);
            dialog.set_do_overwrite_confirmation(true);
        }
        if let Some(pattern) = pattern {
            let filter = gtk::FileFilter::new();
            filter.add_pattern(pattern);
            dialog.add_filter(filter);
        }
        let paths = if dialog.run() == gtk::ResponseType::Accept {
            dialog.filenames()
        } else {
            Vec::new()
        };
        let _ = send.send(paths);
    });
    receive
        .await
        .map_err(|err| format!("Could not open the file picker: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_dialog_is_refused_until_the_first_closes() {
        let first = PickerOpen::acquire().expect("first dialog opens");
        assert!(PickerOpen::acquire().is_none());
        drop(first);
        assert!(PickerOpen::acquire().is_some());
    }
}
