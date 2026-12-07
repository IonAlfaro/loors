use super::*;

mod groups_a;
mod groups_b;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::groups_a::*;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
pub use self::groups_b::*;
