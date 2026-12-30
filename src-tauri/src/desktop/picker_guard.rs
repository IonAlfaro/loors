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
