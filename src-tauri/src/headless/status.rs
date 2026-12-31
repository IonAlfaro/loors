//! What the server tells about itself: workflows, models and providers, without secrets.

use crate::hardware::detect_hardware_profile;
use crate::inference;
use crate::mcp::SavedMcpServer;
use crate::runtime::get_runtime_status;
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn resolve_dist_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.join("index.html").is_file() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("dist"));
        candidates.push(cwd.join("..").join("dist"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("dist"));
            candidates.push(dir.join("..").join("..").join("..").join("dist"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("index.html").is_file())
}

pub fn list_workflows_json() -> Value {
    json!(crate::workflow_library::list_saved_workflows_blocking())
}

// A redacted value is a UI placeholder, never a credential to persist.

pub(super) fn public_cloud_providers() -> Vec<inference::cloud::CloudProviderConfig> {
    inference::cloud::public_cloud_providers()
}

pub(super) fn public_mcp_servers() -> Vec<SavedMcpServer> {
    crate::mcp::public_mcp_servers()
}

pub fn list_models_json() -> Value {
    json!({
        "local": crate::models::scan_local_models_sync(),
        "cloudProviders": public_cloud_providers(),
    })
}

pub fn status_json() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "hardware": detect_hardware_profile(),
        "runtime": get_runtime_status(),
    })
}
