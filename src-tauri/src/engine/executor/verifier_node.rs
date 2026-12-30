//! The `verifier` node: decides with checks, not opinions, whether the work is done.

use super::*;

mod baselines;
mod run;
pub(super) use self::baselines::*;
pub(super) use self::run::*;
