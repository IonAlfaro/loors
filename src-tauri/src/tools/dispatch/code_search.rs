//! Finds the definitions of functions and types in the project.

use crate::tools::execution::typed_read;
use crate::tools::search;
use crate::tools::status::{resolve_safe_path, ToolResult};
use serde_json::Value;
use std::fs;

pub(super) fn code_symbols(workspace: &str, args: &Value) -> ToolResult {
    let Some(symbol) = args.get("symbol").and_then(|v| v.as_str()) else {
        return ToolResult::failed("Missing required parameter 'symbol'.");
    };
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    match resolve_safe_path(workspace, rel) {
        Ok(start_dir) => {
            let files = search::walk_project(&start_dir, search::Scope::Project).files;
            let folder = rel.replace('\\', "/");
            let folder = folder.trim_start_matches("./").trim_matches('/');
            let mut defs_found = Vec::new();
            let mut refs_found = Vec::new();
            let def_keywords = [
                "class ",
                "struct ",
                "enum ",
                "fn ",
                "function ",
                "def ",
                "void ",
                "bool ",
                "int ",
                "auto ",
                "impl ",
                "interface ",
                "type ",
            ];

            for rel_file in files {
                if defs_found.len() >= 30 && refs_found.len() >= 40 {
                    break;
                }
                let full = start_dir.join(&rel_file);
                let rel_file = match folder {
                    "" | "." => rel_file,
                    folder => format!("{folder}/{rel_file}"),
                };
                let Ok(meta) = fs::metadata(&full) else {
                    continue;
                };
                if meta.len() > 512 * 1024 {
                    continue;
                }
                let Ok(content) = fs::read_to_string(&full) else {
                    continue;
                };
                for (idx, line) in content.lines().enumerate() {
                    if !line.contains(symbol) {
                        continue;
                    }
                    let trimmed = line.trim();
                    let is_def = def_keywords.iter().any(|kw| trimmed.contains(kw))
                        && (trimmed.contains(&format!("{symbol}("))
                            || trimmed.contains(&format!("{symbol} "))
                            || trimmed.contains(&format!("{symbol}:"))
                            || trimmed.contains(&format!("{symbol}<"))
                            || trimmed.contains(&format!("::{symbol}(")));
                    if is_def && defs_found.len() < 30 {
                        defs_found.push(format!("{}:{}: {}", rel_file, idx + 1, trimmed));
                    } else if refs_found.len() < 40 {
                        refs_found.push(format!("{}:{}: {}", rel_file, idx + 1, trimmed));
                    }
                }
            }

            ToolResult::success(format!(
                "DEFINITIONS ({}):\n{}\n\nREFERENCES / CALLERS ({}):\n{}",
                defs_found.len(),
                if defs_found.is_empty() {
                    "(none)".to_string()
                } else {
                    defs_found.join("\n")
                },
                refs_found.len(),
                if refs_found.is_empty() {
                    "(none)".to_string()
                } else {
                    refs_found.join("\n")
                }
            ))
        }
        Err(e) => typed_read(Err(e)),
    }
}
