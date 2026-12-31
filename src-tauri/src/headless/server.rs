//! `loors serve`: listens for the web panel and the API.

use super::auth::{validate_token, GroupRoleMap, TokenEntry};
use super::http::handle_http_connection;
use super::rpc::{resume_interrupted_runs, RpcAccess};
use super::{shutdown_signal, HeadlessState};
use crate::hardware::RuntimeBackendKind;
use crate::tools::shutdown_browser;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct HeadlessServerConfig {
    pub host: String,
    pub port: u16,
    pub token: Option<String>,
    pub tokens: Vec<TokenEntry>,
    pub token_auto_generated: bool,
    pub dist_dir: Option<PathBuf>,
}

pub async fn run_headless_server(cfg: HeadlessServerConfig) -> Result<(), String> {
    let rpc_access = RpcAccess::from_env()?;
    GroupRoleMap::from_env()?;
    let effective_tokens = if !cfg.tokens.is_empty() {
        for entry in &cfg.tokens {
            if !validate_token(&entry.secret) {
                return Err(format!(
                    "Token '{}' must be at least 32 printable ASCII characters",
                    entry.id
                ));
            }
        }
        cfg.tokens.clone()
    } else if let Some(ref token) = cfg.token {
        if !validate_token(token) {
            return Err(
                "Headless server token must be at least 32 printable ASCII characters".into(),
            );
        }
        vec![TokenEntry {
            id: "default".to_string(),
            secret: token.clone(),
            role: rpc_access,
        }]
    } else {
        Vec::new()
    };

    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = TcpListener::bind(&bind_addr)
        .await
        .map_err(|e| format!("Failed to bind {bind_addr}: {e}"))?;

    let local = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .ip()
        .is_loopback();
    if !local && effective_tokens.is_empty() {
        return Err("Headless server requires a valid token for non-loopback access".into());
    }
    let connections = Arc::new(tokio::sync::Semaphore::new(64));
    let state =
        HeadlessState::new_with_tokens(effective_tokens.clone(), cfg.dist_dir.clone(), rpc_access);

    let display_host = if cfg.host == "0.0.0.0" {
        "127.0.0.1"
    } else {
        cfg.host.as_str()
    };
    println!("Loors Headless Server v{}", env!("CARGO_PKG_VERSION"));
    println!("  Listening : http://{}:{}", cfg.host, cfg.port);
    if !effective_tokens.is_empty() {
        if effective_tokens.len() > 1 {
            println!(
                "  Auth      : Multi-token RBAC REQUIRED ({} tokens, policy ceiling={})",
                effective_tokens.len(),
                rpc_access.as_str()
            );
        } else {
            println!(
                "  Auth      : Bearer token REQUIRED (role={})",
                effective_tokens[0].role.cap(rpc_access).as_str()
            );
        }
        if let Some(token) = cfg.token.as_deref().filter(|_| cfg.token_auto_generated) {
            eprintln!("  Token     : {token}  (auto-generated once; set LOORS_TOKEN, --token-file, or --tokens-file to persist)");
        }
        println!("  Web Panel : http://{}:{}/", display_host, cfg.port);
    } else {
        println!("  Auth      : Disabled (loopback / --no-auth)");
        println!("  Web Panel : http://{}:{}/", display_host, cfg.port);
    }
    println!("  Metrics   : http://{}:{}/metrics", display_host, cfg.port);
    if let Some(dist) = &cfg.dist_dir {
        println!("  UI Bundle : {}", dist.display());
    } else {
        println!(
            "  UI Bundle : Not found (API-only mode; run `npm run build` or pass --dist <dir>)"
        );
    }
    println!("  Press Ctrl+C or send SIGTERM to stop.");

    super::deployments::restore(&state).await;

    resume_interrupted_runs(&state.engine, RuntimeBackendKind::Auto, {
        let st = state.clone();
        Arc::new(move |tab: &str, ev| {
            let mut val = serde_json::to_value(&ev).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("tabId".to_string(), json!(tab));
            }
            st.emit_event("loors://engine-event", val);
        })
    });

    let shutdown_state = state.clone();
    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _addr)) => {
                        let Ok(permit) = connections.clone().try_acquire_owned() else { continue; };
                        let st = state.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = handle_http_connection(stream, st).await;
                        });
                    }
                    Err(e) => {
                        log::error!("Accept error: {e}");
                        tokio::time::sleep(crate::gateway::ACCEPT_RETRY_PAUSE).await;
                    }
                }
            }
            _ = shutdown_signal() => {
                println!("\n[loors-server] Shutting down cleanly...");
                shutdown_state.triggers.stop_all();
                shutdown_state.triggers.wait_for_active_runs(Duration::from_secs(5)).await;
                let _ = shutdown_state.engine.stop_run();
                shutdown_state.agent.stop_turn(None);
                shutdown_state.engine.llama.shutdown().await;
                shutdown_browser().await;
                break;
            }
        }
    }

    Ok(())
}
