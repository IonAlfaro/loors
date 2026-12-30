//! Why a model gave no answer, told apart as far as it decides what happens next.

use std::fmt;

/// A failed model call or load. The text of each kind is what the user reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// The user stopped it.
    Cancelled,
    /// Too many requests: the same model answers again after a wait, which the provider may name
    /// in seconds.
    RateLimited {
        message: String,
        retry_after: Option<u64>,
    },
    /// The provider is failing or out of reach: it may well not happen again, and another model
    /// may answer.
    Unavailable(String),
    /// The account's allowance is spent: waiting a few seconds does not help.
    UsageLimit(String),
    /// The model called a tool it was not offered, named here if the name is safe to repeat.
    /// Nothing from that answer ran.
    UnofferedTool(Option<String>),
    /// The arguments of a tool call break its schema. Nothing from that answer ran, and the model
    /// can correct the call.
    InvalidToolArguments(String),
    /// The local server could not read the tool call it was generating, which happens when the
    /// model falls into a loop.
    UnreadableToolCall(String),
    /// Anything else: a bad request, a refused key, a model that does not load...
    Failed(String),
}

impl ModelError {
    /// The failure an HTTP error status stands for.
    pub(super) fn from_status(status: u16, message: String, retry_after: Option<u64>) -> Self {
        match status {
            429 => Self::RateLimited {
                message,
                retry_after,
            },
            500 | 502 | 503 | 504 | 529 => Self::Unavailable(message),
            _ => Self::Failed(message),
        }
    }

    /// The model called `name`, which it was not offered. Only a bounded identifier is kept:
    /// arbitrary model text must not become a recovery instruction or an error with control
    /// characters.
    pub(super) fn unoffered_tool(name: &str) -> Self {
        let safe = !name.is_empty()
            && name.len() <= 256
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        Self::UnofferedTool(safe.then(|| name.to_owned()))
    }

    pub(super) fn invalid_arguments(tool: &str, reason: &str) -> Self {
        Self::InvalidToolArguments(format!("Invalid tool arguments for '{tool}': {reason}"))
    }

    /// Whether asking again may work: a dropped connection, an overloaded provider or a rate
    /// limit.
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::RateLimited { .. } | Self::Unavailable(_))
    }

    /// Whether a limit of the provider stopped the call.
    pub(super) fn is_limit(&self) -> bool {
        matches!(self, Self::RateLimited { .. } | Self::UsageLimit(_))
    }

    /// The same failure with more to say. Being stopped needs no explanation.
    pub(super) fn explained(self, more: impl fmt::Display) -> Self {
        match self {
            Self::Cancelled => Self::Cancelled,
            error => Self::Failed(format!("{error}\n{more}")),
        }
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Stopped by the user."),
            Self::UnofferedTool(name) => {
                f.write_str("The model called a tool it was not offered")?;
                name.iter().try_for_each(|name| write!(f, ": {name}"))
            }
            Self::RateLimited { message, .. }
            | Self::Unavailable(message)
            | Self::UsageLimit(message)
            | Self::InvalidToolArguments(message)
            | Self::UnreadableToolCall(message)
            | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ModelError {}

impl From<String> for ModelError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for ModelError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_says_whether_another_attempt_may_work() {
        let of = |status| ModelError::from_status(status, "x".into(), Some(7));
        assert_eq!(
            of(429),
            ModelError::RateLimited {
                message: "x".into(),
                retry_after: Some(7)
            }
        );
        for status in [500, 502, 503, 504, 529] {
            assert_eq!(of(status), ModelError::Unavailable("x".into()));
        }
        for status in [400, 401, 404] {
            assert!(!of(status).is_transient(), "{status}");
        }
        assert!(!ModelError::Cancelled.is_transient());
        assert!(!ModelError::UsageLimit("x".into()).is_transient());
    }

    #[test]
    fn a_tool_name_is_repeated_only_when_it_is_an_identifier() {
        assert_eq!(
            ModelError::unoffered_tool("mcp__news").to_string(),
            "The model called a tool it was not offered: mcp__news"
        );
        assert_eq!(
            ModelError::unoffered_tool("bad\nname"),
            ModelError::UnofferedTool(None)
        );
    }
}
