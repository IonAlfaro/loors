#[cfg(unix)]
#[test]
fn file_tools_reject_links_outside_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), workspace.path().join("external")).unwrap();
    let root = workspace.path().to_str().unwrap();
    assert!(super::resolve_safe_path(root, "external/new-file").is_err());
    assert!(super::resolve_safe_path(root, "local/new-file").is_ok());
}
use super::*;
use serde_json::{json, Value};
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[tokio::test]
async fn lists_and_searches_say_when_they_were_cut() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let fill = |count: usize| {
        for n in 0..count {
            std::fs::write(workspace.path().join(format!("f{n}.txt")), "word").unwrap();
        }
    };
    let calls = [
        ("list_files", json!({"path": "."})),
        ("list_files", json!({"path": ".", "recursive": true})),
        ("find_files", json!({"pattern": "f"})),
        ("grep_search", json!({"pattern": "word"})),
    ];
    for (files, cut) in [(80, false), (260, true)] {
        fill(files);
        for (tool, args) in &calls {
            let text = execute_tool(root, tool, args).await;
            assert_eq!(
                text.contains("[Partial"),
                cut,
                "{files} files, {tool}: {text}"
            );
        }
    }
}

#[tokio::test]
async fn document_tools_write_and_read_csv_with_quoted_fields() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let args = json!({
        "path": "data.csv",
        "columns": ["name", "note", "total"],
        "rows": [
            {"total": 42, "name": "Résumé, Q4", "note": "Said \"yes\"\nAfter"},
            {"name": "Empty", "total": null}
        ]
    });
    let result = execute_tool(root, "create_csv", &args).await;
    assert_eq!(
        serde_json::from_str::<Value>(&result).unwrap(),
        json!({"path": "data.csv"})
    );
    let path = workspace.path().join("data.csv");
    assert_eq!(
        docs::read_document_or_text(&path).await.unwrap(),
        "name,note,total\r\n\"Résumé, Q4\",\"Said \"\"yes\"\"\nAfter\",42\r\nEmpty,\"\",\"\"\r\n"
    );
    let read = execute_tool(root, "read_file", &json!({ "path": "data.csv" })).await;
    assert!(read.contains("\"Résumé, Q4\""));
}

#[tokio::test]
async fn document_tools_generate_and_read_excel_and_word() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let report = json!({
        "title": "Production report",
        "sections": [{
            "heading": "Resultados",
            "paragraphs": ["Résumé & control."],
            "table": { "headers": ["Metric", "Value"], "rows": [["Total", "42"]] }
        }]
    });
    for (tool, args, expected) in [
        (
            "create_excel",
            json!({
                "path": "data.xlsx",
                "rows": [
                    {"id": 42, "title": "Résumé & control.", "active": true},
                    {"id": 43, "title": "=1+1"}
                ],
                "columns": ["title", "id", "active"]
            }),
            "Résumé & control.",
        ),
        (
            "create_word",
            json!({ "path": "informe.docx", "content": report }),
            "Production report",
        ),
    ] {
        let path = args["path"].as_str().unwrap();
        let result = execute_tool(root, tool, &args).await;
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            json!({"path": path}),
            "{result}"
        );
        let read = execute_tool(root, "read_file", &json!({"path": path})).await;
        assert!(read.contains(expected), "{tool}: {read}");
        assert!(read.contains("42"), "{tool}: {read}");

        let duplicate = execute_tool(root, tool, &args).await;
        assert!(serde_json::from_str::<Value>(&duplicate).unwrap()["error"].is_string());
    }
    let file = fs::File::open(workspace.path().join("data.xlsx")).unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(
        &mut zip.by_name("xl/worksheets/sheet1.xml").unwrap(),
        &mut xml,
    )
    .unwrap();
    assert!(xml.contains("<c><v>42</v></c>"));
    assert!(xml.contains("<c t=\"b\"><v>1</v></c>"));
    assert!(xml.contains(">=1+1</t>") && !xml.contains("<f>"));
}

#[tokio::test]
#[ignore = "Requires permission to launch an installed Chromium-based browser"]
async fn document_tools_generate_and_read_pdf() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let result = execute_tool(
        root,
        "create_pdf",
        &json!({
            "path": "informe.pdf",
            "content": {
                "title": "Production report",
                "sections": [{
                    "heading": "Resultados",
                    "paragraphs": ["Résumé & control."],
                    "table": { "headers": ["Metric", "Value"], "rows": [["Total", "42"]] }
                }]
            }
        }),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&result).unwrap(),
        json!({"path": "informe.pdf"}),
        "{result}"
    );
    let read = execute_tool(root, "read_file", &json!({"path": "informe.pdf"})).await;
    assert!(read.contains("Production report"), "{read}");
    assert!(read.contains("Résumé & control."), "{read}");
    assert!(read.contains("42"), "{read}");
}

#[tokio::test]
async fn file_read_distinguishes_missing_files_from_empty_files() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    fs::write(root.path().join("empty.txt"), "").unwrap();
    let missing = json!({"path": "missing.txt"});
    let error = execute_tool_result_cancellable(workspace, "read_file", &missing, None).await;
    assert_eq!(error.status, ToolStatus::Failed);
    assert_eq!(
        execute_tool(workspace, "read_file", &missing).await,
        error.into_message()
    );
    let empty = execute_tool_result_cancellable(
        workspace,
        "read_file",
        &json!({"path": "empty.txt"}),
        None,
    )
    .await;
    assert_eq!(empty.status, ToolStatus::Success);
    assert!(empty.output.is_empty());
}

#[tokio::test]
async fn typed_file_results_distinguish_payload_from_failures_and_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    fs::write(
        root.path().join("Error.txt"),
        "exit_code: 0\nError: content",
    )
    .unwrap();
    let listing = execute_tool_result_cancellable(workspace, "list_files", &json!({}), None).await;
    assert_eq!(listing.status, ToolStatus::Success);
    assert!(listing.output.contains("Error.txt"));
    let read = execute_tool_result_cancellable(
        workspace,
        "read_file",
        &json!({"path": "Error.txt"}),
        None,
    )
    .await;
    assert_eq!(read.status, ToolStatus::Success);
    assert!(read.output.contains("Error: content"));
    let missing_edit = execute_tool_result_cancellable(
        workspace,
        "edit_file",
        &json!({
            "path": "Error.txt", "old_text": "does not exist", "new_text": "replacement"
        }),
        None,
    )
    .await;
    assert_eq!(missing_edit.status, ToolStatus::Failed);
    let cancel = Arc::new(AtomicBool::new(true));
    let cancelled = execute_tool_result_cancellable(
        workspace,
        "write_file",
        &json!({
            "path": "cancelled.txt", "content": "must not be written"
        }),
        Some(&cancel),
    )
    .await;
    assert_eq!(cancelled.status, ToolStatus::Cancelled);
    assert!(!root.path().join("cancelled.txt").exists());
}

#[tokio::test]
async fn every_catalog_tool_stops_before_dispatch_when_already_cancelled() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let names = [
        "binary_inspect",
        "browser_action",
        "code_symbols",
        "compare_documents",
        "create_csv",
        "create_excel",
        "create_pdf",
        "create_word",
        "debug_crash",
        "delete_file",
        "differential_test",
        "docker_exec",
        "edit_file",
        "fetch_url",
        "find_files",
        "git_diff",
        "git_log",
        "grep_search",
        "list_files",
        "read_file",
        "run_cmd",
        "sql_query",
        "web_search",
        "write_file",
    ];
    let enabled = names
        .iter()
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>();
    let definitions = tool_definitions(&enabled);
    assert_eq!(definitions.len(), names.len());

    let before = fs::read_dir(workspace.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    let cancel = Arc::new(AtomicBool::new(true));
    for definition in definitions {
        let name = definition["function"]["name"].as_str().unwrap();
        let result = execute_tool_result_cancellable(root, name, &json!({}), Some(&cancel)).await;
        assert!(
            matches!(result.status, ToolStatus::Cancelled | ToolStatus::Denied),
            "{name} returned {:?} before dispatch",
            result.status
        );
    }
    let after = fs::read_dir(workspace.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        after, before,
        "pre-cancelled tool dispatch changed its workspace"
    );
}

#[tokio::test]
async fn malformed_call_matrix_returns_typed_errors_without_workspace_mutations() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let cases = [
        ("list_files", json!({"path":"../escape"})),
        ("find_files", json!({})),
        ("grep_search", json!({})),
        ("create_excel", json!({})),
        ("create_csv", json!({})),
        ("create_word", json!({})),
        ("create_pdf", json!({})),
        ("read_file", json!({})),
        ("compare_documents", json!({})),
        ("edit_file", json!({})),
        ("write_file", json!({})),
        ("delete_file", json!({})),
        ("run_cmd", json!({})),
        ("git_diff", json!({"path":"../escape"})),
        ("fetch_url", json!({"url":"file:///etc/passwd"})),
        ("web_search", json!({})),
        // `browser_action` with no arguments is a valid snapshot, so it is not malformed input.
        ("code_symbols", json!({})),
        ("git_log", json!({})),
        ("debug_crash", json!({})),
        ("differential_test", json!({})),
        ("binary_inspect", json!({})),
        ("sql_query", json!({})),
        ("docker_exec", json!({})),
    ];
    let before = fs::read_dir(workspace.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    for (name, args) in cases {
        let result = execute_tool_result_cancellable(root, name, &args, None).await;
        let status = result.status.clone();
        let message = result.into_message();
        assert!(
            matches!(status, ToolStatus::Failed | ToolStatus::Denied),
            "{name} returned {:?} for malformed input: {}",
            status,
            message
        );
    }
    let after = fs::read_dir(workspace.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        after, before,
        "malformed tool calls mutated their workspace"
    );
}

#[cfg(not(windows))]
#[tokio::test]
async fn in_flight_command_cancellation_returns_cancelled_and_stops_the_process() {
    if commands::isolated_tools_required() {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancel);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        signal.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let result = execute_tool_result_cancellable(
        root,
        "run_cmd",
        &json!({"command":"sleep 30","timeout":60}),
        Some(&cancel),
    )
    .await;
    assert_eq!(result.status, ToolStatus::Cancelled);
    assert_eq!(fs::read_dir(workspace.path()).unwrap().count(), 0);
}

#[cfg(not(windows))]
#[tokio::test]
async fn command_timeout_is_a_typed_timeout_result() {
    if commands::isolated_tools_required() {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let result = execute_tool_result_cancellable(
        root,
        "run_cmd",
        &json!({"command":"sleep 5","timeout":1}),
        None,
    )
    .await;
    assert_eq!(result.status, ToolStatus::Timeout);
    assert_eq!(result.exit_code, None);
}
#[tokio::test]
async fn execution_failure_matrix_returns_typed_errors_without_workspace_mutations() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap();
    let cases = [
        ("read_file", json!({"path":"missing.txt"})),
        (
            "compare_documents",
            json!({"path_a":"missing-a.txt","path_b":"missing-b.txt"}),
        ),
        (
            "edit_file",
            json!({"path":"missing.txt","old_text":"old","new_text":"new"}),
        ),
        ("create_csv", json!({"path":"../escape.csv","rows":[]})),
        ("create_excel", json!({"path":"../escape.xlsx","rows":[]})),
        (
            "create_word",
            json!({"path":"../escape.docx","content":{"title":"x","sections":[]}}),
        ),
        (
            "create_pdf",
            json!({"path":"../escape.pdf","content":{"title":"x","sections":[]}}),
        ),
        (
            "sql_query",
            json!({"engine":"sqlite","target":"../escape.sqlite","query":"SELECT 1"}),
        ),
        (
            "binary_inspect",
            json!({"path":"../escape.bin","mode":"summary"}),
        ),
    ];
    let before = fs::read_dir(workspace.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    for (name, args) in cases {
        let result = execute_tool_result_cancellable(root, name, &args, None).await;
        let status = result.status.clone();
        let message = result.into_message();
        assert!(
            matches!(status, ToolStatus::Failed | ToolStatus::Denied),
            "{name} returned {status:?} for a failing execution: {message}"
        );
    }
    let after = fs::read_dir(workspace.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(after, before, "failed tools mutated their workspace");
    assert!(!workspace
        .path()
        .parent()
        .unwrap()
        .join("escape.csv")
        .exists());
    assert!(!workspace
        .path()
        .parent()
        .unwrap()
        .join("escape.xlsx")
        .exists());
    assert!(!workspace
        .path()
        .parent()
        .unwrap()
        .join("escape.docx")
        .exists());
    assert!(!workspace
        .path()
        .parent()
        .unwrap()
        .join("escape.pdf")
        .exists());
    assert!(!workspace
        .path()
        .parent()
        .unwrap()
        .join("escape.sqlite")
        .exists());
}
#[tokio::test]
async fn edit_file_and_read_file_line_ranges_work() {
    let dir = std::env::temp_dir().join("loors_tools_test");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let ws = dir.to_string_lossy().to_string();

    let write_res = execute_tool(
        &ws,
        "write_file",
        &json!({ "path": "hello.txt", "content": "line1\nline2\nline3\n" }),
    )
    .await;
    assert!(write_res.contains("written"));

    let edit_res = execute_tool(
        &ws,
        "edit_file",
        &json!({ "path": "hello.txt", "old_text": "line2", "new_text": "line2_edited" }),
    )
    .await;
    assert!(edit_res.contains("edited"));
    assert!(edit_res.contains("2 | line2_edited"));

    let read_res = execute_tool(
        &ws,
        "read_file",
        &json!({ "path": "hello.txt", "start_line": 2, "end_line": 2 }),
    )
    .await;
    assert!(read_res.contains("2 | line2_edited"));

    // Regression test for bug found by Loors self-audit: start_line > end_line must not panic
    let inverted_res = execute_tool(
        &ws,
        "read_file",
        &json!({ "path": "hello.txt", "start_line": 3, "end_line": 1 }),
    )
    .await;
    assert!(inverted_res.contains("Showing") || inverted_res.is_empty());

    let grep_res = execute_tool(&ws, "grep_search", &json!({ "pattern": "edited" })).await;
    assert!(grep_res.contains("hello.txt:2:"));

    // Fuzzy CRLF edit + compact diff check
    fs::write(dir.join("win.txt"), "alpha\r\n  beta  \r\ngamma\r\n").unwrap();
    let crlf_edit = execute_tool(
        &ws,
        "edit_file",
        &json!({ "path": "win.txt", "old_text": "beta", "new_text": "  beta_fixed" }),
    )
    .await;
    assert!(crlf_edit.contains("edited"));
    let after = fs::read_to_string(dir.join("win.txt")).unwrap();
    assert!(after.contains("\r\n"));
    let (diff, add, rem) = compute_compact_diff(Some("a\nb\nc"), Some("a\nb2\nc"), "win.txt");
    assert_eq!(add, 1);
    assert_eq!(rem, 1);
    assert!(diff.contains("+ b2"));

    let diff_res = execute_tool(
        &ws,
        "differential_test",
        &json!({ "cmd_a": "echo alpha", "cmd_b": "echo beta" }),
    )
    .await;
    assert!(diff_res.contains("\"mismatch\":true"));

    // Minimal ELF64 header + strings check for binary_inspect
    let mut fake_elf = vec![0u8; 128];
    fake_elf[0..4].copy_from_slice(b"\x7FELF");
    fake_elf[4] = 2; // ELF64
    fake_elf[5] = 1; // Little-Endian
    fake_elf[18] = 0x3E; // x86_64
    fake_elf.extend_from_slice(b"\0libcrypto.so.3\0VirtualAlloc\0https://example.org/c2\0");
    fs::write(dir.join("sample.bin"), &fake_elf).unwrap();

    let bin_sum = execute_tool(
        &ws,
        "binary_inspect",
        &json!({ "path": "sample.bin", "mode": "summary" }),
    )
    .await;
    assert!(bin_sum.contains("ELF64"));
    assert!(bin_sum.contains("x86_64"));
    assert!(bin_sum.contains("libcrypto.so.3"));
    assert!(bin_sum.contains("VirtualAlloc"));

    let bin_str = execute_tool(
        &ws,
        "binary_inspect",
        &json!({ "path": "sample.bin", "mode": "strings", "filter": "example.org" }),
    )
    .await;
    assert!(bin_str.contains("https://example.org/c2"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_files_panel_scan_reaches_the_top_level_even_when_a_subfolder_is_huge() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::write(root.join("README.md"), "x").unwrap();
    std::fs::create_dir_all(root.join("android/.gradle/caches")).unwrap();
    std::fs::create_dir_all(root.join("android/app")).unwrap();
    for i in 0..1800 {
        std::fs::write(root.join(format!("android/.gradle/caches/c{i}.bin")), "x").unwrap();
    }
    std::fs::write(root.join("android/app/Main.kt"), "x").unwrap();
    std::fs::create_dir_all(root.join("src/deep")).unwrap();
    std::fs::write(root.join("src/deep/lib.rs"), "x").unwrap();
    std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    std::fs::write(root.join("node_modules/pkg/index.js"), "x").unwrap();
    std::fs::create_dir_all(root.join(".git/objects")).unwrap();
    std::fs::write(root.join(".git/objects/ab"), "x").unwrap();

    let all = super::scan_project_files(root.to_str().unwrap(), "").unwrap();
    assert_eq!(all, ["README.md", "android/app/Main.kt", "src/deep/lib.rs"]);
    let found = super::scan_project_files(root.to_str().unwrap(), "LIB").unwrap();
    assert_eq!(found, ["src/deep/lib.rs"]);
}

/// Hidden files and folders left in a project are listed, so a project that looks empty
/// really is; only version control, Loors's state and tool caches stay out.
#[test]
fn the_files_panel_scan_lists_hidden_folders_but_not_caches() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::write(root.join(".run_tests.py"), "x").unwrap();
    std::fs::create_dir_all(root.join(".verify_a/tests")).unwrap();
    std::fs::write(root.join(".verify_a/tests/test_a.py"), "x").unwrap();
    std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
    std::fs::write(root.join(".github/workflows/ci.yml"), "x").unwrap();
    for skipped in [".git", ".loors", ".venv", ".pytest_cache"] {
        std::fs::create_dir_all(root.join(skipped)).unwrap();
        std::fs::write(root.join(skipped).join("f"), "x").unwrap();
    }

    let all = super::scan_project_files(root.to_str().unwrap(), "").unwrap();
    assert_eq!(
        all,
        [
            ".github/workflows/ci.yml",
            ".run_tests.py",
            ".verify_a/tests/test_a.py"
        ]
    );
}

#[tokio::test]
async fn searches_reach_deep_folders_and_a_missing_path_says_where_it_is() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let deep = root.join("android/app/src/main/kotlin/com/acme/android/ui/screens/home");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("HomeScreen.kt"), "fun HomeScreen() {}").unwrap();
    std::fs::create_dir_all(root.join("docs/audit/2026")).unwrap();
    std::fs::write(root.join("docs/audit/2026/INFORME.md"), "x").unwrap();
    let workspace = root.to_str().unwrap();
    let run = |name: &'static str, args: Value| async move {
        super::execute_tool(workspace, name, &args).await
    };

    let found = run("find_files", json!({ "pattern": "homescreen" })).await;
    assert!(found.contains("home/HomeScreen.kt"), "{found}");
    let hits = run("grep_search", json!({ "pattern": "fun HomeScreen" })).await;
    assert!(hits.contains("HomeScreen.kt:1"), "{hits}");
    let read = run("read_file", json!({ "path": "audit/2026/INFORME.md" })).await;
    assert!(
        read.contains("there is: docs/audit/2026/INFORME.md"),
        "{read}"
    );
    let listed = run("list_files", json!({ "path": "audit/2026" })).await;
    assert!(listed.contains("there is: docs/audit/2026"), "{listed}");
    let gone = run("read_file", json!({ "path": "src/Removed.java" })).await;
    assert!(gone.contains("nothing with that name"), "{gone}");
}

#[test]
fn an_edit_with_several_matches_changes_nothing_until_it_says_which() {
    let code = "fn a() {\n    return 0;\n}\nfn b() {\n    return 0;\n}\n";
    assert_eq!(
        apply_fuzzy_edit(code, "    return 0;", "    return 1;", false),
        Err(EditMismatch::Ambiguous(vec![2, 5]))
    );
    let one = apply_fuzzy_edit(
        code,
        "fn b() {\n    return 0;",
        "fn b() {\n    return 1;",
        false,
    );
    assert_eq!(
        one,
        Ok(AppliedEdit {
            text: "fn a() {\n    return 0;\n}\nfn b() {\n    return 1;\n}\n".into(),
            first_line: 3,
            replacements: 1,
        })
    );
    let all = apply_fuzzy_edit(code, "return 0", "return 1", true).unwrap();
    assert_eq!(all.text, code.replace("return 0", "return 1"));
    assert_eq!((all.first_line, all.replacements), (1, 2));
}

#[test]
fn ambiguous_edits_are_found_in_every_way_of_matching() {
    // Copies that overlap are still two places.
    assert_eq!(
        apply_fuzzy_edit("}\n}\n}\n", "}\n}\n", "}\n", false),
        Err(EditMismatch::Ambiguous(vec![1, 2]))
    );
    // Line endings that differ from the file.
    let crlf = "a\r\nb\r\na\r\nb\r\n";
    assert_eq!(
        apply_fuzzy_edit(crlf, "a\nb", "c", false),
        Err(EditMismatch::Ambiguous(vec![1, 3]))
    );
    assert_eq!(
        apply_fuzzy_edit(crlf, "a\nb", "c", true).unwrap().text,
        "c\r\nc\r\n"
    );
    // Indentation that differs: only a single place is accepted, also with replace_all.
    let indented = "if x:\n    go()\n    end()\nif y:\n        go()\n        end()\n";
    for all in [false, true] {
        assert_eq!(
            apply_fuzzy_edit(indented, "go()\n  end()", "stop()", all),
            Err(EditMismatch::Ambiguous(vec![2, 5]))
        );
    }
    assert_eq!(
        apply_fuzzy_edit("ñandú ñandú", "ñandú", "x", false),
        Err(EditMismatch::Ambiguous(vec![1, 1]))
    );
    for missing in ["zzz", ""] {
        assert_eq!(
            apply_fuzzy_edit("abc\n", missing, "x", true),
            Err(EditMismatch::NotFound)
        );
    }
}

#[tokio::test]
async fn edit_file_lists_the_places_and_replaces_them_all_only_on_request() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().to_str().unwrap();
    let file = root.path().join("main.c");
    let before = "int a(void) {\n    return 0;\n}\nint b(void) {\n    return 0;\n}\n";
    std::fs::write(&file, before).unwrap();
    let mut args = json!({
        "path": "main.c", "old_text": "return 0;", "new_text": "return 1;"
    });

    let refused = execute_tool_result_cancellable(workspace, "edit_file", &args, None).await;
    assert_eq!(refused.status, ToolStatus::Failed);
    let reason = refused.error.unwrap();
    assert!(reason.contains("in 2 places"), "{reason}");
    assert!(reason.contains("   2 |     return 0;"));
    assert!(reason.contains("   5 |     return 0;"));
    assert!(reason.contains("replace_all"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

    args["replace_all"] = json!(true);
    let done = execute_tool_result_cancellable(workspace, "edit_file", &args, None).await;
    assert_eq!(done.status, ToolStatus::Success);
    assert!(done.output.contains("2 matches replaced"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        before.replace("return 0;", "return 1;")
    );
}

/// A small project with ignored files, a build folder and two languages.
fn project_with_ignored_files(git: bool) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = project.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    if git {
        std::fs::create_dir(project.path().join(".git")).unwrap();
        write("build/tool.py", "needle in a tracked folder\n");
    }
    write(".gitignore", "*.log\n/generated/\n");
    write("src/.gitignore", "local.rs\n");
    write("src/main.rs", "one\ntwo\nlet needle = 1;\nfour\nfive\n");
    write("src/local.rs", "needle ignored below\n");
    write("src/web/app.ts", "const Needle = 2\n");
    write("trace.log", "needle in a log\n");
    write("generated/api.rs", "needle generated\n");
    write("node_modules/pkg/index.js", "needle in a package\n");
    project
}

#[tokio::test]
async fn searches_leave_out_what_the_project_ignores_unless_asked() {
    for git in [true, false] {
        let project = project_with_ignored_files(git);
        let root = project.path().to_str().unwrap();
        let search = |args: Value| async move { execute_tool(root, "grep_search", &args).await };

        let found = search(json!({"pattern": "needle"})).await;
        assert!(found.contains("src/main.rs:3: let needle = 1;"), "{found}");
        assert!(found.contains("src/web/app.ts:1:"), "{found}");
        assert_eq!(found.contains("build/tool.py"), git, "{found}");
        for left_out in ["local.rs", "trace.log", "generated", "node_modules"] {
            assert!(!found.contains(left_out), "git {git}, {left_out}: {found}");
        }
        let all = search(json!({"pattern": "needle", "include_ignored": true})).await;
        assert!(all.contains("trace.log:1:") && all.contains("generated/api.rs:1:"));
        assert!(!all.contains("node_modules"), "{all}");

        // Nothing found says that something was not looked at.
        let none = search(json!({"pattern": "in a log"})).await;
        assert!(none.contains("No matches") && none.contains("include_ignored"));
        // A folder asked for by name is searched, whatever the rules say about it.
        let inside = search(json!({"pattern": "needle", "path": "generated"})).await;
        assert!(inside.contains("generated/api.rs:1:"), "{inside}");

        let ignored = execute_tool(root, "find_files", &json!({"pattern": "trace"})).await;
        assert!(ignored.contains("left out by .gitignore") && ignored.contains("trace.log"));
        let listed = execute_tool(root, "list_files", &json!({"recursive": true})).await;
        assert!(listed.contains("src/main.rs") && !listed.contains("trace.log"));
    }
}

#[tokio::test]
async fn searches_can_be_narrowed_by_name_case_and_show_the_lines_around() {
    let project = project_with_ignored_files(true);
    let root = project.path().to_str().unwrap();
    let search = |args: Value| async move { execute_tool(root, "grep_search", &args).await };

    let rust = search(json!({"pattern": "needle", "glob": "*.{rs,py}, !build"})).await;
    assert!(rust.contains("main.rs") && !rust.contains("app.ts") && !rust.contains("tool.py"));
    let nested = search(json!({"pattern": "needle", "path": "src", "glob": "src/**/*.ts"})).await;
    assert!(nested.starts_with("src/web/app.ts:1:"), "{nested}");
    let exact = search(json!({"pattern": "Needle", "case_sensitive": true})).await;
    assert!(
        exact.contains("app.ts") && !exact.contains("main.rs"),
        "{exact}"
    );
    let around = search(json!({"pattern": "let needle", "context": 1})).await;
    assert_eq!(
        around,
        "src/main.rs-2- two\nsrc/main.rs:3: let needle = 1;\nsrc/main.rs-4- four"
    );
    // Not a valid expression: it is searched as it is written.
    std::fs::write(project.path().join("odd.txt"), "call foo(bar\n").unwrap();
    assert!(search(json!({"pattern": "foo(bar"}))
        .await
        .contains("odd.txt:1:"));

    let found = execute_tool(root, "find_files", &json!({"pattern": "src/**/*.ts"})).await;
    assert_eq!(found, "src/web/app.ts");
    let wrong = execute_tool(root, "find_files", &json!({"pattern": "src/{a"})).await;
    assert!(wrong.contains("Invalid file pattern"), "{wrong}");
}

#[tokio::test]
async fn searches_read_other_encodings_and_cut_long_lines_around_the_match() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().to_str().unwrap();
    let (old, _, _) = encoding_rs::WINDOWS_1252.encode("la contraseña está aquí\n");
    std::fs::write(project.path().join("old.txt"), &old).unwrap();
    let mut wide = vec![0xFF, 0xFE];
    wide.extend(
        "contraseña ancha\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    std::fs::write(project.path().join("wide.txt"), wide).unwrap();
    std::fs::write(project.path().join("data.bin"), b"\0\0contrase\xc3\xb1a").unwrap();
    let long = format!("{}contraseña{}", "á".repeat(5_000), "b".repeat(5_000));
    std::fs::write(project.path().join("min.js"), long).unwrap();

    let found = execute_tool(root, "grep_search", &json!({"pattern": "contraseña"})).await;
    assert!(
        found.contains("old.txt:1: la contraseña está aquí"),
        "{found}"
    );
    assert!(found.contains("wide.txt:1: contraseña ancha"), "{found}");
    assert!(!found.contains("data.bin"), "{found}");
    let cut = found
        .lines()
        .find(|line| line.starts_with("min.js"))
        .unwrap();
    assert!(
        cut.contains("contraseña") && cut.chars().count() < 450,
        "{cut}"
    );
}

#[test]
fn a_rule_of_a_folder_above_does_not_hide_a_whole_project() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".git")).unwrap();
    std::fs::write(home.path().join(".gitignore"), "*\n").unwrap();
    let project = home.path().join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/a.rs"), "x").unwrap();
    let walked = search::walk_project(&project, search::Scope::Project);
    assert_eq!(walked.files, ["src/a.rs"]);
}
