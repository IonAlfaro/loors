//! Model files: finding them, downloading them and keeping track of the parts.

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

mod download_transfer;
mod downloads;
mod gguf_download;
mod hub_search;
mod local;
mod pending_downloads;
#[cfg(test)]
mod split_gguf_tests;
pub use self::download_transfer::*;
pub use self::downloads::*;
pub use self::hub_search::*;
pub use self::local::*;
