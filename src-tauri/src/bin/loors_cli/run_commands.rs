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

pub(super) async fn async_main(args: Vec<String>) -> i32 {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return 0;
    }
    if matches!(args[0].as_str(), "-V" | "--version") {
        println!("loors-cli {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    match args[0].as_str() {
        "agent" => cmd_agent(&args).await,
        "run" => cmd_run(&args).await,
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
        "test" => cmd_test(&args).await,
        "eval" => cmd_eval(&args).await,
        "dry-run" => cmd_dry_run(&args).await,
        "validate" => cmd_validate(&args).await,
        "serve" => cmd_serve(&args).await,
        "workflows" => cmd_workflows(&args).await,
        "models" => cmd_models(&args).await,
        "status" => cmd_status(&args).await,
        "update" => cmd_update(&args).await,
        other => {
            eprintln!("error: unknown command '{other}'\n");
            print_help();
            1
        }
    }
}

pub(super) async fn cmd_agent(args: &[String]) -> i32 {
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

pub(super) async fn cmd_run(args: &[String]) -> i32 {
    if matches!(args.get(1).map(String::as_str), Some("--help" | "-h")) {
        print_help();
        return 0;
    }
    if args.len() < 2 {
        eprintln!(
            "error: missing workflow path or library name.\nUsage: loors-cli run <workflow.loors.json|name> [options]"
        );
        return 1;
    }
    match parse_run_args(args) {
        Ok(RunArgs::Help) => {
            print_help();
            0
        }
        Ok(RunArgs::Run(options)) => run_workflow_headless(options).await,
        Err(code) => code,
    }
}

/// What the command line of `loors-cli run` asks for.
pub(super) enum RunArgs {
    Help,
    Run(HeadlessRunOptions),
}

/// The value after an option, or the error message and exit code when it is missing.
pub(super) fn option_value(args: &[String], i: usize) -> Result<&String, i32> {
    args.get(i + 1).ok_or_else(|| {
        eprintln!("error: missing value for {}", args[i]);
        1
    })
}

/// Prints the parse error and turns it into the exit code.
pub(super) fn reject<T>(result: Result<T, String>) -> Result<T, i32> {
    result.map_err(|err| {
        eprintln!("error: {err}");
        1
    })
}

pub(super) fn parse_run_args(args: &[String]) -> Result<RunArgs, i32> {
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
            "-h" | "--help" => return Ok(RunArgs::Help),
            "--workspace" | "-w" => {
                workspace = Some(option_value(args, i)?.clone());
                i += 2;
            }
            "--prompt" | "-p" => {
                prompt = Some(option_value(args, i)?.clone());
                i += 2;
            }
            "--model" | "-m" => {
                model = Some(option_value(args, i)?.clone());
                i += 2;
            }
            "--backend" | "-b" => {
                backend = reject(parse_backend(option_value(args, i)?))?;
                i += 2;
            }
            "--timeout" => {
                timeout_secs = Some(reject(parse_positive_u64(
                    "--timeout",
                    option_value(args, i)?,
                ))?);
                i += 2;
            }
            "--max-llm-calls" => {
                max_llm_calls = Some(reject(parse_positive_u32(
                    "--max-llm-calls",
                    option_value(args, i)?,
                ))?);
                i += 2;
            }
            "--on-human-gate" => {
                on_human_gate = reject(HumanGatePolicy::parse(option_value(args, i)?))?;
                i += 2;
            }
            "--output" | "-o" => {
                let v = option_value(args, i)?;
                if v.trim().is_empty() {
                    eprintln!("error: --output path cannot be empty");
                    return Err(1);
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
                return Err(1);
            }
            wf if workflow_ref.is_none() => {
                workflow_ref = Some(wf.to_string());
                i += 1;
            }
            extra => {
                eprintln!("error: unexpected positional argument '{extra}'");
                return Err(1);
            }
        }
    }

    let Some(workflow_ref) = workflow_ref else {
        eprintln!("error: missing workflow path or library name");
        return Err(1);
    };

    Ok(RunArgs::Run(HeadlessRunOptions {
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
    }))
}

pub(super) async fn cmd_test(args: &[String]) -> i32 {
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

pub(super) async fn cmd_eval(args: &[String]) -> i32 {
    let (mut spec, mut out, mut min): (Option<String>, Option<String>, Option<f64>) =
        (None, None, None);
    let usage = "Usage: loors-cli eval <eval.json> [--out <report.json>] [--min-pass-rate <0-1>]";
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

pub(super) async fn cmd_dry_run(args: &[String]) -> i32 {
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

pub(super) async fn cmd_validate(args: &[String]) -> i32 {
    let mut workflow_ref: Option<String> = None;
    let mut require_trigger = false;
    let mut json_mode = false;
    for arg in &args[1..] {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: loors-cli validate <workflow.loors.json|name> [--service] [--json]"
                );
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
