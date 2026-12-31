//! Search over the user's documents: a local index, or an external service.

mod corpus;
pub mod external;
mod index;
#[cfg(test)]
mod tests;
pub use self::corpus::*;
pub use self::index::*;
