//! Conversations on disk: encrypted files, their backups and the list of them.

use super::*;

mod encryption;
#[cfg(all(test, target_os = "linux"))]
mod linux_keyring_fallback_tests;
mod listing;
#[cfg(test)]
mod session_transfer_tests;
pub use self::encryption::*;
pub use self::listing::*;
