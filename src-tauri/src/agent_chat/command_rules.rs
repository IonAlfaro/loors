//! "Always allow" for terminal commands. It holds for one kind of command (`cargo test`, with
//! whatever follows) or for one exact command, never for the whole terminal. A command line is
//! only read here when what it runs can be told for sure; any other is asked every time.

use super::*;

const STARTS: &str = "run_cmd:starts:";
const EXACT: &str = "run_cmd:is:";

/// What "always allow" would add for this command, or nothing when it has to be asked each time.
pub(super) fn rules_for(workspace: &str, command: &str) -> Vec<String> {
    let mut rules = Vec::new();
    for rule in needed(workspace, command).unwrap_or_default() {
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    rules
}

/// Whether everything this command runs was already allowed.
pub(super) fn allows(allowed: &[String], workspace: &str, command: &str) -> bool {
    needed(workspace, command)
        .is_some_and(|rules| !rules.is_empty() && rules.iter().all(|rule| allowed.contains(rule)))
}

/// A rule as it is shown to a person.
pub(crate) fn shown(rule: &str) -> String {
    if let Some(start) = rule.strip_prefix(STARTS) {
        format!("{start} …")
    } else {
        let plain = rule
            .strip_prefix(EXACT)
            .or_else(|| rule.strip_prefix("fetch_url:"));
        plain.unwrap_or(rule).to_owned()
    }
}

/// One rule for each program of the command, but for those that do nothing by themselves.
fn needed(workspace: &str, command: &str) -> Option<Vec<String>> {
    let steps = read_steps(command)?;
    let mut rules = Vec::new();
    let mut trivial = Vec::new();
    // What an exact command does depends on where it runs.
    let mut folder = String::new();
    for step in &steps {
        let rule = match step.known_start() {
            Some(words) => format!("{STARTS}{}", step.text(words)),
            None => format!("{EXACT}{folder}{}", step.text(step.words.len())),
        };
        let moves = MOVES.contains(&step.program()?);
        if moves {
            folder.push_str(&step.text(step.words.len()));
            folder.push_str(" && ");
        }
        if step.only_shows() || (moves && step.stays_inside(workspace)) {
            trivial.push(rule);
        } else {
            rules.push(rule);
        }
    }
    Some(if rules.is_empty() { trivial } else { rules })
}

/// Programs that change the folder of what comes after them.
const MOVES: &[&str] = &[
    "cd",
    "chdir",
    "pushd",
    "popd",
    "sl",
    "Set-Location",
    "Push-Location",
    "Pop-Location",
];

/// Words of the shells themselves: what follows them is not an argument.
const SHELL_WORDS: &[&str] = &[
    "if", "then", "elif", "else", "elseif", "fi", "for", "foreach", "while", "until", "do", "done",
    "case", "esac", "in", "function", "filter", "select", "switch", "time", "try", "catch",
    "finally", "trap", "param", "begin", "process", "end", "coproc",
];

/// Programs that only read, or check the project, whatever they are given.
const READERS: &[&str] = &[
    "ls",
    "dir",
    "cat",
    "type",
    "head",
    "tail",
    "wc",
    "grep",
    "rg",
    "tree",
    "stat",
    "file",
    "du",
    "df",
    "pwd",
    "which",
    "whoami",
    "diff",
    "cmp",
    "jq",
    "find",
    "Get-ChildItem",
    "Get-Content",
    "Get-Item",
    "Get-Location",
    "Get-Command",
    "Select-String",
    "Test-Path",
    "Resolve-Path",
    "pytest",
    "jest",
    "vitest",
    "mocha",
    "tsc",
    "eslint",
    "prettier",
    "ruff",
    "mypy",
    "pyright",
    "black",
    "rustfmt",
    "gofmt",
    "phpunit",
    "rspec",
    "rubocop",
    "ctest",
];

/// Programs whose first argument says what they do, with the ones that can be allowed by name.
const SUBCOMMANDS: &[(&str, &[&str])] = &[
    (
        "cargo",
        &[
            "build", "check", "test", "clippy", "fmt", "run", "bench", "doc", "nextest", "tree",
            "metadata",
        ],
    ),
    (
        "git",
        &[
            "status",
            "diff",
            "log",
            "show",
            "blame",
            "add",
            "commit",
            "fetch",
            "ls-files",
            "rev-parse",
            "describe",
            "shortlog",
        ],
    ),
    ("npm", &["test"]),
    ("pnpm", &["test"]),
    ("yarn", &["test"]),
    ("bun", &["test"]),
    ("deno", &["test", "check", "lint", "fmt"]),
    ("go", &["build", "test", "vet", "fmt", "list"]),
    ("dotnet", &["build", "test", "format"]),
    ("mvn", &["test", "verify", "compile"]),
    ("gradle", &["test", "build", "check"]),
    ("swift", &["build", "test"]),
    ("flutter", &["test", "analyze"]),
    ("mix", &["test"]),
    ("composer", &["test"]),
];

/// Programs that run the tool named after these words, from the project's own packages.
const RUNNERS: &[&[&str]] = &[
    &["npx"],
    &["bunx"],
    &["uv", "run"],
    &["poetry", "run"],
    &["pipenv", "run"],
    &["bundle", "exec"],
    &["python", "-m"],
    &["python3", "-m"],
    &["py", "-m"],
];

/// Tools worth allowing by name behind a runner, on top of the readers.
const PROJECT_TOOLS: &[&str] = &["unittest", "playwright", "coverage"];

/// Options with which a reader or a check runs another program, or writes where it is told.
const ESCAPES: &[&str] = &[
    "--pre",
    "--output",
    "--ext-diff",
    "--exec",
    "--upload-pack",
    "--config",
    "--init-script",
    "-exec",
    "-execdir",
    "-ok",
    "-okdir",
    "-delete",
    "-fprint",
    "-fprint0",
    "-fprintf",
    "-fls",
    "-toolexec",
    "-vettool",
];

struct Word {
    /// As it is written.
    raw: String,
    /// Without its quotes.
    text: String,
    /// No quotes, variables or patterns: it is what it says.
    plain: bool,
}

/// One program with its arguments.
struct Step {
    words: Vec<Word>,
    /// It gets the output of the one before.
    piped: bool,
}

impl Step {
    fn text(&self, words: usize) -> String {
        let raw: Vec<_> = self.words[..words].iter().map(|w| w.raw.as_str()).collect();
        raw.join(" ")
    }

    /// Where the program is, after the variables set for it (`CI=1 npm test`).
    fn start(&self) -> usize {
        let sets = |word: &Word| {
            word.raw.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        };
        self.words.iter().take_while(|word| sets(word)).count()
    }

    /// The program's name, empty when the step only sets variables; `None` when it can't be told.
    fn program(&self) -> Option<&str> {
        let Some(word) = self.words.get(self.start()) else {
            return Some("");
        };
        let named = word.plain
            && word
                .text
                .starts_with(|c: char| c.is_ascii_alphanumeric() || "./\\_".contains(c))
            && !SHELL_WORDS.contains(&word.text.as_str());
        named.then_some(word.text.as_str())
    }

    /// How many words say what this does, when what follows them does not matter.
    fn known_start(&self) -> Option<usize> {
        let start = self.start();
        let words = &self.words[start..];
        let escapes = words.iter().any(|word| {
            let name = word.text.split('=').next().unwrap_or_default();
            // Long options may be shortened.
            let short =
                |full: &&str| name.len() > 3 && name.starts_with("--") && full.starts_with(name);
            ESCAPES.iter().any(|full| *full == name || short(full))
        });
        if escapes {
            return None;
        }
        let known = known_words(words, true)?;
        words[..known]
            .iter()
            .all(|word| word.plain)
            .then_some(start + known)
    }

    /// A `cd` to a folder of the workspace.
    fn stays_inside(&self, workspace: &str) -> bool {
        let [_, folder] = self.words.as_slice() else {
            return false;
        };
        let folder = folder.text.as_str();
        let elsewhere = folder.starts_with(['~', '-', '+'])
            || folder.contains(['$', '*', '?', '['])
            || folder.split(['/', '\\']).any(|part| part == "..");
        !elsewhere && Path::new(workspace).join(folder).starts_with(workspace)
    }

    /// It prints its arguments, or shortens what the program before it printed.
    fn only_shows(&self) -> bool {
        let arguments = &self.words[1.min(self.words.len())..];
        let values = arguments
            .iter()
            .filter(|word| !word.text.starts_with('-') && word.text.parse::<u64>().is_err());
        let reads_file = |word: &Word| {
            word.text.starts_with("--f")
                || word.text.to_ascii_lowercase().starts_with("-path")
                || word.text.to_ascii_lowercase().starts_with("-literal")
                || word.text.strip_prefix('-').is_some_and(|flags| {
                    flags.starts_with(|c: char| c.is_ascii_lowercase()) && flags.contains('f')
                })
        };
        match self.words[0].raw.as_str() {
            "echo" | "Write-Output" | "Write-Host" | "true" => true,
            "head" | "tail" | "wc" | "uniq" | "Out-String" | "Measure-Object" => {
                self.piped && values.count() == 0 && !arguments.iter().any(reads_file)
            }
            "Select-Object" => self.piped,
            "grep" | "Select-String" | "findstr" => {
                self.piped && values.count() <= 1 && !arguments.iter().any(reads_file)
            }
            _ => false,
        }
    }
}

/// `known_start` for the words from the program on.
fn known_words(words: &[Word], outermost: bool) -> Option<usize> {
    let at = |index: usize| words.get(index).map(|word| word.text.as_str());
    let program = at(0)?;
    let program = [".exe", ".cmd"]
        .iter()
        .find_map(|ending| program.strip_suffix(ending))
        .unwrap_or(program);
    if READERS.contains(&program) || (!outermost && PROJECT_TOOLS.contains(&program)) {
        return Some(1);
    }
    let named = SUBCOMMANDS.iter().find(|(name, _)| *name == program);
    if named.is_some_and(|(_, known)| at(1).is_some_and(|sub| known.contains(&sub))) {
        return Some(2);
    }
    if matches!(program, "npm" | "pnpm" | "yarn" | "bun") && at(1) == Some("run") {
        return at(2).filter(|script| !script.starts_with('-')).map(|_| 3);
    }
    let runs = |runner: &&&[&str]| {
        runner[0] == program && (1..runner.len()).all(|index| at(index) == Some(runner[index]))
    };
    let runner = RUNNERS.iter().find(runs).filter(|_| outermost)?.len();
    Some(runner + known_words(&words[runner..], false)?)
}

/// The programs a command line runs, or `None` when the way it is written could hide one: an
/// inner command, a block, a file as input or output. The reading has to hold for both shells
/// (PowerShell on Windows, `sh` elsewhere), so what they read differently is left out too.
fn read_steps(command: &str) -> Option<Vec<Step>> {
    let mut steps: Vec<Step> = Vec::new();
    let mut step = Step {
        words: Vec::new(),
        piped: false,
    };
    let mut word: Option<Word> = None;
    let mut quote: Option<char> = None;
    let mut rest = command.trim();
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        let next = after.chars().next();
        // PowerShell takes typographic quotes for quotes.
        let odd = ('\u{2018}'..='\u{201f}').contains(&c)
            || (!c.is_ascii() && (c.is_whitespace() || c.is_control()))
            || (c.is_control() && !matches!(c, '\n' | '\r' | '\t'));
        if odd || (c == '\\' && matches!(next, Some('"' | '\''))) {
            return None;
        }
        if let Some(open) = quote {
            if open == '"' && (c == '`' || (c == '$' && next == Some('('))) {
                return None;
            }
            let word = word.as_mut()?;
            word.raw.push(c);
            if c == open {
                quote = None;
            } else {
                word.text.push(c);
            }
            rest = after;
            continue;
        }
        if c == '>' {
            rest = discarded_output(after)?;
            let stream = |word: &Word| matches!(word.raw.as_str(), "1" | "2" | "*");
            if !word.as_ref().is_some_and(stream) {
                step.words.extend(word.take());
            }
            word = None;
            continue;
        }
        if c.is_whitespace() || matches!(c, ';' | '|' | '&') {
            step.words.extend(word.take());
            rest = after;
            if matches!(c, ' ' | '\t') {
                continue;
            }
            if matches!(c, '|' | '&') && next == Some(c) {
                rest = &after[1..];
            } else if c == '&' {
                return None;
            }
            let piped = c == '|' && next != Some('|');
            let done = std::mem::replace(
                &mut step,
                Step {
                    words: Vec::new(),
                    piped,
                },
            );
            steps.extend((!done.words.is_empty()).then_some(done));
            continue;
        }
        let opens = matches!(c, '"' | '\'');
        let hides = matches!(c, '(' | ')' | '{' | '}' | '<' | '`')
            || (c == '#' && word.is_none())
            || (c == '@' && matches!(next, Some('"' | '\'')));
        if hides {
            return None;
        }
        let current = word.get_or_insert_with(|| Word {
            raw: String::new(),
            text: String::new(),
            plain: true,
        });
        current.raw.push(c);
        if opens {
            quote = Some(c);
            current.plain = false;
        } else {
            current.text.push(c);
            current.plain &= c.is_ascii_alphanumeric() || "._-+/\\:=@".contains(c);
        }
        rest = after;
    }
    if quote.is_some() {
        return None;
    }
    step.words.extend(word);
    steps.extend((!step.words.is_empty()).then_some(step));
    // After `--%` PowerShell reads the rest of the line in another way.
    let raw = |step: &Step| step.words.iter().any(|word| word.raw == "--%");
    (!steps.is_empty() && !steps.iter().any(raw)).then_some(steps)
}

/// What follows a redirection that keeps the output on the screen or throws it away; `None` for
/// one that writes a file.
fn discarded_output(rest: &str) -> Option<&str> {
    let target = rest.trim_start_matches(' ');
    ["&1", "&2", "/dev/null", "$null"].iter().find_map(|kept| {
        let after = target.strip_prefix(kept)?;
        let ends = after
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || matches!(c, ';' | '|' | '&'));
        ends.then_some(after)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKSPACE: &str = if cfg!(windows) { r"C:\work" } else { "/work" };

    fn rules(command: &str) -> Vec<String> {
        rules_for(WORKSPACE, command)
            .iter()
            .map(|rule| shown(rule))
            .collect()
    }

    #[test]
    fn a_known_command_is_allowed_by_its_beginning() {
        for (command, expected) in [
            ("cargo test --lib agent", "cargo test …"),
            ("cargo test 2>&1 | tail -20", "cargo test …"),
            ("cd src-tauri && cargo test", "cargo test …"),
            ("cd 'src tauri'; cargo test > /dev/null", "cargo test …"),
            ("CI=1 npm run lint -- --fix", "CI=1 npm run lint …"),
            ("npx tsc --noEmit | grep \"error TS\"", "npx tsc …"),
            ("python -m pytest -q tests", "python -m pytest …"),
            ("uv run pytest", "uv run pytest …"),
            ("echo start; git status", "git status …"),
            ("cat a.txt", "cat …"),
        ] {
            assert_eq!(rules(command), [expected], "{command}");
        }
        assert_eq!(
            rules("npm run build && npm run lint"),
            ["npm run build …", "npm run lint …"]
        );
    }

    #[test]
    fn any_other_command_is_allowed_only_as_it_is() {
        for command in [
            "rm -rf build",
            "rm *",
            "git push --force",
            "git -C .. status",
            "git diff --output=x",
            "git diff --outp x",
            "find . -name x -delete",
            "rg --pre ./x word",
            "python make.py --all",
            "python -m http.server",
            "npx some-package",
            "npm install left-pad",
            "./gradlew test",
            "\"cargo\" test extra",
            "cargo \"test\"",
        ] {
            let expected: &[&str] = if command.starts_with('"') {
                &[]
            } else {
                &[command]
            };
            assert_eq!(rules(command), expected, "{command}");
        }
        // The folder is part of it, inside the workspace or not.
        assert_eq!(rules("cd src; rm -rf out"), ["cd src && rm -rf out"]);
        assert_eq!(rules("cd .. && cargo test"), ["cd ..", "cargo test …"]);
        assert_eq!(rules("cd ~; ls"), ["cd ~", "ls …"]);
    }

    #[test]
    fn a_command_that_could_hide_another_is_always_asked() {
        for command in [
            "echo $(rm -rf x)",
            "echo \"$(rm -rf x)\"",
            "echo `rm x`",
            "echo \"`rm x`\"",
            "cargo test & rm x",
            "& rm x",
            "cargo test > src/lib.rs",
            "cargo test >> log.txt",
            "cargo test 2> /dev/null.sh",
            "cat <<EOF\nrm\nEOF",
            "cat @'\nx\n'@",
            "ls (rm x)",
            "ls | % { rm $_ }",
            "$tool test",
            "ls # '\nrm x\n'",
            "echo \\\"; rm x; echo \\\"",
            "echo \u{201c}; rm x; echo \u{201d}",
            "for f in *; do rm $f; done",
            "echo 'open",
            "ls --% ; rm x",
            "ls\u{a0}; rm",
            "",
        ] {
            assert!(rules(command).is_empty(), "{command}");
            assert!(!allows(&["run_cmd:starts:ls".into()], WORKSPACE, command));
        }
    }

    #[test]
    fn a_command_runs_unasked_only_when_all_of_it_was_allowed() {
        let allowed = [
            rules_for(WORKSPACE, "cargo test --lib"),
            rules_for(WORKSPACE, "rm -rf build"),
        ]
        .concat();
        let allows = |command| allows(&allowed, WORKSPACE, command);
        for command in [
            "cargo test",
            "cargo test -- one two",
            "cd src-tauri && cargo test 2>&1 | grep -v ok | head -5",
            "rm -rf build",
            "cargo test; rm -rf build",
            "echo done && cargo test",
        ] {
            assert!(allows(command), "{command}");
        }
        for command in [
            "cargo build",
            "cargo testing",
            "cargo test; rm -rf src",
            "cargo test\nrm -rf src",
            "cargo test | sh",
            "cargo test --config x",
            "cargo test; cat /etc/passwd",
            "cargo test | tail -5 /etc/passwd",
            "cargo test | grep -rf /etc/passwd",
            "cargo test | Select-String -Path x y",
            "PATH=. cargo test",
            "export PATH=.; cargo test",
            "cd ../other && cargo test",
            "cd src && rm -rf build",
            "rm -rf build src",
            "echo hello",
        ] {
            assert!(!allows(command), "{command}");
        }
    }

    #[test]
    fn the_workspace_can_be_named_in_full() {
        let command = format!("cd '{WORKSPACE}'; cargo test");
        assert_eq!(rules(&command), ["cargo test …"]);
        assert_eq!(rules(&format!("cd '{WORKSPACE}2'; ls")).len(), 2);
    }
}
