//! Language-server diagnostics for the files the agent edits. A server is started for a
//! project the first time one of its files changes and kept warm while the agent works,
//! so each edit is answered with the compiler's view of the file a moment later, instead
//! of the model discovering the mistake steps later through a build.

mod client;
mod servers;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use client::LspClient;
use servers::ServerSpec;

/// Waiting for a server that has just started (it may still be loading the project).
const COLD_WAIT: Duration = Duration::from_secs(12);
/// Waiting for diagnostics from a server that is already running.
const WARM_WAIT: Duration = Duration::from_secs(5);
/// A server nobody used for this long is stopped.
const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// A server that failed to start is not tried again before this.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const MAX_LISTED: usize = 12;

enum Entry {
    Ready(Arc<LspClient>),
    Failed(Instant),
}

type Registry = tokio::sync::Mutex<HashMap<(PathBuf, &'static str), Entry>>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// `LOORS_AGENT_LSP=0` turns the feature off.
fn enabled() -> bool {
    !matches!(
        std::env::var("LOORS_AGENT_LSP").as_deref(),
        Ok("0" | "off" | "false" | "no")
    )
}

/// Stops servers that sat idle too long or died.
fn reap(map: &mut HashMap<(PathBuf, &'static str), Entry>) {
    map.retain(|_, entry| match entry {
        Entry::Ready(client) => {
            let idle = client
                .last_used
                .lock()
                .map_or(Duration::MAX, |t| t.elapsed());
            let keep = client.is_alive() && idle < IDLE_LIMIT;
            if !keep {
                client.shutdown();
            }
            keep
        }
        Entry::Failed(at) => at.elapsed() < RETRY_AFTER,
    });
}

/// The running server for this project, started if needed; `true` with it if it was
/// started just now.
async fn client_for(
    spec: &'static ServerSpec,
    root: &Path,
    workspace: &Path,
) -> Option<(Arc<LspClient>, bool)> {
    let key = (root.to_path_buf(), spec.name);
    let mut map = registry().lock().await;
    reap(&mut map);
    match map.get(&key) {
        Some(Entry::Ready(client)) => return Some((client.clone(), false)),
        Some(Entry::Failed(_)) => return None,
        None => {}
    }
    let started = match servers::find_command(spec, root, workspace) {
        Some((program, args)) => {
            LspClient::start(&program, args, root, (spec.init_options)(), COLD_WAIT).await
        }
        None => Err("not installed".into()),
    };
    match started {
        Ok(client) => {
            map.insert(key, Entry::Ready(client.clone()));
            Some((client, true))
        }
        Err(_) => {
            map.insert(key, Entry::Failed(Instant::now()));
            None
        }
    }
}

fn severity_name(severity: Option<i64>) -> &'static str {
    match severity {
        Some(2) => "warning",
        Some(3) => "info",
        Some(4) => "hint",
        _ => "error",
    }
}

/// The note for the model: the errors one per line, warnings only counted, since a model
/// asked to fix warnings tends to wander from its task.
fn format_report(server: &str, rel_path: &str, items: &[Value]) -> String {
    let severity = |d: &Value| d.get("severity").and_then(Value::as_i64);
    let errors: Vec<&Value> = items
        .iter()
        .filter(|d| severity(d).is_none_or(|s| s == 1))
        .collect();
    let warnings = items.iter().filter(|d| severity(d) == Some(2)).count();
    let warning_note = match warnings {
        0 => String::new(),
        1 => ", 1 warning".to_string(),
        n => format!(", {n} warnings"),
    };
    if errors.is_empty() {
        return format!("[Diagnostics from {server} for {rel_path}: no errors{warning_note}]");
    }
    let mut out = format!(
        "[Diagnostics from {server} for {rel_path}: {} error{}{warning_note}. Fix them before moving on, unless they were there before your change.]",
        errors.len(),
        if errors.len() == 1 { "" } else { "s" }
    );
    for d in errors.iter().take(MAX_LISTED) {
        let start = &d["range"]["start"];
        let line = start["line"].as_u64().unwrap_or(0) + 1;
        let col = start["character"].as_u64().unwrap_or(0) + 1;
        let message: String = d["message"]
            .as_str()
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let message: String = message.chars().take(300).collect();
        let code = match &d["code"] {
            Value::String(s) => format!(" [{s}]"),
            Value::Number(n) => format!(" [{n}]"),
            _ => String::new(),
        };
        out.push_str(&format!(
            "\n{line}:{col} {}{code}: {message}",
            severity_name(severity(d))
        ));
    }
    if errors.len() > MAX_LISTED {
        out.push_str(&format!("\n… and {} more", errors.len() - MAX_LISTED));
    }
    out
}

/// What the project's language server reports for `file` as it is on disk now, as a note
/// for the model; `None` when no server handles the file or none answered in time.
pub(crate) async fn diagnostics_for_file(workspace: &Path, file: &Path) -> Option<String> {
    if !enabled() {
        return None;
    }
    let spec = servers::spec_for(file)?;
    let metadata = tokio::fs::metadata(file).await.ok()?;
    if !metadata.is_file() || metadata.len() > 2 * 1024 * 1024 {
        return None;
    }
    let text = tokio::fs::read_to_string(file).await.ok()?;
    let root = servers::project_root(spec, workspace, file);
    let (client, cold) = client_for(spec, &root, workspace).await?;
    let (uri, version, after) = client
        .sync_file(file, servers::language_id(file), &text)
        .await?;
    let wait = if cold { COLD_WAIT } else { WARM_WAIT };
    let items = match client.pull_diagnostics(&uri, wait).await {
        Some(items) => items,
        None => client.diagnostics(&uri, version, after, wait).await?,
    };
    let rel = file
        .strip_prefix(workspace)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/");
    Some(format_report(spec.name, &rel, &items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn diag(line: u64, severity: i64, message: &str) -> Value {
        json!({
            "range": {"start": {"line": line, "character": 4}, "end": {"line": line, "character": 9}},
            "severity": severity,
            "message": message,
            "code": "E0308"
        })
    }

    #[test]
    fn the_report_lists_errors_and_only_counts_warnings() {
        let items = vec![
            diag(9, 1, "mismatched types\n expected `u32`"),
            diag(3, 2, "unused variable"),
            diag(20, 2, "unused import"),
        ];
        let report = format_report("rust-analyzer", "src/a.rs", &items);
        assert!(
            report
                .starts_with("[Diagnostics from rust-analyzer for src/a.rs: 1 error, 2 warnings."),
            "{report}"
        );
        assert!(
            report.contains("\n10:5 error [E0308]: mismatched types expected `u32`"),
            "{report}"
        );
        assert!(!report.contains("unused"), "{report}");
    }

    #[test]
    fn a_clean_file_says_so() {
        assert_eq!(
            format_report("clangd", "x.c", &[diag(1, 2, "w")]),
            "[Diagnostics from clangd for x.c: no errors, 1 warning]"
        );
        assert_eq!(
            format_report("clangd", "x.c", &[]),
            "[Diagnostics from clangd for x.c: no errors]"
        );
    }

    /// Stops the servers a test started under its workspace when the test ends, even
    /// if it fails. A server left running would keep its output pipe open, and on
    /// Windows tokio reads that pipe on a blocking thread that the test's runtime
    /// waits for when it shuts down: the test would never finish.
    struct StopServers(PathBuf);

    impl Drop for StopServers {
        fn drop(&mut self) {
            if let Ok(mut map) = registry().try_lock() {
                map.retain(|(root, _), entry| {
                    if !root.starts_with(&self.0) {
                        return true;
                    }
                    if let Entry::Ready(client) = entry {
                        client.shutdown();
                    }
                    false
                });
            }
        }
    }

    /// Runs only where clangd is installed: a real server, a real broken file.
    #[tokio::test]
    async fn clangd_reports_an_error_in_an_edited_file_and_its_fix() {
        let spec = servers::spec_for(Path::new("a.c")).unwrap();
        let ws = tempfile::tempdir().unwrap();
        let ws_path = ws.path().canonicalize().unwrap();
        if servers::find_command(spec, &ws_path, &ws_path).is_none() {
            eprintln!("clangd not installed; skipped");
            return;
        }
        let _stop = StopServers(ws_path.clone());
        let file = ws_path.join("main.c");
        std::fs::write(&file, "int main(void) { return undefined_name; }\n").unwrap();
        let report = diagnostics_for_file(&ws_path, &file)
            .await
            .expect("diagnostics");
        assert!(report.contains("1 error"), "{report}");
        assert!(report.contains("undefined_name"), "{report}");

        std::fs::write(&file, "int main(void) { return 0; }\n").unwrap();
        let report = diagnostics_for_file(&ws_path, &file)
            .await
            .expect("diagnostics");
        assert_eq!(report, "[Diagnostics from clangd for main.c: no errors]");
    }

    /// A file the server holds open and that then changes on disk behind its back (a
    /// command, a checkout) must not be judged from the old copy.
    #[tokio::test]
    async fn clangd_sees_an_open_header_that_changed_on_disk() {
        let spec = servers::spec_for(Path::new("a.c")).unwrap();
        let ws = tempfile::tempdir().unwrap();
        let ws_path = ws.path().canonicalize().unwrap();
        if servers::find_command(spec, &ws_path, &ws_path).is_none() {
            eprintln!("clangd not installed; skipped");
            return;
        }
        let _stop = StopServers(ws_path.clone());
        let header = ws_path.join("value.h");
        let main = ws_path.join("main.c");
        std::fs::write(&header, "#define VALUE 1\n").unwrap();
        std::fs::write(
            &main,
            "#include \"value.h\"\nint main(void) { return VALUE; }\n",
        )
        .unwrap();
        let report = diagnostics_for_file(&ws_path, &header)
            .await
            .expect("header");
        assert!(report.contains("no errors"), "{report}");
        let report = diagnostics_for_file(&ws_path, &main).await.expect("main");
        assert!(report.contains("no errors"), "{report}");

        // Changed without the agent's edit tools. The size changes too: clangd tells a new header
        // by its size and its date in whole seconds, and this may be the same second.
        std::fs::write(&header, "#define RENAMED 1\n").unwrap();
        std::fs::write(
            &main,
            "#include \"value.h\"\nint main(void) { return VALUE ; }\n",
        )
        .unwrap();
        let report = diagnostics_for_file(&ws_path, &main)
            .await
            .expect("main again");
        assert!(
            report.contains("1 error") && report.contains("VALUE"),
            "{report}"
        );
    }
}
