//! File changes proposed by isolated Windows commands: compared, approved, applied and undone.

#[cfg(all(windows, test))]
pub(super) use source::{apply_approved_replacement, apply_lifecycle, read_approved};
#[cfg(windows)]
pub(super) use source::{
    apply_grouped_lifecycle, apply_pinned_replacement, read_lifecycle_root, read_verified_root,
};
use std::collections::HashMap;
#[cfg_attr(not(windows), allow(unused_imports))]
use std::io::{self, Write};
use std::path::Path;

#[cfg(windows)]
mod journal;
mod recovery_inventory;
mod recovery_records;
#[cfg(windows)]
mod source;
#[cfg(test)]
mod tests;
mod wire_types;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::recovery_inventory::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::recovery_records::*;
#[allow(unused_imports)] // Which items there are depends on the platform.
pub use self::wire_types::*;
