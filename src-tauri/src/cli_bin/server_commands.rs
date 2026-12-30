//! Commands that serve or manage an installation: `serve`, `models`, `update`, `status` and
//! the like.

use super::*;
use loors_lib::headless::{
    generate_random_token, list_models_json, list_workflows_json, load_tokens_file,
    resolve_dist_dir, run_headless_server, status_json, HeadlessServerConfig,
};
use std::fs;
use std::path::PathBuf;

pub(super) async fn cmd_serve(args: &[String]) -> i32 {
    let options = match parse_serve_args(args) {
        Ok(ServeArgs::Help) => {
            print_help();
            return 0;
        }
        Ok(ServeArgs::Serve(options)) => options,
        Err(code) => return code,
    };
    let config = match resolve_server_config(options) {
        Ok(config) => config,
        Err(code) => return code,
    };
    if let Err(err) = run_headless_server(config).await {
        eprintln!("error: {err}");
        return 1;
    }
    0
}

/// What the command line of `loors serve` asks for.
pub(super) enum ServeArgs {
    Help,
    Serve(ServeOptions),
}

pub(super) struct ServeOptions {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) token: Option<String>,
    pub(super) tokens_file: Option<PathBuf>,
    pub(super) explicit_single_token: bool,
    pub(super) no_auth: bool,
    pub(super) explicit_dist: Option<PathBuf>,
}

pub(super) fn parse_serve_args(args: &[String]) -> Result<ServeArgs, i32> {
    let mut options = ServeOptions {
        host: "127.0.0.1".to_string(),
        port: 7700,
        token: std::env::var("LOORS_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        tokens_file: std::env::var("LOORS_TOKENS_FILE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        explicit_single_token: false,
        no_auth: false,
        explicit_dist: None,
    };

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(ServeArgs::Help),
            "--host" => {
                options.host = option_value(args, i)?.clone();
                i += 2;
            }
            "--port" | "-p" => {
                options.port = reject(parse_port("--port", option_value(args, i)?))?;
                i += 2;
            }
            "--token" | "-t" => {
                options.token = Some(option_value(args, i)?.trim().to_string());
                options.explicit_single_token = true;
                i += 2;
            }
            "--token-file" => {
                let v = option_value(args, i)?;
                let raw = reject(
                    fs::read_to_string(v)
                        .map_err(|err| format!("failed to read --token-file '{v}': {err}")),
                )?;
                let trimmed = raw.trim().to_string();
                if trimmed.is_empty() {
                    eprintln!("error: token file '{v}' is empty");
                    return Err(1);
                }
                options.token = Some(trimmed);
                options.explicit_single_token = true;
                i += 2;
            }
            "--tokens-file" => {
                options.tokens_file = Some(PathBuf::from(option_value(args, i)?));
                i += 2;
            }
            "--dist" => {
                options.explicit_dist = Some(PathBuf::from(option_value(args, i)?));
                i += 2;
            }
            "--no-auth" => {
                options.no_auth = true;
                i += 1;
            }
            other => {
                eprintln!("error: unknown option '{other}'");
                return Err(1);
            }
        }
    }
    Ok(ServeArgs::Serve(options))
}

/// Settles how the server authenticates: no auth on loopback, one token, a tokens file, or a
/// generated token when listening beyond loopback.
pub(super) fn resolve_server_config(options: ServeOptions) -> Result<HeadlessServerConfig, i32> {
    let ServeOptions {
        host,
        port,
        token,
        tokens_file,
        explicit_single_token,
        no_auth,
        explicit_dist,
    } = options;
    let is_loopback = is_loopback_host(&host);
    if no_auth && !is_loopback {
        eprintln!(
            "error: --no-auth is only permitted on loopback addresses (127.0.0.1, localhost, ::1)"
        );
        return Err(1);
    }
    if explicit_single_token && tokens_file.is_some() {
        eprintln!("error: --tokens-file cannot be combined with --token or --token-file");
        return Err(1);
    }
    let (token, tokens, token_auto_generated) = if no_auth {
        (None, Vec::new(), false)
    } else if let Some(ref path) = tokens_file {
        (None, reject(load_tokens_file(path))?, false)
    } else if token.is_some() {
        (token, Vec::new(), false)
    } else if !is_loopback {
        (Some(generate_random_token()), Vec::new(), true)
    } else {
        (None, Vec::new(), false)
    };
    Ok(HeadlessServerConfig {
        host,
        port,
        token,
        tokens,
        token_auto_generated,
        dist_dir: resolve_dist_dir(explicit_dist),
    })
}

pub(super) async fn cmd_workflows(args: &[String]) -> i32 {
    let json_mode = match parse_json_only_command("workflows", &args[1..]) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let val = list_workflows_json();
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&val).expect("JSON value is serialisable")
        );
    } else if let Some(arr) = val.as_array() {
        if arr.is_empty() {
            println!("No saved workflows in library.");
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

pub(super) async fn cmd_models(args: &[String]) -> i32 {
    let json_mode = match parse_json_only_command("models", &args[1..]) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let val = list_models_json();
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&val).expect("JSON value is serialisable")
        );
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

pub(super) async fn cmd_update(args: &[String]) -> i32 {
    let mut check_only = false;
    let mut json_mode = false;
    for arg in &args[1..] {
        match arg.as_str() {
            "--check" => check_only = true,
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown option '{other}' for 'update' (use --check, --json)");
                return 1;
            }
        }
    }
    if json_mode && !check_only {
        eprintln!("error: --json is only available together with --check");
        return 1;
    }
    let release = match loors_lib::updater::check_for_updates(None).await {
        Ok(release) => release,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&release).expect("JSON value is serialisable")
        );
        return 0;
    }
    if !release.update_available {
        println!("Loors v{} is up to date.", release.current_version);
        return 0;
    }
    println!(
        "Update available: v{} -> v{} ({})",
        release.current_version, release.latest_version, release.release_url
    );
    if check_only {
        println!("Run 'loors update' to install it.");
        return 0;
    }
    let mut last_stage = String::new();
    let installer = match loors_lib::updater::download_update_installer(&release, |event| {
        if event.stage != last_stage {
            eprintln!("  {}", event.message);
            last_stage = event.stage;
        }
    })
    .await
    {
        Ok(installer) => installer,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    use loors_lib::updater::InstallOutcome;
    match loors_lib::updater::launch_installer(&installer.path, false) {
        Ok(InstallOutcome::Restarting) => {
            // Windows: a detached script waits for this process to exit, installs silently and
            // removes the installer, so the downloaded folder must outlive us.
            let _ = installer.directory.keep();
            println!(
                "Installing v{}; this finishes after this command exits.",
                release.latest_version
            );
            0
        }
        Ok(InstallOutcome::Replaced) => {
            println!("Updated to v{}.", release.latest_version);
            0
        }
        Ok(InstallOutcome::Manual) => {
            let path = installer.path.clone();
            let _ = installer.directory.keep();
            println!("Verified installer saved to {}", path.display());
            0
        }
        Err(err) => {
            let path = installer.path.clone();
            let _ = installer.directory.keep();
            eprintln!(
                "error: {err} (the verified installer is at {})",
                path.display()
            );
            1
        }
    }
}

pub(super) async fn cmd_status(args: &[String]) -> i32 {
    let json_mode = match parse_json_only_command("status", &args[1..]) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let val = status_json();
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&val).expect("JSON value is serialisable")
        );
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

/// `loors server enroll|tokens|revoke`: pairing clients with this machine's server.
pub(super) fn cmd_server(args: &[String]) -> i32 {
    use loors_lib::headless::{create_code, enrolled, revoke, RpcAccess, DEFAULT_DAYS};
    let option = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    let result = match args.get(1).map(String::as_str) {
        Some("enroll") => RpcAccess::parse(option("--role").unwrap_or("operator")).and_then(|role| {
            let minutes = option("--minutes").and_then(|m| m.parse().ok()).unwrap_or(10);
            let days = match option("--days") {
                Some(days) => days.parse().map_err(|_| "--days is a number from 1 to 365")?,
                None => DEFAULT_DAYS,
            };
            let name = option("--name").unwrap_or_default();
            let code = create_code(role, name, minutes, days)?;
            println!(
                "Pairing code: {code}\nRole: {}. It works once, within {} minutes; the access lasts {} days.\nIn Loors: Settings > Servers > Add server.",
                role.as_str(),
                minutes.clamp(1, 60),
                days.clamp(1, 365)
            );
            Ok(())
        }),
        Some("tokens") => enrolled().map(|tokens| {
            let date = |secs: u64| {
                chrono::DateTime::from_timestamp(secs as i64, 0)
                    .map_or_else(String::new, |d| d.format("%Y-%m-%d").to_string())
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            for t in tokens {
                println!(
                    "{}  {:<9} {} @ {}  created {}  {} {}  last used {}",
                    t.id,
                    t.role,
                    t.name,
                    if t.device.is_empty() { "?" } else { &t.device },
                    date(t.created),
                    if t.expires > now { "expires" } else { "EXPIRED" },
                    date(t.expires),
                    t.last_used.map_or_else(|| "never".into(), date),
                );
            }
        }),
        Some("revoke") => match args.get(2) {
            Some(id) => revoke(id).and_then(|found| {
                found
                    .then(|| println!("Revoked {id}"))
                    .ok_or_else(|| format!("No token named '{id}'"))
            }),
            None => Err("Usage: loors server revoke <id>".into()),
        },
        _ => Err("Usage: loors server enroll [--role operator|approver|execute|deploy|full] --name <person> [--days 90] [--minutes 10] | tokens | revoke <id>".into()),
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}
