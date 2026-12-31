//! The check Loors makes at the end of a turn that changed the project. The project's own tests
//! are run by Loors, not taken from what the model says, and the user is told when existing
//! tests were changed to get there.

mod commands;
mod watch;

use super::*;
use watch::{ProjectWatch, Stamps};

/// The longest a check may take, in seconds; the terminal tool takes no more either.
const CHECK_TIMEOUT_SECS: u64 = 900;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Passed,
    Failed,
    NotRun,
}

/// What is known about the work of a turn, for the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheck {
    pub status: CheckStatus,
    /// The commands the status is about.
    pub commands: Vec<String>,
    /// Why it was not run, or how it failed.
    #[serde(default)]
    pub detail: String,
    /// Tests that existed before the turn and were changed, skipped or deleted.
    #[serde(default)]
    pub changed_tests: Vec<String>,
    /// Which attempt it is about; the ones before it did not pass and were undone.
    #[serde(default = "first_attempt")]
    pub attempt: usize,
}

fn first_attempt() -> usize {
    1
}

/// What the session asks for: `None` finds the check by itself, `"off"` makes none, and
/// anything else is the command to run.
#[derive(Debug, Default, PartialEq)]
enum CheckMode {
    #[default]
    Automatic,
    Off,
    Command(String),
}

impl CheckMode {
    fn of(session: &AgentSession) -> Self {
        match session.final_check.as_deref().map(str::trim) {
            None | Some("") | Some("auto") => Self::Automatic,
            Some("off") => Self::Off,
            Some(command) => Self::Command(command.to_owned()),
        }
    }
}

#[derive(Default)]
pub(super) struct WorkCheckState {
    watch: Option<Arc<ProjectWatch>>,
    /// Files the edit tools wrote, for projects too large to watch.
    edited: std::collections::BTreeSet<String>,
    edited_since_pass: bool,
    /// The checks that passed and the files as they were then.
    passed: Vec<String>,
    files_at_pass: Option<Stamps>,
    /// The files as they were when the last check failed.
    files_at_failure: Option<Stamps>,
    edited_since_failure: bool,
    /// Commands that cannot run here, and why; they are not tried again in the turn.
    unavailable: HashMap<String, String>,
    repairs: usize,
    /// What the check printed the last time it failed.
    pub(super) failure_output: Option<String>,
    pub(super) running: bool,
    pub(super) result: Option<WorkCheck>,
}

impl WorkCheckState {
    /// Why the turn cannot be called finished, when a check says so.
    pub(super) fn failure(&self) -> Option<String> {
        let result = self.result.as_ref()?;
        (result.status == CheckStatus::Failed).then(|| {
            format!(
                "The project's check does not pass: {} ({}).",
                result.commands.join(", "),
                result.detail
            )
        })
    }
}

/// Said in the system prompt, so that the check at the end is not a surprise.
pub(super) const INSTRUCTIONS: &str = "\nWhen you finish after changing files, Loors itself runs the project's check (its tests, or its type check) unless you already ran it without a pipe since your last change, and shows the user the real result. It also lists the existing tests you changed, skipped or deleted. Make the code pass the check, never the check pass the code: change an existing test only when the request calls for it, and say why in your answer.";

pub(super) fn check_applies(session: &AgentSession) -> bool {
    CheckMode::of(session) != CheckMode::Off && session.permission_mode != PermissionMode::ReadOnly
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Looks at the project before the first tool of the turn that can change it.
    pub(super) async fn watch_before_change(&mut self, tool: &str, session: &AgentSession) {
        if self.check.watch.is_some()
            || self.work_mode != AgentWorkMode::Agent
            || !self.has_workspace
            || self.strict_isolation
            || !check_applies(session)
            || !tool_round::is_journaled_tool(tool)
        {
            return;
        }
        let Ok(root) = crate::tools::workspace_root(&session.workspace) else {
            return;
        };
        self.copy_before_change(root.clone()).await;
        let watch = tokio::task::spawn_blocking(move || ProjectWatch::begin(root)).await;
        self.check.watch = watch.ok().map(Arc::new);
    }

    /// Keeps what a finished call says about the state of the work.
    pub(super) async fn note_checked(
        &mut self,
        record: &AgentToolCallRecord,
        session: &AgentSession,
    ) {
        let edited = matches!(
            record.name.as_str(),
            "edit_file" | "write_file" | "delete_file"
        ) && record.status == "success";
        if edited {
            self.check.edited.extend(record.file_path.clone());
            self.check.edited_since_pass = true;
            self.check.edited_since_failure = true;
            return;
        }
        if self.check.running || !record.successful_command() {
            return;
        }
        let command = command_identity(&record.args_json);
        let proves = match CheckMode::of(session) {
            CheckMode::Command(wanted) => verification_command(&command) == wanted,
            _ => commands::is_check(&command),
        };
        if proves && commands::did_not_run(Some(0), &record.output_preview).is_none() {
            self.mark_passed(vec![command]).await;
        }
    }

    async fn mark_passed(&mut self, commands: Vec<String>) {
        self.check.passed = commands;
        self.check.files_at_pass = self.current_files().await;
        self.check.edited_since_pass = false;
    }

    async fn current_files(&self) -> Option<Stamps> {
        let watch = self.check.watch.clone()?;
        tokio::task::spawn_blocking(move || watch.stamps())
            .await
            .ok()?
    }

    /// Runs the project's check when the model says it is done and nothing has proved it since
    /// the last change. `Continue` gives the failure back to the model.
    pub(super) async fn check_work(
        &mut self,
        step: usize,
        assistant_msg_id: &String,
        answer: &str,
        request_tools: &[Value],
        session: &mut AgentSession,
    ) -> Result<StepFlow<()>, String> {
        let Some(watch) = self.check.watch.clone() else {
            return Ok(StepFlow::Next(()));
        };
        let now = self.current_files().await;
        let mut changed = watch.changed_since_start(&now);
        if now.is_none() {
            changed = self.check.edited.iter().cloned().collect();
            changed.retain(|path| watch::is_code(path));
        }
        if changed.is_empty() {
            self.check.result = None;
            return Ok(StepFlow::Next(()));
        }
        let altered = {
            let watch = watch.clone();
            tokio::task::spawn_blocking(move || watch.altered_checks())
                .await
                .unwrap_or_default()
        };
        let attempt = self.attempts.now();
        let verdict = |status, commands, detail: String| {
            Some(WorkCheck {
                status,
                commands,
                detail,
                changed_tests: altered.clone(),
                attempt,
            })
        };
        if !self.check.passed.is_empty()
            && !self.check.edited_since_pass
            && watch::changed_code(&self.check.files_at_pass, &now).is_empty()
        {
            self.check.result = verdict(
                CheckStatus::Passed,
                self.check.passed.clone(),
                String::new(),
            );
            return Ok(StepFlow::Next(()));
        }
        // The model answered a failure without changing anything: it has said what it had to say.
        let failed = self.check.result.as_ref();
        if failed.is_some_and(|result| result.status == CheckStatus::Failed)
            && !self.check.edited_since_failure
            && watch::changed_code(&self.check.files_at_failure, &now).is_empty()
        {
            return Ok(StepFlow::Next(()));
        }

        let wanted = match CheckMode::of(session) {
            CheckMode::Command(command) => vec![command],
            _ => {
                let watch = watch.clone();
                tokio::task::spawn_blocking(move || commands::checks_for(watch.root(), &changed))
                    .await
                    .unwrap_or_default()
            }
        };
        let can_run = request_tools
            .iter()
            .any(|tool| tool["function"]["name"] == "run_cmd");
        if wanted.is_empty() || !can_run {
            self.check.result = (!altered.is_empty())
                .then(|| {
                    let why = "this project has no check that Loors knows how to run";
                    verdict(CheckStatus::NotRun, Vec::new(), why.into())
                })
                .flatten();
            return Ok(StepFlow::Next(()));
        }

        let mut failures: Vec<(String, String, String)> = Vec::new();
        for (index, command) in wanted.iter().enumerate() {
            if self.check.unavailable.contains_key(command) {
                continue;
            }
            let id = format!("check-{assistant_msg_id}-{index}");
            let run = self
                .run_check(step, assistant_msg_id, id, command, request_tools, session)
                .await?;
            if self.cancel.load(Ordering::SeqCst) {
                self.execution.finish(TurnOutcome::Cancelled);
                self.final_summary = "Stopped by the user.".to_string();
                return Ok(StepFlow::Break);
            }
            match run {
                CheckRun::Passed => {}
                CheckRun::Failed { reason, output } => {
                    failures.push((command.clone(), reason, output))
                }
                CheckRun::NotRun(reason) => {
                    self.check.unavailable.insert(command.clone(), reason);
                }
            }
        }

        if !failures.is_empty() {
            self.check.files_at_failure = self.current_files().await;
            self.check.edited_since_failure = false;
            self.check.failure_output = Some(failures[0].2.clone());
            self.check.result = verdict(
                CheckStatus::Failed,
                failures.iter().map(|failure| failure.0.clone()).collect(),
                failures[0].1.clone(),
            );
            let can_repair =
                self.can_go_on(step) && self.check.repairs < self.state.budget.recovery_attempts;
            if !can_repair {
                return Ok(StepFlow::Next(()));
            }
            self.check.repairs += 1;
            self.push_chat_text("assistant", answer.to_owned());
            self.push_chat_text("user", failure_report(&failures));
            return Ok(StepFlow::Continue);
        }
        let missing = wanted
            .iter()
            .find_map(|command| Some((command, self.check.unavailable.get(command)?)));
        if let Some((command, reason)) = missing {
            self.check.result = verdict(CheckStatus::NotRun, vec![command.clone()], reason.clone());
        } else {
            self.mark_passed(wanted.clone()).await;
            self.unchecked_edits = false;
            self.check.result = verdict(CheckStatus::Passed, wanted, String::new());
        }
        Ok(StepFlow::Next(()))
    }

    /// Runs one check as a terminal call of its own, with the same permissions, sandbox and
    /// place in the conversation as any other.
    async fn run_check(
        &mut self,
        step: usize,
        assistant_msg_id: &String,
        id: String,
        command: &str,
        request_tools: &[Value],
        session: &mut AgentSession,
    ) -> Result<CheckRun, String> {
        let call = crate::inference::ToolCall {
            id,
            call_type: "function".into(),
            function: crate::inference::ToolCallFunction {
                name: "run_cmd".into(),
                arguments: json!({"command": command, "timeout": CHECK_TIMEOUT_SECS}).to_string(),
            },
        };
        self.check.running = true;
        let ran = self
            .execute_tool_call(
                step,
                assistant_msg_id,
                &mut Vec::new(),
                request_tools,
                session,
                &call,
            )
            .await;
        self.check.running = false;
        ran?;
        // The model did not make this call, so it is told about it as news, not as its own.
        let output = self
            .llm_messages
            .pop()
            .and_then(|message| message.content)
            .unwrap_or_default();
        let record = session
            .messages
            .last()
            .and_then(|message| message.tool_calls.last())
            .ok_or("Missing check result")?;
        Ok(check_run(record, output))
    }
}

enum CheckRun {
    Passed,
    Failed { reason: String, output: String },
    NotRun(String),
}

fn check_run(record: &AgentToolCallRecord, output: String) -> CheckRun {
    if let Some(reason) = commands::did_not_run(record.exit_code, &output) {
        return CheckRun::NotRun(reason.into());
    }
    if record.successful_command() {
        return CheckRun::Passed;
    }
    match (record.status.as_str(), record.exit_code) {
        ("denied", _) => CheckRun::NotRun("it was not allowed to run".into()),
        ("timeout", _) => CheckRun::NotRun("it took too long".into()),
        (_, Some(code)) => CheckRun::Failed {
            reason: format!("exit code {code}"),
            output,
        },
        _ => CheckRun::NotRun("it could not be started".into()),
    }
}

fn failure_report(failures: &[(String, String, String)]) -> String {
    let mut report = String::from(
        "[Loors] After your last change Loors ran the project's own check, and it does not pass.\n",
    );
    for (command, reason, output) in failures {
        report.push_str(&format!("\n`{command}` ({reason})\n{output}\n"));
    }
    report.push_str("\nFind the cause and fix the code. Change an existing test only if the request calls for it. If this failure has nothing to do with your change, leave it, say so and finish.");
    report
}
