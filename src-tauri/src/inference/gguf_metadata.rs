//! Bounded reader of little-endian GGUF v2/v3 metadata. Tensor data is never read.

mod header;
mod parse;
#[cfg(test)]
mod tests;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::header::*;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::parse::*;
