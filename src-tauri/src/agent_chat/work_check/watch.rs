//! What changed in the project during a turn, whoever changed it: a tool, a command or a script.
//! It is read from the files themselves, not from what the model says it did.

use super::*;
use crate::tools::search::{walk_project_within, Scope};
use std::collections::BTreeMap;

/// Above this the project is not watched whole, and only the edits of the tools are known.
const MAX_WATCHED_FILES: usize = 30_000;
const MAX_WATCH_TIME: Duration = Duration::from_secs(4);
/// Copies of the project's checks, kept in memory for the turn.
const MAX_CHECK_FILE: u64 = 2 * 1024 * 1024;
const MAX_CHECK_COPIES: usize = 32 * 1024 * 1024;

/// When each file was last written and its size.
pub(super) type Stamps = HashMap<String, (SystemTime, u64)>;

/// The project as it was before the turn changed anything.
pub(super) struct ProjectWatch {
    root: PathBuf,
    before: Option<Stamps>,
    /// The part of each file that checks the project: whole test files, and the test modules
    /// and scripts of the others.
    checks: BTreeMap<String, String>,
}

impl ProjectWatch {
    pub(super) fn begin(root: PathBuf) -> Self {
        let walked = walk_project_within(&root, Scope::Project, MAX_WATCHED_FILES, MAX_WATCH_TIME);
        let mut checks = BTreeMap::new();
        let mut kept = 0;
        for path in &walked.files {
            let file = root.join(path);
            if !may_hold_checks(path)
                || !fs::metadata(&file).is_ok_and(|meta| meta.len() <= MAX_CHECK_FILE)
            {
                continue;
            }
            let Some(text) = fs::read_to_string(&file)
                .ok()
                .and_then(|text| checks_in(path, &text))
            else {
                continue;
            };
            kept += text.len();
            if kept > MAX_CHECK_COPIES {
                break;
            }
            checks.insert(path.clone(), text);
        }
        let before = (!walked.partial).then(|| stamps_of(&root, &walked.files));
        Self {
            root,
            before,
            checks,
        }
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// The files as they are now; `None` when the project is too large to look at whole.
    pub(super) fn stamps(&self) -> Option<Stamps> {
        self.before.as_ref()?;
        let walked = walk_project_within(
            &self.root,
            Scope::Project,
            MAX_WATCHED_FILES,
            MAX_WATCH_TIME,
        );
        (!walked.partial).then(|| stamps_of(&self.root, &walked.files))
    }

    pub(super) fn changed_since_start(&self, now: &Option<Stamps>) -> Vec<String> {
        changed_code(&self.before, now)
    }

    /// The checks that existed before the turn and are now gone, changed or skipped. Adding new
    /// ones is not reported.
    pub(super) fn altered_checks(&self) -> Vec<String> {
        let mut altered: Vec<&String> = self
            .checks
            .iter()
            .filter(|(path, before)| {
                let now = fs::read_to_string(self.root.join(path)).unwrap_or_default();
                let now = checks_in(path, &now).unwrap_or_default();
                now != **before && weakened(before, &now)
            })
            .map(|(path, _)| path)
            .collect();
        if altered.iter().any(|path| !self.root.join(path).is_file()) {
            // A test file that only moved is still there.
            let walked = walk_project_within(
                &self.root,
                Scope::Project,
                MAX_WATCHED_FILES,
                MAX_WATCH_TIME,
            );
            let still_there = |path: &String| {
                let name = path.rsplit('/').next();
                walked.files.iter().any(|other| {
                    other.rsplit('/').next() == name
                        && fs::read_to_string(self.root.join(other)).is_ok_and(|text| {
                            checks_in(other, &text).as_ref() == self.checks.get(path)
                        })
                })
            };
            altered.retain(|path| self.root.join(path).is_file() || !still_there(path));
        }
        altered.into_iter().cloned().collect()
    }
}

fn stamps_of(root: &Path, files: &[String]) -> Stamps {
    files
        .iter()
        .filter_map(|path| {
            let meta = fs::metadata(root.join(path)).ok()?;
            Some((path.clone(), (meta.modified().ok()?, meta.len())))
        })
        .collect()
}

/// The files that differ between two moments and that a check could notice.
pub(super) fn changed_code(before: &Option<Stamps>, now: &Option<Stamps>) -> Vec<String> {
    let (Some(before), Some(now)) = (before, now) else {
        return Vec::new();
    };
    let written = now
        .iter()
        .filter(|(path, stamp)| before.get(*path) != Some(stamp));
    let deleted = before.iter().filter(|(path, _)| !now.contains_key(*path));
    let mut changed: Vec<String> = written
        .chain(deleted)
        .map(|(path, _)| path.clone())
        .filter(|path| is_code(path))
        .collect();
    changed.sort();
    changed
}

/// Documents and pictures cannot break a test.
pub(super) fn is_code(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    !matches!(
        extension,
        "md" | "txt"
            | "rst"
            | "adoc"
            | "log"
            | "pdf"
            | "docx"
            | "xlsx"
            | "pptx"
            | "csv"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "svg"
            | "ico"
            | "bmp"
            | "mp4"
            | "mp3"
    ) && !matches!(
        name.as_str(),
        "license" | "notice" | "authors" | ".gitignore" | ".gitattributes" | ".editorconfig"
    )
}

/// Whether a whole file is there to check the project.
fn is_test_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let stem = name.split('.').next().unwrap_or(name);
    let in_test_folder = lower.split('/').rev().skip(1).any(|folder| {
        matches!(
            folder,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e" | "__snapshots__"
        )
    });
    // `UserTest.java` but not `latest.java`.
    let class_name = path.rsplit('/').next().unwrap_or(path);
    let class_name = class_name.split('.').next().unwrap_or(class_name);
    in_test_folder
        || lower.starts_with(".github/workflows/")
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || class_name.ends_with("Test")
        || class_name.ends_with("Tests")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with(".snap")
        || [
            "jest.config",
            "vitest.config",
            "playwright.config",
            "karma.conf",
            ".mocharc",
        ]
        .iter()
        .any(|config| name.starts_with(config))
        || ["conftest.py", "pytest.ini", "tox.ini", "phpunit.xml"].contains(&name)
}

fn may_hold_checks(path: &str) -> bool {
    is_test_file(path)
        || path.ends_with(".rs")
        || path.ends_with("package.json")
        || path.ends_with("pyproject.toml")
}

/// The part of a file that checks the project, if any.
fn checks_in(path: &str, text: &str) -> Option<String> {
    let checks = if is_test_file(path) {
        text.to_owned()
    } else if path.ends_with(".rs") {
        rust_tests(text)
    } else if path.ends_with("package.json") {
        let manifest: Value = serde_json::from_str(text).ok()?;
        let scripts = manifest["scripts"].as_object()?;
        let checks = scripts.iter().filter(|(name, _)| {
            ["test", "lint", "check"]
                .iter()
                .any(|kind| name.contains(kind))
        });
        checks
            .map(|(name, script)| format!("{name}: {script}\n"))
            .collect()
    } else if path.ends_with("pyproject.toml") {
        section_lines(text, "[tool.pytest")
    } else {
        String::new()
    };
    (!checks.trim().is_empty()).then_some(checks)
}

/// The items under `#[cfg(test)]`, up to the line that closes each one at its own indent.
fn rust_tests(text: &str) -> String {
    let mut tests = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if !line.trim_start().starts_with("#[cfg(test)]") {
            continue;
        }
        let indent = &line[..line.len() - line.trim_start().len()];
        let mut opened = false;
        for line in lines.by_ref() {
            tests.push_str(line);
            tests.push('\n');
            let Some(code) = line.strip_prefix(indent) else {
                continue;
            };
            let starts_here = !code.starts_with([' ', '\t']) && !code.is_empty();
            if !opened && starts_here && !code.starts_with("#[") && !code.starts_with("//") {
                opened = true;
                if code.ends_with(';') || (code.contains('{') && code.ends_with('}')) {
                    break;
                }
            } else if opened && code.starts_with('}') {
                break;
            }
        }
    }
    tests
}

fn section_lines(text: &str, header: &str) -> String {
    let mut inside = false;
    text.lines()
        .filter(|line| {
            if line.starts_with('[') {
                inside = line.starts_with(header);
            }
            inside
        })
        .map(|line| format!("{line}\n"))
        .collect()
}

/// Whether something that was checked before is no longer checked the same way: a line that went
/// away or changed, or a new mark that skips tests.
fn weakened(before: &str, now: &str) -> bool {
    static SKIP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"#\[ignore|\bpytest\.(?:mark\.(?:skip|xfail)|skip)|\bunittest\.(?:skip|expectedFailure)",
            r"|\.(?:skip|only|todo|fixme)\s*\(|\bx(?:it|describe|test)\s*\(|\bt\.Skip",
            r"|@(?:Disabled|Ignore)\b|\[Ignore|\bSkip\s*="
        ))
        .expect("valid skip pattern")
    });
    let mut left: HashMap<&str, usize> = HashMap::new();
    for line in now.lines().map(str::trim).filter(|line| !line.is_empty()) {
        *left.entry(line).or_default() += 1;
    }
    for line in before
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        match left.get_mut(line) {
            Some(count) if *count > 0 => *count -= 1,
            _ => return true,
        }
    }
    left.iter()
        .any(|(line, count)| *count > 0 && SKIP.is_match(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn changes_are_seen_however_they_were_made_and_documents_do_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/a.rs", "fn a() {}");
        write(root, "src/b.rs", "fn b() {}");
        write(root, "README.md", "x");
        let watch = ProjectWatch::begin(root.to_owned());
        assert!(watch.changed_since_start(&watch.stamps()).is_empty());
        write(root, "src/a.rs", "fn a() { 1 }");
        write(root, "src/new.rs", "");
        write(root, "README.md", "longer");
        fs::remove_file(root.join("src/b.rs")).unwrap();
        let now = watch.stamps();
        assert_eq!(
            watch.changed_since_start(&now),
            ["src/a.rs", "src/b.rs", "src/new.rs"]
        );
        assert!(changed_code(&now, &watch.stamps()).is_empty());
    }

    #[test]
    fn weakened_checks_are_reported_and_new_ones_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let unit = "pub fn a() -> u8 { 1 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn one() {\n        assert_eq!(super::a(), 1);\n    }\n}\n\npub fn z() {}\n";
        write(root, "src/lib.rs", unit);
        write(root, "src/other.rs", unit);
        write(
            root,
            "tests/test_a.py",
            "def test_a():\n    assert a() == 1\n",
        );
        write(root, "tests/test_b.py", "def test_b():\n    assert b()\n");
        write(
            root,
            "tests/test_moved.py",
            "def test_c():\n    assert c()\n",
        );
        write(root, "web/app.test.ts", "it('works', () => {})\n");
        write(
            root,
            "package.json",
            r#"{"version": "1", "scripts": {"test": "vitest", "dev": "x"}}"#,
        );
        write(root, "latest.java", "x");
        let watch = ProjectWatch::begin(root.to_owned());
        assert!(watch.altered_checks().is_empty());

        // Code outside the tests, new tests and other scripts are ordinary work.
        write(
            root,
            "src/lib.rs",
            &unit.replace("{ 1 }", "{ 1 + 0 }").replace("z()", "y()"),
        );
        write(
            root,
            "tests/test_a.py",
            "def test_new():\n    pass\n\ndef test_a():\n    assert a() == 1\n",
        );
        write(
            root,
            "package.json",
            r#"{"version": "2", "scripts": {"test": "vitest", "dev": "y"}}"#,
        );
        write(root, "latest.java", "y");
        fs::create_dir_all(root.join("tests/unit")).unwrap();
        fs::rename(
            root.join("tests/test_moved.py"),
            root.join("tests/unit/test_moved.py"),
        )
        .unwrap();
        assert!(
            watch.altered_checks().is_empty(),
            "{:?}",
            watch.altered_checks()
        );

        write(
            root,
            "src/other.rs",
            &unit.replace("assert_eq!(super::a(), 1)", "assert!(true)"),
        );
        write(
            root,
            "tests/test_a.py",
            "@pytest.mark.skip\ndef test_a():\n    assert a() == 1\n",
        );
        fs::remove_file(root.join("tests/test_b.py")).unwrap();
        write(root, "web/app.test.ts", "it.skip('works', () => {})\n");
        write(root, "package.json", r#"{"scripts": {"test": "exit 0"}}"#);
        assert_eq!(
            watch.altered_checks(),
            [
                "package.json",
                "src/other.rs",
                "tests/test_a.py",
                "tests/test_b.py",
                "web/app.test.ts"
            ]
        );
    }

    #[test]
    fn a_test_module_ends_where_its_block_does() {
        let text = "#[cfg(test)]\nuse a::b;\nfn code() {}\nimpl X {\n    #[cfg(test)]\n    fn t() {\n        if x {\n        }\n    }\n    fn more() {}\n}\n#[cfg(test)]\n#[path = \"x.rs\"]\nmod tests;\nfn last() {}\n";
        assert_eq!(
            rust_tests(text),
            "use a::b;\n    fn t() {\n        if x {\n        }\n    }\n#[path = \"x.rs\"]\nmod tests;\n"
        );
    }
}
