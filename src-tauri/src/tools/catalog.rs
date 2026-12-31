use serde_json::{json, Value};

pub fn tool_definitions(enabled: &[String]) -> Vec<Value> {
    let has = |name: &str| enabled.iter().any(|t| t == name);
    let mut defs = Vec::new();

    if has("list_files") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "Lists files and directories inside the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path (default '.')" },
                        "recursive": { "type": "boolean", "description": "If true, lists subfolders, without what .gitignore leaves out" }
                    }
                }
            }
        }));
    }

    if has("find_files") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "find_files",
                "description": "Finds files in the workspace whose name or path contains the given pattern.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Part of the path (e.g. '.rs', 'App.tsx', 'test') or a pattern with wildcards (e.g. 'src/**/*.test.ts')" }
                    },
                    "required": ["pattern"]
                }
            }
        }));
    }

    if has("grep_search") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "grep_search",
                "description": "Searches for text or a regular expression in the files of the workspace and returns file:line: content. Files left out by .gitignore are not searched unless you ask.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Text or regex (e.g. 'boundsCheck|checkBounds', 'WasmBoundsCheckValue')" },
                        "path": { "type": "string", "description": "Optional file or subfolder to search in" },
                        "glob": { "type": "string", "description": "Only files with these names, e.g. '*.rs', '*.{ts,tsx}', 'src/**/*.py, !*_test.py'" },
                        "context": { "type": "integer", "description": "Lines to show before and after each match (0 to 5, default 0)" },
                        "case_sensitive": { "type": "boolean", "description": "Default false" },
                        "include_ignored": { "type": "boolean", "description": "Also search files left out by .gitignore (default false)" }
                    },
                    "required": ["pattern"]
                }
            }
        }));
    }

    if has("read_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Reads a text file, document (.pdf with pages and automatic OCR, .docx/.doc, .xlsx/.xls, .csv, .pptx/.ppt, .odt, .epub) or image (.png/.jpg via OCR) from the workspace with line numbers (supports start_line..end_line and start_page..end_page).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path of the file" },
                        "start_line": { "type": "integer", "description": "Start line (1-indexed, optional)" },
                        "end_line": { "type": "integer", "description": "End line, inclusive (optional)" },
                        "start_page": { "type": "integer", "description": "Start page/slide for PDF/PPTX/EPUB (1-indexed, optional)" },
                        "end_page": { "type": "integer", "description": "End page/slide, inclusive (optional)" }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    if has("compare_documents") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "compare_documents",
                "description": "Compares two documents or files in the workspace (.pdf, .docx, .odt, .xlsx, .csv, .md, .txt...) and returns a structured multi-section diff (redline) listing added, removed and modified clauses or lines with their page or section.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path_a": { "type": "string", "description": "Relative path of the base document (version A)" },
                        "path_b": { "type": "string", "description": "Relative path of the revised document (version B)" },
                        "context_lines": { "type": "integer", "description": "Lines of context around each change (default 3)" }
                    },
                    "required": ["path_a", "path_b"]
                }
            }
        }));
    }

    for (name, extension) in [("create_excel", "xlsx"), ("create_csv", "csv")] {
        if !has(name) {
            continue;
        }
        defs.push(json!({
            "type": "function",
            "function": {
                "name": name,
                "description": if name == "create_excel" {
                    "Creates a new .xlsx workbook in the workspace from lists of JSON objects (one object per row). The header row is styled and frozen, columns are sized to their content, filters are on, and ISO dates (2026-03-15 or 2026-03-15T08:30) are stored as real Excel dates. Pass `rows` for one sheet or `sheets` for several. Returns the file's relative path.".to_string()
                } else {
                    format!("Creates a new .{extension} file in the workspace from a list of JSON objects. Returns the file's relative path.")
                },
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": format!("Relative path of the new .{extension} file") },
                        "rows": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
                        "columns": { "type": "array", "items": { "type": "string" }, "description": "Column keys in order. Pass it to control the order; if omitted, all keys are used in alphabetical order." },
                        "sheets": { "type": "array", "description": "create_excel only: several sheets instead of `rows`.", "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string", "description": "Sheet name, up to 31 characters" },
                                "rows": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
                                "columns": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["name", "rows"]
                        } }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    for (name, extension) in [("create_word", "docx"), ("create_pdf", "pdf")] {
        if has(name) {
            defs.push(json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": format!("Creates a new .{extension} document in the workspace and returns its path. Write the body as Markdown in `markdown`: headings (# ##), paragraphs, **bold**, *italic*, `code`, links, bullet and numbered lists, task lists, tables, block quotes, code blocks and horizontal rules are all rendered with real document styles. The older structured `content` object (title and sections) is still accepted."),
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": format!("Relative path of the new .{extension} file") },
                            "markdown": { "type": "string", "description": "The document as Markdown (preferred). The first # heading is the title." },
                            "content": {
                                "type": "object",
                                "description": "Alternative to `markdown`: a title with sections.",
                                "properties": {
                                    "title": { "type": "string" },
                                    "sections": { "type": "array", "items": {
                                        "type": "object", "properties": {
                                            "heading": { "type": "string" },
                                            "paragraphs": { "type": "array", "items": { "type": "string" } },
                                            "table": { "type": "object", "properties": {
                                                "headers": { "type": "array", "items": { "type": "string" } },
                                                "rows": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } }
                                            }, "required": ["headers", "rows"] }
                                        }
                                    }}
                                },
                                "required": ["title", "sections"]
                            }
                        },
                        "required": ["path"]
                    }
                }
            }));
        }
    }

    if has("edit_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Edits a file surgically by replacing old_text with new_text exactly. old_text must be in a single place of the file; if it is in several, nothing changes and their lines are returned.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path of the file" },
                        "old_text": { "type": "string", "description": "Exact existing fragment to replace, with enough lines around it to be unique" },
                        "new_text": { "type": "string", "description": "New replacement content" },
                        "replace_all": { "type": "boolean", "description": "Replace every place where old_text is, such as when renaming (default false)" }
                    },
                    "required": ["path", "old_text", "new_text"]
                }
            }
        }));
    }

    if has("research_record") {
        defs.push(super::research::record_definition());
    }
    if has("research_recall") {
        defs.push(super::research::recall_definition());
    }
    if has("python_exec") {
        defs.push(super::python::definition());
    }

    if has("write_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Creates or overwrites a whole file inside the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path of the file" },
                        "content": { "type": "string", "description": "Complete content of the file" }
                    },
                    "required": ["path", "content"]
                }
            }
        }));
    }

    if has("delete_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "delete_file",
                "description": "Deletes a file inside the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path of the file to delete" }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    if has("run_cmd") {
        let shell = if cfg!(target_os = "windows") {
            "PowerShell"
        } else {
            "sh"
        };
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "run_cmd",
                "description": format!("Runs a command with {shell} from the workspace root and waits for it to exit. Returns exit_code, stdout and stderr; there is no need to change directory or redirect the output. A server, watcher or anything that keeps running never exits here: start it with run_bg_cmd instead."),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "If the user gave an exact command, use that text without adding wrappers." },
                        "timeout": { "type": "integer", "description": "Seconds to wait for it (1-900, default 300). A command that takes longer goes on in the background and you are told when it ends." }
                    },
                    "required": ["command"]
                }
            }
        }));
    }

    if has("git_diff") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "git_diff",
                "description": "Shows the current git status and git diff of the workspace (or of one file).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Optional file to filter the diff" }
                    }
                }
            }
        }));
    }

    if has("web_search") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Searches the Internet for technical information, documentation or errors. The engine does not understand search operators: write plain keywords, without quotes, OR or site:. To read a specific page, use fetch_url on its address instead.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Plain keywords (no quotes, OR or site: operators)" }
                    },
                    "required": ["query"]
                }
            }
        }));
    }

    if has("fetch_url") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "fetch_url",
                "description": "Downloads and reads the clean text of a URL (documentation, APIs, pages).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "Full URL (https://...)" }
                    },
                    "required": ["url"]
                }
            }
        }));
    }

    if has("browser_action") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "browser_action",
                "description": "Controls a real, persistent browser (Edge/Chrome) with a live visual pointer: open URLs, list interactive elements, click, double-click, hover, drag and drop, attach files to uploads, type into inputs, press keys (also chords like Control+A), scroll (also inside panels), wait for an element/text/address instead of guessing delays, hand the browser to the user for a login or CAPTCHA (handoff), evaluate JS (async allowed), manage tabs, answer JavaScript dialogs, report downloads and new tabs, audit console/network errors and take screenshots.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["goto", "snapshot", "click", "dblclick", "hover", "drag", "set_files", "wait", "handoff", "type", "select", "press", "scroll", "evaluate", "screenshot", "tabs", "new_tab", "switch_tab", "close_tab", "close"],
                            "description": "Action to run in the browser"
                        },
                        "url": { "type": "string", "description": "URL to open (required for goto or the first action)" },
                        "selector": { "type": "string", "description": "What to act on. Best: a ref from the snapshot, like [3]. Also role=button[name=\"Save\"] (add >> nth=1 to pick one of several), text=Next, a CSS selector, or the visible text of a control" },
                        "text": { "type": "string", "description": "With handoff: what the user should do, in one sentence. Text to type (for type; the field is clicked, cleared and typed into like a person would), or the option to choose in a dropdown (for select: click cannot operate a native <select>)" },
                        "key": { "type": "string", "description": "Key or chord to press (Enter, Tab, Escape, ArrowDown, Control+A, Shift+Tab...)" },
                        "submit": { "type": "boolean", "description": "With type: press Enter after typing (to run a search)" },
                        "x": { "type": "number", "description": "With click/hover and no selector: horizontal position in CSS pixels from the left of the page (see 'viewport' in the result), for controls the element list cannot name" },
                        "y": { "type": "number", "description": "With click/hover and no selector: vertical position in CSS pixels from the top of the page" },
                        "direction": { "type": "string", "enum": ["down", "up", "left", "right"], "description": "Scroll direction" },
                        "to": { "type": "string", "description": "With drag: where to drop what selector picks up (a ref or locator)" },
                        "files": { "type": "array", "items": { "type": "string" }, "description": "With set_files: workspace-relative paths of the files to attach to the file input in selector" },
                        "until_url": { "type": "string", "description": "With wait: part of the page address to wait for (after a redirect or login)" },
                        "state": { "type": "string", "enum": ["visible", "hidden"], "description": "With wait: wait for the selector or text to appear (visible, default) or to go away (hidden)" },
                        "timeout": { "type": "number", "description": "With wait: milliseconds to wait at most (default 10000, max 60000)" },
                        "steps": { "type": "array", "items": { "type": "object" }, "description": "Several actions in one call (at most 12), each an object with the same fields as a single call, for example [{\"action\":\"type\",\"selector\":\"[3]\",\"text\":\"ana\"},{\"action\":\"click\",\"selector\":\"[4]\"}]. They run in order and stop at the first one that fails; you get the page as the last step left it. Refs stay valid for as long as their page does not reload, so use them from your latest snapshot. Do not batch steps that depend on seeing what the previous one changed. action may be left out of the outer call" },
                        "scope": { "type": "string", "enum": ["viewport", "full"], "description": "With snapshot: what to list. viewport (default) is what is on screen; full is the whole page. A ref in selector lists just that element and what is inside it (for example an iframe)" },
                        "tab": { "type": "string", "description": "Tab name from the result's tabs list (for example t2), for switch_tab and close_tab" },
                        "dialog": { "type": "string", "enum": ["accept", "dismiss"], "description": "Answer to a JavaScript dialog (alert/confirm/prompt) that blocks the page; for a prompt pass the answer in text" },
                        "amount": { "type": "number", "description": "With scroll: pixels to scroll (default 600). Use x and y to scroll a panel instead of the page" },
                        "script": { "type": "string", "description": "JS code to run (for evaluate)" },
                        "width": { "type": "number", "description": "See the page in a window of this width in CSS pixels, for this call only: 768 for a tablet, 390 for a phone. Repeat it in every call that needs it. Default: the normal window" },
                        "height": { "type": "number", "description": "With width: the height of that window" },
                        "screenshotPath": { "type": "string", "description": "Relative path where the PNG screenshot is saved" }
                    },
                    "required": []
                }
            }
        }));
    }

    if has("code_symbols") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "code_symbols",
                "description": "Finds definitions (class/struct/fn/function/method) and callers of a symbol in C++/Rust/TS/Python inside the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string", "description": "Name of the symbol, class or function" },
                        "path": { "type": "string", "description": "Optional subfolder to narrow the search" }
                    },
                    "required": ["symbol"]
                }
            }
        }));
    }

    if has("git_log") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "git_log",
                "description": "Shows the repository's latest commits (or the diff of one commit with 'commit') to audit regressions.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "count": { "type": "integer", "description": "Number of commits to list (default 15)" },
                        "path": { "type": "string", "description": "Optional subfolder or file" },
                        "commit": { "type": "string", "description": "Optional commit hash for git show" }
                    }
                }
            }
        }));
    }

    if has("debug_crash") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "debug_crash",
                "description": "Runs a binary or PoC with symbolised ASan/UBSan options (e.g. jsc, a test binary, a fuzzer target) and reports crashes, assertions and stack traces.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Full command to run (e.g. './WebKitBuild/Debug/bin/jsc poc.js')" },
                        "timeout_sec": { "type": "integer", "description": "Timeout in seconds (default 30)" }
                    },
                    "required": ["command"]
                }
            }
        }));
    }

    if has("differential_test") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "differential_test",
                "description": "Runs two commands (e.g. interpreter vs JIT, or two versions) and detects differences in exit_code or stdout (differential testing).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cmd_a": { "type": "string", "description": "First command (e.g. 'jsc --useJIT=false poc.js')" },
                        "cmd_b": { "type": "string", "description": "Second command (e.g. 'jsc --useJIT=true poc.js')" }
                    },
                    "required": ["cmd_a", "cmd_b"]
                }
            }
        }));
    }

    if has("binary_inspect") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "binary_inspect",
                "description": "Analyses an executable binary or library (PE .exe/.dll, ELF, Mach-O) Ghidra-style: headers, architecture, sections, entropy, imports/exports, strings, disassembly (objdump/llvm-objdump/dumpbin) or Ghidra Headless analysis (analyzeHeadless).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path of the binary to analyse" },
                        "mode": {
                            "type": "string",
                            "enum": ["summary", "strings", "disasm", "ghidra_headless"],
                            "description": "Mode: 'summary' (PE/ELF/Mach-O headers, sections, entropy, imports/symbols), 'strings' (ASCII/UTF-16 strings with an optional filter), 'disasm' (disassembly of a section or symbol), 'ghidra_headless' (runs Ghidra's analyzeHeadless if installed)"
                        },
                        "filter": { "type": "string", "description": "Optional filter (for 'strings') or function/symbol name (for 'disasm')" },
                        "ghidra_script": { "type": "string", "description": "Optional postScript for ghidra_headless" }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    if has("sql_query") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "sql_query",
                "description": "Runs a SQL query on SQLite (.db/.sqlite file) or PostgreSQL (connection string).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "engine": { "type": "string", "enum": ["sqlite", "postgres"], "description": "Database engine" },
                        "target": { "type": "string", "description": "Relative path of the .db/.sqlite file or a postgres://... URL" },
                        "query": { "type": "string", "description": "SQL query to run" }
                    },
                    "required": ["engine", "target", "query"]
                }
            }
        }));
    }

    if has("docker_exec") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "docker_exec",
                "description": "Runs a command in isolation inside an ephemeral Docker container with the workspace mounted at /workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "image": { "type": "string", "description": "Docker image (e.g. 'ubuntu:24.04', 'python:3.12-slim', 'node:22-alpine')" },
                        "command": { "type": "string", "description": "Command to run inside the container" }
                    },
                    "required": ["image", "command"]
                }
            }
        }));
    }

    defs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions_include_only_enabled_tools_with_valid_parameter_objects() {
        let enabled = vec!["read_file".to_string(), "write_file".to_string()];
        let definitions = tool_definitions(&enabled);
        assert_eq!(definitions.len(), 2);
        for definition in &definitions {
            assert_eq!(definition["type"], "function");
            assert!(definition["function"]["name"].as_str().is_some());
            assert_eq!(definition["function"]["parameters"]["type"], "object");
        }
        assert!(tool_definitions(&[]).is_empty());
        assert!(tool_definitions(&["not-a-tool".to_string()]).is_empty());
    }
}
