//! The command line of `loors`: every subcommand, without opening a window.
mod acp;
#[path = "../cli_agent_command.rs"]
mod agent_command;
#[path = "../cli_bin/args.rs"]
mod args;
#[path = "../cli_bin/run_commands.rs"]
mod run_commands;
#[path = "../cli_bin/server_commands.rs"]
mod server_commands;
#[cfg(test)]
#[path = "../cli_bin/tests.rs"]
mod tests;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
use self::args::*;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
use self::run_commands::*;
#[allow(unused_imports)] // Facade: re-exports pub(super) items to sibling modules.
use self::server_commands::*;

/// Runs one command and returns its exit code. `args` excludes the program name.
pub fn run(raw_args: Vec<String>) -> i32 {
    let (data_dir, args) = match extract_global_data_dir(&raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    // Configure LOORS_DATA_DIR before creating the Tokio runtime threads.
    if let Some(dir) = data_dir {
        std::env::set_var("LOORS_DATA_DIR", dir);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(loors_lib::WORKER_STACK_BYTES)
        .build()
        .expect("Failed to initialize Tokio runtime");
    let code = runtime.block_on(async_main(args));
    loors_lib::headless::flush_run_history();
    code
}
