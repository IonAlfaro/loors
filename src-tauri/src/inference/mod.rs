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
mod types;
pub use self::profiles::*;
pub use self::types::*;
