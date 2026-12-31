//! Long results that the model saw only in part. They stay in memory, never on disk, so that it
//! can read the rest instead of running the same thing again.

#[cfg(test)]
use serde_json::json;
use serde_json::Value;

use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const FOLDER: &str = "tool-output/";
const MAX_KEPT_BYTES: usize = 64 * 1024 * 1024;

struct Kept {
    owner: String,
    path: String,
    text: Arc<String>,
}

static KEPT: Mutex<VecDeque<Kept>> = Mutex::new(VecDeque::new());

fn kept() -> std::sync::MutexGuard<'static, VecDeque<Kept>> {
    KEPT.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keeps a result and returns the path that reads it. The oldest ones make room for it.
pub(crate) fn keep_output(owner: &str, text: &str) -> String {
    let id = crate::headless::generate_random_token();
    let path = format!("{FOLDER}{}.txt", &id[..12]);
    let mut kept = kept();
    kept.push_back(Kept {
        owner: owner.to_owned(),
        path: path.clone(),
        text: Arc::new(text.to_owned()),
    });
    let mut size: usize = kept.iter().map(|output| output.text.len()).sum();
    while size > MAX_KEPT_BYTES && kept.len() > 1 {
        size -= kept.pop_front().map_or(0, |output| output.text.len());
    }
    path
}

pub(crate) fn forget_outputs(owner: &str) {
    kept().retain(|output| output.owner != owner);
}

/// Answers `read_file` and `grep_search` for the path of a kept result; `None` for any other.
pub(crate) fn read_kept_output(tool: &str, args: &Value) -> Option<ToolResult> {
    let path = args.get("path")?.as_str()?.trim_start_matches("./");
    if !matches!(tool, "read_file" | "grep_search") || !path.starts_with(FOLDER) {
        return None;
    }
    let text = kept()
        .iter()
        .find(|output| output.path == path)
        .map(|output| output.text.clone())?;
    Some(if tool == "read_file" {
        ToolResult::success(files::numbered_lines(&text, args))
    } else {
        files::search_text(path, &text, args)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_result_is_read_and_searched_by_its_path() {
        let text: String = (1..=3_000).map(|n| format!("line {n}\n")).collect();
        let path = keep_output("kept-owner", &text);
        let read = |args: Value| read_kept_output("read_file", &args).unwrap().output;
        let part = read(json!({"path": path, "start_line": 2500, "end_line": 2501}));
        assert!(
            part.starts_with("2500 | line 2500\n2501 | line 2501"),
            "{part}"
        );
        let found = read_kept_output("grep_search", &json!({"path": path, "pattern": "e 299$"}));
        assert_eq!(found.unwrap().output, format!("{path}:299: line 299"));
        assert!(read_kept_output("read_file", &json!({"path": "src/a.rs"})).is_none());
        assert!(read_kept_output("edit_file", &json!({"path": path})).is_none());
        forget_outputs("kept-owner");
        assert!(read_kept_output("read_file", &json!({"path": path})).is_none());
    }
}
