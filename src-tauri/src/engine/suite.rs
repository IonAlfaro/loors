//! Test suites for workflows: `loors-cli test suite.json`.
//!
//! A suite names a workflow and lists cases. Each case runs the workflow with every
//! effectful node answered by a fixture (see `engine::effects`), so it costs nothing, touches
//! nothing and gives the same answer every time, and then checks what happened.
//!
//! ```json
//! { "name": "Invoices", "workflow": "invoices.loors.json",
//!   "cases": [{
//!     "name": "rejects a bad IBAN",
//!     "prompt": "invoice 42",
//!     "mocks": { "extract": {"output": "{\"iban\":\"ES00\"}"}, "ask": {"approved": false} },
//!     "expect": { "outcome": "completed", "visited": ["validate"], "notVisited": ["write_erp"],
//!                 "effects": { "notCalled": ["write_erp"] },
//!                 "nodes": { "validate": { "contains": "iban" } } } }] }
//! ```
//!
//! `mode` is `mock` (default), `dryrun` or `record`; `cassette` names a file of fixtures (read
//! in `mock`, written in `record`) and its fixtures are overridden by the case's own `mocks`.
//! Paths are relative to the suite file.

mod model;
mod report;
pub use self::model::*;
pub use self::report::*;
