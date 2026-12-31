//! What starts a workflow without a person: schedules, webhooks, chat messages and e-mail.

pub use self::config::*;

mod config;
mod convenience;
pub mod cron;
mod email_loops;
mod http;
mod manager;
mod payload;
mod service_start;
mod slack;
mod telegram;
#[cfg(test)]
mod tests;
mod types;
pub use self::manager::*;
pub use self::types::*;
