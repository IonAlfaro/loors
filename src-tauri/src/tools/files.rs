//! The file tools: list, search, read, edit, write and delete.

use super::*;

mod file_tools;
mod isolated;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::file_tools::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::isolated::*;
