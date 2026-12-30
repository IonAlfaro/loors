//! Models served by providers: credentials, requests, streaming and retries.

use self::anthropic::*;
pub(crate) use self::credentials::*;
pub use self::image::*;
use self::openai::*;
pub use self::providers::*;
use crate::inference::{ChatMessage, ChatRequest, ChatResponse, ToolCall, ToolCallFunction};
use base64::Engine as _;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

mod anthropic;
mod chatgpt_auth;
#[cfg(test)]
mod chatgpt_tests;
#[cfg(test)]
mod credential_persistence_tests;
mod credentials;
mod image;
mod openai;
#[cfg(all(test, unix))]
mod provider_file_security_tests;
mod providers;
mod responses;
mod retry;
mod stream;
#[cfg(test)]
mod tests;
mod usage;
#[cfg_attr(not(feature = "desktop"), allow(unused_imports))]
pub use self::chatgpt_auth::{
    cancel_chatgpt_sign_in, chatgpt_access_token, chatgpt_sign_in, chatgpt_sign_out,
    chatgpt_status, ChatGptStatus,
};
use self::responses::*;
pub use self::retry::*;
pub use self::stream::*;
#[cfg_attr(not(feature = "desktop"), allow(unused_imports))]
pub use self::usage::{provider_usage, ProviderUsage};
