//! Settings of the application itself: shell isolation and updates.

use crate::headless::rpc::{get_opt_str, get_str};
use crate::headless::HeadlessState;
use crate::updater;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) async fn dispatch(
    _state: &Arc<HeadlessState>,
    cmd: &str,
    args: &Value,
) -> Result<Option<Value>, String> {
    let result = match cmd {
        "get_shell_isolation" => Ok(crate::tools::commands::shell_isolation_status()),
        "set_shell_isolation" => {
            let mode: crate::tools::commands::ShellIsolation =
                serde_json::from_value(args.get("mode").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("Invalid shell isolation mode: {e}"))?;
            crate::tools::commands::save_shell_isolation(mode)?;
            Ok(json!(null))
        }
        "get_update_repo" => Ok(json!(updater::configured_update_repo().unwrap_or_default())),
        "set_update_repo" => {
            let repo = get_str(args, &["repo"]);
            Ok(json!(updater::save_update_repo(&repo)?))
        }
        "check_app_update" => {
            let repo = get_opt_str(args, &["repo"]);
            Ok(json!(updater::check_for_updates(repo).await?))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}
