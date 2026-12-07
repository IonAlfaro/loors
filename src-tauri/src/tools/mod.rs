pub(crate) use bg_tasks::cancel_session_bg_tasks;
pub use bg_tasks::{get_bg_task_status, kill_bg_task, start_bg_task};
#[cfg(feature = "desktop")]
pub use browser::BrowserInteractResponse;
pub use browser::{
    browser_interact, set_browser_frame_listener, set_browser_screencast_listener,
    shutdown_browser, BrowserInteractRequest,
};
pub use catalog::tool_definitions;
#[cfg(any(target_os = "linux", windows))]
#[allow(unused_imports)] // Public to the rest of the crate for secure workspace reads.
pub(crate) use files::{isolated_list_paths, isolated_read_text_with_limit};
#[cfg(target_os = "linux")]
pub(crate) use files::{isolated_mutate_text, undo_isolated_mutation};
pub(crate) use scheduler::cancel_session_scheduled_tasks;
pub use scheduler::{cancel_scheduled_task, list_scheduled_tasks, schedule_task};
#[allow(unused_imports)]
use serde_json::{json, Value};
#[allow(unused_imports)]
use std::fs;
#[allow(unused_imports)]
use std::path::{Component, Path, PathBuf};
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, Ordering};
#[allow(unused_imports)]
use std::sync::Arc;
#[allow(unused_imports)]
use std::time::Instant;
#[allow(unused_imports)]
use tokio::process::Command;
#[allow(unused_imports)] // Public settings API is consumed by the desktop feature.
pub use web::{
    load_web_fetch_settings, save_web_fetch_settings, WebFetchSettings, DEFAULT_FETCH_USER_AGENT,
};

#[cfg(test)]
mod atomic_write_tests;
pub mod bg_tasks;
mod binary;
mod browser;
mod catalog;
pub mod commands;
mod dispatch;
pub mod docs;
mod execution;
mod files;
pub(crate) mod pdf_pages;
pub(crate) mod report;
pub(crate) mod research;
pub mod scheduler;
pub(crate) mod spreadsheet;
mod status;
pub(crate) mod templates;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_input_security_tests;
#[cfg(test)]
mod typed_result_tests;
mod web;
#[cfg(test)]
mod workspace_read_security_tests;
#[allow(unused_imports)]
pub use self::execution::*;
#[allow(unused_imports)]
pub use self::status::*;
