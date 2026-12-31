//! Tool inputs that are refused.

use super::*;
use serde_json::Value;
#[test]
fn rejects_invalid_tool_inputs() {
    assert!(validate_tool_input("read_file", &serde_json::json!({"path":"a.txt"})).is_ok());
    assert!(validate_tool_input("read_file", &Value::Null).is_err());
    assert!(validate_tool_input("../read_file", &serde_json::json!({})).is_err());
    assert!(validate_tool_input(
        "write_file",
        &serde_json::json!({"content":"a".repeat(1024*1024+1)})
    )
    .is_err());
}
