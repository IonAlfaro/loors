//! The file tools: list, search, read, edit, write and delete.

use super::execution::{
    apply_fuzzy_edit, missing_path, typed_read, walk_files, PROJECT_SCAN_MAX_FILES,
};
use super::status::{
    atomic_write_workspace_file, atomic_write_workspace_file_checked, read_editable_file,
    resolve_safe_path, workspace_root, ToolResult, WORKSPACE_MUTATIONS,
};
use super::{commands, docs, research};
use serde_json::Value;
use std::fs;
#[cfg(any(target_os = "linux", windows))]
use std::path::Component;
use std::path::{Path, PathBuf};

mod file_tools;
mod isolated;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::file_tools::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::isolated::*;
