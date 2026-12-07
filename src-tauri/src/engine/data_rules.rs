//! Deterministic checks on extracted data (invoice totals, tax ids, IBANs...). A language model
//! can read a document wrongly with full confidence, so what must be right is checked by code
//! and whatever fails goes to a person. The checks are heuristics about format and arithmetic;
//! they do not prove that a tax id or a bank account exists.

#[allow(unused_imports)]
use serde_json::Value;

mod rules;
#[cfg(test)]
mod tests;
mod validators;
#[allow(unused_imports)]
pub use self::rules::*;
#[allow(unused_imports)]
pub use self::validators::*;
