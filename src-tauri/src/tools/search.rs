//! Walking a project and searching its text the way a developer expects: what `.gitignore` leaves
//! out is left out, everything else is seen, and a search that skipped something says so.

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::*;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Guards for a huge tree. They are far above any ordinary repository.
const MAX_WALK_FILES: usize = 200_000;
const MAX_WALK_TIME: Duration = Duration::from_secs(20);
const MAX_SEARCH_TIME: Duration = Duration::from_secs(40);
/// Larger text files are logs and data dumps: they are not searched, and the answer says it.
const MAX_SEARCHED_BYTES: u64 = 16 * 1024 * 1024;
/// How much of a long line is shown around the match.
const LINE_WINDOW: usize = 400;

/// Folders that hold what tools download or rebuild, whether or not the project ignores them.
const REBUILT_DIRS: &[&str] = &["node_modules", "target", "__pycache__"];
/// Folders that usually hold build output. In a Git project `.gitignore` already decides.
const OUTPUT_DIRS: &[&str] = &["dist", "build", ".next"];

/// Which files of a project a walk returns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scope {
    /// Without what `.gitignore` leaves out.
    Project,
    /// Also ignored files, such as `.env` or build output.
    WithIgnored,
}

#[derive(Debug, Default)]
pub(crate) struct Walked {
    /// Relative to the folder walked, with `/`, in order.
    pub files: Vec<String>,
    /// The tree was too large to see whole.
    pub partial: bool,
}

/// Every file under `dir`, without following links.
pub(crate) fn walk_project(dir: &Path, scope: Scope) -> Walked {
    walk_project_within(dir, scope, MAX_WALK_FILES, MAX_WALK_TIME)
}

/// The same, giving up earlier: for work that is not worth a long wait.
pub(crate) fn walk_project_within(
    dir: &Path,
    scope: Scope,
    max_files: usize,
    max_time: Duration,
) -> Walked {
    let walked = walk_with(dir, scope, max_files, max_time);
    // A rule of a folder above, such as a home folder kept in Git with everything ignored, must
    // not make a project look empty.
    if scope == Scope::Project && walked.files.is_empty() {
        return walk_with(dir, Scope::WithIgnored, max_files, max_time);
    }
    walked
}

fn walk_with(dir: &Path, scope: Scope, max_files: usize, max_time: Duration) -> Walked {
    let in_git = dir.ancestors().any(|folder| folder.join(".git").exists());
    let ignoring = scope == Scope::Project;
    let skip_output = ignoring && !in_git;
    let walk = ignore::WalkBuilder::new(dir)
        .hidden(false)
        .follow_links(false)
        .require_git(in_git)
        .parents(ignoring && in_git)
        .ignore(ignoring)
        .git_ignore(ignoring)
        .git_global(ignoring)
        .git_exclude(ignoring)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |entry| {
            let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
            if entry.depth() == 0 || !is_dir {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            let skipped = |dirs: &[&str]| dirs.contains(&name.as_ref());
            !(name == ".git"
                || skipped(REBUILT_DIRS)
                || skipped(execution::SCAN_SKIPPED_HIDDEN_DIRS)
                || (skip_output && skipped(OUTPUT_DIRS)))
        })
        .build();
    let started = Instant::now();
    let mut walked = Walked::default();
    for entry in walk.flatten() {
        if walked.files.len() >= max_files || started.elapsed() > max_time {
            walked.partial = true;
            break;
        }
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(dir) {
            walked.files.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    walked
}

/// Name patterns such as `*.rs`, `src/**/*.ts` or `*.{ts,tsx}`; several are separated by commas,
/// and `!` before one leaves those files out.
pub(crate) struct NameFilter {
    wanted: Option<GlobSet>,
    unwanted: GlobSet,
}

impl NameFilter {
    pub(crate) fn new(patterns: &str) -> Result<Self, String> {
        let (mut wanted, mut unwanted) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        let mut any = false;
        for pattern in split_patterns(patterns) {
            let (set, pattern) = match pattern.strip_prefix('!') {
                Some(rest) => (&mut unwanted, rest.trim()),
                None => {
                    any = true;
                    (&mut wanted, pattern)
                }
            };
            let pattern = pattern.replace('\\', "/");
            let pattern = pattern.trim_start_matches("./").trim_start_matches('/');
            // Without a folder it names files wherever they are; a folder means what is in it.
            let anywhere = if pattern.contains('/') {
                pattern.to_owned()
            } else {
                format!("**/{pattern}")
            };
            for glob in [
                anywhere.clone(),
                format!("{}/**", anywhere.trim_end_matches('/')),
            ] {
                set.add(
                    GlobBuilder::new(&glob)
                        .case_insensitive(true)
                        .literal_separator(true)
                        .build()
                        .map_err(|e| format!("Invalid file pattern '{pattern}': {e}"))?,
                );
            }
        }
        let build = |set: GlobSetBuilder| set.build().map_err(|e| e.to_string());
        Ok(Self {
            wanted: any.then(|| build(wanted)).transpose()?,
            unwanted: build(unwanted)?,
        })
    }

    pub(crate) fn matches(&self, path: &str) -> bool {
        self.wanted.as_ref().is_none_or(|set| set.is_match(path)) && !self.unwanted.is_match(path)
    }
}

/// Splits at the commas outside braces: `*.{ts,tsx}, *.css` is two patterns.
fn split_patterns(patterns: &str) -> Vec<&str> {
    let (mut depth, mut from, mut found) = (0usize, 0, Vec::new());
    for (at, c) in patterns.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                found.push(&patterns[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    found.push(&patterns[from..]);
    found.retain(|pattern| !pattern.trim().is_empty());
    found.into_iter().map(str::trim).collect()
}

/// The text of a file, or `None` when it is binary. Old files that are not UTF-8 are read as
/// Windows-1252, and UTF-16 (what PowerShell writes) by its mark.
fn text_of(bytes: Vec<u8>) -> Option<String> {
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(&bytes) {
        return Some(encoding.decode(&bytes).0.into_owned());
    }
    if bytes.iter().take(8_000).any(|&byte| byte == 0) {
        return None;
    }
    Some(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => encoding_rs::WINDOWS_1252
            .decode(error.as_bytes())
            .0
            .into_owned(),
    })
}

pub(crate) struct Query {
    pub regex: regex::Regex,
    /// Lines shown before and after each match.
    pub context: usize,
    /// Most matches shown.
    pub limit: usize,
}

impl Query {
    /// `pattern` as a regular expression, or as plain text when it is not a valid one.
    pub(crate) fn new(
        pattern: &str,
        case_sensitive: bool,
        context: usize,
        limit: usize,
    ) -> Result<Self, String> {
        let build = |pattern: &str| {
            regex::RegexBuilder::new(pattern)
                .case_insensitive(!case_sensitive)
                .build()
        };
        let regex = build(pattern)
            .or_else(|_| build(&regex::escape(pattern)))
            .map_err(|e| format!("Invalid search pattern: {e}"))?;
        Ok(Self {
            regex,
            context,
            limit,
        })
    }

    /// Adds to `found` the matching lines of a text as `name:line: text`, with the lines around
    /// them as `name-line- text`. `label` says which page or slide starts at a line.
    pub(crate) fn search(
        &self,
        name: &str,
        text: &str,
        label: impl Fn(&str) -> Option<String>,
        found: &mut Found,
    ) {
        let lines: Vec<&str> = text.lines().collect();
        let mut next = 0;
        let mut tag: Option<String> = None;
        for (at, line) in lines.iter().enumerate() {
            if let Some(started) = label(line.trim()) {
                tag = Some(started);
            }
            let Some(hit) = self.regex.find(line) else {
                continue;
            };
            if found.matches >= self.limit {
                found.cut = true;
                return;
            }
            found.matches += 1;
            let first = next.max(at.saturating_sub(self.context));
            for (before, line) in lines.iter().enumerate().take(at).skip(first) {
                found.lines.push(format!(
                    "{name}-{}- {}",
                    before + 1,
                    window(line.trim_end(), 0)
                ));
            }
            let place = tag.as_ref().map(|t| format!("{t} ")).unwrap_or_default();
            let text = if self.context == 0 {
                let indent = line.len() - line.trim_start().len();
                window(line.trim(), hit.start().saturating_sub(indent))
            } else {
                window(line.trim_end(), hit.start())
            };
            found
                .lines
                .push(format!("{name}:{}: {place}{text}", at + 1));
            next = at + 1;
            // The lines after it, up to the next match, which is shown as one.
            for (after, line) in lines.iter().enumerate().skip(at + 1).take(self.context) {
                if self.regex.is_match(line) {
                    break;
                }
                found.lines.push(format!(
                    "{name}-{}- {}",
                    after + 1,
                    window(line.trim_end(), 0)
                ));
                next = after + 1;
            }
        }
    }
}

/// A long line cut to what is around the match, which in a minified file is the only useful part.
fn window(line: &str, at: usize) -> String {
    let total = line.chars().count();
    if total <= LINE_WINDOW {
        return line.to_owned();
    }
    let at = line[..line.floor_char_boundary(at)].chars().count();
    let from = at.saturating_sub(LINE_WINDOW / 4).min(total - LINE_WINDOW);
    let cut: String = line.chars().skip(from).take(LINE_WINDOW).collect();
    let start = if from > 0 { "…" } else { "" };
    let end = if from + LINE_WINDOW < total {
        "…"
    } else {
        ""
    };
    format!("{start}{cut}{end}")
}

#[derive(Debug, Default)]
pub(crate) struct Found {
    pub lines: Vec<String>,
    pub matches: usize,
    /// There are more matches than the limit.
    pub cut: bool,
    /// Files left out for their size.
    pub too_large: usize,
    /// Some files were not reached in time.
    pub partial: bool,
}

/// Searches text files with several threads. `files` pairs the name to show with the path.
pub(crate) fn search_files(files: &[(String, PathBuf)], query: &Query) -> Found {
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8));
    let started = Instant::now();
    let too_large = AtomicUsize::new(0);
    let read = |(name, path): &(String, PathBuf)| {
        let meta = fs::metadata(path).ok().filter(|meta| meta.is_file())?;
        if meta.len() > MAX_SEARCHED_BYTES {
            too_large.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let text = text_of(fs::read(path).ok()?)?;
        let any = text.lines().any(|line| query.regex.is_match(line));
        any.then(|| (name.clone(), text))
    };
    let mut found = Found::default();
    // In rounds, so that the answer keeps the order of the files and a common word does not
    // read the whole project.
    for round in files.chunks(workers * 64) {
        if found.cut {
            break;
        }
        if started.elapsed() > MAX_SEARCH_TIME {
            found.partial = true;
            break;
        }
        let matching: Vec<(String, String)> = std::thread::scope(|threads| {
            let parts: Vec<_> = round
                .chunks(round.len().div_ceil(workers))
                .map(|part| threads.spawn(|| part.iter().filter_map(read).collect::<Vec<_>>()))
                .collect();
            parts
                .into_iter()
                .flat_map(|part| part.join().unwrap_or_default())
                .collect()
        });
        for (name, text) in matching {
            if !found.cut {
                query.search(&name, &text, |_| None, &mut found);
            }
        }
    }
    found.too_large = too_large.into_inner();
    found
}
