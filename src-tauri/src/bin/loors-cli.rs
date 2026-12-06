use loors_lib::headless::{
    generate_random_token, list_models_json, list_workflows_json, load_tokens_file,
    resolve_dist_dir, run_dry_run, run_eval, run_headless_server, run_test_suite,
    run_workflow_headless, run_workflow_services, status_json, validate_workflow_headless,
    ConcurrencyPolicy, HeadlessRunOptions, HeadlessServerConfig, HeadlessServiceOptions,
    HeadlessServiceTarget, HumanGatePolicy, RuntimeBackendKind,
};
use std::fs;
use std::path::PathBuf;

#[path = "../cli_agent_command.rs"]
mod agent_command;

fn print_help() {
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
  help                             Show this help message
"#,
        env!("CARGO_PKG_VERSION")
    );
}

fn expand_equals_flags(raw: &[String]) -> Vec<String> {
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

fn parse_backend(s: &str) -> Result<RuntimeBackendKind, String> {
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

fn parse_positive_u64(flag: &str, raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{flag} requires a positive integer (got '{raw}')"))
}

fn parse_positive_u32(flag: &str, raw: &str) -> Result<u32, String> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{flag} requires a positive integer (got '{raw}')"))
}

fn parse_port(flag: &str, raw: &str) -> Result<u16, String> {
    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| format!("{flag} requires a valid port 1..=65535 (got '{raw}')"))
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(|c| c == '[' || c == ']');
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn extract_global_data_dir(raw_args: &[String]) -> Result<(Option<String>, Vec<String>), String> {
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

fn parse_json_only_command(cmd: &str, args: &[String]) -> Result<bool, String> {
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

fn parse_service_args(args: &[String], multi: bool) -> Result<HeadlessServiceOptions, String> {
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

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (data_dir, args) = match extract_global_data_dir(&raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    };
    // Configure LOORS_DATA_DIR before creating the Tokio runtime threads.
    if let Some(dir) = data_dir {
        std::env::set_var("LOORS_DATA_DIR", dir);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to initialize Tokio runtime");
    let code = runtime.block_on(async_main(args));
    loors_lib::headless::flush_run_history();
    if code != 0 {
        std::process::exit(code);
    }
}

async fn async_main(args: Vec<String>) -> i32 {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return 0;
    }
    if matches!(args[0].as_str(), "-V" | "--version") {
        println!("loors-cli {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    match args[0].as_str() {
        "agent" => {
            if matches!(args.get(1).map(String::as_str), Some("--help" | "-h")) {
                println!("{}", agent_command::HELP);
                return 0;
            }
            match agent_command::run(&args[1..]).await {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("error: {err}");
                    1
                }
            }
        }
        "run" => {
            if matches!(args.get(1).map(String::as_str), Some("--help" | "-h")) {
                print_help();
                return 0;
            }
            if args.len() < 2 {
                eprintln!("error: missing workflow path or library name.\nUsage: loors-cli run <workflow.loors.json|name> [options]");
                return 1;
            }
            let mut workflow_ref: Option<String> = None;
            let mut workspace = None;
            let mut prompt = None;
            let mut model = None;
            let mut backend = RuntimeBackendKind::Auto;
            let mut timeout_secs = None;
            let mut max_llm_calls = None;
            let mut on_human_gate = HumanGatePolicy::Fail;
            let mut output_file: Option<PathBuf> = None;
            let mut jsonl = false;
            let mut quiet = false;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => {
                        print_help();
                        return 0;
                    }
                    "--workspace" | "-w" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        workspace = Some(v.clone());
                        i += 2;
                    }
                    "--prompt" | "-p" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        prompt = Some(v.clone());
                        i += 2;
                    }
                    "--model" | "-m" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        model = Some(v.clone());
                        i += 2;
                    }
                    "--backend" | "-b" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        match parse_backend(v) {
                            Ok(b) => backend = b,
                            Err(err) => {
                                eprintln!("error: {err}");
                                return 1;
                            }
                        }
                        i += 2;
                    }
                    "--timeout" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --timeout");
                            return 1;
                        };
                        match parse_positive_u64("--timeout", v) {
                            Ok(secs) => timeout_secs = Some(secs),
                            Err(err) => {
                                eprintln!("error: {err}");
                                return 1;
                            }
                        }
                        i += 2;
                    }
                    "--max-llm-calls" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --max-llm-calls");
                            return 1;
                        };
                        match parse_positive_u32("--max-llm-calls", v) {
                            Ok(n) => max_llm_calls = Some(n),
                            Err(err) => {
                                eprintln!("error: {err}");
                                return 1;
                            }
                        }
                        i += 2;
                    }
                    "--on-human-gate" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --on-human-gate");
                            return 1;
                        };
                        match HumanGatePolicy::parse(v) {
                            Ok(p) => on_human_gate = p,
                            Err(err) => {
                                eprintln!("error: {err}");
                                return 1;
                            }
                        }
                        i += 2;
                    }
                    "--output" | "-o" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        if v.trim().is_empty() {
                            eprintln!("error: --output path cannot be empty");
                            return 1;
                        }
                        output_file = Some(PathBuf::from(v));
                        i += 2;
                    }
                    "--jsonl" | "--json" => {
                        jsonl = true;
                        i += 1;
                    }
                    "--quiet" | "-q" => {
                        quiet = true;
                        i += 1;
                    }
                    option if option.starts_with('-') => {
                        eprintln!("error: unknown option '{option}'");
                        return 1;
                    }
                    wf if workflow_ref.is_none() => {
                        workflow_ref = Some(wf.to_string());
                        i += 1;
                    }
                    extra => {
                        eprintln!("error: unexpected positional argument '{extra}'");
                        return 1;
                    }
                }
            }

            let Some(workflow_ref) = workflow_ref else {
                eprintln!("error: missing workflow path or library name");
                return 1;
            };

            run_workflow_headless(HeadlessRunOptions {
                workflow_ref,
                workspace,
                prompt,
                model,
                backend,
                timeout_secs,
                max_llm_calls,
                on_human_gate,
                output_file,
                jsonl,
                quiet,
            })
            .await
        }
        "up" => match parse_service_args(&args[1..], false) {
            Ok(opts) => run_workflow_services(opts).await,
            Err(err) => {
                eprintln!("error: {err}");
                1
            }
        },
        "daemon" => match parse_service_args(&args[1..], true) {
            Ok(opts) => run_workflow_services(opts).await,
            Err(err) => {
                eprintln!("error: {err}");
                1
            }
        },
        "test" => {
            let (mut suite, mut junit, mut only): (Option<String>, Option<String>, Option<String>) =
                (None, None, None);
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => {
                        println!("Usage: loors-cli test <suite.json> [--junit <file.xml>] [--only <text>]\n\nRuns each case of the suite with every model call, command, request, database, e-mail and gate answered by a fixture (nothing real is touched), checks the expectations and exits 1 if any case fails.");
                        return 0;
                    }
                    "--junit" | "--only" if i + 1 < args.len() => {
                        if args[i] == "--junit" {
                            junit = Some(args[i + 1].clone())
                        } else {
                            only = Some(args[i + 1].clone())
                        }
                        i += 1;
                    }
                    option if option.starts_with('-') => {
                        eprintln!("error: unknown option '{option}'");
                        return 1;
                    }
                    path if suite.is_none() => suite = Some(path.to_string()),
                    extra => {
                        eprintln!("error: unexpected argument '{extra}'");
                        return 1;
                    }
                }
                i += 1;
            }
            let Some(suite) = suite else {
                eprintln!("error: missing suite file.\nUsage: loors-cli test <suite.json> [--junit <file.xml>] [--only <text>]");
                return 1;
            };
            run_test_suite(&suite, junit.as_deref(), only.as_deref()).await
        }
        "eval" => {
            let (mut spec, mut out, mut min): (Option<String>, Option<String>, Option<f64>) =
                (None, None, None);
            let usage =
                "Usage: loors-cli eval <eval.json> [--out <report.json>] [--min-pass-rate <0-1>]";
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => {
                        println!("{usage}

Runs the workflow for real (models, commands and requests are NOT mocked), several times for each task and model, checks each run against the task's expectations and prints the pass rate, pass@k, cost and time. With --min-pass-rate it exits 1 when the overall pass rate is lower.");
                        return 0;
                    }
                    "--out" if i + 1 < args.len() => {
                        out = Some(args[i + 1].clone());
                        i += 1;
                    }
                    "--min-pass-rate" if i + 1 < args.len() => {
                        match args[i + 1].parse::<f64>() {
                            Ok(v) if (0.0..=1.0).contains(&v) => min = Some(v),
                            _ => {
                                eprintln!("error: --min-pass-rate needs a number between 0 and 1");
                                return 1;
                            }
                        }
                        i += 1;
                    }
                    option if option.starts_with('-') => {
                        eprintln!("error: unknown option '{option}'");
                        return 1;
                    }
                    path if spec.is_none() => spec = Some(path.to_string()),
                    extra => {
                        eprintln!("error: unexpected argument '{extra}'");
                        return 1;
                    }
                }
                i += 1;
            }
            let Some(spec) = spec else {
                eprintln!(
                    "error: missing eval file.
{usage}"
                );
                return 1;
            };
            run_eval(&spec, out.as_deref(), min).await
        }
        "dry-run" => {
            let (mut workflow, mut prompt, mut workspace): (
                Option<String>,
                Option<String>,
                Option<String>,
            ) = (None, None, None);
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => {
                        println!("Usage: loors-cli dry-run <workflow.loors.json|name> [-p <prompt>] [-w <dir>]\n\nWalks the workflow without executing anything and prints what each model, command, request, database, e-mail and gate node would have done.");
                        return 0;
                    }
                    "--prompt" | "-p" | "--workspace" | "-w" if i + 1 < args.len() => {
                        if matches!(args[i].as_str(), "--prompt" | "-p") {
                            prompt = Some(args[i + 1].clone())
                        } else {
                            workspace = Some(args[i + 1].clone())
                        }
                        i += 1;
                    }
                    option if option.starts_with('-') => {
                        eprintln!("error: unknown option '{option}'");
                        return 1;
                    }
                    wf if workflow.is_none() => workflow = Some(wf.to_string()),
                    extra => {
                        eprintln!("error: unexpected argument '{extra}'");
                        return 1;
                    }
                }
                i += 1;
            }
            let Some(workflow) = workflow else {
                eprintln!("error: missing workflow path or library name.\nUsage: loors-cli dry-run <workflow.loors.json|name> [-p <prompt>] [-w <dir>]");
                return 1;
            };
            run_dry_run(&workflow, prompt.as_deref(), workspace.as_deref()).await
        }
        "validate" => {
            let mut workflow_ref: Option<String> = None;
            let mut require_trigger = false;
            let mut json_mode = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "-h" | "--help" => {
                        println!("Usage: loors-cli validate <workflow.loors.json|name> [--service] [--json]");
                        return 0;
                    }
                    "--service" => require_trigger = true,
                    "--json" => json_mode = true,
                    option if option.starts_with('-') => {
                        eprintln!("error: unknown option '{option}'");
                        return 1;
                    }
                    wf if workflow_ref.is_none() => workflow_ref = Some(wf.to_string()),
                    extra => {
                        eprintln!("error: unexpected argument '{extra}'");
                        return 1;
                    }
                }
            }
            let Some(workflow_ref) = workflow_ref else {
                eprintln!("error: missing workflow path or library name.\nUsage: loors-cli validate <workflow.loors.json|name> [--service] [--json]");
                return 1;
            };
            match validate_workflow_headless(&workflow_ref, require_trigger) {
                Ok(report) => {
                    if json_mode {
                        println!("{}", serde_json::to_string_pretty(&report).unwrap());
                    } else {
                        println!(
                            "OK: '{}' ({} nodes, {} edges)",
                            report["workflow"].as_str().unwrap_or(""),
                            report["nodes"].as_u64().unwrap_or(0),
                            report["edges"].as_u64().unwrap_or(0)
                        );
                        if !report["trigger"].is_null() {
                            println!(
                                "  Trigger : {} — {} (concurrency={})",
                                report["trigger"]["type"].as_str().unwrap_or(""),
                                report["trigger"]["detail"].as_str().unwrap_or(""),
                                report["trigger"]["concurrency"].as_str().unwrap_or("")
                            );
                        }
                        if let Some(warnings) = report["warnings"].as_array() {
                            for w in warnings {
                                if let Some(msg) = w.as_str() {
                                    eprintln!("  warning : {msg}");
                                }
                            }
                        }
                    }
                    0
                }
                Err(err) => {
                    if json_mode {
                        println!("{}", serde_json::json!({ "ok": false, "error": err }));
                    } else {
                        eprintln!("error: {err}");
                    }
                    1
                }
            }
        }
        "serve" => {
            let mut host = "127.0.0.1".to_string();
            let mut port: u16 = 7700;
            let mut token = std::env::var("LOORS_TOKEN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let mut tokens_file = std::env::var("LOORS_TOKENS_FILE")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let mut explicit_single_token = false;
            let mut no_auth = false;
            let mut explicit_dist: Option<PathBuf> = None;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => {
                        print_help();
                        return 0;
                    }
                    "--host" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --host");
                            return 1;
                        };
                        host = v.clone();
                        i += 2;
                    }
                    "--port" | "-p" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        match parse_port("--port", v) {
                            Ok(p) => port = p,
                            Err(err) => {
                                eprintln!("error: {err}");
                                return 1;
                            }
                        }
                        i += 2;
                    }
                    "--token" | "-t" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for {}", args[i]);
                            return 1;
                        };
                        token = Some(v.trim().to_string());
                        explicit_single_token = true;
                        i += 2;
                    }
                    "--token-file" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --token-file");
                            return 1;
                        };
                        match fs::read_to_string(v) {
                            Ok(raw) => {
                                let trimmed = raw.trim().to_string();
                                if trimmed.is_empty() {
                                    eprintln!("error: token file '{v}' is empty");
                                    return 1;
                                }
                                token = Some(trimmed);
                                explicit_single_token = true;
                            }
                            Err(err) => {
                                eprintln!("error: failed to read --token-file '{v}': {err}");
                                return 1;
                            }
                        }
                        i += 2;
                    }
                    "--tokens-file" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --tokens-file");
                            return 1;
                        };
                        tokens_file = Some(PathBuf::from(v));
                        i += 2;
                    }
                    "--dist" => {
                        let Some(v) = args.get(i + 1) else {
                            eprintln!("error: missing value for --dist");
                            return 1;
                        };
                        explicit_dist = Some(PathBuf::from(v));
                        i += 2;
                    }
                    "--no-auth" => {
                        no_auth = true;
                        i += 1;
                    }
                    other => {
                        eprintln!("error: unknown option '{other}'");
                        return 1;
                    }
                }
            }

            let is_loopback = is_loopback_host(&host);
            if no_auth && !is_loopback {
                eprintln!("error: --no-auth is only permitted on loopback addresses (127.0.0.1, localhost, ::1)");
                return 1;
            }
            if explicit_single_token && tokens_file.is_some() {
                eprintln!("error: --tokens-file cannot be combined with --token or --token-file");
                return 1;
            }
            let (effective_token, effective_tokens, token_auto_generated) = if no_auth {
                (None, Vec::new(), false)
            } else if let Some(ref path) = tokens_file {
                match load_tokens_file(path) {
                    Ok(entries) => (None, entries, false),
                    Err(err) => {
                        eprintln!("error: {err}");
                        return 1;
                    }
                }
            } else if token.is_some() {
                (token, Vec::new(), false)
            } else if !is_loopback {
                (Some(generate_random_token()), Vec::new(), true)
            } else {
                (None, Vec::new(), false)
            };

            let dist_dir = resolve_dist_dir(explicit_dist);
            if let Err(err) = run_headless_server(HeadlessServerConfig {
                host,
                port,
                token: effective_token,
                tokens: effective_tokens,
                token_auto_generated,
                dist_dir,
            })
            .await
            {
                eprintln!("error: {err}");
                return 1;
            }
            0
        }
        "workflows" => {
            let json_mode = match parse_json_only_command("workflows", &args[1..]) {
                Ok(v) => v,
                Err(err) => {
                    eprintln!("error: {err}");
                    return 1;
                }
            };
            let val = list_workflows_json();
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else if let Some(arr) = val.as_array() {
                if arr.is_empty() {
                    println!("No saved harnesses in library.");
                } else {
                    for w in arr {
                        println!(
                            "  {}  ({})",
                            w["name"].as_str().unwrap_or(""),
                            w["path"].as_str().unwrap_or("")
                        );
                    }
                }
            }
            0
        }
        "models" => {
            let json_mode = match parse_json_only_command("models", &args[1..]) {
                Ok(v) => v,
                Err(err) => {
                    eprintln!("error: {err}");
                    return 1;
                }
            };
            let val = list_models_json();
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                println!("Local GGUF models:");
                if let Some(arr) = val["local"].as_array() {
                    if arr.is_empty() {
                        println!("  (none)");
                    } else {
                        for m in arr {
                            println!(
                                "  {} ({:.1} GB) — {}",
                                m["name"].as_str().unwrap_or(""),
                                m["size_mb"].as_u64().unwrap_or(0) as f64 / 1024.0,
                                m["path"].as_str().unwrap_or("")
                            );
                        }
                    }
                }
                println!("\nCloud / Local API providers:");
                if let Some(arr) = val["cloudProviders"].as_array() {
                    for p in arr {
                        let enabled = p["enabled"].as_bool().unwrap_or(false);
                        let count = p["models"].as_array().map(|a| a.len()).unwrap_or(0);
                        println!(
                            "  [{}] {} ({} models)",
                            if enabled { "ON " } else { "OFF" },
                            p["name"].as_str().unwrap_or(""),
                            count
                        );
                    }
                }
            }
            0
        }
        "status" => {
            let json_mode = match parse_json_only_command("status", &args[1..]) {
                Ok(v) => v,
                Err(err) => {
                    eprintln!("error: {err}");
                    return 1;
                }
            };
            let val = status_json();
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&val).unwrap());
            } else {
                println!("Loors v{}", val["version"].as_str().unwrap_or("0.1.0"));
                println!(
                    "  RAM       : {:.1} GB",
                    val["hardware"]["total_ram_mb"].as_u64().unwrap_or(0) as f64 / 1024.0
                );
                if let Some(gpus) = val["hardware"]["gpus"].as_array() {
                    for g in gpus {
                        println!(
                            "  GPU       : {} ({})",
                            g["name"].as_str().unwrap_or(""),
                            g["vendor"].as_str().unwrap_or("")
                        );
                    }
                }
                let installed = val["runtime"]["installed"]
                    .as_array()
                    .map(|a| a.len())
                    .unwrap_or(0);
                println!("  Runtimes  : {installed} llama.cpp binary(ies) installed");
            }
            0
        }
        other => {
            eprintln!("error: unknown command '{other}'\n");
            print_help();
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn global_data_dir_and_equals_flags_parse_cleanly() {
        let (dir, rest) = extract_global_data_dir(&vec_s(&[
            "--data-dir=/var/lib/loors",
            "up",
            "hourly.loors.json",
            "--health-port=9090",
        ]))
        .unwrap();
        assert_eq!(dir.as_deref(), Some("/var/lib/loors"));
        assert_eq!(
            rest,
            vec_s(&["up", "hourly.loors.json", "--health-port", "9090"])
        );
    }

    #[test]
    fn service_args_parse_for_up_and_daemon() {
        let up = parse_service_args(
            &vec_s(&[
                "bot.loors.json",
                "--id",
                "telegram-bot",
                "--concurrency",
                "parallel",
                "--max-concurrent",
                "4",
                "--run-now",
                "--health-port",
                "8088",
            ]),
            false,
        )
        .unwrap();
        assert_eq!(up.targets.len(), 1);
        assert_eq!(up.targets[0].service_id.as_deref(), Some("telegram-bot"));
        assert_eq!(up.concurrency, Some(ConcurrencyPolicy::Parallel));
        assert_eq!(up.max_concurrent, Some(4));
        assert!(up.run_immediately);
        assert_eq!(up.health_port, Some(8088));

        // `up` rejects multiple workflows
        assert!(parse_service_args(&vec_s(&["a.loors.json", "b.loors.json"]), false).is_err());

        // `daemon` accepts multiple workflows + --dir
        let daemon = parse_service_args(
            &vec_s(&["a.loors.json", "b.loors.json", "--dir", "./services"]),
            true,
        )
        .unwrap();
        assert_eq!(daemon.targets.len(), 2);
        assert_eq!(daemon.scan_dir, Some(PathBuf::from("./services")));
    }

    #[test]
    fn backend_and_loopback_validation_are_strict() {
        assert!(matches!(
            parse_backend("CUDA"),
            Ok(RuntimeBackendKind::Cuda)
        ));
        assert!(parse_backend("tpu").is_err());
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("10.0.0.5"));
    }
}
