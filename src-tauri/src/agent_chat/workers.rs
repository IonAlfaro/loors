//! Workers: agents that change files in a copy of the project of their own while the main one
//! goes on with something else. Each one is a whole turn, with the same tools, permissions and
//! final check. What it did reaches the project only when the main agent takes it.

mod copy;

use super::work_check::CheckStatus;
use super::*;
use std::future::Future;
use std::pin::Pin;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Workers that may be waiting or at work in one turn.
const MAX_WORKERS: usize = 8;
/// How much of its answer and of its changes the main agent is told.
const MAX_ANSWER: usize = 6_000;
const MAX_DIFF: usize = 12_000;
/// Copies that nobody took are kept for this long.
const KEEP_FOR: Duration = Duration::from_secs(14 * 24 * 3600);

/// Tools that are not for a worker: nobody answers its questions, and it has no workers.
const NOT_FOR_WORKERS: [&str; 5] = [
    "ask_question",
    "start_worker",
    "take_worker_changes",
    "schedule_task",
    "cancel_scheduled_task",
];

pub(super) fn is_worker_tool(name: &str) -> bool {
    matches!(name, "start_worker" | "take_worker_changes")
}

pub(super) fn allowed_for(session: &AgentSession, tool: &str) -> bool {
    match session.works_for {
        Some(_) => !NOT_FOR_WORKERS.contains(&tool),
        None => {
            let has_project = !matches!(session.workspace.trim(), "" | ".");
            !is_worker_tool(tool)
                || (has_project && session.permission_mode != PermissionMode::ReadOnly)
        }
    }
}

/// For whom a worker works.
#[derive(Debug, Clone, Default)]
pub struct WorksFor {
    /// The conversation that started it, where its permissions are asked.
    pub(super) session: String,
    pub(super) name: String,
    /// The project that its own is a copy of.
    pub(super) project: String,
    /// What the user has written, which is what says which sites it may open.
    pub(super) user_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    Working,
    Finished,
    Failed,
    Taken,
}

/// A worker as the user sees it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerView {
    pub id: String,
    pub name: String,
    pub state: WorkerState,
    /// The tool it is using, and on what; or the error that ended it.
    pub tool: String,
    pub note: String,
    /// How many files it changed, once it has ended.
    pub files: Option<usize>,
    /// How the check of the project went in its copy.
    pub check: Option<CheckStatus>,
}

struct Ended {
    worker: String,
    /// The rules that the user allowed while it worked.
    allowed: Vec<String>,
    report: String,
}

type Job<'a> = Pin<Box<dyn Future<Output = Ended> + Send + 'a>>;
type Emit = Box<dyn Fn(AgentChatEvent) + Send + Sync>;

/// The workers of a turn, as its loop knows them.
pub(super) struct Crew<'a> {
    jobs: UnboundedSender<Job<'a>>,
    ended: UnboundedReceiver<Ended>,
    working: HashSet<String>,
    /// The size of context asked for, so that a worker does not load the model again.
    context: Option<u32>,
    /// The rules that the user allowed to workers whose report has already been given.
    allowed: Vec<String>,
}

/// Makes the crew of a turn and what runs its workers, which has to be waited for next to it.
pub(super) fn crew<'a>(
    context: Option<u32>,
    at_once: usize,
) -> (Crew<'a>, impl Future<Output = ()> + Send + 'a) {
    let (jobs, mut waiting) = unbounded_channel::<Job<'a>>();
    let (tell, ended) = unbounded_channel();
    let run = async move {
        use futures_util::StreamExt;
        let mut running = futures_util::stream::FuturesUnordered::new();
        loop {
            tokio::select! {
                Some(done) = running.next(), if !running.is_empty() => { let _ = tell.send(done); }
                Some(job) = waiting.recv(), if running.len() < at_once.max(1) => running.push(job),
                else => std::future::pending().await,
            }
        }
    };
    let crew = Crew {
        jobs,
        ended,
        working: HashSet::new(),
        context,
        allowed: Vec::new(),
    };
    (crew, run)
}

impl Crew<'_> {
    /// Whether some worker is still at work or has ended and nobody has heard of it.
    pub(super) fn has_news_to_come(&self) -> bool {
        !self.working.is_empty() || !self.ended.is_empty()
    }
}

/// Where the workers of a conversation have their copies and what they said.
pub(super) fn workers_dir(session_id: &str) -> PathBuf {
    crate::paths::loors_data_dir()
        .join("workers")
        .join(session_id)
}

/// Where a session is kept: those of workers do not go with the conversations of the user.
pub(super) fn dir_of(session: &AgentSession) -> PathBuf {
    match &session.works_for {
        Some(boss) => workers_dir(&boss.session),
        None => sessions_dir(),
    }
}

/// Removes everything about the workers of a conversation.
pub(super) fn forget_workers(session_id: &str) {
    let dir = workers_dir(session_id);
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        copy::remove(&entry.path());
    }
    let _ = fs::remove_dir_all(dir);
}

fn forget_old_workers() {
    let all = crate::paths::loors_data_dir().join("workers");
    for entry in fs::read_dir(all).into_iter().flatten().flatten() {
        let changed = entry.metadata().and_then(|meta| meta.modified());
        let old = changed.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP_FOR));
        if let Some(id) = entry.file_name().to_str().filter(|_| old) {
            forget_workers(id);
        }
    }
}

fn session_id_of(session_id: &str, worker: &str) -> String {
    format!("{worker}-{session_id}")
}

/// Whether a session is that of a worker of another one.
pub(super) fn is_worker_of(session_id: &str, boss: &str) -> bool {
    session_id.split_once('-').is_some_and(|(_, id)| id == boss)
}

/// `w1`, `w2`…: the first that this conversation has not used.
fn next_worker(session_id: &str) -> String {
    let dir = workers_dir(session_id);
    let used = |id: &String| {
        dir.join(id).exists()
            || dir
                .join(format!("{}.json", session_id_of(session_id, id)))
                .exists()
    };
    let mut ids = (1..).map(|number| format!("w{number}"));
    ids.find(|id| !used(id)).unwrap_or_default()
}

fn turn_of<'a>(
    llama: &'a LlamaCppManager,
    binary_path: String,
    state: &'a AgentChatState,
    session: AgentSession,
    prompt: String,
    context: Option<u32>,
    emit: Emit,
) -> Pin<Box<dyn Future<Output = Result<AgentSession, String>> + Send + 'a>> {
    Box::pin(run_agent_turn_with_retry(
        llama,
        binary_path,
        state,
        session,
        prompt,
        context,
        Vec::new(),
        None,
        false,
        emit,
    ))
}

/// What a worker is told of its situation before its task.
fn request(task: &str, instructions: &str, again: bool) -> String {
    if again {
        return format!("There is more to do in the same copy of the project, where your changes still are:\n\n{task}");
    }
    let instructions = match instructions {
        "" => String::new(),
        text => format!("Your instructions:\n{text}\n\n"),
    };
    format!("{instructions}You work for another agent, in a copy of the project that only you use. Files that git ignores are not in it, except the installed packages. Nobody can answer questions: decide for yourself and say what you assumed. Do only this task. Your changes are read and taken from the files, so do not commit them. When you are done, answer with what you changed and why, what you ran to check it, and what is left or doubtful.\n\nTask:\n{task}")
}

/// In a few words, what a call is about.
fn about(call: &AgentToolCallRecord) -> String {
    let args: Value = serde_json::from_str(&call.args_json).unwrap_or_default();
    let about = ["path", "command", "query", "pattern", "url"];
    let about = about.iter().find_map(|key| args[*key].as_str());
    let about = about.unwrap_or_default().lines().next().unwrap_or_default();
    truncate_chars(about, 80)
}

/// Stops what a worker left running, however its work ends.
struct StopTasks(String);

impl Drop for StopTasks {
    fn drop(&mut self) {
        crate::tools::stop_session_bg_tasks(&self.0);
    }
}

/// How the turn of a worker ended, from its last event.
#[derive(Default)]
struct End {
    status: String,
    summary: String,
    check: Option<WorkCheck>,
}

/// What the main agent is told when a worker ends, and what the user sees of it.
fn report_of(
    mut view: WorkerView,
    place: &Path,
    result: &Result<AgentSession, String>,
    end: &End,
) -> (String, WorkerView) {
    let (id, name) = (view.id.clone(), view.name.clone());
    view.state = WorkerState::Finished;
    let session = match result {
        Ok(session) => session,
        Err(error) => {
            let report = format!("[Loors] Worker {id} ({name}) could not do its work: {error}");
            view.state = WorkerState::Failed;
            view.note = error.clone();
            return (report, view);
        }
    };
    let answers = session.messages.iter().rev();
    let answer = answers
        .filter(|message| message.role == "assistant")
        .map(|message| message.content.trim())
        .find(|text| !text.is_empty());
    let answer = truncate_chars(answer.unwrap_or("It did not answer."), MAX_ANSWER);
    let mut report =
        format!("[Loors] Worker {id} ({name}) has ended.\n\nWhat it says:\n{answer}\n");
    if end.status != "completed" {
        report.push_str(&format!("\nIt ended as {}: {}\n", end.status, end.summary));
    }
    if let Some(check) = &end.check {
        view.check = Some(check.status);
        let commands = check.commands.join(", ");
        let checked = match check.status {
            CheckStatus::Passed => format!("check passed ({commands})"),
            CheckStatus::Failed => format!("check failed ({commands}: {})", check.detail),
            CheckStatus::NotRun => format!("check not run ({})", check.detail),
        };
        report.push_str(&format!(
            "\nLoors ran the project's check in its copy: {checked}.\n"
        ));
    }
    let (files, diff) = match copy::difference(place) {
        Ok(changes) => changes,
        Err(error) => {
            report.push_str(&format!("\nIts changes could not be read: {error}"));
            view.note = error;
            return (report, view);
        }
    };
    view.files = Some(files.len());
    if files.is_empty() {
        report.push_str("\nIt changed no files.");
        return (report, view);
    }
    report.push_str(&format!(
        "\nFiles it changed in its copy:\n{}\n\n{}\n\nNone of this is in the project yet. Look it over. take_worker_changes with worker \"{id}\" puts it there; start_worker with worker \"{id}\" and a task asks it for something else.",
        files.join("\n"),
        tool_result_for_model(&diff, MAX_DIFF),
    ));
    (report, view)
}

impl<'a, F> TurnLoop<'a, F>
where
    F: Fn(AgentChatEvent) + Send + Sync + 'static,
{
    /// Starts a worker, or gives more work to one that has ended.
    pub(super) async fn start_worker(
        &mut self,
        args: &Value,
        session: &AgentSession,
        record: &mut AgentToolCallRecord,
    ) -> String {
        match self.new_worker(args, session).await {
            Ok((view, job)) => {
                record.status = "success".into();
                self.crew.working.insert(view.id.clone());
                // With room for one conversation in the model, both at once would only make
                // it read everything again at each step.
                let alone = self.port.is_some()
                    && self.state.subagent_parallelism.load(Ordering::Acquire) <= 1;
                if alone {
                    let ended = job.await;
                    self.crew.working.remove(&ended.worker);
                    self.crew.allowed.extend(ended.allowed);
                    return ended.report;
                }
                let _ = self.crew.jobs.send(job);
                let WorkerView { id, name, .. } = view;
                format!("Worker {id} ({name}) is at work in its own copy of the project. You will be told when it ends: go on with something else that does not touch the same files, or if there is nothing else, say so and Loors waits for it. Do not do its task yourself.")
            }
            Err(error) => {
                record.status = "error".into();
                error
            }
        }
    }

    async fn new_worker(
        &mut self,
        args: &Value,
        session: &AgentSession,
    ) -> Result<(WorkerView, Job<'a>), String> {
        let text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        let task = text("task").ok_or("A worker needs a non-empty 'task'; none started.")?;
        if self.crew.working.len() >= MAX_WORKERS {
            return Err(format!(
                "There are already {MAX_WORKERS} workers; wait for one to end."
            ));
        }
        let agent = text("agent")
            .map(|name| custom::find_agent(&session.workspace, name))
            .transpose()?;
        if let Some(agent) = agent.as_ref().filter(|agent| agent.read_only) {
            return Err(format!(
                "The agent \"{}\" may only read. Use it with spawn_subagent.",
                agent.name
            ));
        }
        let boss = WorksFor {
            session: session.id.clone(),
            name: String::new(),
            project: session.workspace.clone(),
            user_text: user_text_of(session),
        };
        let again = text("worker").is_some();
        let mut worker = match text("worker") {
            Some(id) => self.known_worker(id, session)?,
            None => {
                let first = task.lines().next().unwrap_or(task);
                let named = agent.as_ref().map(|agent| agent.name.as_str());
                let name = text("name").or(named).unwrap_or(first);
                copied_session(session, &truncate_chars(name, 60)).await?
            }
        };
        worker.permission_mode = session.permission_mode.clone();
        worker.allowed_session_tools = session.allowed_session_tools.clone();
        worker.works_for = Some(WorksFor {
            name: worker.title.clone(),
            ..boss
        });
        if let Some(model) = agent.as_ref().and_then(|agent| agent.model.clone()) {
            // Only one local model is loaded at a time, and this conversation has it.
            if self.port.is_none() || crate::inference::cloud::is_cloud_model(&model) {
                worker.model_path = model;
            }
        }
        let instructions = agent.map(|agent| agent.instructions).unwrap_or_default();
        let prompt = request(task, &instructions, again);
        Ok(self.job(worker, prompt, session))
    }

    /// A worker of this conversation that has already ended.
    fn known_worker(&self, id: &str, session: &AgentSession) -> Result<AgentSession, String> {
        if self.crew.working.contains(id) {
            return Err(format!(
                "Worker {id} is still at work; you will be told when it ends."
            ));
        }
        let gone = || {
            format!(
                "There is no worker \"{id}\" with a copy of the project any more. Start a new one."
            )
        };
        let known = id.len() <= 6 && id.bytes().all(|byte| byte.is_ascii_alphanumeric());
        let dir = workers_dir(&session.id);
        if !known || !dir.join(id).is_dir() {
            return Err(gone());
        }
        load_session_in(&dir, &session_id_of(&session.id, id)).map_err(|_| gone())
    }

    /// The whole work of a worker, to be run next to the turn.
    fn job(
        &self,
        worker: AgentSession,
        prompt: String,
        session: &AgentSession,
    ) -> (WorkerView, Job<'a>) {
        let id = worker.id.split('-').next().unwrap_or_default().to_owned();
        let view = WorkerView {
            name: worker.title.clone(),
            state: WorkerState::Working,
            tool: String::new(),
            note: String::new(),
            files: None,
            check: None,
            id,
        };
        let place = workers_dir(&session.id).join(&view.id);
        let end = Arc::new(Mutex::new(End::default()));
        let tell = {
            let (emit, session_id) = (self.emit.clone(), session.id.clone());
            move |worker: WorkerView| {
                emit(AgentChatEvent::WorkerUpdated {
                    session_id: session_id.clone(),
                    worker,
                })
            }
        };
        tell(view.clone());
        let emit: Emit = {
            let (parent, tell) = (self.emit.clone(), tell.clone());
            let (view, end) = (view.clone(), end.clone());
            Box::new(move |event| match event {
                AgentChatEvent::PermissionRequested { .. } => parent(event),
                AgentChatEvent::ToolStarted { call, .. } => tell(WorkerView {
                    note: about(&call),
                    tool: call.name,
                    ..view.clone()
                }),
                AgentChatEvent::TurnFinished {
                    status,
                    summary,
                    check,
                    ..
                } => {
                    if let Ok(mut end) = end.lock() {
                        *end = End {
                            status,
                            summary,
                            check,
                        };
                    }
                }
                _ => {}
            })
        };
        let left_running = StopTasks(worker.id.clone());
        let turn = turn_of(
            self.llama,
            self.binary_path.clone(),
            self.owner_state,
            worker,
            prompt,
            self.crew.context,
            emit,
        );
        let shown = view.clone();
        let job = async move {
            let result = turn.await;
            drop(left_running);
            let allowed = result.as_ref().map_or_else(
                |_| Vec::new(),
                |session| session.allowed_session_tools.clone(),
            );
            let worker = view.id.clone();
            let failed = WorkerView {
                state: WorkerState::Failed,
                ..view.clone()
            };
            let told = tokio::task::spawn_blocking(move || {
                let end = end.lock().map(|mut end| std::mem::take(&mut *end));
                report_of(view, &place, &result, &end.unwrap_or_default())
            });
            let told = told.await;
            let (report, view) = told.unwrap_or_else(|error| (error.to_string(), failed));
            tell(view);
            Ended {
                worker,
                allowed,
                report,
            }
        };
        (shown, Box::pin(job))
    }

    /// Tells the model about the workers that have ended since its last step.
    pub(super) fn hear_workers(&mut self, session: &mut AgentSession) {
        while let Ok(ended) = self.crew.ended.try_recv() {
            self.crew.working.remove(&ended.worker);
            self.crew.allowed.extend(ended.allowed);
            self.push_chat_text("user", ended.report);
        }
        for rule in std::mem::take(&mut self.crew.allowed) {
            if !session.allowed_session_tools.contains(&rule) {
                session.allowed_session_tools.push(rule);
            }
        }
    }

    /// Waits until a worker ends, the user says something or the turn is stopped.
    pub(super) async fn wait_for_news(&self) {
        while self.crew.ended.is_empty()
            && !self.state.has_steering()
            && !self.cancel.load(Ordering::SeqCst)
        {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// Stops the workers of an attempt that is being undone.
    pub(super) async fn dismiss_workers(&mut self, session: &AgentSession) {
        for id in &self.crew.working {
            let id = session_id_of(&session.id, id);
            self.owner_state.stop_turn(Some(&id));
        }
        while !self.crew.working.is_empty() {
            match self.crew.ended.recv().await {
                Some(ended) => self.crew.working.remove(&ended.worker),
                None => break,
            };
        }
        while self.crew.ended.try_recv().is_ok() {}
    }

    /// What the user is shown before the changes of a worker are taken.
    pub(super) fn changes_to_show(args: &Value, session: &AgentSession) -> Option<String> {
        let id = args["worker"].as_str()?.trim();
        let place = place_of(session, id).ok()?;
        let (files, diff) = copy::difference(&place).ok()?;
        let diff = truncate_chars(&diff, 60_000);
        Some(json!({ "worker": id, "files": files, "diff": diff }).to_string())
    }

    /// Puts the work of a worker in the project. Each file becomes an edit of its own, which
    /// can be seen and undone like any other.
    pub(super) async fn take_worker_changes(
        &mut self,
        args: &Value,
        session: &AgentSession,
        record: &mut AgentToolCallRecord,
    ) -> String {
        let id = args["worker"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let merged = match self.crew.working.contains(&id) {
            true => Err(format!("Worker {id} is still at work.")),
            false => place_of(session, &id),
        };
        let merged = match merged {
            Ok(place) => {
                let project = PathBuf::from(&session.workspace);
                let merge = move || copy::merge(&place, &project).map(|merge| (merge, place));
                let merged = tokio::task::spawn_blocking(merge).await;
                merged.unwrap_or_else(|error| Err(error.to_string()))
            }
            Err(error) => Err(error),
        };
        let (merge, place) = match merged {
            Ok(merged) => merged,
            Err(error) => {
                record.status = "error".into();
                return format!("Nothing was taken: {error}");
            }
        };
        let (mut taken, mut failed) = (Vec::new(), Vec::new());
        for (at, file) in merge.changed.into_iter().enumerate() {
            let path = file.path.clone();
            match put_in_project(file, &session.workspace, format!("{}-{at}", record.id)) {
                Ok(edit) => {
                    taken.push(path);
                    self.taken_edits.push(edit);
                }
                Err(error) => failed.push(format!("{path}: {error}")),
            }
        }
        let mut said = match taken.len() {
            0 => "No files were changed in the project.".to_owned(),
            _ => format!("Now in the project:\n{}", taken.join("\n")),
        };
        for (title, files) in [
            ("Not taken, because the same lines have changed in the project since the worker started. Read these files and make the change by hand", &merge.conflicts),
            ("Not taken, because they are outside the folder of the project", &merge.outside),
            ("Not taken, because they could not be written", &failed),
        ] {
            if !files.is_empty() {
                said.push_str(&format!("\n\n{title}:\n{}", files.join("\n")));
            }
        }
        let all = merge.conflicts.is_empty() && failed.is_empty();
        record.status = if all { "success" } else { "error" }.into();
        if all {
            let _ = tokio::task::spawn_blocking(move || copy::remove(&place)).await;
        }
        let known = load_session_in(&workers_dir(&session.id), &session_id_of(&session.id, &id));
        (self.emit)(AgentChatEvent::WorkerUpdated {
            session_id: session.id.clone(),
            worker: WorkerView {
                name: known.map_or_else(|_| id.clone(), |worker| worker.title),
                id,
                state: if all {
                    WorkerState::Taken
                } else {
                    WorkerState::Finished
                },
                tool: String::new(),
                note: String::new(),
                files: Some(merge.conflicts.len() + failed.len()),
                check: None,
            },
        });
        said
    }
}

fn place_of(session: &AgentSession, id: &str) -> Result<PathBuf, String> {
    let known = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric());
    let place = workers_dir(&session.id).join(id);
    if known && place.join(".git").is_dir() {
        return Ok(place);
    }
    Err(format!(
        "There is no worker \"{id}\" with changes to take. They may have been taken already."
    ))
}

/// The session of a new worker, with its copy of the project made.
async fn copied_session(session: &AgentSession, name: &str) -> Result<AgentSession, String> {
    let id = next_worker(&session.id);
    let place = workers_dir(&session.id).join(&id);
    let project = crate::tools::workspace_root(&session.workspace)?;
    let project = project.canonicalize().map_err(|error| error.to_string())?;
    let make = move || {
        forget_old_workers();
        copy::make(&project, &place).inspect_err(|_| copy::remove(&place))
    };
    let made = tokio::task::spawn_blocking(make).await;
    let made = made.unwrap_or_else(|error| Err(error.to_string()));
    let folder = made.map_err(|error| {
        format!("The project could not be copied, so no worker started: {error}. Workers need a git repository with a commit. Do the work yourself.")
    })?;
    Ok(AgentSession {
        id: session_id_of(&session.id, &id),
        title: name.to_owned(),
        workspace: folder.to_string_lossy().into_owned(),
        messages: Vec::new(),
        digest: None,
        rewound: None,
        execution_checkpoint: None,
        pinned_files: Vec::new(),
        pinned: false,
        use_rag: false,
        attempts: 1,
        revision: 0,
        updated_at: 0,
        ..session.clone()
    })
}

/// Writes one file and tells it as an edit.
fn put_in_project(
    file: copy::Changed,
    workspace: &str,
    id: String,
) -> Result<AgentToolCallRecord, String> {
    let target = crate::tools::resolve_safe_path(workspace, &file.path)?;
    let now = fs::read(&target).ok();
    if now != file.before {
        return Err("it has just changed".into());
    }
    let written = match &file.after {
        Some(bytes) => match target.parent() {
            Some(folder) => fs::create_dir_all(folder).and_then(|()| fs::write(&target, bytes)),
            None => fs::write(&target, bytes),
        },
        None => fs::remove_file(&target),
    };
    written.map_err(|error| error.to_string())?;
    #[cfg(unix)]
    if let Some(mode) = file.mode.filter(|_| file.after.is_some()) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode));
    }
    let text = |bytes: Option<Vec<u8>>| bytes.map(String::from_utf8).transpose().ok();
    let (name, args) = match &file.after {
        Some(bytes) => (
            "write_file",
            json!({ "path": file.path, "content": String::from_utf8_lossy(bytes) }),
        ),
        None => ("delete_file", json!({ "path": file.path })),
    };
    let mut record = tool_round::new_call_record(&crate::inference::ToolCall {
        id,
        call_type: "function".into(),
        function: crate::inference::ToolCallFunction {
            name: name.into(),
            arguments: args.to_string(),
        },
    });
    record.status = "success".into();
    record.output_preview = "Taken from the copy of a worker.".into();
    record.file_path = Some(file.path.clone());
    // Only text can be undone.
    if let (Some(before), Some(after)) = (text(file.before), text(file.after)) {
        let (diff, added, removed) =
            compute_compact_diff(before.as_deref(), after.as_deref(), &file.path);
        record.undo_expected_state = Some(crate::tools::file_state_fingerprint(after.as_deref()));
        record.file_existed = before.is_some();
        record.previous_content = before;
        record.diff_preview = Some(diff);
        record.added_lines = added;
        record.removed_lines = removed;
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::super::turn_tests::{run_turn, Reply, ScriptedModel};
    use super::copy::tests::project;
    use super::*;

    fn tool(name: &'static str, args: Value) -> Reply {
        Reply::Tool(name, args)
    }

    fn states(events: &[Value]) -> Vec<&str> {
        let updates = events
            .iter()
            .filter(|event| event["type"] == "worker_updated");
        let mut states: Vec<_> = updates
            .map(|event| event["worker"]["state"].as_str().unwrap())
            .collect();
        states.dedup();
        states
    }

    #[tokio::test]
    async fn a_worker_writes_in_its_copy_and_its_work_is_taken_as_edits() {
        let dir = project(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n")]);
        let root = dir.path();
        fs::write(root.join("mine.txt"), "not committed\n").unwrap();
        let edit = |old: &str, new: &str| {
            tool(
                "edit_file",
                json!({"path": "a.txt", "old_text": old, "new_text": new}),
            )
        };
        let model = ScriptedModel::start_with_worker(
            vec![
                tool(
                    "start_worker",
                    json!({"task": "Change the nine", "name": "Nine"}),
                ),
                edit("1", "one"),
                Reply::Text("I am waiting for it."),
                tool("take_worker_changes", json!({"worker": "w1"})),
                Reply::Text("Done."),
            ],
            vec![
                edit("9", "nine"),
                tool("write_file", json!({"path": "new.txt", "content": "new\n"})),
                tool("run_cmd", json!({"command": "echo seen"})),
                Reply::Text("The nine is changed."),
            ],
        )
        .await;
        let (session, events) = run_turn(&model, root, "do both", |session| {
            session.final_check = Some("off".into());
            session.permission_mode = PermissionMode::Ask;
        })
        .await;

        let requests = model.requests_of(false);
        let heard = requests
            .iter()
            .find(|text| text.contains("The nine is changed."))
            .unwrap();
        assert!(
            heard.contains("+nine") && heard.contains("new.txt (+1 -0)"),
            "{heard}"
        );
        assert!(!heard.contains("mine.txt"), "it was there before");
        let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("a.txt"), "one\n2\n3\n4\n5\n6\n7\n8\nnine\n");
        assert_eq!(read("new.txt"), "new\n");
        assert_eq!(states(&events), ["working", "finished", "taken"]);

        // It asks for its commands, not for what it writes in its copy.
        let asked: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "permission_requested")
            .map(|event| (event["tool_name"].as_str().unwrap(), &event["asked_by"]))
            .collect();
        assert!(asked.contains(&("run_cmd", &json!("Nine"))), "{asked:?}");
        assert!(
            asked.contains(&("take_worker_changes", &Value::Null)),
            "{asked:?}"
        );
        assert_eq!(
            asked.len(),
            3,
            "the third is the agent's own edit: {asked:?}"
        );
        let rules = session.allowed_session_tools.join(" ");
        assert!(rules.contains("echo"), "{rules}");

        let calls: Vec<_> = session
            .messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .collect();
        let taken = calls.iter().filter(|call| call.id.contains("-"));
        let taken: Vec<_> = taken
            .map(|call| (call.name.as_str(), call.added_lines))
            .collect();
        assert_eq!(taken, [("write_file", 1), ("write_file", 1)]);
        assert!(calls
            .iter()
            .all(|call| call.name != "write_file" || call.undo_expected_state.is_some()));
    }

    #[tokio::test]
    async fn what_clashes_is_left_out_and_the_worker_can_go_on() {
        let dir = project(&[("a.txt", "1\n")]);
        let write = |text: &str| tool("write_file", json!({"path": "a.txt", "content": text}));
        let model = ScriptedModel::start_with_worker(
            vec![
                tool("start_worker", json!({"task": "Change it"})),
                write("mine\n"),
                Reply::Text("Waiting."),
                tool("take_worker_changes", json!({"worker": "w1"})),
                tool(
                    "start_worker",
                    json!({"worker": "w1", "task": "Put it back"}),
                ),
                Reply::Text("Waiting again."),
                tool("take_worker_changes", json!({"worker": "w1"})),
                Reply::Text("Done."),
            ],
            vec![
                write("other\n"),
                Reply::Text("Changed."),
                Reply::Text("Changed."),
                write("1\n"),
                Reply::Text("It is back."),
                Reply::Text("It is back."),
            ],
        )
        .await;
        let (_, events) = run_turn(&model, dir.path(), "do it", |session| {
            session.final_check = Some("off".into())
        })
        .await;
        let requests = model.requests_of(false).join("\n");
        assert!(
            requests.contains("the same lines have changed"),
            "{requests}"
        );
        assert!(requests.contains("It changed no files."), "{requests}");
        assert!(model.requests_of(true).join("\n").contains("Put it back"));
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "mine\n"
        );
        assert_eq!(states(&events).last(), Some(&"taken"));
    }

    #[test]
    fn stopping_a_conversation_stops_its_workers_and_no_others() {
        let state = AgentChatState::default();
        let begin = |id: &str| state.begin_turn(id, HarnessBudget::default()).unwrap();
        let (boss, worker, other) = (begin("s-1"), begin("w1-s-1"), begin("w1-s-2"));
        state.stop_turn(Some("s-1"));
        let stopped = |turn: &types::AgentTurnState| turn.cancel.load(Ordering::SeqCst);
        assert!(stopped(&boss) && stopped(&worker) && !stopped(&other));
    }

    #[tokio::test]
    async fn without_git_no_worker_starts() {
        let dir = tempfile::tempdir().unwrap();
        let start = tool("start_worker", json!({"task": "Change it"}));
        let model = ScriptedModel::start(vec![start, Reply::Text("I did it myself.")]).await;
        run_turn(&model, dir.path(), "do it", |_| {}).await;
        assert!(model.last_message(1).contains("no worker started"));
    }
}
