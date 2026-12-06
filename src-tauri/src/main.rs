#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
    loors_lib::run();
}
