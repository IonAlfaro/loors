//! Where the warnings of the program go: standard error, one per line, with their level and the
//! module they come from. The app, which has no console, also keeps the important ones in its
//! diagnostic log.
//!
//! `LOORS_LOG_LEVEL` picks how much is written: `off`, `error`, `warn`, `info` (the default), `debug`
//! or `trace`. What a command answers is not a warning: it goes to standard output, from
//! `cli_bin` and `headless`.

use log::{Level, LevelFilter, Metadata, Record};
use std::io::Write;
use std::sync::OnceLock;

/// The crate this is, without which every line would carry the messages of the libraries too.
const OWN: &str = "loors_lib";

/// Receives the level, the module and the text of each warning and error.
type Keeper = fn(&str, &str, &str);

static KEEPER: OnceLock<Keeper> = OnceLock::new();

struct Output;

impl log::Log for Output {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level() && metadata.target().starts_with(OWN)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let module = module(record.target());
        let message = record.args().to_string();
        // Without a console, as in the installed app on Windows, there is nowhere to write.
        let _ = writeln!(
            std::io::stderr().lock(),
            "{}",
            line(record.level(), module, &message)
        );
        if let Some(keep) = KEEPER.get().filter(|_| record.level() <= Level::Warn) {
            keep(record.level().as_str(), module, &message);
        }
    }

    fn flush(&self) {}
}

/// The module of this crate a message comes from; empty for the crate itself.
fn module(target: &str) -> &str {
    target
        .strip_prefix(OWN)
        .unwrap_or(target)
        .trim_start_matches("::")
}

fn line(level: Level, module: &str, message: &str) -> String {
    let level = level.as_str().to_ascii_lowercase();
    if module.is_empty() {
        format!("[{level}] {message}")
    } else {
        format!("[{level}] {module}: {message}")
    }
}

fn wanted_level(setting: Option<&str>) -> LevelFilter {
    setting
        .and_then(|level| level.trim().parse().ok())
        .unwrap_or(LevelFilter::Info)
}

/// Starts writing warnings. Calling it again changes nothing.
pub fn init_logging() {
    if log::set_logger(&Output).is_ok() {
        log::set_max_level(wanted_level(
            std::env::var("LOORS_LOG_LEVEL").ok().as_deref(),
        ));
    }
}

/// Hands every warning and error to `keeper` as well.
#[cfg(feature = "desktop")]
pub(crate) fn keep_with(keeper: Keeper) {
    let _ = KEEPER.set(keeper);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_names_its_level_and_module() {
        assert_eq!(
            line(
                Level::Warn,
                module("loors_lib::triggers::email"),
                "left for later"
            ),
            "[warn] triggers::email: left for later"
        );
        assert_eq!(line(Level::Info, module(OWN), "ready"), "[info] ready");
    }

    #[test]
    fn an_unknown_level_keeps_the_default() {
        assert_eq!(wanted_level(Some(" ERROR ")), LevelFilter::Error);
        assert_eq!(wanted_level(Some("off")), LevelFilter::Off);
        assert_eq!(wanted_level(Some("loud")), LevelFilter::Info);
        assert_eq!(wanted_level(None), LevelFilter::Info);
    }
}
