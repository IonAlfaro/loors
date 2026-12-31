//! The command line of `loors`: every subcommand, without opening a window.
mod acp;
mod agent_command;
mod args;
mod run_commands;
mod server_commands;
#[cfg(test)]
mod tests;
use self::args::*;
use self::run_commands::*;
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
