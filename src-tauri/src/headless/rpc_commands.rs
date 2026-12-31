//! The commands the network can call, one file per topic. Who may call which one is decided before
//! getting here, by `RpcAccess` in `rpc.rs`; the desktop app registers its own in `desktop.rs`.

use super::HeadlessState;
use serde_json::Value;
use std::sync::Arc;

mod agent;
mod models;
mod providers;
mod runs;
mod settings;
mod triggers;
mod workflows;
mod workspace;

/// Runs `cmd` in the topic that has it, or returns `None` if none does.
pub(super) async fn dispatch(
    state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    macro_rules! try_topics {
        ($($topic:ident),+) => {
            $(if let Some(value) = $topic::dispatch(state, cmd, args).await? {
                return Ok(Some(value));
            })+
        };
    }
    try_topics!(models, providers, workflows, runs, agent, workspace, triggers, settings);
    Ok(None)
}
