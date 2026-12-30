//! What starts a workflow without a person: schedules, webhooks, chat messages and e-mail.

pub use self::config::*;
use self::email_loops::*;
pub use self::http::*;
use self::payload::*;
use self::slack::*;
use self::telegram::*;
use crate::engine::executor::validate_workflow_graph;
use crate::engine::{EngineManager, WorkflowGraph};
use crate::hardware::RuntimeBackendKind;
use crate::request_error::request_error;
use crate::secrets::expand_env_vars;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify, Semaphore};

mod config;
mod convenience;
pub mod cron;
mod email_loops;
mod http;
mod manager;
mod payload;
mod service_start;
mod slack;
mod telegram;
#[cfg(test)]
mod tests;
mod types;
pub use self::manager::*;
pub use self::types::*;
