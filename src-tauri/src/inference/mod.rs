//! Talking to models: local ones through `llama_cpp`, providers through `cloud`.

use base64::Engine as _;

pub mod cloud;
pub mod embeddings;
mod gguf_metadata;
pub mod llama_cpp;
pub mod model_uses;
mod profiles;
pub mod reasoning_caps;
#[cfg(test)]
mod tests;
pub mod transcription;
mod types;
pub use self::profiles::*;
pub use self::types::*;
