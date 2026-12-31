//! Which command a project checks itself with, read from its own manifests.

use super::*;

/// Most checks run after a turn, one for each part of the project that changed.
const MAX_CHECKS: usize = 3;

/// The checks for the parts of the project these files belong to, each run from the workspace.
pub(super) fn checks_for(root: &Path, changed: &[String]) -> Vec<String> {
    let mut checks: Vec<String> = Vec::new();
    for file in changed {
        let mut folder = Path::new(file).parent();
        while let Some(rel) = folder {
            if let Some(command) = check_of_folder(root, rel) {
                let command = in_folder(rel, &command);
                if !checks.contains(&command) {
                    checks.push(command);
                }
                break;
            }
            folder = rel.parent();
        }
        if checks.len() == MAX_CHECKS {
            break;
        }
    }
    checks
}

/// Tools start in the workspace, so a check of an inner folder goes there first.
fn in_folder(rel: &Path, command: &str) -> String {
    let folder = rel.to_string_lossy().replace('\\', "/");
    if folder.is_empty() {
        command.to_owned()
    } else if cfg!(windows) {
        format!("cd '{}'; {command}", folder.replace('\'', "''"))
    } else {
        format!("cd '{}' && {command}", folder.replace('\'', r"'\''"))
    }
}

fn check_of_folder(root: &Path, rel: &Path) -> Option<String> {
    let folder = root.join(rel);
    let has = |name: &str| folder.join(name).is_file();
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
    if has("Cargo.toml") {
        return Some("cargo test".into());
    }
    if has("package.json") {
        if let Some(command) = javascript_check(root, &folder) {
            return Some(command);
        }
    }
    if has("deno.json") || has("deno.jsonc") {
        return Some("deno test".into());
    }
    if let Some(command) = python_check(root, rel) {
        return Some(command);
    }
    if has("go.mod") {
        return Some("go test ./...".into());
    }
    if folder_has(&folder, &[".sln", ".slnx", ".csproj", ".fsproj"]) {
        return Some("dotnet test".into());
    }
    let wrapper = |unix: &str, windows: &str, plain: &str| {
        let script = if cfg!(windows) { windows } else { unix };
        if has(script) {
            format!("./{script}")
        } else {
            plain.to_owned()
        }
    };
    if has("pom.xml") {
        return Some(format!("{} -q test", wrapper("mvnw", "mvnw.cmd", "mvn")));
    }
    if has("build.gradle") || has("build.gradle.kts") {
        return Some(format!(
            "{} test",
            wrapper("gradlew", "gradlew.bat", "gradle")
        ));
    }
    if has("mix.exs") {
        return Some("mix test".into());
    }
    if has("Package.swift") {
        return Some("swift test".into());
    }
    if has("composer.json") && read("composer.json").contains("\"test\"") {
        return Some("composer test".into());
    }
    if has("Gemfile") && folder.join("spec").is_dir() {
        return Some("bundle exec rspec".into());
    }
    let makefile = ["Makefile", "makefile", "GNUmakefile"];
    let tests = |text: String| text.lines().any(|line| line.starts_with("test:"));
    if makefile.iter().any(|name| tests(read(name))) {
        return Some("make test".into());
    }
    None
}

fn folder_has(folder: &Path, endings: &[&str]) -> bool {
    fs::read_dir(folder).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            endings.iter().any(|ending| name.ends_with(ending))
        })
    })
}

/// The folders from `folder` up to the workspace.
fn up_to_root<'a>(root: &'a Path, folder: &'a Path) -> impl Iterator<Item = &'a Path> {
    folder
        .ancestors()
        .take_while(move |parent| parent.starts_with(root))
}

/// The `test` script of a package, or its type check. `None` when it has neither, or when its
/// packages are not installed and nothing would run.
fn javascript_check(root: &Path, folder: &Path) -> Option<String> {
    let text = fs::read_to_string(folder.join("package.json")).ok()?;
    let manifest: Value = serde_json::from_str(&text).ok()?;
    let needs_packages = ["dependencies", "devDependencies"]
        .iter()
        .any(|kind| manifest[kind].as_object().is_some_and(|p| !p.is_empty()));
    let installed = up_to_root(root, folder).any(|parent| {
        ["node_modules", ".pnp.cjs"]
            .iter()
            .any(|name| parent.join(name).exists())
    });
    if needs_packages && !installed {
        return None;
    }
    // Scripts that keep watching never end.
    let usable = |script: &str| {
        !script.contains("no test specified")
            && !script.contains("react-scripts test")
            && !(script.contains("ng test") && !script.contains("--watch=false"))
            && !script
                .split_whitespace()
                .any(|word| matches!(word, "--watch" | "--watchAll" | "-w"))
    };
    let script = ["test", "typecheck", "type-check", "check-types"]
        .into_iter()
        .find(|name| manifest["scripts"][name].as_str().is_some_and(usable));
    if let Some(script) = script {
        return Some(format!("{} run {script}", package_manager(root, folder)));
    }
    // A project of references holds no files of its own: checking it proves nothing.
    let config = fs::read_to_string(folder.join("tsconfig.json")).unwrap_or_default();
    let typescript = up_to_root(root, folder).any(|parent| {
        parent
            .join("node_modules/typescript/package.json")
            .is_file()
    });
    (!config.is_empty() && !config.contains("\"references\"") && typescript)
        .then(|| "npx --no-install tsc --noEmit".into())
}

fn package_manager(root: &Path, folder: &Path) -> &'static str {
    let locks = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
        ("package-lock.json", "npm"),
    ];
    up_to_root(root, folder)
        .find_map(|parent| {
            locks
                .iter()
                .find(|(lock, _)| parent.join(lock).is_file())
                .map(|(_, manager)| *manager)
        })
        .unwrap_or("npm")
}

fn python_check(root: &Path, rel: &Path) -> Option<String> {
    let folder = root.join(rel);
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
    let is_test = |dir: &Path| {
        fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.ends_with(".py") && (name.starts_with("test") || name.ends_with("_test.py"))
            })
        })
    };
    let tests = ["tests", "test"]
        .into_iter()
        .find(|name| is_test(&folder.join(name)));
    let django = folder.join("manage.py").is_file();
    let configured = ["pytest.ini", "conftest.py"]
        .iter()
        .any(|name| folder.join(name).is_file())
        || [
            "pyproject.toml",
            "setup.cfg",
            "tox.ini",
            "requirements.txt",
            "requirements-dev.txt",
        ]
        .iter()
        .any(|name| read(name).contains("pytest"));
    if tests.is_none() && !is_test(&folder) && !django && !configured {
        return None;
    }
    let python = python_of(root, rel);
    Some(if configured {
        format!("{python} -m pytest -q")
    } else if django {
        format!("{python} manage.py test")
    } else if let Some(tests) = tests {
        format!("{python} -m unittest discover -s {tests}")
    } else {
        format!("{python} -m unittest")
    })
}

/// The interpreter of the project's own environment when it has one.
fn python_of(root: &Path, rel: &Path) -> String {
    let folder = root.join(rel);
    if folder.join("uv.lock").is_file() {
        return "uv run python".into();
    }
    if folder.join("poetry.lock").is_file() {
        return "poetry run python".into();
    }
    let program = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    };
    for (above, parent) in up_to_root(root, &folder).enumerate() {
        for environment in [".venv", "venv"] {
            if parent.join(environment).join(program).is_file() {
                return format!("./{}{environment}/{program}", "../".repeat(above));
            }
        }
    }
    if cfg!(windows) { "python" } else { "python3" }.into()
}

/// Whether a command that exited with 0 proves that the project's tests or types are fine: it
/// has to be a test run whose exit code is its own.
pub(super) fn is_check(command: &str) -> bool {
    static RUNNER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?:^|\s)(?:",
            r"(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?(?:test|typecheck|type-check|check-types)\b",
            r"|(?:npx|bunx|pnpm\s+exec)\s+(?:--\S+\s+)*(?:vitest|jest|mocha|ava|playwright\s+test|tsc)\b",
            r"|(?:vitest|jest|mocha|pytest|tox|nox|phpunit|rspec|ctest)(?:\s|$)",
            r"|\S*python[\d.]*(?:\.exe)?\s+(?:-m\s+(?:pytest|unittest)|manage\.py\s+test)\b",
            r"|cargo\s+(?:test|nextest)\b|go\s+test\b|dotnet\s+test\b|deno\s+test\b",
            r"|mix\s+test\b|swift\s+test\b|composer\s+test\b|node\s+--test\b",
            r"|\S*(?:mvnw?|gradlew?)(?:\.\w+)?\s+(?:\S+\s+)*(?:\S*:)?(?:test|check|verify)\b",
            r"|make\s+(?:\S+\s+)*(?:test|check)\b",
            r")"
        ))
        .expect("valid test runner pattern")
    });
    if command.contains("||") {
        return false;
    }
    let mut steps: Vec<&str> = command
        .split(['\n', ';'])
        .flat_map(|step| step.split("&&"))
        .map(str::trim)
        .filter(|step| !step.is_empty())
        .collect();
    // PowerShell keeps the exit code of the last program, which its own cmdlets do not replace.
    if cfg!(windows) {
        let prints = |step: &&str| {
            ["echo ", "write-host ", "write-output ", "\""]
                .iter()
                .any(|start| step.to_lowercase().starts_with(start))
        };
        while steps.last().is_some_and(prints) {
            steps.pop();
        }
    }
    let Some(last) = steps.last() else {
        return false;
    };
    let mut stages = last.split('|').map(str::trim);
    let run = stages.next().unwrap_or_default();
    let harmless = |stage: &str| {
        let stage = stage.to_lowercase();
        cfg!(windows)
            && !stage.contains("-first")
            && ["select-object", "select-string", "out-string", "tee-object"]
                .iter()
                .any(|cmdlet| stage.starts_with(cmdlet))
    };
    !run.ends_with('&') && RUNNER.is_match(run) && stages.all(harmless)
}

/// Why a check did not really check anything, when its output says so.
pub(super) fn did_not_run(exit_code: Option<i32>, output: &str) -> Option<&'static str> {
    const NO_TESTS: &[&str] = &[
        "Ran 0 tests in",
        "NO TESTS RAN",
        "No test files found",
        "No tests found",
        "no tests ran in",
        "collected 0 items",
    ];
    const MISSING: &[&str] = &[
        "is not recognized as",
        "CommandNotFoundException",
        "command not found",
        "No module named pytest",
        "No module named 'pytest'",
        "Missing script:",
        "could not determine executable to run",
    ];
    let says = |texts: &[&str]| texts.iter().any(|text| output.contains(text));
    if says(NO_TESTS) {
        Some("it found no tests")
    } else if exit_code == Some(127) || (exit_code != Some(0) && says(MISSING)) {
        Some("the program it needs is not installed")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    fn checks(files: &[(&str, &str)], changed: &[&str]) -> Vec<String> {
        let dir = project(files);
        let changed: Vec<String> = changed.iter().map(|path| path.to_string()).collect();
        checks_for(dir.path(), &changed)
    }

    fn inside(folder: &str, command: &str) -> String {
        in_folder(Path::new(folder), command)
    }

    #[test]
    fn each_changed_part_is_checked_with_its_nearest_manifest() {
        let files = [
            ("package.json", r#"{"scripts": {"test": "node --test"}}"#),
            ("src/app.js", ""),
            ("backend/Cargo.toml", "[package]"),
            ("backend/src/lib.rs", ""),
            ("backend/src/deep/more.rs", ""),
        ];
        assert_eq!(
            checks(
                &files,
                &[
                    "backend/src/lib.rs",
                    "backend/src/deep/more.rs",
                    "src/app.js"
                ]
            ),
            [inside("backend", "cargo test"), "npm run test".into()]
        );
        assert!(checks(&[("notes.html", "")], &["notes.html"]).is_empty());
    }

    #[test]
    fn a_package_is_checked_only_with_something_that_can_run_and_end() {
        let with = |manifest: &str, more: &[(&str, &str)]| {
            let mut files = vec![("package.json", manifest)];
            files.extend_from_slice(more);
            checks(&files, &["index.ts"])
        };
        let default = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#;
        assert!(with(default, &[]).is_empty());
        assert!(with(r#"{"scripts": {"test": "vitest --watch"}}"#, &[]).is_empty());
        let vitest = r#"{"scripts": {"test": "vitest"}, "devDependencies": {"vitest": "1"}}"#;
        assert!(with(vitest, &[]).is_empty(), "packages are not installed");
        let installed = ("node_modules/vitest/package.json", "{}");
        assert_eq!(
            with(vitest, &[installed, ("pnpm-lock.yaml", "")]),
            ["pnpm run test"]
        );
        let types = r#"{"scripts": {"typecheck": "tsc --noEmit"}}"#;
        assert_eq!(with(types, &[("yarn.lock", "")]), ["yarn run typecheck"]);
        let compiler = ("node_modules/typescript/package.json", "{}");
        assert_eq!(
            with("{}", &[compiler, ("tsconfig.json", "{}")]),
            ["npx --no-install tsc --noEmit"]
        );
        let references = ("tsconfig.json", r#"{"files": [], "references": []}"#);
        assert!(with("{}", &[compiler, references]).is_empty());
    }

    #[test]
    fn python_uses_the_runner_and_the_environment_of_the_project() {
        let python = if cfg!(windows) { "python" } else { "python3" };
        let run = |files: &[(&str, &str)]| checks(files, &["app/main.py"]).join("|");
        assert_eq!(run(&[("app/main.py", "")]), "");
        assert_eq!(
            run(&[("app/main.py", ""), ("tests/test_a.py", "")]),
            format!("{python} -m unittest discover -s tests")
        );
        assert_eq!(
            run(&[("app/main.py", ""), ("pyproject.toml", "[tool.pytest]")]),
            format!("{python} -m pytest -q")
        );
        let program = if cfg!(windows) {
            ".venv/Scripts/python.exe"
        } else {
            ".venv/bin/python"
        };
        assert_eq!(
            run(&[(program, ""), ("app/conftest.py", ""), ("app/main.py", "")]),
            inside("app", &format!("./../{program} -m pytest -q"))
        );
    }

    #[test]
    fn only_a_test_run_with_its_own_exit_code_counts() {
        for command in [
            "cargo test",
            "cargo test --lib search",
            "cd backend && cargo test",
            "CI=1 npm test",
            "npm run test",
            "npx --no-install tsc --noEmit",
            "python3 -m pytest -q tests/test_a.py",
            "./../.venv/bin/python -m unittest",
            "./gradlew :app:test",
            "make -j4 check",
        ] {
            assert!(is_check(command), "{command}");
        }
        for command in [
            "ls",
            "cargo build",
            "cargo test || true",
            "cargo test && git status",
            "cat pytest.ini",
            "pip install pytest-cov",
            "npm install jest-extended",
            "npm test &",
            "cargo test | Select-Object -First 5",
            "pytest | tail -5",
        ] {
            assert!(!is_check(command), "{command}");
        }
        let shortened = "cd a; cargo test 2>&1 | Select-Object -Last 30; echo done";
        assert_eq!(is_check(shortened), cfg!(windows));
    }

    #[test]
    fn a_check_that_checked_nothing_is_not_a_pass_nor_a_failure() {
        assert!(did_not_run(Some(0), "Ran 0 tests in 0.000s\n\nOK").is_some());
        assert!(did_not_run(Some(5), "no tests ran in 0.01s").is_some());
        assert!(did_not_run(Some(1), "No module named pytest").is_some());
        assert!(did_not_run(Some(127), "sh: mix: not found").is_some());
        assert!(did_not_run(Some(0), "5 passed").is_none());
        assert!(did_not_run(Some(101), "test result: FAILED. 1 failed").is_none());
    }
}
