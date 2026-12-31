//! The tabs of a conversation: opening, finding, limiting and describing them.

use super::cdp::PersistentBrowser;
use super::events::BrowserTabInfo;
use super::watcher::{PopupInfo, Watcher};
use super::{http_client, request_new_tab};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub(super) async fn list_cdp_tabs(port: u16, active_id: &str) -> Vec<BrowserTabInfo> {
    let client = http_client();
    let list_url = format!("http://127.0.0.1:{port}/json/list");
    let Ok(resp) = client.get(&list_url).send().await else {
        return Vec::new();
    };
    let Ok(pages) = resp.json::<Vec<Value>>().await else {
        return Vec::new();
    };
    pages
        .into_iter()
        .filter(|p| p.get("type").and_then(|v| v.as_str()) == Some("page"))
        .filter_map(|p| {
            let id = p.get("id")?.as_str()?.to_string();
            let url = p
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("about:blank")
                .to_string();
            let raw_title = p.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let title = if raw_title.is_empty() || raw_title == "about:blank" {
                if url == "about:blank" {
                    "New Tab".to_string()
                } else {
                    url.clone()
                }
            } else {
                raw_title.to_string()
            };
            Some(BrowserTabInfo {
                active: id == active_id,
                id,
                title,
                url,
            })
        })
        .collect()
}

pub(super) async fn list_cdp_tabs_for_session(
    session: &mut PersistentBrowser,
    session_key: &str,
) -> Vec<BrowserTabInfo> {
    let all = list_cdp_tabs(session.port, &session.active_target_id).await;
    let live_ids: HashSet<String> = all.iter().map(|t| t.id.clone()).collect();
    if let Some(owned) = session.session_tabs.get_mut(session_key) {
        owned.retain(|id| live_ids.contains(id));
    }
    let allowed: HashSet<String> = session
        .session_tabs
        .get(session_key)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let active_for_sess = session
        .session_active_tab
        .get(session_key)
        .cloned()
        .unwrap_or_else(|| session.active_target_id.clone());
    all.into_iter()
        .filter(|t| allowed.contains(&t.id))
        .map(|mut t| {
            t.active = t.id == active_for_sess;
            t
        })
        .collect()
}

pub(super) async fn ensure_session_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    create_if_missing: bool,
) -> Result<bool, String> {
    let client = http_client();
    let list_url = format!("http://127.0.0.1:{}/json/list", session.port);
    let pages: Vec<Value> = match client.get(&list_url).send().await {
        Ok(resp) => resp.json::<Vec<Value>>().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };

    let page_map: HashMap<String, (String, String)> = pages
        .into_iter()
        .filter(|p| p.get("type").and_then(|v| v.as_str()) == Some("page"))
        .filter_map(|p| {
            let id = p.get("id")?.as_str()?.to_string();
            let ws = p.get("webSocketDebuggerUrl")?.as_str()?.to_string();
            let url = p
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("about:blank")
                .to_string();
            Some((id, (ws, url)))
        })
        .collect();

    // Prune closed tabs for this session
    if let Some(owned) = session.session_tabs.get_mut(session_key) {
        owned.retain(|id| page_map.contains_key(id));
    }

    // If this session already owns at least one live tab, activate its preferred tab
    if let Some(owned) = session.session_tabs.get(session_key) {
        if !owned.is_empty() {
            let preferred = session
                .session_active_tab
                .get(session_key)
                .filter(|id| owned.contains(id))
                .cloned()
                .unwrap_or_else(|| owned[0].clone());
            if let Some((ws, url)) = page_map.get(&preferred) {
                session.active_target_id = preferred.clone();
                session.ws_url = ws.clone();
                session.current_url = url.clone();
                session
                    .session_active_tab
                    .insert(session_key.to_string(), preferred);
                return Ok(true);
            }
        }
    }

    if !create_if_missing {
        return Ok(false);
    }

    // Claim an unclaimed bootstrap about:blank tab if available; otherwise open a fresh CDP tab
    let all_claimed: HashSet<String> = session
        .session_tabs
        .values()
        .flat_map(|v| v.iter().cloned())
        .collect();

    if let Some((free_id, (free_ws, free_url))) = page_map
        .iter()
        .find(|(id, (_, url))| !all_claimed.contains(*id) && url == "about:blank")
    {
        session
            .session_tabs
            .entry(session_key.to_string())
            .or_default()
            .push(free_id.clone());
        session
            .session_active_tab
            .insert(session_key.to_string(), free_id.clone());
        session.active_target_id = free_id.clone();
        session.ws_url = free_ws.clone();
        session.current_url = free_url.clone();
        return Ok(true);
    }

    let resp = request_new_tab(session.port, "about:blank")
        .await
        .map_err(|e| format!("Failed to create conversation tab: {e}"))?;
    let tab_val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid new-tab response: {e}"))?;
    let id = tab_val
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing target id for new tab".to_string())?
        .to_string();
    let ws = tab_val
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing ws url for new tab".to_string())?
        .to_string();

    session
        .session_tabs
        .entry(session_key.to_string())
        .or_default()
        .push(id.clone());
    session
        .session_active_tab
        .insert(session_key.to_string(), id.clone());
    session.active_target_id = id;
    session.ws_url = ws;
    session.current_url = "about:blank".to_string();
    session.last_page_url.clear();
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(true)
}

/// Pure-Rust embedded browser driver using Chrome DevTools Protocol (CDP).
/// Zero Node.js or Playwright dependencies: compiles directly into loors.exe
/// and keeps a persistent Edge/Chrome session alive across steps with live mouse cursor overlay.
// Test-only escape hatch so end-to-end tests can drive a loopback fixture.
// It does not exist in non-test builds.
#[cfg(test)]
pub(super) static ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

tokio::task_local! {
    static LOCAL_PAGES: bool;
}

/// Runs `work` with the browser allowed, or not, to open pages served by this computer. Whoever
/// calls the tool decides it; nothing in the arguments the model writes can turn it on.
pub(crate) async fn with_local_pages<F: std::future::Future>(allowed: bool, work: F) -> F::Output {
    LOCAL_PAGES.scope(allowed, work).await
}

/// Only this computer: never another machine of the local network.
fn is_this_computer(host: &str) -> bool {
    let host = host.trim_matches(&['[', ']'][..]).trim_end_matches('.');
    host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub(super) async fn validate_agent_navigation(raw: &str) -> Result<(), String> {
    if raw == "about:blank" {
        return Ok(());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid browser URL")?;
    #[cfg(test)]
    if ALLOW_LOOPBACK_NAVIGATION_FOR_TESTS.load(std::sync::atomic::Ordering::SeqCst)
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
    {
        return Ok(());
    }
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Agent navigation requires HTTP(S) without embedded credentials".into());
    }
    let host = url.host_str().ok_or("Missing browser host")?;
    if is_this_computer(host) {
        let never = std::env::var("LOORS_HTTP_BLOCK_PRIVATE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        if !never && LOCAL_PAGES.try_with(|allowed| *allowed).unwrap_or(false) {
            return Ok(());
        }
        return Err("Pages served by this computer (localhost) are blocked for this agent. In a workflow, the Agent step can allow them; a file of the workspace opens by its path".into());
    }
    let port = url.port_or_known_default().ok_or("Missing browser port")?;
    if !matches!(port, 80 | 443) {
        return Err("Agent navigation requires port 80 or 443".into());
    }
    let host = host.trim_matches(&['[', ']'][..]);
    let addresses = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| "Browser DNS timeout")?
    .map_err(|_| "Browser DNS resolution failed")?
    .collect::<Vec<_>>();
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|a| !super::super::web::public_web_ip(a.ip()))
    {
        return Err("Agent navigation to non-public destinations is blocked".into());
    }
    Ok(())
}

/// Starts, or restarts, the observer of this browser. Without it the agent still works, but dialogs,
/// popups, downloads and page errors go unseen.
pub(super) async fn ensure_watcher(session: &mut PersistentBrowser) {
    let alive = session
        .watcher
        .as_ref()
        .map(Watcher::is_alive)
        .unwrap_or(false);
    if alive {
        return;
    }
    session.watcher = Watcher::start(session.port).await.ok();
}

/// The short name the agent uses for a tab; assigned the first time the tab is mentioned.
pub(super) fn tab_label(session: &mut PersistentBrowser, target_id: &str) -> String {
    let next = session.next_tab_label;
    let number = *session
        .tab_labels
        .entry(target_id.to_string())
        .or_insert(next);
    if number == next {
        session.next_tab_label += 1;
    }
    format!("t{number}")
}

/// The tabs of this conversation as the agent sees them.
pub(super) async fn agent_tabs(session: &mut PersistentBrowser, session_key: &str) -> Vec<Value> {
    let tabs = list_cdp_tabs_for_session(session, session_key).await;
    tabs.into_iter()
        .map(|t| {
            let label = tab_label(session, &t.id);
            json!({ "tab": label, "title": t.title, "url": t.url, "active": t.active })
        })
        .collect()
}

/// Most tabs one conversation may keep open; more than this slows the browser and loses the thread.
pub(super) const MAX_TABS: usize = 8;

/// One line about the tabs: how many, which one is active, and when it is time to close some.
pub(super) fn tab_summary(tabs: &[Value]) -> String {
    let active = tabs
        .iter()
        .find(|t| t["active"] == true)
        .map(|t| {
            format!(
                " Active: {} ({}).",
                t["tab"].as_str().unwrap_or("?"),
                t["url"].as_str().unwrap_or("")
            )
        })
        .unwrap_or_default();
    let advice = if tabs.len() >= MAX_TABS {
        format!(
            " Limit is {MAX_TABS}: close tabs you are done with (close_tab) before opening more."
        )
    } else if tabs.len() > 3 {
        " Close tabs you are done with (close_tab).".to_string()
    } else {
        String::new()
    };
    format!("{} tabs open.{active}{advice}", tabs.len())
}

fn owned_tab_by_name(
    session: &mut PersistentBrowser,
    session_key: &str,
    name: &str,
) -> Option<String> {
    let owned = session
        .session_tabs
        .get(session_key)
        .cloned()
        .unwrap_or_default();
    let wanted = name.trim();
    owned.into_iter().find(|id| {
        id == wanted
            || id.starts_with(wanted) && wanted.len() >= 6
            || tab_label(session, id).eq_ignore_ascii_case(wanted)
    })
}

/// Opens a blank tab for this conversation and makes it the active one.
pub(super) async fn agent_new_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
) -> Result<(), String> {
    let open = session
        .session_tabs
        .get(session_key)
        .map(Vec::len)
        .unwrap_or(0);
    if open >= MAX_TABS {
        return Err(format!(
            "Tab limit reached ({MAX_TABS} open). Close tabs you no longer need with close_tab, or reuse one with switch_tab."
        ));
    }
    let resp = request_new_tab(session.port, "about:blank")
        .await
        .map_err(|e| format!("Failed to open a tab: {e}"))?;
    let tab: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid new-tab reply: {e}"))?;
    let id = tab
        .get("id")
        .and_then(Value::as_str)
        .ok_or("The new tab has no id")?
        .to_string();
    let ws = tab
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or("The new tab has no debugger address")?
        .to_string();
    session
        .session_tabs
        .entry(session_key.to_string())
        .or_default()
        .push(id.clone());
    session
        .session_active_tab
        .insert(session_key.to_string(), id.clone());
    tab_label(session, &id);
    session.active_target_id = id;
    session.ws_url = ws;
    session.current_url = "about:blank".to_string();
    session.last_page_url.clear();
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

/// Makes another tab of this conversation the one the agent works in.
pub(super) async fn agent_switch_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    name: &str,
) -> Result<(), String> {
    let id = owned_tab_by_name(session, session_key, name).ok_or_else(|| {
        format!("There is no tab '{name}'. Use action \"tabs\" to list the open ones.")
    })?;
    let client = http_client();
    let pages: Vec<Value> = client
        .get(format!("http://127.0.0.1:{}/json/list", session.port))
        .send()
        .await
        .map_err(|e| format!("Browser not reachable: {e}"))?
        .json()
        .await
        .unwrap_or_default();
    let page = pages
        .into_iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .ok_or_else(|| format!("Tab '{name}' was closed."))?;
    let ws = page
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or("That tab cannot be driven")?
        .to_string();
    session.active_target_id = id.clone();
    session
        .session_active_tab
        .insert(session_key.to_string(), id.clone());
    session.ws_url = ws;
    session.current_url = page
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("about:blank")
        .to_string();
    let _ = client
        .get(format!(
            "http://127.0.0.1:{}/json/activate/{id}",
            session.port
        ))
        .send()
        .await;
    Ok(())
}

/// Closes a tab of this conversation (the active one by default). The last tab cannot be closed.
pub(super) async fn agent_close_tab(
    session: &mut PersistentBrowser,
    session_key: &str,
    name: Option<&str>,
) -> Result<String, String> {
    let owned_count = session
        .session_tabs
        .get(session_key)
        .map(Vec::len)
        .unwrap_or(0);
    if owned_count <= 1 {
        return Err(
            "This is the only open tab. Use goto to open another page in it instead.".into(),
        );
    }
    let id = match name {
        Some(name) => owned_tab_by_name(session, session_key, name).ok_or_else(|| {
            format!("There is no tab '{name}'. Use action \"tabs\" to list the open ones.")
        })?,
        None => session
            .session_active_tab
            .get(session_key)
            .cloned()
            .ok_or("There is no active tab")?,
    };
    let label = tab_label(session, &id);
    let _ = http_client()
        .get(format!("http://127.0.0.1:{}/json/close/{id}", session.port))
        .send()
        .await;
    if let Some(owned) = session.session_tabs.get_mut(session_key) {
        owned.retain(|t| t != &id);
    }
    if session.session_active_tab.get(session_key) == Some(&id) {
        session.session_active_tab.remove(session_key);
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    let _ = ensure_session_tab(session, session_key, false).await;
    Ok(label)
}

/// Adds the tabs a page of this conversation opened to its tabs. Returns `(label, url)` for each one
/// kept, and the addresses of the ones closed because the conversation was at its tab limit.
pub(super) async fn adopt_popups(
    session: &mut PersistentBrowser,
    session_key: &str,
    popups: &[PopupInfo],
) -> (Vec<(String, String)>, Vec<String>) {
    if popups.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let live = list_cdp_tabs(session.port, &session.active_target_id).await;
    let mut adopted = Vec::new();
    let mut closed = Vec::new();
    for popup in popups {
        let owned = session
            .session_tabs
            .get(session_key)
            .cloned()
            .unwrap_or_default();
        if !owned.contains(&popup.opener_id) {
            continue;
        }
        let Some(tab) = live.iter().find(|t| t.id == popup.target_id) else {
            continue;
        };
        // Past the limit a popup is closed instead of kept: nobody asked for it and it would pile up.
        if !owned.contains(&popup.target_id) && owned.len() >= MAX_TABS {
            let _ = http_client()
                .get(format!(
                    "http://127.0.0.1:{}/json/close/{}",
                    session.port, popup.target_id
                ))
                .send()
                .await;
            closed.push(tab.url.clone());
            continue;
        }
        if !owned.contains(&popup.target_id) {
            session
                .session_tabs
                .entry(session_key.to_string())
                .or_default()
                .push(popup.target_id.clone());
        }
        adopted.push((tab_label(session, &popup.target_id), tab.url.clone()));
    }
    (adopted, closed)
}

/// Adopts every popup that the conversation's tabs opened and that no result has reported yet.
/// Adopting is idempotent, so this is safe to call whenever the tab list is about to be shown.
pub(super) async fn adopt_pending_popups(session: &mut PersistentBrowser, session_key: &str) {
    let Some(view) = session.watcher.as_ref().map(Watcher::view) else {
        return;
    };
    let owned = session
        .session_tabs
        .get(session_key)
        .cloned()
        .unwrap_or_default();
    let popups: Vec<PopupInfo> = owned
        .iter()
        .flat_map(|tab| view.popups_since(0, tab))
        .collect();
    adopt_popups(session, session_key, &popups).await;
}
