//! The diagnostic log a user can read and attach to a problem report.

use std::io::Write;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: u64 = 86_400;
const RETENTION_DAYS: u64 = 7;
const DAILY_LIMIT: u64 = 4 * 1024 * 1024;

static DEBUG: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();
static LAST_CLEANUP: Mutex<Option<u64>> = Mutex::new(None);

fn log_directory() -> std::path::PathBuf {
    crate::paths::loors_data_dir().join("diagnostics")
}

pub(crate) fn record(level: &str, source: &str, message: &str) -> std::io::Result<()> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let day = timestamp.as_secs() / DAY;
    let Ok(mut cleanup) = LAST_CLEANUP.lock() else {
        return Ok(());
    };
    let directory = log_directory();
    std::fs::create_dir_all(&directory)?;
    if *cleanup != Some(day) {
        for entry in std::fs::read_dir(&directory)?.flatten() {
            let name = entry.file_name();
            let log_day = name
                .to_str()
                .and_then(|name| name.strip_prefix("loors-"))
                .and_then(|name| name.strip_suffix(".log"))
                .and_then(|day| day.parse::<u64>().ok());
            if log_day.is_some_and(|log_day| day.saturating_sub(log_day) >= RETENTION_DAYS)
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        *cleanup = Some(day);
    }

    let path = directory.join(format!("loors-{day}.log"));
    if path.symlink_metadata().is_ok_and(|meta| !meta.is_file()) {
        return Err(std::io::Error::other("Invalid diagnostics destination"));
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if file.metadata()?.len() >= DAILY_LIMIT {
        file.set_len(0)?;
    }
    let message: String = message
        .chars()
        .take(2048)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    writeln!(
        file,
        "{}.{:03} {level} [{source}] {message}",
        timestamp.as_secs(),
        timestamp.subsec_millis()
    )
}

/// An error as one log line: user folders masked and, when it is long, its beginning and its end,
/// because the output of a program that failed says why in the last lines.
pub(crate) fn reason(error: &str) -> String {
    const HEAD: usize = 160;
    const TAIL: usize = 800;
    let masked =
        regex::Regex::new(r#"(?i)/(?:home|users)/[^/\s"']+|[a-z]:[\\/]+users[\\/]+[^\\/\s"']+"#)
            .map(|re| re.replace_all(error, "<home>").into_owned())
            .unwrap_or_default();
    let line = masked.split_whitespace().collect::<Vec<_>>().join(" ");
    let length = line.chars().count();
    if length <= HEAD + TAIL {
        return line;
    }
    let head: String = line.chars().take(HEAD).collect();
    let tail: String = line.chars().skip(length - TAIL).collect();
    format!("{head} … {tail}")
}

fn debug_setting() -> &'static std::sync::atomic::AtomicBool {
    DEBUG.get_or_init(|| {
        std::sync::atomic::AtomicBool::new(
            std::env::var("LOORS_LOG_LEVEL").is_ok_and(|value| value.eq_ignore_ascii_case("debug")),
        )
    })
}

pub(crate) fn debug_enabled() -> bool {
    debug_setting().load(std::sync::atomic::Ordering::Relaxed)
}

#[tauri::command]
pub(crate) fn set_diagnostic_debug(enabled: bool) {
    debug_setting().store(enabled, std::sync::atomic::Ordering::Relaxed);
    let _ = record(
        "INFO",
        "desktop",
        if enabled {
            "Debug enabled"
        } else {
            "Debug disabled"
        },
    );
}

#[tauri::command]
pub(crate) fn read_diagnostics() -> Result<(bool, Vec<String>), String> {
    use std::io::{BufRead, BufReader};
    let directory = log_directory();
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / DAY;
    let mut recent = std::collections::VecDeque::with_capacity(250);
    for day in today.saturating_sub(RETENTION_DAYS - 1)..=today {
        let path = directory.join(format!("loors-{day}.log"));
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > DAILY_LIMIT + 16_384 {
            continue;
        }
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        for line in BufReader::new(file).split(b'\n') {
            let line = line.map_err(|error| error.to_string())?;
            if recent.len() == 250 {
                recent.pop_front();
            }
            recent.push_back(String::from_utf8_lossy(&line).into_owned());
        }
    }
    Ok((debug_enabled(), recent.into_iter().collect()))
}

#[tauri::command]
pub(crate) fn record_webview_diagnostic(level: String, event: String) {
    match level.as_str() {
        "DEBUG" if debug_enabled() => {}
        "INFO" | "WARN" | "ERROR" => {}
        _ => return,
    }
    let _ = record(&level, "webview", &event);
}

#[cfg(test)]
#[test]
fn a_reason_keeps_the_end_and_hides_user_folders() {
    assert_eq!(
        reason("cannot open /home/ana/models/a.gguf\n  or C:\\Users\\Ana\\b"),
        "cannot open <home>/models/a.gguf or <home>\\b"
    );
    let long = reason(&format!("exited {} out of memory", "x ".repeat(2000)));
    assert!(long.starts_with("exited") && long.ends_with("out of memory"));
    assert!(long.chars().count() < 1000);
}
