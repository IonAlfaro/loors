//! Bounded reader of little-endian GGUF v2/v3 metadata. Tensor data is never read.

mod header;
mod parse;
#[cfg(test)]
mod tests;
pub(super) use self::header::*;
pub(super) use self::parse::*;
