//! Running commands: on the host sandbox, in isolation and through the tools that need them.

use self::host_shell::*;
pub use self::isolation::*;
#[cfg(target_os = "linux")]
pub(in crate::tools) use self::linux_limits::*;
pub use self::runners::*;
#[cfg(windows)]
use self::windows_job::*;
use super::{resolve_safe_path, workspace_root};
#[cfg(windows)]
pub(crate) use broker_workspace::RecoveryBatchPlan;
use serde_json::json;
use tokio::process::Command;
#[cfg(windows)]
pub(crate) use windows_appcontainer::NativeBackgroundShell;

#[allow(dead_code)] // The replace-only path is kept with its tests; the app uses the lifecycle one.
mod appcontainer_diagnostics;
#[allow(dead_code)] // The replace-only path is kept with its tests; the app uses the lifecycle one.
mod bounded_output_tools;
#[cfg(test)]
mod broker_supervisor_tests;
#[cfg(any(windows, test))]
#[allow(dead_code)] // The replace-only path is kept with its tests; the app uses the lifecycle one.
mod broker_workspace;
mod host_shell;
mod isolation;
#[cfg(target_os = "linux")]
mod linux_limits;
#[cfg(windows)]
#[allow(dead_code)] // The replace-only path is kept with its tests; the app uses the lifecycle one.
pub(crate) mod pending_review;
mod runners;
mod sandbox_env;
mod shell_runner;
#[cfg(test)]
mod standard_sandbox_tests;
#[cfg(windows)]
#[allow(dead_code)] // The replace-only path is kept with its tests; the app uses the lifecycle one.
mod windows_appcontainer;
#[cfg(windows)]
mod windows_job;
#[cfg(all(test, windows))]
mod windows_job_tests;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::appcontainer_diagnostics::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::bounded_output_tools::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::sandbox_env::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::shell_runner::*;
