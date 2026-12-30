//! What a command the agent ran really shows: whether it failed, hid its exit status or was
//! refused before.

use super::types::AgentToolCallRecord;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) fn permission_commands<'a>(
    tool: &str,
    args: &'a Value,
) -> impl Iterator<Item = &'a str> + Clone {
    let keys: &[&str] = match tool {
        "run_cmd" | "run_isolated_cmd" | "run_bg_cmd" | "schedule_task" | "docker_exec"
        | "debug_crash" => &["command"],
        "differential_test" => &["cmd_a", "cmd_b"],
        _ => &[],
    };
    keys.iter()
        .filter_map(|key| args.get(*key)?.as_str())
        .map(|command| {
            let command = command.trim();
            command.strip_suffix(" 2>&1").unwrap_or(command).trim_end()
        })
        .filter(|command| !command.is_empty())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RejectedCommandPermission {
    Unrestricted,
    Blocked,
    AskAfterEdit,
}

#[derive(Default)]
pub(super) struct RejectedCommands {
    // Only a denied, explicitly requested local pre-edit check can be asked again.
    pub(super) may_ask_after_edit: HashMap<String, bool>,
}

impl RejectedCommands {
    pub(super) fn permission<'a>(
        &self,
        tool: &str,
        commands: impl Iterator<Item = &'a str>,
        edited: bool,
    ) -> RejectedCommandPermission {
        let mut permission = RejectedCommandPermission::Unrestricted;
        for command in commands {
            if let Some(may_ask) = self.may_ask_after_edit.get(workspace_command(command)) {
                if !(*may_ask && edited && tool == "run_cmd") {
                    return RejectedCommandPermission::Blocked;
                }
                permission = RejectedCommandPermission::AskAfterEdit;
            }
        }
        permission
    }

    pub(super) fn record_denial<'a>(
        &mut self,
        tool: &str,
        commands: impl Iterator<Item = &'a str>,
        verification: &TurnCommandVerification,
    ) {
        for command in commands {
            let command = workspace_command(command);
            let may_ask = tool == "run_cmd"
                && !verification.edited
                && verification
                    .pending_before_edit
                    .iter()
                    .any(|requested| workspace_command(requested) == command);
            self.may_ask_after_edit.insert(command.to_owned(), may_ask);
        }
    }
}

pub(super) fn workspace_command(command: &str) -> &str {
    command
        .trim()
        .strip_prefix("cd . && ")
        .unwrap_or(command.trim())
        .trim()
}

/// Addresses a command downloads with `curl` or `wget` and pipes straight into another program,
/// so the page is thrown away after each look. Commands that save to a file are the right
/// pattern and are not counted.
pub(super) fn streamed_download_urls(command: &str) -> Vec<String> {
    let saves = command.split_whitespace().any(|word| {
        matches!(word, "-o" | "-O" | "--output" | "-P" | "--remote-name")
            || word.starts_with("--output=")
    }) || command.contains("> ");
    let fetches = command.contains("curl") || command.contains("wget");
    if saves || !fetches || !command.contains('|') {
        return Vec::new();
    }
    let mut urls: Vec<String> = Vec::new();
    for word in command.split_whitespace() {
        let word = word.trim_matches(|c| matches!(c, '\'' | '"' | '(' | ')' | ';'));
        if (word.starts_with("http://") || word.starts_with("https://"))
            && !urls.iter().any(|seen| seen == word)
        {
            urls.push(word.to_owned());
        }
    }
    urls
}

/// Whether the exit status of a shell command is that of a pager at the end of a pipeline
/// (`... | tail -30`), not of the program that did the work.
pub(super) fn exit_status_masked(command: &str) -> bool {
    let (mut quote, mut last, mut previous) = (None::<char>, None::<usize>, ' ');
    let chars: Vec<(usize, char)> = command.char_indices().collect();
    for (at, &(offset, c)) in chars.iter().enumerate() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '|') => {
                let next = chars.get(at + 1).map(|&(_, n)| n);
                if previous != '|' && next != Some('|') {
                    last = Some(offset + 1);
                }
            }
            _ => {}
        }
        previous = c;
    }
    let Some(start) = last else { return false };
    let stage = command[start..].split(['\n', ';']).next().unwrap_or("");
    let stage = stage.split("&&").next().unwrap_or("");
    stage
        .split_whitespace()
        .find(|word| !word.contains('='))
        .is_some_and(|word| matches!(word, "tail" | "head" | "tee" | "cat" | "less" | "more"))
}

/// Output that reads as a failed run: a test runner's FAIL lines, a traceback, a panic.
pub(super) fn output_shows_failure(output: &str) -> bool {
    [
        "FAIL",
        "Traceback (most recent call last)",
        "AssertionError",
        "npm ERR!",
        "panicked at",
        "error[E",
    ]
    .iter()
    .any(|marker| output.contains(marker))
}

pub(super) fn command_identity(args: &str) -> String {
    serde_json::from_str::<Value>(args)
        .ok()
        .and_then(|value| {
            value
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| args.to_owned())
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct TurnCommandVerification {
    pub(super) edited: bool,
    pub(super) pending_before_edit: HashSet<String>,
    pub(super) denied_before_edit: HashSet<String>,
    pub(super) unplanned_check_after_edit: Option<bool>,
    #[serde(default)]
    pub(super) unplanned_failed_checks: HashSet<String>,
    pub(super) post_edit_command_passed: bool,
}

pub(super) fn verification_command(command: &str) -> &str {
    let command = workspace_command(command);
    command.strip_suffix(" 2>&1").unwrap_or(command).trim_end()
}

impl TurnCommandVerification {
    pub(super) fn from_prompt(prompt: &str) -> Self {
        // Recognize explicit commands in inline code with an adjacent ordering instruction.
        static BEFORE_COMMAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(concat!(
                r"(?i)\b(?:before editing|before making changes|antes de editar|antes de (?:hacer cambios|modificar))",
                r"\s*[,:]?\s*(?:please\s+)?(?:run|execute|ejecuta|ejecute)\s+`([^`\r\n]+)`",
                r"|\b(?:run|execute|ejecuta|ejecute)\s+`([^`\r\n]+)`\s+",
                r"(?:before editing|before making changes|antes de editar|antes de (?:hacer cambios|modificar))\b",
            )).expect("valid pre-edit command patterns")
        });
        let pending_before_edit = BEFORE_COMMAND
            .captures_iter(prompt)
            .filter_map(|capture| capture.get(1).or_else(|| capture.get(2)))
            .map(|command| command.as_str().trim())
            .filter(|command| !command.is_empty())
            .map(str::to_owned)
            .collect();
        Self {
            pending_before_edit,
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, record: &AgentToolCallRecord, prompt: &str) {
        match (record.name.as_str(), record.status.as_str()) {
            (
                "edit_file" | "write_file" | "delete_file" | "create_excel" | "create_csv"
                | "create_word" | "create_pdf",
                "success",
            ) => {
                self.edited = true;
                self.post_edit_command_passed = false;
            }
            ("run_cmd", status) if !self.edited => {
                let command = command_identity(&record.args_json);
                let command = command.trim();
                let exit_code = record.exit_code;
                // A tool might add a redundant workspace change to a requested command.
                let requested = command
                    .strip_prefix("cd ")
                    .and_then(|command| command.split_once(" && "))
                    .map_or(command, |(_, command)| command.trim());
                if status == "denied" && !requested.is_empty() && prompt.contains(requested) {
                    self.denied_before_edit.insert(requested.to_owned());
                } else if matches!(status, "success" | "error") && exit_code.is_some() {
                    self.pending_before_edit.remove(command);
                    self.denied_before_edit.remove(requested);
                }
            }
            ("run_cmd", status) => {
                self.post_edit_command_passed |= record.successful_command();
                let command = command_identity(&record.args_json);
                let command = verification_command(&command);
                let report_only = matches!(
                    (
                        command.split_whitespace().next(),
                        command.split_whitespace().nth(1)
                    ),
                    (Some("git"), Some("diff" | "status" | "log" | "show"))
                );
                if record.task_id.is_none() && !command.is_empty() && !report_only {
                    if record.successful_command() {
                        self.unplanned_failed_checks.remove(command);
                        self.unplanned_check_after_edit = None;
                    } else if status != "denied" {
                        // A denied command never ran, so it did not fail to verify anything.
                        self.unplanned_failed_checks.insert(command.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    /// Every unverified post-edit state, including a failed check (tests read it).
    #[cfg(test)]
    pub(super) fn incomplete_summary(&self) -> Option<&'static str> {
        self.requested_check_summary().or_else(|| {
            (self.unplanned_check_after_edit == Some(false)
                || !self.unplanned_failed_checks.is_empty())
            .then_some(
                "The changes were saved, but the attempted post-edit command did not verify them.",
            )
        })
    }

    /// What is unverified about a check the user explicitly asked to run before editing.
    pub(super) fn requested_check_summary(&self) -> Option<&'static str> {
        if self.edited && !self.denied_before_edit.is_empty() {
            return Some(if self.post_edit_command_passed {
                "A post-edit command passed, but the requested pre-edit check was denied and remains unverified."
            } else {
                "The requested pre-edit check was denied and remains unverified."
            });
        }
        if self.edited && !self.pending_before_edit.is_empty() {
            return Some(if self.post_edit_command_passed {
                "A post-edit command passed, but a requested pre-edit check was not run before editing."
            } else {
                "A requested pre-edit check was not run before editing."
            });
        }
        None
    }
}

#[cfg(test)]
pub(super) fn command_exit_code(output: &str) -> Option<i32> {
    output
        .lines()
        .next()?
        .strip_prefix("exit_code: ")?
        .trim()
        .parse()
        .ok()
}

#[cfg(test)]
mod download_tests {
    use super::streamed_download_urls;

    #[test]
    fn piped_downloads_are_counted_once_per_url() {
        let cmd = "cd /w && curl -s https://docs.example.org/wsi.html | python3 -c \"print(1)\"";
        assert_eq!(
            streamed_download_urls(cmd),
            vec!["https://docs.example.org/wsi.html"]
        );
    }

    #[test]
    fn saving_to_a_file_is_not_counted() {
        assert!(streamed_download_urls("curl -sL https://a.org/x -o /tmp/x.html").is_empty());
        assert!(streamed_download_urls("curl -s https://a.org/x > /tmp/x.html").is_empty());
        assert!(streamed_download_urls("curl -s https://a.org/x").is_empty());
    }
}

#[cfg(test)]
mod masked_status_tests {
    use super::{exit_status_masked, output_shows_failure};

    #[test]
    fn a_pager_at_the_end_of_a_pipeline_masks_the_exit_status() {
        assert!(exit_status_masked(
            "cd test && node run-test.js 2>&1 | tail -30"
        ));
        assert!(exit_status_masked("make | tee build.log"));
        assert!(exit_status_masked("pytest 2>&1 | head -40"));
        assert!(!exit_status_masked("node run-test.js"));
        assert!(!exit_status_masked("a || b"));
        assert!(!exit_status_masked("cat x | python3 -c 'print(1)'"));
        assert!(!exit_status_masked("echo 'a | tail' && ls"));
        // The status is `echo`'s here, which hides the test run just the same.
        assert!(exit_status_masked("npm test | tail -5 && echo done"));
    }

    #[test]
    fn only_output_that_reads_as_a_failure_counts() {
        assert!(output_shows_failure("PASS - a\nFAIL - b"));
        assert!(output_shows_failure("Traceback (most recent call last):\n"));
        assert!(!output_shows_failure("5 passed, 0 failed"));
    }
}
