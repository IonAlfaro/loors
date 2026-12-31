//! The checks behind the `verifier` node: a judgement the agent cannot talk its way past.
//!
//! An agent that is told "keep going until the check passes" will, sooner or later, make the
//! check pass instead of making the work right: edit the test, delete the failing case, leave a
//! `TODO` placeholder in the result, quote a paper that does not say that. The pieces here catch
//! exactly that, and have nothing to do with any one field:
//!
//! * **Protected paths**: files whose content is hashed before the agent works (`baseline`
//!   phase) and again at the check. Any change, deletion or new file there is a `violation`.
//! * **Forbidden patterns** (regular expressions) searched in what the agent produced and in
//!   `scanPaths`, and **required text** the output must contain.
//! * **Citations**: each `{url, quote}` is fetched (with the same network guard as the HTTP
//!   node) and the quote must really be in the page.
//! * **A report from the checking command**: `SCORE: 0.8` or a last JSON line
//!   `{"score": 0.8, "diagnostics": ["..."]}`.
//!
//! The node's verdict is `pass`, `fail` (the work is not good enough) or `violation` (the rules of
//! the check were broken). `violation` wins over `fail`: a pass obtained by breaking a rule is
//! not one.

mod files;
mod judging;
#[cfg(test)]
mod tests;
pub use self::files::*;
pub use self::judging::*;
