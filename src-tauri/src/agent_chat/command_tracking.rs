use super::*;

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
    #[serde(default)]
    pub(super) failing_baseline_commands: HashSet<String>,
    #[serde(default)]
    pub(super) passing_post_edit_commands: HashSet<String>,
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
                self.passing_post_edit_commands.clear();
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
                    let command_key = verification_command(command);
                    if !command_key.is_empty() {
                        if exit_code.is_some_and(|code| code > 0) {
                            self.failing_baseline_commands
                                .insert(command_key.to_owned());
                        } else if exit_code == Some(0) {
                            self.failing_baseline_commands.remove(command_key);
                        }
                    }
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
                if !command.is_empty() && !report_only {
                    if record.successful_command() {
                        self.passing_post_edit_commands.insert(command.to_owned());
                    } else if matches!(status, "error" | "timeout" | "cancelled") {
                        self.passing_post_edit_commands.remove(command);
                    }
                }
                if record.task_id.is_none() && !command.is_empty() && !report_only {
                    if record.successful_command() {
                        self.unplanned_failed_checks.remove(command);
                        self.unplanned_check_after_edit = None;
                    } else {
                        self.unplanned_failed_checks.insert(command.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn needs_additional_check(&self) -> bool {
        !self.passing_post_edit_commands.is_empty()
            && self
                .passing_post_edit_commands
                .is_subset(&self.failing_baseline_commands)
    }

    pub(super) fn incomplete_summary(&self) -> Option<&'static str> {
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
        (self.unplanned_check_after_edit == Some(false) || !self.unplanned_failed_checks.is_empty())
            .then_some(
                "The changes were saved, but the attempted post-edit command did not verify them.",
            )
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
