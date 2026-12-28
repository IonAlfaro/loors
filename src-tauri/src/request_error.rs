//! What went wrong with a request, in words that can be logged.

/// The reason without the address, which may carry a token: Telegram puts the bot's in the path
/// and a Slack, Discord or Teams webhook is a secret in itself.
pub(crate) fn request_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(&error);
    while let Some(inner) = cause {
        cause = inner.source();
        // The innermost one says why: refused, not found, timed out.
        if cause.is_none() {
            text = format!("{text}: {inner}");
        }
    }
    text
}
