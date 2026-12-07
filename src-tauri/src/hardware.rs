#[allow(unused_imports)]
use serde::{Deserialize, Serialize};
#[cfg(target_os = "windows")]
#[allow(unused_imports)]
use std::os::windows::process::CommandExt;
#[allow(unused_imports)]
use std::process::{Command, Stdio};
#[allow(unused_imports)]
use std::sync::OnceLock;
#[allow(unused_imports)]
use std::time::{Duration, Instant};
#[allow(unused_imports)]
use sysinfo::System;

mod gpu_memory;
#[cfg(test)]
mod memory_tests;
mod profile;
#[allow(unused_imports)]
pub use self::gpu_memory::*;
#[allow(unused_imports)]
pub use self::profile::*;
