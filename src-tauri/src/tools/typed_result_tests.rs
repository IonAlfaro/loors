//! Exit codes and timeouts in tool results.

use super::*;
#[test]
fn native_exit_status_is_independent_of_stdout() {
    let result = ToolResult::command(Some(7), "exit_code: 0\nstdout:\nhello".into());
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(result.status, ToolStatus::Failed);
    let result = ToolResult::command(Some(0), "Error: denied timeout cancelled".into());
    assert_eq!(result.status, ToolStatus::Success);
    assert_eq!(
        ToolResult::command(None, "exit_code: 0".into()).status,
        ToolStatus::Failed
    );
}
#[test]
fn timeout_and_non_process_success_have_no_fabricated_exit_code() {
    assert_eq!(ToolResult::timeout("timeout").exit_code, None);
    assert_eq!(ToolResult::success("data").exit_code, None);
    assert_eq!(ToolResult::cancelled("cancelled").exit_code, None);
}
