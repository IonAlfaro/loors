#![allow(unused_imports)]

use super::*;
use loors_lib::headless::{
    generate_random_token, list_models_json, list_workflows_json, load_tokens_file,
    resolve_dist_dir, run_dry_run, run_eval, run_headless_server, run_test_suite,
    run_workflow_headless, run_workflow_services, status_json, validate_workflow_headless,
    ConcurrencyPolicy, HeadlessRunOptions, HeadlessServerConfig, HeadlessServiceOptions,
    HeadlessServiceTarget, HumanGatePolicy, RuntimeBackendKind,
};
use std::fs;
use std::path::PathBuf;

pub(super) fn print_help() {
    println!(
        r#"loors-cli v{} — Headless AI Agent & Self-Contained Harness Runner

USAGE:
  loors-cli [--data-dir <dir>] <COMMAND> [OPTIONS]

COMMANDS:
  agent [OPTIONS] <prompt>         Run an interactive or automated agent turn
      --help                       Show agent options

  test <suite.json>                Test a workflow against fixtures (JUnit with --junit)
  dry-run <workflow|name>          Rehearse a workflow: nothing executed, calls listed

  run <workflow.loors.json|name>   Run a harness once headlessly (CI/CD, SSH)
      -w, --workspace <dir>        Override workspace folder
      -p, --prompt <text>          Override initial prompt
      -m, --model <path|cloud::..> Override model path or cloud URI
      -b, --backend <auto|cuda|vulkan|rocm|metal|cpu>
      --timeout <secs>             Max execution time in seconds
      --max-llm-calls <n>          Max LLM calls budget
      --on-human-gate <fail|approve|reject>  Policy when hitting a human gate (default: fail)
      -o, --output <file>          Write final harness output to a file
      --jsonl                      Emit structured JSONL events to stdout
      -q, --quiet                  Print only final output to stdout

  up <workflow.loors.json|name>    Keep a single harness running via its embedded Trigger node
                                   (cron, interval, webhook, telegram, or email)
      --id <service-id>            Custom service ID for logs & persisted trigger state
      -w, --workspace <dir>        Override workspace folder
      -m, --model <path|cloud::..> Override model path or cloud URI
      -b, --backend <auto|cuda|vulkan|rocm|metal|cpu>
      --timeout <secs>             Max execution time per run in seconds
      --max-llm-calls <n>          Max LLM calls budget per run
      --concurrency <skip|queue|parallel>  Override trigger concurrency policy
      --max-concurrent <n>         Max parallel runs when concurrency=parallel (1..32)
      --run-now                    Trigger one immediate run on startup
      --on-human-gate <fail|approve|reject>
      --health-host <addr>         Bind host for optional /health & /metrics endpoint (default: 127.0.0.1)
      --health-port <port>         Expose read-only GET /health and GET /metrics on this port
      --jsonl                      Emit structured JSONL events to stdout

  daemon [wf1 wf2...] [OPTIONS]    Run multiple independent harnesses in one shared process
      --dir <folder>               Auto-load all *.loors.json harnesses from a directory
      (accepts all `up` options except --id)

  validate <workflow> [OPTIONS]    Validate a harness graph (and trigger config with --service)
      --service                    Require and validate an embedded Trigger node
      --json                       Print JSON validation report

  serve [OPTIONS]                  Start headless HTTP/1.1 + SSE server, /metrics & Web Panel
      --host <addr>                Bind address (default: 127.0.0.1)
      -p, --port <port>            HTTP port (default: 7700)
      -t, --token <secret>         Bearer auth token (min 32 ASCII chars; or LOORS_TOKEN env)
      --token-file <path>          Read single Bearer auth token from a secret file
      --tokens-file <path>         JSON RBAC tokens file ([{{"id","token","role"}}]; or LOORS_TOKENS_FILE)
      --no-auth                    Disable auth on loopback hosts only
      --dist <dir>                 Path to built frontend dist/ directory

  workflows [--json]               List saved harnesses in library
  models [--json]                  List local GGUF models and cloud providers
  status [--json]                  Show detected hardware and llama.cpp status
  update [--check] [--json]        Check for a newer release; without --check, download it,
                                   verify its signature and hash, and install it (Windows:
                                   silent install; macOS/Linux: the verified file is saved
                                   and its path printed)
  help                             Show this help message
"#,
        env!("CARGO_PKG_VERSION")
    );
}

pub(super) fn expand_equals_flags(raw: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(raw.len());
    let mut passthrough = false;
    for arg in raw {
        if passthrough {
            out.push(arg.clone());
            continue;
        }
        if arg == "--" {
            passthrough = true;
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

pub(super) fn parse_backend(s: &str) -> Result<RuntimeBackendKind, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(RuntimeBackendKind::Auto),
        "cuda" => Ok(RuntimeBackendKind::Cuda),
        "vulkan" => Ok(RuntimeBackendKind::Vulkan),
        "rocm" => Ok(RuntimeBackendKind::Rocm),
        "metal" => Ok(RuntimeBackendKind::Metal),
        "cpu" => Ok(RuntimeBackendKind::Cpu),
        other => Err(format!(
            "Unknown backend '{other}' (expected auto, cuda, vulkan, rocm, metal, or cpu)"
        )),
    }
}

pub(super) fn parse_positive_u64(flag: &str, raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{flag} requires a positive integer (got '{raw}')"))
}

pub(super) fn parse_positive_u32(flag: &str, raw: &str) -> Result<u32, String> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{flag} requires a positive integer (got '{raw}')"))
}

pub(super) fn parse_port(flag: &str, raw: &str) -> Result<u16, String> {
    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| format!("{flag} requires a valid port 1..=65535 (got '{raw}')"))
}

pub(super) fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(|c| c == '[' || c == ']');
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub(super) fn extract_global_data_dir(
    raw_args: &[String],
) -> Result<(Option<String>, Vec<String>), String> {
    let expanded = expand_equals_flags(raw_args);
    let mut data_dir: Option<String> = None;
    let mut remaining = Vec::with_capacity(expanded.len());
    let mut i = 0;
    let mut passthrough = false;
    while i < expanded.len() {
        if passthrough {
            remaining.push(expanded[i].clone());
            i += 1;
            continue;
        }
        if expanded[i] == "--" {
            passthrough = true;
            remaining.push(expanded[i].clone());
            i += 1;
            continue;
        }
        if expanded[i] == "--data-dir" {
            if i + 1 >= expanded.len() {
                return Err("Missing value for --data-dir".into());
            }
            let val = expanded[i + 1].trim();
            if val.is_empty() {
                return Err("--data-dir cannot be empty".into());
            }
            data_dir = Some(val.to_string());
            i += 2;
            continue;
        }
        remaining.push(expanded[i].clone());
        i += 1;
    }
    Ok((data_dir, remaining))
}

pub(super) fn parse_json_only_command(cmd: &str, args: &[String]) -> Result<bool, String> {
    let mut json_mode = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json_mode = true,
            "-h" | "--help" => {
                println!("Usage: loors-cli {cmd} [--json]");
                std::process::exit(0);
            }
            other => return Err(format!("Unknown option '{other}' for '{cmd}'")),
        }
    }
    Ok(json_mode)
}

pub(super) fn parse_service_args(
    args: &[String],
    multi: bool,
) -> Result<HeadlessServiceOptions, String> {
    let mut targets: Vec<HeadlessServiceTarget> = Vec::new();
    let mut explicit_id: Option<String> = None;
    let mut scan_dir: Option<PathBuf> = None;
    let mut workspace = None;
    let mut model = None;
    let mut backend = RuntimeBackendKind::Auto;
    let mut timeout_secs = None;
    let mut max_llm_calls = None;
    let mut concurrency = None;
    let mut max_concurrent = None;
    let mut run_immediately = false;
    let mut on_human_gate = HumanGatePolicy::Fail;
    let mut health_host = "127.0.0.1".to_string();
    let mut health_port = None;
    let mut jsonl = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "--id" if !multi => {
                let val = args.get(i + 1).ok_or("Missing value for --id")?;
                explicit_id = Some(val.clone());
                i += 2;
            }
            "--dir" if multi => {
                let val = args.get(i + 1).ok_or("Missing value for --dir")?;
                scan_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--workspace" | "-w" => {
                let val = args.get(i + 1).ok_or("Missing value for --workspace")?;
                workspace = Some(val.clone());
                i += 2;
            }
            "--model" | "-m" => {
                let val = args.get(i + 1).ok_or("Missing value for --model")?;
                model = Some(val.clone());
                i += 2;
            }
            "--backend" | "-b" => {
                let val = args.get(i + 1).ok_or("Missing value for --backend")?;
                backend = parse_backend(val)?;
                i += 2;
            }
            "--timeout" => {
                let val = args.get(i + 1).ok_or("Missing value for --timeout")?;
                timeout_secs = Some(parse_positive_u64("--timeout", val)?);
                i += 2;
            }
            "--max-llm-calls" => {
                let val = args.get(i + 1).ok_or("Missing value for --max-llm-calls")?;
                max_llm_calls = Some(parse_positive_u32("--max-llm-calls", val)?);
                i += 2;
            }
            "--concurrency" => {
                let val = args.get(i + 1).ok_or("Missing value for --concurrency")?;
                concurrency = Some(ConcurrencyPolicy::parse(val)?);
                i += 2;
            }
            "--max-concurrent" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Missing value for --max-concurrent")?;
                let parsed = parse_positive_u32("--max-concurrent", val)? as usize;
                if parsed > 32 {
                    return Err("--max-concurrent must be between 1 and 32".into());
                }
                max_concurrent = Some(parsed);
                i += 2;
            }
            "--run-now" => {
                run_immediately = true;
                i += 1;
            }
            "--on-human-gate" => {
                let val = args.get(i + 1).ok_or("Missing value for --on-human-gate")?;
                on_human_gate = HumanGatePolicy::parse(val)?;
                i += 2;
            }
            "--health-host" => {
                let val = args.get(i + 1).ok_or("Missing value for --health-host")?;
                health_host = val.clone();
                i += 2;
            }
            "--health-port" => {
                let val = args.get(i + 1).ok_or("Missing value for --health-port")?;
                health_port = Some(parse_port("--health-port", val)?);
                i += 2;
            }
            "--jsonl" | "--json" => {
                jsonl = true;
                i += 1;
            }
            option if option.starts_with('-') => {
                return Err(format!("Unknown option '{option}'"));
            }
            workflow_ref => {
                targets.push(HeadlessServiceTarget {
                    workflow_ref: workflow_ref.to_string(),
                    service_id: None,
                });
                i += 1;
            }
        }
    }

    if !multi {
        if targets.is_empty() {
            return Err("Missing workflow path or library name.\nUsage: loors-cli up <workflow.loors.json|name> [options]".into());
        }
        if targets.len() > 1 {
            return Err("`loors-cli up` runs a single harness. Use `loors-cli daemon <wf1> <wf2>...` for multiple harnesses.".into());
        }
        targets[0].service_id = explicit_id;
    }

    Ok(HeadlessServiceOptions {
        targets,
        scan_dir,
        workspace,
        model,
        backend,
        timeout_secs,
        max_llm_calls,
        concurrency,
        max_concurrent,
        run_immediately,
        on_human_gate,
        health_host,
        health_port,
        jsonl,
    })
}
