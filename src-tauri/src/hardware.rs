//! What this machine can run: processor, memory and graphics.

mod gpu_memory;
#[cfg(test)]
mod memory_tests;
mod profile;
pub use self::gpu_memory::*;
pub use self::profile::*;
