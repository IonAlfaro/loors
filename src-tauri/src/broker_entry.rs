//! The entry points of the AppContainer broker process on Windows: fixed diagnostics and the pipe.
//!
//! One-shot native broker protocol. The request is a single bounded argument, not a listener or a
//! blocking stdin stream. Never register it as Tauri IPC.

mod appcontainer_broker_protocol {
    use std::ffi::OsStr;

    const MAX_REQUEST_BYTES: usize = 256;

    #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub(super) enum Operation {
        SelfTest,
    }

    #[derive(Debug, PartialEq, Eq, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        version: u32,
        operation: Operation,
    }

    pub(super) fn parse(argument: &OsStr) -> Result<Operation, ()> {
        let text = argument.to_str().ok_or(())?;
        if text.len() > MAX_REQUEST_BYTES
            || !text.trim_start().starts_with('{')
            || text.contains('\0')
        {
            return Err(());
        }
        let request: Request = serde_json::from_str(text).map_err(|_| ())?;
        if request.version != 1 {
            return Err(());
        }
        Ok(request.operation)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn accepts_only_version_one_self_test() {
            assert_eq!(
                parse(OsStr::new(r#"{"version":1,"operation":"self_test"}"#)),
                Ok(Operation::SelfTest)
            );
            for invalid in [
                "",
                r#"{"version":2,"operation":"self_test"}"#,
                r#"{"version":1,"operation":"execute"}"#,
                r#"{"version":1,"operation":"self_test","command":"whoami"}"#,
                r#"{"version":1,"operation":"self_test","workspace":"C:/"}"#,
                r#"{"version":1,"version":1,"operation":"self_test"}"#,
                r#"{"version":1,"operation":"self_test","operation":"self_test"}"#,
                r#"{"operation":"self_test"}"#,
                r#"{"version":1}"#,
                r#"{"version":1,"operation":"self_test"}{}"#,
                r#"{"version":"1","operation":"self_test"}"#,
                "[]",
                r#"[1,"self_test"]"#,
            ] {
                assert!(parse(OsStr::new(invalid)).is_err(), "{invalid}");
            }
        }

        #[test]
        fn request_size_is_checked_before_parsing() {
            let valid = r#"{"version":1,"operation":"self_test"}"#;
            let boundary = format!("{valid}{}", " ".repeat(MAX_REQUEST_BYTES - valid.len()));
            assert_eq!(parse(OsStr::new(&boundary)), Ok(Operation::SelfTest));
            assert!(parse(OsStr::new(&format!("{boundary} "))).is_err());
            assert!(parse(OsStr::new(&format!("{valid}\0"))).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn rejects_invalid_unicode() {
            use std::os::windows::ffi::OsStringExt;
            let argument = std::ffi::OsString::from_wide(&[0xd800]);
            assert!(parse(&argument).is_err());
        }
    }
}

#[cfg(windows)]
fn write_broker_response(status: i32, response: &str) -> i32 {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(response.as_bytes())
        .and_then(|_| stdout.flush())
        .is_err()
    {
        return 1;
    }
    status
}

// Preserve the fixed diagnostic entry point. No OS errors or caller-controlled
// data are reflected back to the protocol consumer.
#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_diagnostic() -> i32 {
    match crate::tools::commands::windows_appcontainer_self_test() {
        Ok(()) => write_broker_response(0, "{\"version\":1,\"ok\":true}\n"),
        Err(_) => write_broker_response(1, "{\"version\":1,\"ok\":false}\n"),
    }
}

#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_pipe(
    nonce: Option<&std::ffi::OsStr>,
    parent: Option<&std::ffi::OsStr>,
) -> i32 {
    let Some(nonce) = nonce.and_then(std::ffi::OsStr::to_str) else {
        return 2;
    };
    let Some(parent) = parent.and_then(std::ffi::OsStr::to_str) else {
        return 2;
    };
    if parent.is_empty() || parent.len() > 10 || !parent.bytes().all(|b| b.is_ascii_digit()) {
        return 2;
    }
    let Ok(parent_pid) = parent.parse::<u32>() else {
        return 2;
    };
    crate::tools::commands::run_appcontainer_pipe_diagnostic(nonce, parent_pid)
}

#[cfg(windows)]
#[doc(hidden)]
pub fn run_appcontainer_broker_request(argument: Option<&std::ffi::OsStr>) -> i32 {
    use appcontainer_broker_protocol::{parse, Operation};
    match argument.map(parse) {
        Some(Ok(Operation::SelfTest)) => run_appcontainer_broker_diagnostic(),
        _ => write_broker_response(
            2,
            "{\"version\":1,\"ok\":false,\"error\":\"invalid_request\"}\n",
        ),
    }
}
