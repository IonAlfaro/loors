//! Reading and sending e-mail over IMAP and SMTP.

mod mime;
#[cfg(test)]
mod tests;
mod transport;
pub use self::mime::*;
pub use self::transport::*;
