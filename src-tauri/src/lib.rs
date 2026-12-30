//! Loors, the library behind the desktop application and the `loors` command.
//!
//! `docs/architecture.md` is the map of these modules and of how the main flows run.

#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

mod agent_chat;
mod append_log;
mod architect;
#[cfg(any(windows, test))]
mod broker_entry;
mod connections;
mod custom_nodes;
mod data_rules;
mod db;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "desktop")]
mod diagnostics;
mod email;
mod engine;
mod gateway;
mod hardware;
pub mod headless;
mod host_env;
mod ignored;
mod inference;
mod kernel;
mod knowledge;
#[cfg(target_os = "linux")]
#[path = "agent_chat/linux_secret.rs"]
mod linux_secret;
mod logging;
mod lsp;
mod manual;
mod mcp;
mod models;
#[cfg(any(windows, target_os = "macos"))]
mod native_credentials;
mod notifications;
mod operator;
mod otlp;
mod outbound;
mod paths;
mod pii;
mod process_guard;
mod pyenv;
mod random_token;
mod request_error;
mod research_store;
mod runstore;
mod runtime;
mod safe_write;
mod schema_check;
mod secrets;
// The list of servers belongs to the app; a server does not keep one.
#[cfg(feature = "desktop")]
mod servers;
mod skills;
mod text;
mod tool_rules;
mod tools;
mod triggers;
pub mod updater;
mod work_calendar;
mod workflow_library;
mod workspace_files;

#[cfg(windows)]
pub use broker_entry::{
    run_appcontainer_broker_diagnostic, run_appcontainer_broker_pipe,
    run_appcontainer_broker_request,
};
#[cfg(windows)]
pub use logging::init_logging;

/// Stack of the async worker threads. A workflow nests deep futures (a Parallel Map attempt running
/// an agent that calls a tool), which overflowed Tokio's 2 MiB default and aborted the process.
pub const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

#[cfg(feature = "desktop")]
#[cfg_attr(all(feature = "desktop", mobile), tauri::mobile_entry_point)]
pub fn run() {
    desktop::run();
}
