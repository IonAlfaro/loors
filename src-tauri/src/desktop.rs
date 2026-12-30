//! The desktop application's side of the bridge: every command the window can invoke.
//!
//! The server offers the same ones to the web panel in `headless/rpc_commands.rs`.

use self::agent_cmds::*;
use self::model_cmds::*;
use self::notify::*;
use self::recovery::*;
use self::settings_cmds::*;
use self::trigger_cmds::*;

mod agent_cmds;
mod architect_commands;
#[cfg(target_os = "linux")]
mod microphone;
mod model_cmds;
mod notify;
mod picker_guard;
#[cfg(target_os = "linux")]
mod pinch_zoom;
mod recovery;
mod settings_cmds;
#[cfg(target_os = "linux")]
mod shortcut_icon;
mod tray;
mod trigger_cmds;
#[cfg(target_os = "linux")]
mod webview_guard;
mod workflow_commands;
pub(crate) use self::architect_commands::*;
use self::workflow_commands::*;
