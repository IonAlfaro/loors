//! The `loors` program: without arguments it opens the app, with them it runs a command.

// A window application on Windows, so opening it shows no console. Commands attach to the
// console that launched them.
#![cfg_attr(
    all(not(debug_assertions), feature = "desktop"),
    windows_subsystem = "windows"
)]

mod cli_bin;

fn main() {
    #[cfg(windows)]
    {
        let mut args = std::env::args_os().skip(1);
        let mode = args.next();
        if mode.as_deref() == Some(std::ffi::OsStr::new("--appcontainer-broker-pipe")) {
            let nonce = args.next();
            let parent = args.next();
            if args.next().is_some() {
                std::process::exit(2);
            }
            std::process::exit(loors_lib::run_appcontainer_broker_pipe(
                nonce.as_deref(),
                parent.as_deref(),
            ));
        }
        if mode.as_deref() == Some(std::ffi::OsStr::new("--appcontainer-broker")) {
            let request = args.next();
            let request = if args.next().is_some() {
                None
            } else {
                request.as_deref()
            };
            std::process::exit(loors_lib::run_appcontainer_broker_request(request));
        }
        if mode.as_deref() == Some(std::ffi::OsStr::new("--appcontainer-self-test")) {
            // No additional arguments are accepted. Do not initialize the
            // GUI, WebView, agent runtime or any concurrent launch path.
            if args.next().is_some() {
                std::process::exit(2);
            }
            std::process::exit(loors_lib::run_appcontainer_broker_diagnostic());
        }
    }
    loors_lib::init_logging();
    // Without arguments the desktop app opens; anything else is a command. macOS adds a
    // `-psn_…` argument to apps started from Finder on older systems.
    #[cfg(feature = "desktop")]
    if std::env::args_os()
        .nth(1)
        .is_none_or(|first| first.to_string_lossy().starts_with("-psn_"))
    {
        loors_lib::run();
        return;
    }
    #[cfg(all(windows, feature = "desktop"))]
    attach_parent_console();
    restore_appimage_directory();
    let code = cli_bin::run(std::env::args().skip(1).collect());
    if code != 0 {
        std::process::exit(code);
    }
}

/// The AppImage launcher may move into its mounted image before starting the program; relative
/// paths on the command line mean the folder the command was typed in (`OWD`).
fn restore_appimage_directory() {
    let (Some(image), Some(origin)) = (std::env::var_os("APPDIR"), std::env::var_os("OWD")) else {
        return;
    };
    if std::env::current_dir().is_ok_and(|current| current.starts_with(&image)) {
        if let Err(error) = std::env::set_current_dir(&origin) {
            eprintln!(
                "warning: could not return to {}: {error}",
                origin.to_string_lossy()
            );
        }
    }
}

/// A window application starts without a console; borrow the one of the shell that ran the
/// command so its output shows. Redirected or piped handles are left as they are.
#[cfg(all(windows, feature = "desktop"))]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    // SAFETY: no pointers are involved; it fails harmlessly when there is no parent console.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
