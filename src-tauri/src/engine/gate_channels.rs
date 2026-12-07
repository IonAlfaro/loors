//! Out-of-band approval of Human Gates through chat channels.
//!
//! A gate that is configured with a channel sends a message and then waits for a
//! reply of the form `aprobar <CODE>` / `rechazar <CODE>: motivo` (English verbs
//! work too). Only outbound connections are used, so this works on servers that
//! are not reachable from the Internet.
//!
//! Telegram is implemented here. All bots share one polling loop per bot token
//! (running on its own thread and runtime) so several runs can wait on the same
//! chat at once without stealing each other's updates.

mod email;
mod telegram;
pub use self::email::*;
pub use self::telegram::*;
