//! Formats what the agent edits with the project's own formatter, so that a change does not
//! leave behind layout that the project would reject. A file that was not formatted before is
//! left alone: formatting it would change lines that have nothing to do with the work.

use super::*;

const MAX_BYTES: usize = 300 * 1024;
const TIMEOUT_SECS: u64 = 20;

struct Formatter {
    name: &'static str,
    extensions: &'static [&'static str],
    /// It reads the text from its standard input; `{file}` is the path of the file.
    arguments: &'static [&'static str],
    /// Files that show that the project uses it, with some text that has to be in them.
    configured_by: &'static [(&'static str, &'static str)],
}

const WEB: [&str; 17] = [
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "json", "css", "scss", "less", "html",
    "vue", "md", "yaml", "yml",
];

const FORMATTERS: &[Formatter] = &[
    Formatter {
        name: "biome",
        extensions: &[
            "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "json", "css",
        ],
        arguments: &["format", "--stdin-file-path={file}"],
        configured_by: &[("biome.json", ""), ("biome.jsonc", "")],
    },
    Formatter {
        name: "prettier",
        extensions: &WEB,
        arguments: &["--stdin-filepath", "{file}"],
        configured_by: &[
            (".prettierrc", ""),
            (".prettierrc.json", ""),
            (".prettierrc.yaml", ""),
            (".prettierrc.yml", ""),
            (".prettierrc.js", ""),
            (".prettierrc.cjs", ""),
            (".prettierrc.mjs", ""),
            ("prettier.config.js", ""),
            ("prettier.config.cjs", ""),
            ("prettier.config.mjs", ""),
            ("package.json", "\"prettier\""),
        ],
    },
    Formatter {
        name: "rustfmt",
        extensions: &["rs"],
        arguments: &["--edition", "{edition}"],
        configured_by: &[("Cargo.toml", "")],
    },
    Formatter {
        name: "gofmt",
        extensions: &["go"],
        arguments: &[],
        configured_by: &[("go.mod", "")],
    },
    Formatter {
        name: "ruff",
        extensions: &["py", "pyi"],
        arguments: &["format", "--stdin-filename", "{file}", "-"],
        configured_by: &[
            ("ruff.toml", ""),
            (".ruff.toml", ""),
            ("pyproject.toml", "[tool.ruff"),
        ],
    },
    Formatter {
        name: "black",
        extensions: &["py", "pyi"],
        arguments: &["-q", "--stdin-filename", "{file}", "-"],
        configured_by: &[("pyproject.toml", "[tool.black")],
    },
    Formatter {
        name: "clang-format",
        extensions: &["c", "h", "cc", "cpp", "cxx", "hpp"],
        arguments: &["--assume-filename={file}"],
        configured_by: &[(".clang-format", "")],
    },
    Formatter {
        name: "zig",
        extensions: &["zig"],
        arguments: &["fmt", "--stdin"],
        configured_by: &[("build.zig", "")],
    },
];

/// The formatter that the project uses for a file, and the folder where it says so.
fn formatter_for(root: &Path, file: &Path) -> Option<(&'static Formatter, PathBuf)> {
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    let known = |formatter: &&Formatter| formatter.extensions.contains(&extension.as_str());
    let folders = file.ancestors().skip(1);
    for folder in folders.take_while(|folder| folder.starts_with(root)) {
        for formatter in FORMATTERS.iter().filter(known) {
            let says_so = |(name, text): &(&str, &str)| {
                let path = folder.join(name);
                path.is_file()
                    && (text.is_empty()
                        || fs::read_to_string(&path).is_ok_and(|config| config.contains(text)))
            };
            if formatter.configured_by.iter().any(says_so) {
                return Some((formatter, folder.to_path_buf()));
            }
        }
    }
    None
}

/// Where the program is: with the packages of the project, or installed.
fn find_program(name: &str, root: &Path, folder: &Path) -> Option<PathBuf> {
    let local = folder.ancestors();
    let local = local.take_while(|folder| folder.starts_with(root));
    let mut folders: Vec<_> = local
        .flat_map(|folder| {
            let python = if cfg!(windows) { "Scripts" } else { "bin" };
            [
                folder.join("node_modules/.bin"),
                folder.join(".venv").join(python),
            ]
        })
        .collect();
    let path = crate::host_env::var_os("PATH").unwrap_or_default();
    folders.extend(std::env::split_paths(&path));
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let mut places = folders.iter().flat_map(|folder| {
        endings
            .iter()
            .map(move |end| folder.join(format!("{name}{end}")))
    });
    places.find(|place| place.is_file())
}

/// The edition of a crate; one that takes it from its workspace is taken to be a recent one.
fn rust_edition(folder: &Path) -> String {
    let manifest = fs::read_to_string(folder.join("Cargo.toml")).unwrap_or_default();
    let written = manifest.lines().find_map(|line| {
        let value = line.trim().strip_prefix("edition")?.trim_start();
        value.strip_prefix('=')?.trim().get(1..5)
    });
    let known = |edition: &&str| edition.bytes().all(|byte| byte.is_ascii_digit());
    written.filter(known).unwrap_or("2021").to_owned()
}

fn quoted(text: &str) -> String {
    let double = if cfg!(windows) { "''" } else { "'\\''" };
    format!("'{}'", text.replace('\'', double))
}

/// The line that runs the formatter from the folder that has its settings.
fn script_for(formatter: &Formatter, program: &Path, folder: &Path, file: &Path) -> Option<String> {
    let plain = |path: &Path| {
        let path = path.to_str()?;
        Some(path.strip_prefix(r"\\?\").unwrap_or(path).to_owned())
    };
    let (program, folder_path, file) = (plain(program)?, plain(folder)?, plain(file)?);
    let arguments: Vec<_> = formatter
        .arguments
        .iter()
        .map(|argument| {
            argument
                .replace("{file}", &file)
                .replace("{edition}", &rust_edition(folder))
        })
        .collect();
    if cfg!(windows) && program.to_ascii_lowercase().ends_with(".exe") {
        // These arguments are fixed strings, an edition, or a Windows file
        // path. None can contain a double quote or end in a backslash.
        let arguments = arguments
            .iter()
            .map(|argument| format!("\"{argument}\""))
            .collect::<Vec<_>>()
            .join(" ");
        return Some(format!(
            "$bytes = [Convert]::FromBase64String(($input -join '')); \
             $start = New-Object System.Diagnostics.ProcessStartInfo; \
             $start.FileName = {}; $start.Arguments = {}; $start.WorkingDirectory = {}; \
             $start.UseShellExecute = $false; $start.CreateNoWindow = $true; \
             $start.RedirectStandardInput = $true; $start.RedirectStandardOutput = $true; \
             $start.RedirectStandardError = $true; \
             $start.StandardOutputEncoding = [Text.Encoding]::UTF8; \
             $start.StandardErrorEncoding = [Text.Encoding]::UTF8; \
             $process = [Diagnostics.Process]::Start($start); \
             try {{ \
               $stdout = $process.StandardOutput.ReadToEndAsync(); \
               $stderr = $process.StandardError.ReadToEndAsync(); \
               $stdin = $process.StandardInput.BaseStream; \
               try {{ $stdin.Write($bytes, 0, $bytes.Length) }} finally {{ $stdin.Close() }}; \
               $process.WaitForExit(); \
               [Console]::Write($stdout.Result); [Console]::Error.Write($stderr.Result); \
               $global:LASTEXITCODE = $process.ExitCode; \
             }} finally {{ $process.Dispose() }}",
            quoted(&program),
            quoted(&arguments),
            quoted(&folder_path),
        ));
    }
    let mut line = if cfg!(windows) {
        let folder = quoted(&folder_path);
        // The PowerShell host consumes redirected stdin into $input. Decode
        // the ASCII transport after startup so the console code page cannot
        // corrupt source text before the UTF-8 formatter pipe is configured.
        format!(
            "Set-Location -LiteralPath {folder}; \
             $source = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(($input -join ''))); \
             $source | & {}",
            quoted(&program)
        )
    } else {
        format!("cd {} && {}", quoted(&folder_path), quoted(&program))
    };
    for argument in arguments {
        line.push(' ');
        line.push_str(&quoted(&argument));
    }
    Some(line)
}

/// The ends of lines of a text, when they are all alike.
fn line_end(text: &str) -> Option<&'static str> {
    let all = text.matches('\n').count();
    let windows = text.matches("\r\n").count();
    match (all, windows) {
        (_, 0) => Some("\n"),
        (all, windows) if all == windows => Some("\r\n"),
        _ => None,
    }
}

/// The text as the formatter leaves it, with the ends of lines it had. They are not compared:
/// in a Windows copy of a project git makes them other than what the formatter is told.
async fn formatted(
    root: &Path,
    script: &str,
    text: &str,
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    let end = line_end(text)?;
    let input = text.replace("\r\n", "\n");
    #[cfg(windows)]
    let input = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut encoded = STANDARD.encode(input);
        encoded.push('\n');
        encoded
    };
    let command = SideCommand {
        root,
        script,
        input,
        env: &[],
        seconds: TIMEOUT_SECS,
    };
    let result = command.run(cancel).await;
    #[cfg(test)]
    eprintln!(
        "formatter {script}: {:?}",
        result.as_ref().map(|ended| ended.printed())
    );
    let ended = result.ok()?;
    let clean = ended.stdout.replace("\r\n", "\n");
    #[cfg(test)]
    eprintln!(
        "formatter exit {:?}, input {text:?}, output {clean:?}",
        ended.code
    );
    if ended.code != Some(0) || clean.trim().is_empty() {
        return None;
    }
    Some(clean.replace('\n', end))
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Formats the file that a call has just changed and says what that did to it.
    pub(super) async fn format_edit(
        &mut self,
        record: &mut AgentToolCallRecord,
        session: &AgentSession,
    ) -> Option<String> {
        let edited = matches!(record.name.as_str(), "edit_file" | "write_file");
        if !edited
            || record.status != "success"
            || session.format_edits == Some(false)
            || self.strict_isolation
            || crate::tools::commands::isolated_tools_required()
        {
            return None;
        }
        let expected = record.undo_expected_state.clone()?;
        let rel = record.file_path.clone()?;
        let (file, now) = capture_file_state(&session.workspace, &rel).ok()?;
        let now = now.filter(|now| now.len() <= MAX_BYTES)?;
        let root = crate::tools::workspace_root(&session.workspace).ok()?;
        let root = root.canonicalize().ok()?;
        let (formatter, folder) = formatter_for(&root, &file)?;
        let program = find_program(formatter.name, &root, &folder)?;
        let script = script_for(formatter, &program, &folder, &file)?;
        let known = self.formatted.get(&file);
        if let Some(before) = record.previous_content.as_deref() {
            let state = crate::tools::file_state_fingerprint(Some(before));
            if known != Some(&state)
                && formatted(&root, &script, before, &self.cancel).await? != before
            {
                return None;
            }
        }
        let tidy = formatted(&root, &script, &now, &self.cancel).await?;
        let state = crate::tools::file_state_fingerprint(Some(&tidy));
        self.formatted.insert(file.clone(), state);
        if tidy == now || crate::tools::file_state_fingerprint(Some(&now)) != expected {
            return None;
        }
        crate::tools::replace_file_text(&file, &tidy, &now).ok()?;
        take_in_change(record, &session.workspace, &expected);
        let (diff, _, _) = compute_compact_diff(Some(&now), Some(&tidy), &rel);
        Some(format!(
            "[{} then formatted the file, as this project does. The text is now different here:]\n{}",
            formatter.name,
            truncate_chars(&diff, 2000)
        ))
    }
}

/// Makes a change that came after the edit part of it, so that undoing the call also undoes
/// it. `expected` is the state that the edit left, which has to be the last one known.
pub(super) fn take_in_change(record: &mut AgentToolCallRecord, workspace: &str, expected: &str) {
    if record.undo_expected_state.as_deref() != Some(expected) {
        return;
    }
    let Some(rel) = record.file_path.clone() else {
        return;
    };
    let Ok((_, Some(now))) = capture_file_state(workspace, &rel) else {
        return;
    };
    record.undo_expected_state = Some(crate::tools::file_state_fingerprint(Some(&now)));
    let (diff, added, removed) =
        compute_compact_diff(record.previous_content.as_deref(), Some(&now), &rel);
    record.diff_preview = Some(diff);
    record.added_lines = added;
    record.removed_lines = removed;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_formatter_is_the_one_of_the_nearest_folder_that_names_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let app = root.join("app/src");
        fs::create_dir_all(&app).unwrap();
        let name = |file: PathBuf| formatter_for(&root, &file).map(|(it, _)| it.name);
        assert_eq!(name(app.join("a.ts")), None);
        fs::write(root.join(".prettierrc"), "{}").unwrap();
        fs::write(root.join("app/package.json"), "{\"name\": \"a\"}").unwrap();
        assert_eq!(name(app.join("a.ts")), Some("prettier"));
        fs::write(root.join("app/biome.json"), "{}").unwrap();
        assert_eq!(name(app.join("a.ts")), Some("biome"));
        assert_eq!(name(root.join("b.md")), Some("prettier"));
        assert_eq!(name(root.join("c.py")), None);
        fs::write(root.join("pyproject.toml"), "[tool.black]\n").unwrap();
        assert_eq!(name(root.join("c.py")), Some("black"));
    }

    #[test]
    fn the_edition_is_read_from_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let edition = |text: &str| {
            fs::write(dir.path().join("Cargo.toml"), text).unwrap();
            rust_edition(dir.path())
        };
        assert_eq!(edition("[package]\nedition = \"2024\"\n"), "2024");
        assert_eq!(edition("[package]\nedition.workspace = true\n"), "2021");
        assert_eq!(edition("[package]\n"), "2021");
    }

    #[test]
    fn mixed_ends_of_lines_are_left_alone() {
        assert_eq!(line_end("a\nb\n"), Some("\n"));
        assert_eq!(line_end("a\r\nb\r\n"), Some("\r\n"));
        assert_eq!(line_end("a\r\nb\n"), None);
    }
}

#[cfg(test)]
mod turn_tests {
    use super::super::turn_tests::{run_turn, Reply, ScriptedModel};
    use super::*;

    #[tokio::test]
    async fn an_edit_of_a_formatted_file_is_left_formatted_and_another_is_not_touched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        if find_program("rustfmt", &root, &root).is_none() {
            return;
        }
        let messy = "fn  old( ) { }\n";
        fs::write(root.join("Cargo.toml"), "[package]\nedition = \"2021\"\n").unwrap();
        fs::write(root.join("tidy.rs"), "fn main() {\r\n    // ñ\r\n}\r\n").unwrap();
        fs::write(root.join("messy.rs"), messy).unwrap();
        let edit = |path: &str, old: &str, new: &str| {
            let args = json!({"path": path, "old_text": old, "new_text": new});
            Reply::Tool("edit_file", args)
        };
        let model = ScriptedModel::start(vec![
            edit("tidy.rs", "    // ñ", "    // ñ\r\n  let a=1;"),
            edit("messy.rs", "old", "new"),
            Reply::Text("Done."),
        ])
        .await;
        let (session, _) = run_turn(&model, dir.path(), "edit them", |session| {
            session.final_check = Some("off".into())
        })
        .await;
        let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(
            read("tidy.rs"),
            "fn main() {\r\n    // ñ\r\n    let a = 1;\r\n}\r\n"
        );
        assert_eq!(read("messy.rs"), messy.replace("old", "new"));
        assert!(model.last_message(1).contains("rustfmt then formatted"));
        assert!(!model.last_message(2).contains("rustfmt"));
        let mut calls = session.messages.iter().flat_map(|m| &m.tool_calls);
        let left = crate::tools::file_state_fingerprint(Some(&read("tidy.rs")));
        assert_eq!(calls.next().unwrap().undo_expected_state, Some(left));
    }
}
