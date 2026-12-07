#[allow(unused_imports)]
use loors_lib::headless::{
    generate_random_token, list_models_json, list_workflows_json, load_tokens_file,
    resolve_dist_dir, run_dry_run, run_eval, run_headless_server, run_test_suite,
    run_workflow_headless, run_workflow_services, status_json, validate_workflow_headless,
    ConcurrencyPolicy, HeadlessRunOptions, HeadlessServerConfig, HeadlessServiceOptions,
    HeadlessServiceTarget, HumanGatePolicy, RuntimeBackendKind,
};
#[allow(unused_imports)]
use std::fs;
#[allow(unused_imports)]
use std::path::PathBuf;

#[path = "../cli_agent_command.rs"]
mod agent_command;
#[path = "loors_cli/args.rs"]
mod args;
#[path = "loors_cli/run_commands.rs"]
mod run_commands;
#[path = "loors_cli/server_commands.rs"]
mod server_commands;
#[cfg(test)]
#[path = "loors_cli/tests.rs"]
mod tests;
#[allow(unused_imports)]
pub use self::args::*;
#[allow(unused_imports)]
pub use self::run_commands::*;
#[allow(unused_imports)]
pub use self::server_commands::*;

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
