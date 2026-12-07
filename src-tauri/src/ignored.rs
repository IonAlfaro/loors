//! Best-effort steps whose failure must leave a trace instead of vanishing.

/// `result.log_failure("what was being done")` prints a warning when the step failed and
/// otherwise does nothing. Use it where an error is survivable (cleanup, retention, caches)
/// but silently dropping it would hide a real problem such as a full disk or a locked file.
pub(crate) trait LogFailure {
    fn log_failure(self, context: &str);
}

impl<T, E: std::fmt::Display> LogFailure for Result<T, E> {
    fn log_failure(self, context: &str) {
        if let Err(error) = self {
            eprintln!("[warn] {context}: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LogFailure;

    #[test]
    fn ok_and_err_results_are_both_accepted() {
        Ok::<(), String>(()).log_failure("fine");
        Err::<(), String>("boom".into()).log_failure("expected failure in a test");
    }
}
