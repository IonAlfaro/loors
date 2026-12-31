use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::Mutex as AsyncMutex;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

mod capture;
mod cdp;
mod conn;
mod events;
mod frames;
mod handoff;
mod launch;
mod portable;
mod refs;
mod resolve;
mod snapshot;
mod tabs;
mod watcher;
use self::capture::*;
use self::cdp::*;
use self::conn::*;
pub use self::events::*;
use self::launch::*;
pub(in crate::tools) use self::portable::*;
use self::refs::TabRefs;
use self::resolve::*;
use self::snapshot::*;
use self::tabs::*;
use self::watcher::*;

mod interact;
pub use interact::browser_interact;
pub(crate) use tabs::with_local_pages;
mod drive;
use drive::drive_cdp_action;

static BROWSER_SESSION: OnceLock<AsyncMutex<Option<PersistentBrowser>>> = OnceLock::new();
static PREFERRED_VIEWPORT: OnceLock<std::sync::Mutex<(u32, u32, f64)>> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_millis(500))
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn set_preferred_viewport(w: u32, h: u32, dpr: f64) {
    let slot = PREFERRED_VIEWPORT.get_or_init(|| std::sync::Mutex::new((1024, 840, 1.0)));
    if let Ok(mut g) = slot.lock() {
        *g = (w.clamp(360, 2400), h.clamp(300, 1600), dpr.clamp(1.0, 1.5));
    }
}

tokio::task_local! {
    /// The window size one call asked for, to see a page as in a tablet or a phone.
    static CALL_VIEWPORT: (u32, u32);
}

fn call_viewport(args: &Value) -> Option<(u32, u32)> {
    let (_, height, _) = get_preferred_viewport();
    let width = args.get("width")?.as_f64()? as u32;
    let height = args
        .get("height")
        .and_then(Value::as_f64)
        .map_or(height, |h| h as u32);
    Some((width.clamp(320, 2400), height.clamp(300, 1600)))
}

fn get_preferred_viewport() -> (u32, u32, f64) {
    if let Ok((width, height)) = CALL_VIEWPORT.try_with(|size| *size) {
        return (width, height, 1.0);
    }
    let slot = PREFERRED_VIEWPORT.get_or_init(|| std::sync::Mutex::new((1024, 840, 1.0)));
    slot.lock().map(|g| *g).unwrap_or((1024, 840, 1.0))
}

fn session_mutex() -> &'static AsyncMutex<Option<PersistentBrowser>> {
    BROWSER_SESSION.get_or_init(|| AsyncMutex::new(None))
}

pub async fn shutdown_browser() {
    let mut guard = session_mutex().lock().await;
    if let Some(mut b) = guard.take() {
        b.terminate().await;
        if !b.persistent_profile {
            let _ = fs::remove_dir_all(&b.profile_dir);
        }
    }
}

/// The most steps one batch may hold.
const MAX_BATCH_STEPS: usize = 12;

/// Runs a list of actions in order and answers once: with what the last one left on the page, or with
/// the step that failed (the rest are not run, because they were written for a page that did not
/// turn out as expected).
async fn run_browser_batch(workspace: &str, args: &Value, steps: &[Value]) -> String {
    if steps.is_empty() || steps.len() > MAX_BATCH_STEPS {
        return json!({
            "ok": false,
            "error": format!("steps must hold between 1 and {MAX_BATCH_STEPS} actions."),
        })
        .to_string();
    }
    let mut done: Vec<Value> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let Some(mut step_args) = step.as_object().cloned() else {
            return json!({ "ok": false, "error": format!("Step {} is not an object.", index + 1), "steps_done": index }).to_string();
        };
        if step_args.contains_key("steps")
            || step_args.get("action").and_then(Value::as_str) == Some("close")
        {
            return json!({ "ok": false, "error": format!("Step {} cannot be a batch or a close.", index + 1), "steps_done": index }).to_string();
        }
        // Tab and screenshot choices of the batch apply to every step that does not set its own.
        for key in ["tab", "screenshotPath"] {
            if let (Some(v), false) = (args.get(key), step_args.contains_key(key)) {
                step_args.insert(key.to_string(), v.clone());
            }
        }
        let last = index + 1 == steps.len();
        if !last {
            step_args.insert("_quiet".to_string(), json!(true));
        }
        let raw = Box::pin(run_browser_action(workspace, &Value::Object(step_args))).await;
        let mut result: Value =
            serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "ok": false, "error": raw }));
        let ok = result["ok"] == true && result["error"].is_null();
        let note = result["action_note"].as_str().unwrap_or("").to_string();
        let blocked = result.get("dialog").map(|d| !d.is_null()).unwrap_or(false);
        if !ok || last || blocked {
            result["steps_done"] = json!(if ok { index + 1 } else { index });
            result["steps_total"] = json!(steps.len());
            if !ok {
                result["failed_step"] = json!(index + 1);
            } else if blocked && !last {
                result["warning"] = json!(format!(
                    "Stopped after step {} because a dialog opened; the remaining steps were not run.",
                    index + 1
                ));
            }
            result["steps"] = json!(done);
            return result.to_string();
        }
        done.push(json!({ "step": index + 1, "action": step["action"], "note": note }));
    }
    json!({ "ok": true }).to_string()
}

/// Gives the browser to the user until they say they are done (or the time runs out), then reports
/// the page as they left it. The browser is not locked meanwhile: the panel drives it.
async fn run_handoff(workspace: &str, args: &Value) -> String {
    let message = args
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("The agent needs you to continue in the browser.");
    let session_key = args
        .get("__session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("default");
    let timeout_ms = args
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(600_000)
        .clamp(10_000, 1_800_000);
    // Show the page first, so the person sees what they are being asked about.
    let mut look = json!({ "action": "snapshot", "__session_id": session_key });
    if let Some(tab) = args.get("tab") {
        look["tab"] = tab.clone();
    }
    let before: Value = serde_json::from_str(&Box::pin(run_browser_action(workspace, &look)).await)
        .unwrap_or(Value::Null);
    if before["ok"] != true {
        return before.to_string();
    }
    let url = before["url"].as_str().unwrap_or("").to_string();
    let ended = match handoff::wait_for_person(
        session_key,
        message,
        &url,
        Duration::from_millis(timeout_ms),
    )
    .await
    {
        Ok(ended) => ended,
        Err(err) => return json!({ "ok": false, "error": err }).to_string(),
    };
    let mut after: Value =
        serde_json::from_str(&Box::pin(run_browser_action(workspace, &look)).await)
            .unwrap_or(Value::Null);
    after["handoff"] = match ended {
        handoff::Ended::Resumed => {
            after["action_note"] = json!("The user finished and handed the browser back. Everything you knew about the page may have changed: read the snapshot.");
            json!("resumed")
        }
        handoff::Ended::TimedOut(waited) => {
            after["action_note"] = json!(format!(
                "The user did not finish within {} s. You can handoff again or continue without them.",
                waited.as_secs()
            ));
            json!("timed_out")
        }
    };
    after.to_string()
}

pub async fn run_browser_action(workspace: &str, args: &Value) -> String {
    match call_viewport(args) {
        Some(size) => {
            CALL_VIEWPORT
                .scope(size, Box::pin(run_sized_browser_action(workspace, args)))
                .await
        }
        None => run_sized_browser_action(workspace, args).await,
    }
}

async fn run_sized_browser_action(workspace: &str, args: &Value) -> String {
    if let Some(steps) = args.get("steps").and_then(Value::as_array) {
        return run_browser_batch(workspace, args, steps).await;
    }
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("snapshot");

    if action == "handoff" {
        return run_handoff(workspace, args).await;
    }

    if action == "close" {
        shutdown_browser().await;
        return json!({ "ok": true, "closed": true }).to_string();
    }

    // Always run headless so the browser stays embedded inside Loors's Live Browser panel
    // instead of popping open external Edge/Chrome windows on the desktop.
    let want_headless = true;
    let selector = args.get("selector").and_then(|v| v.as_str()).unwrap_or("");
    let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("");
    let script = args.get("script").and_then(|v| v.as_str()).unwrap_or("");
    let direction = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("down");
    let screenshot_rel = args
        .get("screenshotPath")
        .and_then(Value::as_str)
        .unwrap_or(".loors/screenshot.png");
    let screenshot_path = match super::resolve_safe_path(workspace, screenshot_rel) {
        Ok(path) => path,
        Err(err) => return json!({ "ok": false, "error": err }).to_string(),
    };
    let req_url = args
        .get("url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let state_path = match super::resolve_safe_path(workspace, ".loors/browser_state.json") {
        Ok(path) => path,
        Err(err) => return json!({ "ok": false, "error": err }).to_string(),
    };

    let mut guard = session_mutex().lock().await;

    let needs_restart = match guard.as_mut() {
        None => true,
        Some(b) => !b.is_alive().await || b.headless != want_headless,
    };

    let restored_url = if needs_restart && req_url.is_none() {
        fs::read_to_string(&state_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|state| state.get("lastUrl")?.as_str().map(str::to_owned))
    } else {
        None
    };
    let req_url = req_url.or(restored_url.as_deref());
    // A file of the workspace opens directly, so the agent can check a page it built; every
    // other address still goes through the public-web navigation rules.
    let resolved_url = match req_url {
        Some(raw) => match workspace_file_url(workspace, raw) {
            Some(Ok(url)) => Some(url),
            Some(Err(error)) => return json!({ "ok": false, "error": error }).to_string(),
            None => {
                if let Err(error) = validate_agent_navigation(raw).await {
                    return json!({ "ok": false, "error": error }).to_string();
                }
                Some(raw.to_owned())
            }
        },
        None => None,
    };
    let req_url = resolved_url.as_deref();

    if needs_restart {
        if let Some(mut old) = guard.take() {
            old.terminate().await;
            if !old.persistent_profile {
                let _ = fs::remove_dir_all(&old.profile_dir);
            }
        }

        if req_url.is_none() {
            return json!({
                "ok": false,
                "error": "Provide 'url' on the first browser_action call (for example action='goto', url='https://...')."
            })
            .to_string();
        }

        let (pref_w, pref_h, pref_dpr) = get_preferred_viewport();
        let mut browser = match start_persistent_browser(pref_w, pref_h).await {
            Ok(b) => b,
            Err(err) => return json!({ "ok": false, "error": err }).to_string(),
        };
        browser.device_scale_factor = pref_dpr;

        *guard = Some(browser);
    }

    let session = guard
        .as_mut()
        .expect("browser session was initialised above");
    let agent_session_key = args
        .get("__session_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("default");
    if let Err(err) = ensure_session_tab(session, agent_session_key, true).await {
        return json!({ "ok": false, "error": err }).to_string();
    }
    ensure_watcher(session).await;

    // Tab management never touches the page itself; `new_tab` with a url and `switch_tab` go on to
    // navigate or to show the page they landed on.
    let mut action = action;
    let tab_name = args
        .get("tab")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty());
    match action {
        "tabs" => {
            adopt_pending_popups(session, agent_session_key).await;
            let tabs = agent_tabs(session, agent_session_key).await;
            return json!({ "ok": true, "tabs_status": tab_summary(&tabs), "tabs": tabs })
                .to_string();
        }
        "new_tab" => {
            if let Err(err) = agent_new_tab(session, agent_session_key).await {
                return json!({ "ok": false, "error": err }).to_string();
            }
            if req_url.is_some() {
                action = "goto";
            } else {
                let tabs = agent_tabs(session, agent_session_key).await;
                return json!({ "ok": true, "action_note": "Opened a blank tab and switched to it.", "tabs_status": tab_summary(&tabs), "tabs": tabs }).to_string();
            }
        }
        "switch_tab" => {
            let Some(name) = tab_name else {
                return json!({ "ok": false, "error": "switch_tab needs 'tab' (for example \"t2\"); action \"tabs\" lists them." }).to_string();
            };
            if let Err(err) = agent_switch_tab(session, agent_session_key, name).await {
                return json!({ "ok": false, "error": err }).to_string();
            }
            action = "snapshot";
        }
        "close_tab" => {
            return match agent_close_tab(session, agent_session_key, tab_name).await {
                Ok(label) => {
                    let tabs = agent_tabs(session, agent_session_key).await;
                    json!({ "ok": true, "action_note": format!("Closed tab {label}."), "tabs_status": tab_summary(&tabs), "tabs": tabs }).to_string()
                }
                Err(err) => json!({ "ok": false, "error": err }).to_string(),
            };
        }
        _ => {}
    }

    let coordinate = |name: &str| args.get(name).and_then(Value::as_f64);
    let mut files = Vec::new();
    for item in args
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(rel) = item.as_str() else { continue };
        match super::resolve_safe_path(workspace, rel) {
            Ok(path) if path.is_file() => files.push(path),
            Ok(_) => return json!({ "ok": false, "error": format!("File not found in the workspace: {rel}") }).to_string(),
            Err(err) => return json!({ "ok": false, "error": err }).to_string(),
        }
    }
    let extras = drive::ActionExtras {
        until_url: args
            .get("until_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        timeout_ms: args.get("timeout").and_then(Value::as_u64).unwrap_or(0),
        state: args
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("visible")
            .to_string(),
        to: args
            .get("to")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        files,
        point: coordinate("x").zip(coordinate("y")),
        submit: args.get("submit").and_then(Value::as_bool).unwrap_or(false),
        amount: coordinate("amount"),
    };
    let request = drive::DriveRequest {
        session_key: agent_session_key,
        action,
        url: req_url,
        selector,
        text,
        key,
        script,
        direction,
        extras,
        args,
        screenshot_path: &screenshot_path,
        state_path: &state_path,
    };
    let res = drive_cdp_action(session, &request).await;

    match res {
        Ok(val) => val.to_string(),
        Err(err) => json!({ "ok": false, "error": err }).to_string(),
    }
}

async fn wait_for_page_target_checked(
    port: u16,
    mut child: Option<&mut Child>,
) -> Result<(String, String), String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_millis(600))
        .build()
        .map_err(|e| format!("CDP client initialization failed: {e}"))?;
    let list_url = format!("http://127.0.0.1:{port}/json/list");

    for _ in 0..35 {
        if let Some(c) = child.as_deref_mut() {
            // A clean exit is a launcher handing off to a detached browser: keep polling the port.
            if let Ok(Some(status)) = c.try_wait().map(|s| s.filter(|st| !st.success())) {
                return Err(format!(
                    "Browser process exited early ({status}) before opening CDP port {port}."
                ));
            }
        }
        if let Ok(resp) = client.get(&list_url).send().await {
            if !resp.status().is_success() {
                continue;
            }
            if let Ok(raw) = super::web::bounded_web_text(resp).await {
                let Ok(pages) = serde_json::from_str::<Vec<Value>>(&raw) else {
                    continue;
                };
                if let Some(found) = pages.iter().find_map(|p| {
                    if p.get("type").and_then(|v| v.as_str()) == Some("page") {
                        let id = p.get("id").and_then(|v| v.as_str())?.to_string();
                        let ws = p
                            .get("webSocketDebuggerUrl")
                            .and_then(|v| v.as_str())?
                            .to_string();
                        validate_cdp_endpoint(&ws, port).ok()?;
                        Some((id, ws))
                    } else {
                        None
                    }
                }) {
                    return Ok(found);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err("Timeout connecting to local browser CDP port.".to_string())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v2;

#[cfg(test)]
mod cdp_endpoint_security_tests {
    use super::*;
    #[test]
    fn restricts_debugger_to_expected_local_port() {
        assert!(validate_cdp_endpoint("ws://127.0.0.1:9222/devtools/page/abc", 9222).is_ok());
        for url in [
            "ws://example.com:9222/devtools/page/abc",
            "ws://127.0.0.1:9223/devtools/page/abc",
            "ws://127.0.0.1:9222/other",
        ] {
            assert!(validate_cdp_endpoint(url, 9222).is_err());
        }
    }
}

/// The `file://` URL of a workspace file named by `raw`, either as a relative path
/// (`index.html`, `dist/app.html`) or as a `file://` URL. `None` when `raw` is not a local
/// file reference; an error when it points outside the workspace.
pub(crate) fn workspace_file_url(workspace: &str, raw: &str) -> Option<Result<String, String>> {
    let raw = raw.trim();
    let outside =
        || Err("Only files inside the workspace can be opened in the browser.".to_string());
    if raw.starts_with("file://") {
        let Ok(url) = reqwest::Url::parse(raw) else {
            return Some(outside());
        };
        let Ok(path) = url.to_file_path() else {
            return Some(outside());
        };
        let root = match super::status::workspace_root(workspace)
            .and_then(|root| root.canonicalize().map_err(|err| err.to_string()))
        {
            Ok(root) => root,
            Err(error) => return Some(Err(error)),
        };
        return Some(match path.canonicalize() {
            Ok(path) if path.starts_with(&root) && path.is_file() => {
                reqwest::Url::from_file_path(&path)
                    .map(|url| url.to_string())
                    .map_err(|_| "Invalid file path".to_string())
            }
            _ => outside(),
        });
    }
    if raw.contains("://") || raw.starts_with("about:") || raw.contains(' ') {
        return None;
    }
    let path = super::resolve_safe_path(workspace, raw).ok()?;
    if !path.is_file() {
        return None;
    }
    Some(
        reqwest::Url::from_file_path(&path)
            .map(|url| url.to_string())
            .map_err(|_| "Invalid file path".to_string()),
    )
}

#[cfg(test)]
mod workspace_file_url_tests {
    use super::workspace_file_url;

    #[test]
    fn opens_workspace_files_and_nothing_outside() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("index.html"), "<p>ok</p>").unwrap();
        std::fs::write(root.path().join("secret.html"), "no").unwrap();
        let ws = workspace.to_str().unwrap();

        let relative = workspace_file_url(ws, "index.html").unwrap().unwrap();
        assert!(relative.starts_with("file://") && relative.ends_with("/project/index.html"));
        let absolute = workspace_file_url(ws, &relative).unwrap().unwrap();
        assert_eq!(absolute, relative);

        let outside = format!("file://{}", root.path().join("secret.html").display());
        assert!(workspace_file_url(ws, &outside).unwrap().is_err());
        assert!(workspace_file_url(ws, "file:///etc/passwd")
            .unwrap()
            .is_err());
        assert!(workspace_file_url(ws, "../secret.html").is_none());
        assert!(workspace_file_url(ws, "missing.html").is_none());
        assert!(workspace_file_url(ws, "https://example.com").is_none());
    }
}
