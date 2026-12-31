//! Stateful computation for research runs: a long-lived Python interpreter that keeps its
//! variables between steps (`kernel` node).
//!
//! Every run owns a set of named sessions ([`Sessions`], found through a task-local like the
//! research store, so parallel branches share them). A session is one child process that reads
//! one JSON request per line (`{"code": "..."}`) and answers with one line that starts with a
//! random marker, so program output can never be mistaken for the reply. When the run ends the
//! sessions are dropped and the processes killed.
//!
//! The process runs inside a throwaway Docker container (`--network none`, memory and CPU
//! limits, the workspace mounted) when an image is given. Without an image it runs directly on
//! the machine, which the node only allows when the workflow says so (`allowHost`).
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

mod packages;
pub(crate) use self::packages::*;

/// Longest output kept per stream, in characters.
const MAX_OUTPUT: usize = 64 * 1024;

/// The program each session runs. Output of the user's code is captured per request, so only
/// this loop writes to the real stdout. `argv[1]` is the reply marker.
const BOOT: &str = r#"
import sys, os, json, io, contextlib, traceback, pickle, types, importlib
_real = sys.stdout
_marker = sys.argv[1]
_snap = sys.argv[2] if len(sys.argv) > 2 else ""
_globals = {"__name__": "__main__"}

def _snap_save():
    if not _snap:
        return
    keep, mods = {}, {}
    for _k, _v in list(_globals.items()):
        if _k.startswith("__"):
            continue
        if isinstance(_v, types.ModuleType):
            mods[_k] = _v.__name__
            continue
        try:
            pickle.dumps(_v)
            keep[_k] = _v
        except BaseException:
            pass
    try:
        os.makedirs(os.path.dirname(_snap) or ".", exist_ok=True)
        with open(_snap + ".tmp", "wb") as _f:
            pickle.dump({"vars": keep, "modules": mods}, _f)
        os.replace(_snap + ".tmp", _snap)
    except BaseException:
        pass

if _snap and os.path.exists(_snap):
    try:
        with open(_snap, "rb") as _f:
            _saved = pickle.load(_f)
        for _k, _m in _saved.get("modules", {}).items():
            try:
                _globals[_k] = importlib.import_module(_m)
            except BaseException:
                pass
        _globals.update(_saved.get("vars", {}))
    except BaseException:
        pass
for _line in sys.stdin:
    try:
        _code = json.loads(_line)["code"]
    except Exception:
        continue
    _out, _err, _error = io.StringIO(), io.StringIO(), None
    with contextlib.redirect_stdout(_out), contextlib.redirect_stderr(_err):
        try:
            exec(compile(_code, "<kernel>", "exec"), _globals)
        except SystemExit as _e:
            _error = "SystemExit: %s" % (_e.code,)
        except BaseException:
            _error = traceback.format_exc()
    if _error is None:
        _snap_save()
    _real.write("\n" + _marker + json.dumps({"stdout": _out.getvalue(), "stderr": _err.getvalue(), "error": _error}) + "\n")
    _real.flush()
"#;

/// How a session is started.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    pub workspace: String,
    /// Docker image to run in; empty runs on the machine itself.
    pub docker_image: String,
    /// Give the container network access (off by default).
    pub network: bool,
    pub memory: String,
    pub cpus: String,
    /// The Python to run; empty picks `python3` (`python` on Windows).
    pub interpreter: String,
    /// Python packages the session needs (`numpy`, `pandas>=2`). They are installed once into a
    /// folder of the workspace (with network, only for the install), so the session itself can
    /// stay offline.
    pub packages: Vec<String>,
    /// Keep the session's picklable variables on disk after every successful request and load
    /// them when a session starts, so a timeout, a crash or a restart no longer loses them.
    pub snapshot: bool,
    /// A virtual environment owned by Loors: packages are installed into it with its own `pip`
    /// (so they stay there for every session that uses it) instead of into the project.
    pub env_root: Option<std::path::PathBuf>,
}

/// What one request produced.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reply {
    pub stdout: String,
    pub stderr: String,
    /// The Python traceback, when the code raised.
    pub error: Option<String>,
}

#[derive(Debug)]
pub enum KernelError {
    /// The interpreter or Docker could not be started, or died.
    Failed(String),
    /// The code ran longer than allowed; the session was killed and its variables are gone.
    TimedOut,
    Cancelled,
}

struct Session {
    /// Held so that dropping the session kills the process.
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    marker: String,
    /// What the process wrote to stderr outside the code's own output (Docker's messages, for one).
    stderr: Arc<StdMutex<String>>,
    /// The container to remove when the session ends (only when it runs in Docker).
    container: Option<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // The session may be dropped by a timeout, a stop or the end of the run.
        if let Some(name) = self.container.take() {
            remove_container(&name);
        }
    }
}

/// Removes a container without waiting for it. The `docker` process is started before this
/// returns, so the removal happens even if the program exits right after.
pub(crate) fn remove_container(name: &str) {
    let child = crate::host_env::host(std::process::Command::new("docker"))
        .args(["rm", "-f", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        // Reap it, so a long-running server does not collect finished processes.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// The sessions of one run.
#[derive(Default)]
pub struct Sessions {
    map: Mutex<HashMap<String, Arc<Mutex<Option<Session>>>>>,
}

tokio::task_local! {
    static CURRENT: Arc<Sessions>;
}

pub fn current() -> Option<Arc<Sessions>> {
    CURRENT.try_with(Arc::clone).ok()
}

/// Runs `future` with `sessions` available to every kernel node in it.
pub fn scope<F: Future>(sessions: Arc<Sessions>, future: F) -> impl Future<Output = F::Output> {
    CURRENT.scope(sessions, future)
}

fn truncate(mut text: String) -> String {
    if text.chars().count() > MAX_OUTPUT {
        let cut: String = text.chars().take(MAX_OUTPUT).collect();
        text = format!("{cut}\n[output cut at {MAX_OUTPUT} characters]");
    }
    text
}

/// The Docker container name of the session that replies with `marker`.
fn container_name(marker: &str) -> String {
    format!(
        "loors-kernel-{}",
        marker.trim_matches('@').trim_start_matches("loors-")
    )
}

/// Characters a session name may keep when it becomes a file name.
fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "default".into()
    } else {
        cleaned
    }
}

/// Where the variables of session `name` are kept, relative to the workspace.
fn snapshot_rel(name: &str) -> String {
    format!(".loors/kernel/{}.pkl", safe_name(name))
}

fn workspace_root(launch: &Launch) -> Result<std::path::PathBuf, String> {
    let workspace = if launch.workspace.trim().is_empty() {
        "."
    } else {
        launch.workspace.as_str()
    };
    Path::new(workspace)
        .canonicalize()
        .map_err(|_| format!("The workspace '{workspace}' does not exist."))
}

fn interpreter_for(launch: &Launch, in_docker: bool) -> String {
    let configured = launch.interpreter.trim();
    if !configured.is_empty() {
        configured.to_string()
    } else if in_docker || !cfg!(windows) {
        "python3".to_string()
    } else {
        "python".to_string()
    }
}

fn command_for(launch: &Launch, marker: &str, session: &str) -> Result<Command, String> {
    let workspace = if launch.workspace.trim().is_empty() {
        "."
    } else {
        launch.workspace.as_str()
    };
    let root = Path::new(workspace)
        .canonicalize()
        .map_err(|_| format!("The workspace '{workspace}' does not exist."))?;
    let interpreter = if !launch.interpreter.trim().is_empty() {
        launch.interpreter.trim().to_string()
    } else if cfg!(windows) {
        "python".to_string()
    } else {
        "python3".to_string()
    };
    let mut cmd;
    if launch.docker_image.trim().is_empty() {
        cmd = crate::host_env::host(Command::new(&interpreter));
        cmd.current_dir(&root);
    } else {
        // `canonicalize` gives `\\?\C:\...` on Windows, which Docker does not understand.
        let host = root
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        cmd = crate::host_env::host(Command::new("docker"));
        // A name, so the container can be removed when the session ends: killing the `docker`
        // client does not stop what runs inside.
        cmd.arg("run")
            .arg("-i")
            .arg("--rm")
            .arg("--name")
            .arg(container_name(marker));
        if !launch.network {
            cmd.arg("--network").arg("none");
        }
        cmd.arg("--memory")
            .arg(&launch.memory)
            .arg("--cpus")
            .arg(&launch.cpus);
        cmd.arg("-v")
            .arg(format!("{host}:/workspace"))
            .arg("-w")
            .arg("/workspace");
        if !launch.packages.is_empty() {
            cmd.arg("-e").arg(format!(
                "PYTHONPATH=/workspace/{}",
                pylib_rel(&launch.packages)
            ));
        }
        cmd.arg(launch.docker_image.trim());
        // Inside the image the interpreter is the configured one, else `python3`, which every
        // Python-bearing image has (Debian/Ubuntu ones ship no bare `python`).
        cmd.arg(if launch.interpreter.trim().is_empty() {
            "python3"
        } else {
            launch.interpreter.trim()
        });
    }
    cmd.arg("-u").arg("-c").arg(BOOT).arg(marker);
    cmd.arg(if launch.snapshot {
        snapshot_rel(session)
    } else {
        String::new()
    });
    if launch.docker_image.trim().is_empty() {
        if !launch.packages.is_empty() && launch.env_root.is_none() {
            cmd.env("PYTHONPATH", root.join(pylib_rel(&launch.packages)));
        }
        // A conda environment needs its library folders on PATH to load compiled packages.
        let extra = crate::pyenv::conda_path_entries(Path::new(launch.interpreter.trim()));
        if !extra.is_empty() {
            let mut paths = extra;
            paths.extend(std::env::split_paths(
                &crate::host_env::var_os("PATH").unwrap_or_default(),
            ));
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
    }
    cmd.env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(cmd)
}

fn start(launch: &Launch, session: &str) -> Result<Session, String> {
    let mut random = [0u8; 12];
    getrandom::fill(&mut random)
        .map_err(|_| "Cannot create a reply marker for the kernel.".to_string())?;
    let marker = format!("@@loors-{}@@", hex::encode(random));
    let mut cmd = command_for(launch, &marker, session)?;
    let mut child = cmd.spawn().map_err(|e| {
        if launch.docker_image.trim().is_empty() {
            format!("Could not start Python ({e}). Install Python or set `interpreter`.")
        } else {
            format!("Could not start Docker ({e}). Is Docker installed and running?")
        }
    })?;
    let stdin = child.stdin.take().ok_or("The kernel has no stdin.")?;
    let stdout = BufReader::new(child.stdout.take().ok_or("The kernel has no stdout.")?);
    let stderr_text = Arc::new(StdMutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let sink = stderr_text.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(mut text) = sink.lock() {
                    if text.chars().count() < 8 * 1024 {
                        text.push_str(&line);
                        text.push('\n');
                    }
                }
            }
        });
    }
    Ok(Session {
        _child: child,
        stdin,
        stdout,
        container: (!launch.docker_image.trim().is_empty()).then(|| container_name(&marker)),
        marker,
        stderr: stderr_text,
    })
}

impl Session {
    async fn run(&mut self, code: &str) -> Result<Reply, KernelError> {
        let mut request = serde_json::json!({ "code": code }).to_string();
        request.push('\n');
        let lost = |this: &Self| {
            let why = this
                .stderr
                .lock()
                .map(|t| t.trim().to_string())
                .unwrap_or_default();
            KernelError::Failed(if why.is_empty() {
                "The kernel process ended.".to_string()
            } else {
                format!("The kernel process ended: {why}")
            })
        };
        if self.stdin.write_all(request.as_bytes()).await.is_err()
            || self.stdin.flush().await.is_err()
        {
            return Err(lost(self));
        }
        // Lines before the reply are what the program wrote behind Python's back (C extensions).
        let mut stray = String::new();
        loop {
            let mut line = String::new();
            match self.stdout.read_line(&mut line).await {
                Ok(0) | Err(_) => return Err(lost(self)),
                Ok(_) => {}
            }
            let Some(json) = line.trim_end().strip_prefix(self.marker.as_str()) else {
                if stray.chars().count() < MAX_OUTPUT {
                    stray.push_str(&line);
                }
                continue;
            };
            let value: serde_json::Value = serde_json::from_str(json)
                .map_err(|e| KernelError::Failed(format!("Unreadable kernel reply: {e}")))?;
            let text = |key: &str| {
                value
                    .get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            return Ok(Reply {
                stdout: truncate(format!("{stray}{}", text("stdout"))),
                stderr: truncate(text("stderr")),
                error: value
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(|e| truncate(e.to_string())),
            });
        }
    }
}

impl Sessions {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    async fn slot(&self, name: &str) -> Arc<Mutex<Option<Session>>> {
        self.map
            .lock()
            .await
            .entry(name.to_string())
            .or_default()
            .clone()
    }

    /// Runs `code` in the session `name`, starting it if needed. `reset` starts it afresh first.
    /// Requests to one session are served one at a time.
    pub async fn exec(
        &self,
        name: &str,
        launch: &Launch,
        code: &str,
        timeout: Duration,
        reset: bool,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Reply, KernelError> {
        let slot = self.slot(name).await;
        let mut guard = slot.lock().await;
        if reset {
            *guard = None;
            if let Ok(root) = workspace_root(launch) {
                let _ = std::fs::remove_file(root.join(snapshot_rel(name)));
            }
        }
        if guard.is_none() {
            ensure_packages(launch, cancel).await.map_err(|why| {
                if why == "stopped" {
                    KernelError::Cancelled
                } else {
                    KernelError::Failed(why)
                }
            })?;
            *guard = Some(start(launch, name).map_err(KernelError::Failed)?);
        }
        let outcome = {
            let session = guard.as_mut().expect("just started");
            let work = session.run(code);
            tokio::pin!(work);
            let deadline = tokio::time::sleep(timeout);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    result = &mut work => break Ok(result),
                    _ = &mut deadline => break Err(KernelError::TimedOut),
                    _ = tokio::time::sleep(Duration::from_millis(80)) => {
                        if cancel.load(Ordering::SeqCst) {
                            break Err(KernelError::Cancelled);
                        }
                    }
                }
            }
        };
        match outcome {
            Ok(Ok(reply)) => Ok(reply),
            // A dead, overrun or stopped process cannot be reused.
            Ok(Err(error)) | Err(error) => {
                *guard = None;
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests;
