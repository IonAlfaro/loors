//! Talking to models: local ones through `llama_cpp`, providers through `cloud`.

use base64::Engine as _;

pub mod cloud;
pub(crate) mod context_window;
pub mod embeddings;
mod error;
mod gguf_metadata;
mod inline_tool_calls;
pub mod llama_cpp;
pub mod model_uses;
mod profiles;
pub mod reasoning_caps;
#[cfg(test)]
mod tests;
pub mod transcription;
mod types;
pub use self::error::ModelError;
pub use self::inline_tool_calls::parse_inline_tool_calls;
pub use self::profiles::*;
pub use self::types::*;
