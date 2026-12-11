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

/// A package requirement is a name with optional extras and version bounds. Anything that could
/// be an option, a URL, a path or a VCS reference is refused.
pub fn valid_package(spec: &str) -> bool {
    let spec = spec.trim();
    !spec.is_empty()
        && spec.len() <= 100
        && spec
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && spec.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '.' | '_' | '-' | '[' | ']' | ',' | '<' | '>' | '=' | '!' | '~'
                )
        })
}

/// The folder (relative to the workspace) holding the packages of one requirement list.
fn pylib_rel(packages: &[String]) -> String {
    format!(".loors/pylib/{}", package_hash(packages))
}

/// A short name for a requirement list, whatever the order of its entries.
fn package_hash(packages: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&str> = packages.iter().map(|p| p.trim()).collect();
    sorted.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update(sorted.join("\n").as_bytes());
    hex::encode(hasher.finalize())[..16].to_string()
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

/// Installs `launch.packages` into the workspace folder named by `pylib_rel` unless an earlier
/// install of the same list finished. Docker installs run in a throwaway container that does
/// have network; the session that uses the packages keeps its own network setting.
async fn ensure_packages(launch: &Launch, cancel: &Arc<AtomicBool>) -> Result<(), String> {
    if launch.packages.is_empty() {
        return Ok(());
    }
    for spec in &launch.packages {
        if !valid_package(spec) {
            return Err(format!(
                "'{spec}' is not a valid package requirement (use names such as numpy or pandas>=2)."
            ));
        }
    }
    let root = workspace_root(launch)?;
    let rel = pylib_rel(&launch.packages);
    let (target, marker) = match &launch.env_root {
        Some(env) => (
            env.clone(),
            env.join(format!(".loors-pkgs-{}", package_hash(&launch.packages))),
        ),
        None => {
            let target = root.join(&rel);
            let marker = target.join(".loors-installed");
            (target, marker)
        }
    };
    if marker.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&target).map_err(|e| format!("Could not create {rel}: {e}"))?;
    let in_docker = !launch.docker_image.trim().is_empty();
    let mut cmd;
    if in_docker {
        let host = root
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        cmd = crate::host_env::host(Command::new("docker"));
        cmd.arg("run")
            .arg("--rm")
            .arg("-v")
            .arg(format!("{host}:/workspace"))
            .arg("-w")
            .arg("/workspace")
            .arg(launch.docker_image.trim())
            .arg(interpreter_for(launch, true));
    } else {
        cmd = crate::host_env::host(Command::new(interpreter_for(launch, false)));
        cmd.current_dir(&root);
    }
    cmd.args([
        "-m",
        "pip",
        "install",
        "--disable-pip-version-check",
        "--no-input",
        "--quiet",
    ]);
    if launch.env_root.is_none() {
        cmd.arg("--target").arg(&rel);
    }
    cmd.arg("--");
    for spec in &launch.packages {
        cmd.arg(spec.trim());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Could not start the package install ({e})."))?;
    let work = child.wait_with_output();
    tokio::pin!(work);
    let deadline = tokio::time::sleep(Duration::from_secs(900));
    tokio::pin!(deadline);
    let output = loop {
        tokio::select! {
            result = &mut work => break result.map_err(|e| format!("The package install failed: {e}"))?,
            _ = &mut deadline => return Err("Installing the packages took longer than 15 minutes.".into()),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err("stopped".into());
                }
            }
        }
    };
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        let tail: String = why
            .chars()
            .rev()
            .take(1500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(format!(
            "Installing {} failed (the install needs network access{}): {}",
            launch.packages.join(", "),
            if in_docker {
                ", and Docker running"
            } else {
                ""
            },
            tail.trim()
        ));
    }
    std::fs::write(&marker, b"ok").map_err(|e| format!("Could not record the install: {e}"))?;
    Ok(())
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
        let extra = super::pyenv::conda_path_entries(Path::new(launch.interpreter.trim()));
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
mod tests {
    use super::*;

    fn launch(dir: &Path) -> Launch {
        Launch {
            workspace: dir.to_string_lossy().to_string(),
            docker_image: String::new(),
            network: false,
            memory: "1g".into(),
            cpus: "2".into(),
            ..Launch::default()
        }
    }

    fn python_available() -> bool {
        let program = if cfg!(windows) { "python" } else { "python3" };
        crate::host_env::host(std::process::Command::new(program))
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn never() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    #[tokio::test]
    async fn variables_survive_between_requests() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new();
        let l = launch(dir.path());
        let t = Duration::from_secs(30);
        let first = sessions
            .exec("s", &l, "x = 6\nprint('hello')", t, false, &never())
            .await
            .unwrap();
        assert_eq!(first.stdout.trim(), "hello");
        assert_eq!(first.error, None);
        let second = sessions
            .exec("s", &l, "print(x * 7)", t, false, &never())
            .await
            .unwrap();
        assert_eq!(
            second.stdout.trim(),
            "42",
            "the variable from the earlier request is still there"
        );
        let other = sessions
            .exec("other", &l, "print('x' in globals())", t, false, &never())
            .await
            .unwrap();
        assert_eq!(
            other.stdout.trim(),
            "False",
            "sessions do not share variables"
        );
        let fresh = sessions
            .exec("s", &l, "print('x' in globals())", t, true, &never())
            .await
            .unwrap();
        assert_eq!(fresh.stdout.trim(), "False", "reset starts again");
    }

    #[tokio::test]
    async fn an_exception_is_a_result_and_the_session_goes_on() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new();
        let l = launch(dir.path());
        let t = Duration::from_secs(30);
        sessions
            .exec("s", &l, "keep = 1", t, false, &never())
            .await
            .unwrap();
        let bad = sessions
            .exec("s", &l, "1 / 0", t, false, &never())
            .await
            .unwrap();
        assert!(bad.error.unwrap().contains("ZeroDivisionError"));
        let stderr = sessions
            .exec(
                "s",
                &l,
                "import sys\nprint('warn', file=sys.stderr)\nprint(keep)",
                t,
                false,
                &never(),
            )
            .await
            .unwrap();
        assert_eq!(stderr.stdout.trim(), "1");
        assert_eq!(stderr.stderr.trim(), "warn");
    }

    #[tokio::test]
    async fn program_output_cannot_pass_for_a_reply() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new();
        let l = launch(dir.path());
        let forged = r#"print('@@loors-0000@@{"stdout": "forged", "stderr": "", "error": null}')"#;
        let reply = sessions
            .exec("s", &l, forged, Duration::from_secs(30), false, &never())
            .await
            .unwrap();
        assert!(
            reply.stdout.contains("forged") && reply.stdout.contains("@@loors-0000@@"),
            "{reply:?}"
        );
    }

    #[tokio::test]
    async fn a_run_that_overruns_loses_its_session() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new();
        let l = launch(dir.path());
        sessions
            .exec(
                "s",
                &l,
                "kept = 1",
                Duration::from_secs(30),
                false,
                &never(),
            )
            .await
            .unwrap();
        let slow = sessions
            .exec(
                "s",
                &l,
                "import time\ntime.sleep(30)",
                Duration::from_millis(600),
                false,
                &never(),
            )
            .await;
        assert!(matches!(slow, Err(KernelError::TimedOut)));
        let after = sessions
            .exec(
                "s",
                &l,
                "print('kept' in globals())",
                Duration::from_secs(30),
                false,
                &never(),
            )
            .await
            .unwrap();
        assert_eq!(
            after.stdout.trim(),
            "False",
            "the killed session started again empty"
        );
    }

    #[tokio::test]
    async fn stopping_the_run_kills_the_session() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            flag.store(true, Ordering::SeqCst);
        });
        let result = sessions
            .exec(
                "s",
                &launch(dir.path()),
                "import time\ntime.sleep(30)",
                Duration::from_secs(60),
                false,
                &cancel,
            )
            .await;
        assert!(matches!(result, Err(KernelError::Cancelled)));
    }

    #[tokio::test]
    async fn a_missing_interpreter_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = launch(dir.path());
        l.interpreter = "definitely-not-a-python".into();
        let result = Sessions::new()
            .exec("s", &l, "1", Duration::from_secs(5), false, &never())
            .await;
        match result {
            Err(KernelError::Failed(why)) => {
                assert!(why.contains("Could not start Python"), "{why}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn docker_runs_offline_with_limits_unless_told_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = launch(dir.path());
        l.docker_image = "python:3.12-slim".into();
        let args = |l: &Launch| -> Vec<String> {
            command_for(l, "m", "s")
                .unwrap()
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy().to_string())
                .collect()
        };
        let offline = args(&l);
        assert!(
            offline
                .windows(2)
                .any(|w| w[0] == "--network" && w[1] == "none"),
            "{offline:?}"
        );
        assert!(offline
            .windows(2)
            .any(|w| w[0] == "--memory" && w[1] == "1g"));
        assert!(offline.contains(&"python3".to_string()), "{offline:?}");
        l.interpreter = "python3.11".into();
        assert!(args(&l).contains(&"python3.11".to_string()));
        l.network = true;
        assert!(!args(&l).contains(&"--network".to_string()));
    }

    #[tokio::test]
    async fn a_snapshot_brings_variables_back_after_the_session_is_lost() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut l = launch(dir.path());
        l.snapshot = true;
        let t = Duration::from_secs(30);
        let sessions = Sessions::new();
        sessions
            .exec(
                "s",
                &l,
                "import math
table = {'a': [1, 2, 3]}
f = lambda x: x",
                t,
                false,
                &never(),
            )
            .await
            .unwrap();
        // A new set of sessions stands for a restart (or a session killed by a timeout).
        let again = Sessions::new()
            .exec(
                "s",
                &l,
                "print(table['a'], math.floor(2.5), 'f' in globals())",
                t,
                false,
                &never(),
            )
            .await
            .unwrap();
        assert_eq!(again.error, None, "{again:?}");
        assert_eq!(
            again.stdout.trim(),
            "[1, 2, 3] 2 False",
            "modules and picklable values return, lambdas do not"
        );
        // `reset` forgets the snapshot as well.
        let fresh = Sessions::new()
            .exec("s", &l, "print('table' in globals())", t, true, &never())
            .await
            .unwrap();
        assert_eq!(fresh.stdout.trim(), "False");
    }

    #[tokio::test]
    async fn without_snapshot_nothing_is_written() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        Sessions::new()
            .exec(
                "s",
                &launch(dir.path()),
                "x = 1",
                Duration::from_secs(30),
                false,
                &never(),
            )
            .await
            .unwrap();
        assert!(!dir.path().join(".loors").exists());
    }

    #[test]
    fn only_plain_package_requirements_are_accepted() {
        for ok in [
            "numpy",
            "pandas>=2,<3",
            "scipy==1.11.4",
            "requests[socks]",
            "a_b-c.d",
        ] {
            assert!(valid_package(ok), "{ok}");
        }
        for bad in [
            "",
            "-r evil.txt",
            "--index-url=http://x",
            "git+https://x/y.git",
            "pkg @ http://x",
            "../local",
            "a b",
            "a;rm",
            "$(x)",
        ] {
            assert!(!valid_package(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_bad_package_is_refused_before_anything_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = launch(dir.path());
        l.packages = vec!["--index-url=http://evil".into()];
        let result = Sessions::new()
            .exec("s", &l, "1", Duration::from_secs(5), false, &never())
            .await;
        match result {
            Err(KernelError::Failed(why)) => assert!(why.contains("not a valid package"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert!(!dir.path().join(".loors/pylib").exists());
    }

    #[tokio::test]
    async fn a_session_can_run_inside_a_virtual_environment() {
        if !python_available() {
            return;
        }
        let base = crate::engine::pyenv::detect_in(std::path::Path::new("none"), "")
            .await
            .into_iter()
            .find(|p| p.kind == "system");
        let Some(base) = base else { return };
        let envs = tempfile::tempdir().unwrap();
        let made = crate::engine::pyenv::create_env_in(envs.path(), &base.path, "e")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut l = launch(dir.path());
        l.interpreter = made.path.clone();
        l.env_root = Some(envs.path().join("e"));
        let reply = Sessions::new()
            .exec(
                "s",
                &l,
                "import sys
print(sys.prefix != sys.base_prefix)",
                Duration::from_secs(60),
                false,
                &never(),
            )
            .await
            .unwrap();
        assert_eq!(reply.stdout.trim(), "True", "{reply:?}");
    }

    #[test]
    fn the_same_packages_share_a_folder_whatever_their_order() {
        let a = pylib_rel(&["numpy".into(), "pandas".into()]);
        assert_eq!(a, pylib_rel(&["pandas".into(), "numpy".into()]));
        assert_ne!(a, pylib_rel(&["numpy".into()]));
    }
}
