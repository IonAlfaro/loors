//! Bounded reader of little-endian GGUF v2/v3 metadata. Tensor data is never read.

#[allow(unused_imports)]
use std::collections::HashMap;
#[allow(unused_imports)]
use std::fs::File;
#[allow(unused_imports)]
use std::io::{BufReader, Read, Seek, SeekFrom};
#[allow(unused_imports)]
use std::path::Path;

mod header;
mod parse;
#[cfg(test)]
mod tests;
#[allow(unused_imports)]
pub use self::header::*;
#[allow(unused_imports)]
pub use self::parse::*;
