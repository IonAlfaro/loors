//! Sends a tool call to the function that carries it out.

use super::execution::{typed_json_result, typed_read};
use super::status::{resolve_safe_path, workspace_root, ToolResult};
use super::{binary, browser, commands, docs, files, python, report, research, spreadsheet, web};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
mod code_search;
mod repository;

pub(super) async fn execute_tool_typed(workspace: &str, name: &str, args: &Value) -> ToolResult {
    match name {
        "list_files" | "find_files" | "grep_search" => {
            files::execute_file_tool(workspace, name, args).await
        }

        "create_excel" | "create_csv" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            if let (Some(sheets), "create_excel") = (args.get("sheets"), name) {
                return match spreadsheet::create_workbook(workspace, path, sheets.clone()).await {
                    Ok(path) => ToolResult::success(json!({ "path": path }).to_string()),
                    Err(error) => ToolResult::failed(json!({ "error": error }).to_string()),
                };
            }
            let rows = args.get("rows").cloned().unwrap_or(Value::Null);
            let columns = args.get("columns").cloned();
            let format = if name == "create_csv" {
                spreadsheet::TableFormat::Csv(spreadsheet::Separator::Comma)
            } else {
                spreadsheet::TableFormat::Excel
            };
            match spreadsheet::create_table(workspace, path, rows, columns, format).await {
                Ok(path) => ToolResult::success(json!({ "path": path }).to_string()),
                Err(error) => ToolResult::failed(json!({ "error": error }).to_string()),
            }
        }
        "create_word" | "create_pdf" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            let content = args.get("content").cloned().unwrap_or(Value::Null);
            let format = if name == "create_word" { "docx" } else { "pdf" };
            // Markdown can come as `markdown` or as a string `content`; objects keep the
            // structured {title, sections} form.
            let markdown = args
                .get("markdown")
                .and_then(Value::as_str)
                .or_else(|| content.as_str());
            let created = match markdown {
                Some(markdown) => {
                    report::create_report_from_markdown(workspace, path, format, markdown).await
                }
                None => report::create_report(workspace, path, format, content).await,
            };
            match created {
                Ok(path) => ToolResult::success(json!({ "path": path }).to_string()),
                Err(error) => ToolResult::failed(json!({ "error": error }).to_string()),
            }
        }
        "read_file" => typed_read(files::read_file_result(workspace, args).await),

        "compare_documents" => {
            let path_a = args
                .get("path_a")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let path_b = args
                .get("path_b")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let context_lines = args
                .get("context_lines")
                .and_then(Value::as_u64)
                .unwrap_or(3) as usize;
            typed_read(
                docs::compare_documents_in_workspace(workspace, path_a, path_b, context_lines)
                    .await,
            )
        }

        "research_record" | "research_recall" => research::run(name, args),

        "python_exec" => python::run(workspace, args).await,

        "edit_file" | "write_file" | "delete_file" => {
            files::execute_file_tool(workspace, name, args).await
        }

        "run_cmd" => commands::execute_command_result(workspace, args).await,

        "git_diff" => repository::git_diff(workspace, args).await,

        "fetch_url" => {
            let Some(url) = args.get("url").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'url'.");
            };
            typed_read(web::fetch_clean_text(url).await)
        }

        "web_search" => {
            let Some(query) = args.get("query").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'query'.");
            };
            typed_read(web::web_search_ddg(query).await)
        }

        "browser_action" => {
            typed_json_result(browser::run_browser_action(workspace, args).await, "ok")
        }

        "code_symbols" => code_search::code_symbols(workspace, args),

        "git_log" => repository::git_log(workspace, args).await,

        "debug_crash" => {
            let Some(cmd_str) = args.get("command").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'command'.");
            };
            let timeout_sec = args
                .get("timeout_sec")
                .and_then(|v| v.as_u64())
                .unwrap_or(30);
            commands::run_debug_crash(workspace, cmd_str, timeout_sec).await
        }

        "differential_test" => {
            let Some(cmd_a) = args.get("cmd_a").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'cmd_a'.");
            };
            let Some(cmd_b) = args.get("cmd_b").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'cmd_b'.");
            };
            commands::run_differential_test(workspace, cmd_a, cmd_b).await
        }

        "binary_inspect" => {
            let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'path'.");
            };
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("summary");
            let filter = args.get("filter").and_then(|v| v.as_str());

            let root = match workspace_root(workspace)
                .and_then(|p| p.canonicalize().map_err(|e| e.to_string()))
            {
                Ok(p) => p,
                Err(e) => return ToolResult::failed(format!("Error: {e}")),
            };
            let candidate = if Path::new(path).is_absolute() {
                PathBuf::from(path)
                    .canonicalize()
                    .map_err(|e| e.to_string())
            } else {
                resolve_safe_path(workspace, path)
                    .and_then(|p| p.canonicalize().map_err(|e| e.to_string()))
            };
            let target = match candidate {
                Ok(p) if p.starts_with(&root) && p.is_file() => p,
                _ => {
                    return ToolResult::failed(
                        "Error: binary path must be a regular file inside the workspace",
                    )
                }
            };
            let Some(target) = target.to_str() else {
                return ToolResult::failed("Error: invalid binary path encoding");
            };
            binary::run_binary_inspect(workspace, target, mode, filter).await
        }

        "sql_query" => {
            let engine = args
                .get("engine")
                .and_then(|v| v.as_str())
                .unwrap_or("sqlite");
            let Some(target) = args.get("target").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'target'.");
            };
            let Some(query) = args.get("query").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'query'.");
            };
            commands::run_sql_query(workspace, engine, target, query).await
        }

        "docker_exec" => {
            let Some(image) = args.get("image").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'image'.");
            };
            let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Missing required parameter 'command'.");
            };
            commands::run_docker_exec(workspace, image, command).await
        }

        _ => ToolResult::failed(format!("Unknown tool: '{name}'")),
    }
}

#[cfg(test)]
mod contract_tests {
    use crate::tool_rules;
    use crate::tools::catalog;
    use crate::tools::catalog::tool_definitions;

    #[test]
    fn every_defined_tool_has_a_rule_and_a_handler() {
        let handlers = include_str!("dispatch.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        for definition in catalog::all_definitions() {
            let name = definition["function"]["name"].as_str().unwrap();
            assert!(tool_rules::runs_in_tools(name), "{name} has no rule");
            assert!(
                handlers.contains(&format!("\"{name}\"")),
                "{name} has no handler"
            );
            assert_eq!(
                definition["function"]["parameters"]["type"], "object",
                "{name}"
            );
        }
        for name in tool_rules::shared_tools() {
            assert_eq!(
                tool_definitions(&[name.to_string()]).len(),
                1,
                "{name} has no definition"
            );
        }
    }
}
