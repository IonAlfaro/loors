//! The options of `loors agent`.

use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;

pub const HELP: &str = "Usage: loors agent [OPTIONS] [prompt]

OPTIONS:
  -w, --workspace <dir>         Workspace directory (default: current directory)
      --worktree                Start in a detached git worktree from HEAD
  -m, --model <path|cloud::...> Model GGUF path or cloud URI (or LOORS_MODEL env)
  -b, --backend <auto|cuda|vulkan|rocm|metal|cpu>
  -c, --context <tokens>        Requested context in tokens per local agent slot
  -p, --permission-mode <read_only|ask|auto_review|full_auto>
                                Tool execution policy (default: ask)
      --reasoning <off|low|medium|high>
                                Reasoning effort level
  -s, --session <id>            Resume an existing saved agent session by ID
      --save-workflow <file>    With --session and no prompt: write that session as a
                                workflow (.loors.json) for the Studio or loors run
      --helper-model <path|cloud::...|same>
                                Model for subagents and for reviewing commands in
                                auto_review (default: the same as --model)
      --check <auto|off|command>
                                Check the finished work: find the project's tests (auto,
                                the default), do not check (off), or run this command
      --attempts <n>            Attempts until the check passes (1..=4, default 1): one that
                                fails is undone and another begins. Needs a git repository
      --no-format               Leave edited files as the agent wrote them instead of using the
                                formatter of the project
      --max-iterations <n>      Max tool-loop iterations for this turn (1..=200)
      --max-inferences <n>      Max total LLM calls for this turn (1..=1000)
      --timeout <secs>          Max wall-clock seconds for this turn (exit code 2)
      --jsonl                   Stream structured JSONL events to stdout
  -q, --quiet                   Suppress stderr progress; print only assistant output

Without a prompt, open a multi-turn session. Use /exit or EOF to leave.
Tool approvals in 'ask' mode prompt on stdin with [y/a/N]. 'a' also allows, for the rest of the
session, what the prompt names: a kind of command such as 'cargo test …', a site or a tool.
--worktree keeps the created worktree under the Loors data dir for desktop review.";

#[derive(Debug, Clone)]
pub(super) struct Options {
    pub(super) workspace: PathBuf,
    pub(super) workspace_explicit: bool,
    pub(super) worktree: bool,
    pub(super) model: String,
    pub(super) model_explicit: bool,
    pub(super) backend: String,
    pub(super) context: Option<u32>,
    pub(super) permission_mode: String,
    pub(super) permission_explicit: bool,
    pub(super) reasoning: Option<String>,
    pub(super) helper_model: Option<String>,
    pub(super) final_check: Option<String>,
    pub(super) attempts: Option<u32>,
    pub(super) no_format: bool,
    pub(super) session_id: Option<String>,
    pub(super) save_workflow: Option<PathBuf>,
    pub(super) max_iterations: Option<usize>,
    pub(super) max_inferences: Option<usize>,
    pub(super) timeout_secs: Option<u64>,
    pub(super) jsonl: bool,
    pub(super) quiet: bool,
    pub(super) prompt: String,
}

pub(super) fn expand_equals_flags(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    let mut after_double_dash = false;
    for arg in raw {
        if after_double_dash {
            out.push(arg.clone());
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            out.push(arg.clone());
            continue;
        }
        if arg.starts_with("--") {
            if let Some((flag, val)) = arg.split_once('=') {
                out.push(flag.to_string());
                out.push(val.to_string());
                continue;
            }
        }
        out.push(arg.clone());
    }
    out
}

/// The value after a flag.
pub(super) fn flag_value<'a>(
    args: &mut std::slice::Iter<'a, String>,
    flag: &str,
) -> Result<&'a String, String> {
    args.next()
        .ok_or_else(|| format!("Missing value for {flag}"))
}

/// A positive number within `max`, or the error naming the flag.
pub(super) fn bounded_number<T>(
    value: &str,
    range: std::ops::RangeInclusive<T>,
    error: &str,
) -> Result<T, String>
where
    T: std::str::FromStr + PartialOrd,
{
    value
        .parse::<T>()
        .ok()
        .filter(|n| range.contains(n))
        .ok_or_else(|| error.to_string())
}

pub(super) fn parse_backend(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "auto" | "cuda" | "vulkan" | "rocm" | "metal" | "cpu"
    ) {
        Ok(normalized)
    } else {
        Err(format!("Unknown backend '{value}'"))
    }
}

pub(super) fn parse_permission_mode(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "read_only" | "ask" | "auto_review" | "full_auto"
    ) {
        Ok(normalized)
    } else {
        Err(format!(
            "Unknown permission mode '{value}' (expected read_only, ask, auto_review, or full_auto)"
        ))
    }
}

pub(super) fn parse_reasoning(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if matches!(normalized.as_str(), "off" | "low" | "medium" | "high") {
        Ok(normalized)
    } else {
        Err(format!(
            "Unknown reasoning effort '{value}' (expected off, low, medium, or high)"
        ))
    }
}

pub(super) fn parse_session_id(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!("Invalid session ID '{value}'"));
    }
    Ok(trimmed.to_string())
}

impl Options {
    pub(super) fn parse(raw_args: &[String]) -> Result<Self, String> {
        let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
        let expanded = expand_equals_flags(raw_args);
        let mut options = Options {
            workspace: cwd.clone(),
            workspace_explicit: false,
            worktree: false,
            model: std::env::var("LOORS_MODEL").unwrap_or_default(),
            model_explicit: false,
            backend: "auto".to_string(),
            context: None,
            permission_mode: "ask".to_string(),
            permission_explicit: false,
            reasoning: None,
            helper_model: None,
            final_check: None,
            attempts: None,
            no_format: false,
            session_id: None,
            save_workflow: None,
            max_iterations: None,
            max_inferences: None,
            timeout_secs: None,
            jsonl: false,
            quiet: false,
            prompt: String::new(),
        };
        let mut prompt = None;

        let mut args = expanded.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--worktree" => options.worktree = true,
                "--jsonl" | "--json" => options.jsonl = true,
                "--quiet" | "-q" => options.quiet = true,
                "--workspace" | "-w" => {
                    options.workspace = cwd.join(flag_value(&mut args, arg)?);
                    options.workspace_explicit = true;
                }
                "--model" | "-m" => {
                    options.model = flag_value(&mut args, arg)?.clone();
                    options.model_explicit = true;
                }
                "--backend" | "-b" => options.backend = parse_backend(flag_value(&mut args, arg)?)?,
                "--context" | "-c" => {
                    options.context = Some(bounded_number(
                        flag_value(&mut args, arg)?,
                        1..=u32::MAX,
                        "--context requires a positive number of tokens",
                    )?);
                }
                "--permission-mode" | "-p" => {
                    options.permission_mode = parse_permission_mode(flag_value(&mut args, arg)?)?;
                    options.permission_explicit = true;
                }
                "--reasoning" => {
                    options.reasoning = Some(parse_reasoning(flag_value(&mut args, arg)?)?)
                }
                "--helper-model" => {
                    let model = flag_value(&mut args, arg)?.trim();
                    if model.is_empty() {
                        return Err("--helper-model requires a model, or same".into());
                    }
                    options.helper_model = Some(model.to_owned());
                }
                "--check" => {
                    let check = flag_value(&mut args, arg)?.trim();
                    if check.is_empty() {
                        return Err("--check requires auto, off or a command".into());
                    }
                    options.final_check = Some(check.to_owned());
                }
                "--no-format" => options.no_format = true,
                "--attempts" => {
                    options.attempts = Some(bounded_number(
                        flag_value(&mut args, arg)?,
                        1..=4,
                        "--attempts requires an integer between 1 and 4",
                    )?);
                }
                "--session" | "-s" => {
                    options.session_id = Some(parse_session_id(flag_value(&mut args, arg)?)?)
                }
                "--save-workflow" => {
                    options.save_workflow = Some(cwd.join(flag_value(&mut args, arg)?));
                }
                "--max-iterations" => {
                    options.max_iterations = Some(bounded_number(
                        flag_value(&mut args, arg)?,
                        1..=200,
                        "--max-iterations requires an integer between 1 and 200",
                    )?);
                }
                "--max-inferences" => {
                    options.max_inferences = Some(bounded_number(
                        flag_value(&mut args, arg)?,
                        1..=1000,
                        "--max-inferences requires an integer between 1 and 1000",
                    )?);
                }
                "--timeout" => {
                    options.timeout_secs = Some(bounded_number(
                        flag_value(&mut args, arg)?,
                        1..=u64::MAX,
                        "--timeout requires a positive number of seconds",
                    )?);
                }
                "--" => {
                    let value = args.next().ok_or("Missing prompt after '--'")?;
                    if prompt.is_some() || args.len() > 0 {
                        return Err("Pass exactly one quoted prompt".into());
                    }
                    prompt = Some(value.clone());
                }
                option if option.starts_with('-') => {
                    return Err(format!("Unknown option '{option}'"));
                }
                _ if prompt.is_none() => prompt = Some(arg.clone()),
                _ => return Err("Pass exactly one quoted prompt".into()),
            }
        }

        if options.save_workflow.is_some() {
            if options.session_id.is_none() || prompt.is_some() {
                return Err("--save-workflow needs --session and no prompt".into());
            }
            return Ok(options);
        }
        if let Some(prompt) = prompt {
            if prompt.trim().is_empty() {
                return Err("A prompt cannot be empty".into());
            }
            options.prompt = prompt;
        } else if options.jsonl {
            return Err("--jsonl requires a prompt".into());
        }
        options.check_against(&cwd)?;
        Ok(options)
    }

    /// Cross-flag rules, then the model file and workspace folder must exist.
    pub(super) fn check_against(&mut self, cwd: &Path) -> Result<(), String> {
        if self.session_id.is_some() && self.worktree {
            return Err("--worktree cannot be combined with --session".into());
        }

        if self.session_id.is_none() || self.model_explicit {
            if self.model.trim().is_empty() && (!self.prompt.is_empty() || self.model_explicit) {
                return Err("Select a model with --model or LOORS_MODEL. See loors models.".into());
            }
            if !self.model.trim().is_empty() {
                self.model = existing_model(cwd, &self.model)?;
            }
        }
        if let Some(model) = self.helper_model.as_mut().filter(|model| *model != "same") {
            *model = existing_model(cwd, model)?;
        }

        if (self.session_id.is_none() || self.workspace_explicit) && !self.workspace.is_dir() {
            return Err(format!(
                "Workspace directory not found: {}",
                self.workspace.display()
            ));
        }
        Ok(())
    }
}

/// A model as sessions keep it: a cloud one as it is, a file by its full path.
fn existing_model(cwd: &Path, model: &str) -> Result<String, String> {
    if model.starts_with("cloud::") {
        return Ok(model.to_owned());
    }
    let path = cwd.join(model);
    if !path.is_file() {
        return Err(format!("Model file not found: {}", path.display()));
    }
    let path = path.to_str().ok_or("Model path must be valid UTF-8")?;
    Ok(path.to_owned())
}

pub(super) fn data_dir() -> Result<PathBuf, String> {
    if let Some(custom) = std::env::var_os("LOORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(custom));
    }
    dirs::data_local_dir()
        .map(|d| d.join("loors"))
        .ok_or_else(|| "Could not locate the local app data directory".to_string())
}

pub(super) async fn create_worktree(source: &Path, destination: &Path) -> Result<(), String> {
    let parent = destination.parent().ok_or("Worktree parent missing")?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| err.to_string())?;
    let result = tokio::process::Command::new("git")
        .current_dir(source)
        .args(["worktree", "add", "--detach", "--"])
        .arg(destination)
        .arg("HEAD")
        .output()
        .await
        .map_err(|err| format!("Could not start git: {err}"))?;
    if !result.status.success() {
        return Err(format!(
            "Could not create worktree: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(())
}

pub(super) async fn answer(prompt: String) -> String {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        eprint!("{prompt}");
        let _ = io::stderr().flush();
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        let _ = tx.send(line);
    });
    rx.await.unwrap_or_default()
}

pub(super) fn print_token(event: &Value) {
    if event["is_thinking"] == false {
        if let Some(token) = event["token"].as_str() {
            print!("{token}");
            let _ = io::stdout().flush();
        }
    }
}

pub(super) fn status_from_turn_finished(event: &Value) -> Result<i32, String> {
    match event["status"].as_str() {
        Some("completed") => Ok(0),
        Some("cancelled") => Ok(130),
        _ => Err(event["summary"]
            .as_str()
            .unwrap_or("Agent failed")
            .to_string()),
    }
}

pub(super) fn apply_agent_limits(
    session: &mut Value,
    max_iterations: Option<usize>,
    max_inferences: Option<usize>,
) {
    if max_iterations.is_none() && max_inferences.is_none() {
        return;
    }
    let Some(obj) = session.as_object_mut() else {
        return;
    };
    let limits_entry = obj
        .entry("agentLimits".to_string())
        .or_insert_with(|| json!({}));
    if !limits_entry.is_object() {
        *limits_entry = json!({});
    }
    if let Some(limits) = limits_entry.as_object_mut() {
        if let Some(iters) = max_iterations {
            limits.insert("iterations".into(), json!(iters));
        }
        if let Some(infs) = max_inferences {
            limits.insert("totalInferences".into(), json!(infs));
        }
    }
}
