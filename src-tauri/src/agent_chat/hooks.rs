//! Commands that a project, or the user for every project, has run around the work of the
//! agent: before a tool, after it, and when the agent says it is done.

use super::*;
use std::sync::LazyLock;

const PROJECT_FILE: &str = ".loors/hooks.json";
const MAX_FILE: u64 = 64 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 60;
/// How much of what a hook prints reaches the model.
const MAX_OUTPUT: usize = 4000;
/// The exit code with which a hook stops the call, or says that the work is not done.
const REFUSES: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Moment {
    BeforeTool,
    AfterTool,
    AfterTurn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hook {
    on: Moment,
    /// Names of tools split by `|`; `*` stands for any text. Without it, all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool: Option<String>,
    /// Only for calls about a file that matches, such as `src/**/*.ts` or `*.py`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<String>,
    run: String,
    /// In seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HookFile {
    hooks: Vec<Hook>,
}

impl Hook {
    fn is_for(&self, moment: Moment, tool: &str, file: Option<&str>) -> bool {
        let any = |patterns: &str, text: &str| {
            let mut patterns = patterns.split('|').map(str::trim);
            patterns.any(|pattern| matches_glob(pattern, text))
        };
        self.on == moment
            && self.tool.as_deref().is_none_or(|names| any(names, tool))
            && self
                .files
                .as_deref()
                .is_none_or(|files| file.is_some_and(|file| any(files, file)))
    }
}

/// Whether a path matches a pattern. One without folders is about the name of the file.
fn matches_glob(pattern: &str, text: &str) -> bool {
    let name = text.rsplit('/').next().unwrap_or(text);
    let text = if pattern.contains('/') { text } else { name };
    let glob = globset::GlobBuilder::new(pattern.trim_start_matches("./"))
        .literal_separator(true)
        .build();
    glob.is_ok_and(|glob| glob.compile_matcher().is_match(text))
}

/// The hooks of a turn. They are read when the agent is about to use its first tool.
#[derive(Default)]
pub(super) struct Hooks {
    hooks: Vec<Hook>,
    /// What went wrong with them, for the next result.
    notes: Vec<String>,
    /// How many times one has sent the model back to work.
    sent_back: usize,
}

/// What a hook is told, as JSON on its standard input.
struct Occasion<'a> {
    moment: Moment,
    tool: &'a str,
    file: Option<String>,
    about: Value,
}

fn read_hooks(path: &Path) -> Option<Result<(String, Vec<Hook>), String>> {
    use std::io::Read;
    let mut text = String::new();
    let file = fs::File::open(path).ok()?;
    let read = file.take(MAX_FILE).read_to_string(&mut text);
    let parsed = read.map_err(|err| err.to_string()).and_then(|_| {
        let text = text.trim_start_matches('\u{feff}');
        serde_json::from_str::<HookFile>(text).map_err(|err| err.to_string())
    });
    Some(parsed.map(|file| (text, file.hooks)))
}

fn approvals_file() -> PathBuf {
    crate::paths::loors_data_dir().join("approved_hooks.json")
}

fn approved_hooks() -> Vec<String> {
    let text = fs::read_to_string(approvals_file()).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

/// What the user approves is this text in this project: a change is asked about again.
fn approval_of(root: &Path, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(root.to_string_lossy().as_bytes());
    hash.update([0]);
    hash.update(text.as_bytes());
    hex::encode(hash.finalize())
}

/// Refused hooks are not asked about again until Loors is opened again.
static REFUSED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Reads the hooks before the first tool of the turn. Those of the project come with its
    /// files, which may be somebody else's, so they do nothing until the user says yes.
    pub(super) async fn load_hooks(&mut self, session: &AgentSession, message_id: &str) {
        let apply = self.work_mode == AgentWorkMode::Agent
            && self.has_workspace
            && !self.strict_isolation
            && !crate::tools::commands::isolated_tools_required()
            && session.permission_mode != PermissionMode::ReadOnly;
        if self.hooks.is_some() {
            return;
        }
        let mut loaded = Hooks::default();
        if apply {
            if let Some(read) = read_hooks(&crate::paths::loors_data_dir().join("hooks.json")) {
                match read {
                    Ok((_, hooks)) => loaded.hooks = hooks,
                    Err(error) => loaded.notes.push(unreadable("your hooks.json", &error)),
                }
            }
            // A worker has the hooks of the project, not those of its copy, which it can change.
            let boss = session.works_for.as_ref();
            let project = boss.map_or(&session.workspace, |boss| &boss.project);
            let root = crate::tools::workspace_root(project);
            let root = root.and_then(|root| root.canonicalize().map_err(|err| err.to_string()));
            if let Ok(root) = root {
                match read_hooks(&root.join(PROJECT_FILE)) {
                    Some(Ok((text, hooks))) if !hooks.is_empty() => {
                        let approval = approval_of(&root, &text);
                        if self
                            .hooks_approved(&approval, &hooks, session, message_id)
                            .await
                        {
                            loaded.hooks.extend(hooks);
                        }
                    }
                    Some(Err(error)) => loaded.notes.push(unreadable(PROJECT_FILE, &error)),
                    _ => {}
                }
            }
        }
        self.hooks = Some(loaded);
    }

    async fn hooks_approved(
        &mut self,
        approval: &str,
        hooks: &[Hook],
        session: &AgentSession,
        message_id: &str,
    ) -> bool {
        if approved_hooks().iter().any(|known| known == approval) {
            return true;
        }
        let refused = |known: &HashSet<String>| known.contains(approval);
        if REFUSED.lock().is_ok_and(|known| refused(&known)) {
            return false;
        }
        let shown = json!({ "file": PROJECT_FILE, "hooks": hooks });
        let asked = PermissionAsked {
            message_id: message_id.to_owned(),
            call_id: format!("hooks-{message_id}"),
            tool_name: "project_hooks".into(),
            summary: "Run the commands of this project while the agent works".into(),
            preview: serde_json::to_string(&shown).unwrap_or_default(),
            allowances: Vec::new(),
        };
        let (decision, timed_out) = self.ask_permission(session, asked).await;
        if decision.approved {
            let mut known = approved_hooks();
            known.push(approval.to_owned());
            let text = serde_json::to_string_pretty(&known).unwrap_or_default();
            // Not kept means that it is asked again in the next turn.
            let _ = fs::write(approvals_file(), text);
        } else if !timed_out && !self.cancel.load(Ordering::SeqCst) {
            if let Ok(mut known) = REFUSED.lock() {
                known.insert(approval.to_owned());
            }
        }
        decision.approved
    }

    /// Why a hook does not let the call run, if one does not.
    pub(super) async fn hook_refusal(
        &mut self,
        tool: &str,
        args: &Value,
        session: &AgentSession,
    ) -> Option<String> {
        let occasion = Occasion {
            moment: Moment::BeforeTool,
            tool,
            file: file_of(&session.workspace, args["path"].as_str()),
            about: json!({ "args": args }),
        };
        let refusal = self.run_hooks(&occasion, session).await?.err()?;
        Some(format!("A hook of the project did not let this call run, so nothing was done. Do not look for a way around it.\n{refusal}"))
    }

    /// Runs the hooks for a finished call and returns what they have to say. What they do to
    /// the file of an edit becomes part of it.
    pub(super) async fn hooks_after(
        &mut self,
        record: &mut AgentToolCallRecord,
        output: &str,
        session: &AgentSession,
    ) -> Option<String> {
        let status = match record.status.as_str() {
            "running" => "success",
            status => status,
        };
        let args: Value = serde_json::from_str(&record.args_json).unwrap_or_default();
        let occasion = Occasion {
            moment: Moment::AfterTool,
            tool: &record.name,
            file: file_of(&session.workspace, record.file_path.as_deref()),
            about: json!({
                "args": args,
                "status": status,
                "output": truncate_chars(output, 20_000),
            }),
        };
        let ran = self.run_hooks(&occasion, session).await.is_some();
        if let Some(left) = record.undo_expected_state.clone().filter(|_| ran) {
            take_in_change(record, &session.workspace, &left);
        }
        let said = std::mem::take(&mut self.hooks.as_mut()?.notes);
        (!said.is_empty()).then(|| said.join("\n\n"))
    }

    /// Runs the hooks for the end of the turn. `Continue` when one says that the work is not
    /// done, with its reasons given to the model.
    pub(super) async fn hooks_after_turn(
        &mut self,
        step: usize,
        answer: &str,
        session: &AgentSession,
    ) -> StepFlow<()> {
        let occasion = Occasion {
            moment: Moment::AfterTurn,
            tool: "",
            file: None,
            about: json!({ "answer": truncate_chars(answer, 20_000) }),
        };
        let Some(Err(refusal)) = self.run_hooks(&occasion, session).await else {
            return StepFlow::Next(());
        };
        let can_go_on = self.can_go_on(step);
        let limit = self.state.budget.recovery_attempts;
        let Some(hooks) = self.hooks.as_mut() else {
            return StepFlow::Next(());
        };
        if !can_go_on || hooks.sent_back >= limit {
            return StepFlow::Next(());
        }
        hooks.sent_back += 1;
        self.push_chat_text("assistant", answer.to_owned());
        self.push_chat_text("user", format!("[Loors] A hook of the project says that the work is not done. Take care of what it says, or explain why it does not apply.\n{refusal}"));
        StepFlow::Continue
    }

    /// Runs the hooks for an occasion, in order, and stops at the first that refuses, which is
    /// the error. What the others print is kept as notes. `None` when there are none for it.
    async fn run_hooks(
        &mut self,
        occasion: &Occasion<'_>,
        session: &AgentSession,
    ) -> Option<Result<(), String>> {
        let file = occasion.file.as_deref();
        let wanted: Vec<Hook> = {
            let hooks = &self.hooks.as_ref()?.hooks;
            let is_for = |hook: &&Hook| hook.is_for(occasion.moment, occasion.tool, file);
            hooks.iter().filter(is_for).cloned().collect()
        };
        if wanted.is_empty() {
            return None;
        }
        let root = crate::tools::workspace_root(&session.workspace).ok()?;
        let mut told = json!({
            "event": occasion.moment,
            "session": session.id,
            "workspace": session.workspace,
        });
        if let (Some(told), Some(about)) = (told.as_object_mut(), occasion.about.as_object()) {
            told.extend(about.clone());
            if occasion.moment != Moment::AfterTurn {
                told.insert("tool".into(), json!(occasion.tool));
                told.insert("file".into(), json!(file));
            }
        }
        let env = [
            ("LOORS_TOOL", occasion.tool),
            ("LOORS_FILE", file.unwrap_or_default()),
        ];
        for hook in wanted {
            let script = SideCommand {
                root: &root,
                script: &hook.run,
                input: told.to_string(),
                env: &env,
                seconds: hook.timeout.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, 600),
            };
            let (code, printed) = match script.run(&self.cancel).await {
                Ok(ended) => (ended.code, ended.printed()),
                Err(error) => (None, error),
            };
            let printed = tail_chars(printed.trim(), MAX_OUTPUT);
            let refuses = code == Some(REFUSES);
            if code == Some(0) && printed.is_empty() {
                continue;
            }
            let end = match code {
                Some(0) => String::new(),
                Some(code) => format!(", exit code {code}"),
                None => ", it could not finish".into(),
            };
            let note = format!(
                "[Hook `{}`{end}]\n{printed}",
                truncate_chars(&hook.run, 200)
            );
            if refuses && occasion.moment != Moment::AfterTool {
                return Some(Err(note));
            }
            self.hooks.as_mut()?.notes.push(note);
        }
        Some(Ok(()))
    }
}

fn unreadable(file: &str, error: &str) -> String {
    format!("[Loors could not read {file}, so none of its hooks run: {error}]")
}

/// The path of a file inside the project, with `/`, as the patterns are written.
fn file_of(workspace: &str, path: Option<&str>) -> Option<String> {
    let path = path?;
    let inside = || {
        let root = crate::tools::workspace_root(workspace).ok()?;
        let root = root.canonicalize().ok()?;
        let file = crate::tools::resolve_safe_path(workspace, path).ok()?;
        Some(file.strip_prefix(root).ok()?.to_str()?.to_owned())
    };
    let file = inside().unwrap_or_else(|| path.to_owned());
    Some(file.replace('\\', "/"))
}

fn tail_chars(text: &str, limit: usize) -> String {
    let skip = text.chars().count().saturating_sub(limit);
    text.chars().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_is_for_the_tools_and_files_it_names() {
        let hook = |tool: Option<&str>, files: Option<&str>| Hook {
            on: Moment::AfterTool,
            tool: tool.map(str::to_owned),
            files: files.map(str::to_owned),
            run: String::new(),
            timeout: None,
        };
        let after = Moment::AfterTool;
        let edits = hook(Some("edit_file | write_*"), Some("*.ts|docs/**/*.md"));
        assert!(edits.is_for(after, "write_file", Some("src/deep/a.ts")));
        assert!(edits.is_for(after, "edit_file", Some("docs/a/b.md")));
        assert!(!edits.is_for(after, "edit_file", Some("a/docs/b.md")));
        assert!(!edits.is_for(after, "run_cmd", Some("a.ts")));
        assert!(!edits.is_for(after, "edit_file", None));
        assert!(!edits.is_for(Moment::BeforeTool, "edit_file", Some("a.ts")));
        assert!(hook(None, None).is_for(after, "run_cmd", None));
    }

    #[test]
    fn a_file_with_a_mistake_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        assert!(read_hooks(&path).is_none());
        let text = r#"{"hooks": [{"on": "before_tool", "tols": "x", "run": "true"}]}"#;
        fs::write(&path, text).unwrap();
        assert!(read_hooks(&path).unwrap().unwrap_err().contains("tols"));
        fs::write(&path, text.replace("tols", "tool")).unwrap();
        assert_eq!(read_hooks(&path).unwrap().unwrap().1.len(), 1);
    }

    #[test]
    fn an_approval_is_for_one_text_in_one_project() {
        let approval = approval_of(Path::new("/a"), "x");
        assert_eq!(approval, approval_of(Path::new("/a"), "x"));
        assert_ne!(approval, approval_of(Path::new("/a"), "y"));
        assert_ne!(approval, approval_of(Path::new("/b"), "x"));
    }
}

#[cfg(test)]
mod turn_tests {
    use super::super::turn_tests::{run_turn, Reply, ScriptedModel};
    use super::*;

    /// Says no to files named `secret`, adds a line to the ones that are written, and asks
    /// once for a file before the turn may end.
    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let (guard, add, end) = if cfg!(windows) {
            (
                "$call = $input | Out-String | ConvertFrom-Json; if ($call.args.path -like '*secret*') { Write-Output 'not that one'; exit 2 }",
                "Add-Content -Encoding ascii $env:LOORS_FILE 'added'",
                "if (-not (Test-Path notes.txt)) { Write-Output 'notes.txt is missing'; exit 2 }",
            )
        } else {
            (
                "if grep -q secret; then echo not that one; exit 2; fi",
                "echo added >> \"$LOORS_FILE\"",
                "[ -e notes.txt ] || { echo notes.txt is missing; exit 2; }",
            )
        };
        let hooks = json!({ "hooks": [
            { "on": "before_tool", "tool": "write_file", "run": guard },
            { "on": "after_tool", "files": "*.txt", "run": add },
            { "on": "after_turn", "run": end },
        ]});
        fs::create_dir(dir.path().join(".loors")).unwrap();
        fs::write(dir.path().join(PROJECT_FILE), hooks.to_string()).unwrap();
        dir
    }

    fn write(path: &str) -> Reply {
        Reply::Tool("write_file", json!({"path": path, "content": "text\n"}))
    }

    #[tokio::test]
    async fn the_hooks_of_a_project_guard_its_files_and_the_end_of_the_turn() {
        let dir = project();
        let model = ScriptedModel::start(vec![
            write("secret.txt"),
            write("a.txt"),
            Reply::Text("Done."),
            write("notes.txt"),
            Reply::Text("Now it is done."),
        ])
        .await;
        let (session, events) = run_turn(&model, dir.path(), "write it", |session| {
            session.final_check = Some("off".into())
        })
        .await;
        let asked: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "permission_requested")
            .collect();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0]["tool_name"], "project_hooks");
        assert!(asked[0]["preview"].as_str().unwrap().contains("after_turn"));

        assert!(model.last_message(1).contains("not that one"));
        assert!(!dir.path().join("secret.txt").exists());
        assert!(model.last_message(3).contains("notes.txt is missing"));
        // The last request is the reminder to run what was changed.
        assert_eq!(model.count(), 6);

        let written = fs::read_to_string(dir.path().join("a.txt")).unwrap();
        assert!(written.starts_with("text\n") && written.contains("added"));
        // What the hook added is undone with the edit.
        let calls = session.messages.iter().flat_map(|m| &m.tool_calls);
        let call = calls.clone().find(|call| call.args_json.contains("a.txt"));
        let left = crate::tools::file_state_fingerprint(Some(&written));
        assert_eq!(call.unwrap().undo_expected_state, Some(left));
        assert_eq!(call.unwrap().added_lines, 2);
    }

    #[tokio::test]
    async fn nothing_of_a_project_runs_in_read_only_mode() {
        let dir = project();
        let read = Reply::Tool("read_file", json!({"path": ".loors/hooks.json"}));
        let model = ScriptedModel::start(vec![read, Reply::Text("Read.")]).await;
        let (_, events) = run_turn(&model, dir.path(), "read it", |session| {
            session.permission_mode = PermissionMode::ReadOnly
        })
        .await;
        assert!(events
            .iter()
            .all(|event| event["type"] != "permission_requested"));
        assert_eq!(model.count(), 2);
    }
}
