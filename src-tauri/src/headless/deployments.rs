//! Published workflows: what a server keeps running, across restarts, with earlier versions to
//! go back to. `deployments.json` in the data directory holds them; each runs as the trigger
//! service `deploy-<id>`, so a server can have any number of the same trigger kind.

use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const KEPT_VERSIONS: usize = 20;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    version: u32,
    hash: String,
    graph: Value,
    published_by: String,
    published_at: u64,
    note: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Deployment {
    id: String,
    name: String,
    /// `active` or `paused`.
    state: String,
    active_version: u32,
    versions: Vec<Version>,
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn path() -> PathBuf {
    std::env::var_os("LOORS_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("loors")
        })
        .join("deployments.json")
}

fn load() -> Result<Vec<Deployment>, String> {
    match fs::read_to_string(path()) {
        Ok(raw) => {
            serde_json::from_str(&raw).map_err(|e| format!("deployments.json is not valid: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Cannot read deployments.json: {e}")),
    }
}

fn save(list: &[Deployment]) -> Result<(), String> {
    let path = path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

fn service_id(id: &str) -> String {
    format!("deploy-{id}")
}

fn slug(name: &str) -> String {
    let words: Vec<String> = name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let slug: String = words.join("-").chars().take(48).collect();
    if slug.is_empty() {
        "workflow".into()
    } else {
        slug
    }
}

/// What the workflow needs that this server does not have. Publishing stops if there is any.
async fn missing(graph: &WorkflowGraph) -> Vec<String> {
    let mut found = std::collections::BTreeSet::new();
    let connections = crate::connections::list_status().await.unwrap_or_default();
    for node in &graph.nodes {
        let title = &node.data.title;
        for (key, value) in &node.data.config {
            let Some(text) = value.as_str() else { continue };
            for reference in text.split("${").skip(1) {
                let Some((name, _)) = reference.split_once('}') else {
                    continue;
                };
                match name.strip_prefix("secret:") {
                    Some(secret) if crate::secrets::get(secret).is_none() => {
                        found.insert(format!("secret '{secret}'"));
                    }
                    None if std::env::var_os(name).is_none() => {
                        found.insert(format!("environment variable {name}"));
                    }
                    _ => {}
                }
            }
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if key == "connection" {
                match connections.iter().find(|c| c.connection.id == text) {
                    None => {
                        found.insert(format!("account '{text}'"));
                    }
                    Some(c) if c.status != "ready" => {
                        found.insert(format!("account '{text}' signed in"));
                    }
                    _ => {}
                }
            }
            let folder = key == "workspace" || (node.data.kind == "workspace" && key == "path");
            if folder && Path::new(text).is_absolute() && !Path::new(text).is_dir() {
                found.insert(format!("folder {text} (used by '{title}')"));
            }
            if key == "workflowPath" && !Path::new(text).is_file() {
                found.insert(format!("sub-workflow file {text} (used by '{title}')"));
            }
        }
    }
    found.into_iter().collect()
}

async fn start(state: &Arc<HeadlessState>, id: &str, graph: &Value) -> Result<(), String> {
    let graph: WorkflowGraph = serde_json::from_value(graph.clone())
        .map_err(|e| format!("Invalid workflow graph: {e}"))?;
    state
        .triggers
        .start_workflow_service(
            service_id(id),
            graph,
            RuntimeBackendKind::Auto,
            state.engine.clone(),
            make_headless_trigger_sink(state.clone()),
            crate::triggers::ServiceOverrides::default(),
        )
        .await
        .map(|_| ())
}

fn summary(d: &Deployment) -> Value {
    json!({
        "id": d.id,
        "name": d.name,
        "state": d.state,
        "activeVersion": d.active_version,
        "versions": d.versions.iter().rev().map(|v| json!({
            "version": v.version,
            "note": v.note,
            "publishedBy": v.published_by,
            "publishedAt": v.published_at,
        })).collect::<Vec<_>>(),
    })
}

pub(super) async fn list() -> Result<Value, String> {
    let _guard = LOCK.lock().await;
    Ok(Value::Array(load()?.iter().map(summary).collect()))
}

/// Publishes a new version and switches to it. If it cannot start, the previous one stays.
pub(super) async fn publish(state: &Arc<HeadlessState>, args: &Value) -> Result<Value, String> {
    let raw = args.get("graph").cloned().unwrap_or(Value::Null);
    let graph: WorkflowGraph =
        serde_json::from_value(raw.clone()).map_err(|e| format!("Invalid workflow graph: {e}"))?;
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let name = text("name").unwrap_or_else(|| graph.name.clone());
    let lacking = missing(&graph).await;
    if !lacking.is_empty() {
        return Err(format!("This server is missing: {}", lacking.join("; ")));
    }
    let id = slug(&name);
    let hash = hex::encode(Sha256::digest(raw.to_string().as_bytes()));

    let _guard = LOCK.lock().await;
    let mut list = load()?;
    let previous = list.iter().position(|d| d.id == id).map(|i| list.remove(i));
    let active = previous
        .as_ref()
        .and_then(|d| d.versions.iter().find(|v| v.version == d.active_version));
    if let Some(d) = previous.as_ref() {
        if d.state == "active" && active.is_some_and(|v| v.hash == hash) {
            return Ok(summary(d));
        }
    }
    let was_running = previous.as_ref().is_some_and(|d| d.state == "active");
    let restore = active.map(|v| v.graph.clone()).filter(|_| was_running);
    if let Err(error) = start(state, &id, &raw).await {
        if let Some(graph) = restore {
            let _ = start(state, &id, &graph).await;
        }
        return Err(format!("The workflow did not start: {error}"));
    }
    let mut versions = previous.map(|d| d.versions).unwrap_or_default();
    let number = versions.last().map_or(1, |v| v.version + 1);
    versions.push(Version {
        version: number,
        hash,
        graph: raw,
        published_by: text("__principal").unwrap_or_else(|| "local".into()),
        published_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        note: text("note").unwrap_or_default(),
    });
    let excess = versions.len().saturating_sub(KEPT_VERSIONS);
    versions.drain(..excess);
    let deployment = Deployment {
        id,
        name,
        state: "active".into(),
        active_version: number,
        versions,
    };
    let result = summary(&deployment);
    list.push(deployment);
    save(&list)?;
    Ok(result)
}

/// Starts the given version (the current one if none): resume and roll back.
pub(super) async fn activate(state: &Arc<HeadlessState>, args: &Value) -> Result<Value, String> {
    let id = get_str(args, &["id"]);
    let _guard = LOCK.lock().await;
    let mut list = load()?;
    let deployment = list
        .iter_mut()
        .find(|d| d.id == id)
        .ok_or("No such published workflow.")?;
    let number = args
        .get("version")
        .and_then(Value::as_u64)
        .map_or(deployment.active_version, |v| v as u32);
    let version = deployment
        .versions
        .iter()
        .find(|v| v.version == number)
        .ok_or("No such version.")?;
    start(state, &id, &version.graph).await?;
    deployment.active_version = number;
    deployment.state = "active".into();
    let result = summary(deployment);
    save(&list)?;
    Ok(result)
}

pub(super) async fn pause(state: &Arc<HeadlessState>, args: &Value) -> Result<Value, String> {
    let id = get_str(args, &["id"]);
    let _guard = LOCK.lock().await;
    let mut list = load()?;
    let deployment = list
        .iter_mut()
        .find(|d| d.id == id)
        .ok_or("No such published workflow.")?;
    state.triggers.stop_service(&service_id(&id));
    deployment.state = "paused".into();
    let result = summary(deployment);
    save(&list)?;
    Ok(result)
}

pub(super) async fn delete(state: &Arc<HeadlessState>, args: &Value) -> Result<Value, String> {
    let id = get_str(args, &["id"]);
    let _guard = LOCK.lock().await;
    let mut list = load()?;
    let before = list.len();
    list.retain(|d| d.id != id);
    if list.len() == before {
        return Err("No such published workflow.".into());
    }
    state.triggers.stop_service(&service_id(&id));
    save(&list)?;
    Ok(json!({ "id": id }))
}

/// Starts every active deployment again; `serve` calls this when it comes up.
pub(super) async fn restore(state: &Arc<HeadlessState>) {
    let _guard = LOCK.lock().await;
    let list = match load() {
        Ok(list) => list,
        Err(error) => {
            eprintln!("[deploy] {error}");
            return;
        }
    };
    for d in list.iter().filter(|d| d.state == "active") {
        let Some(version) = d.versions.iter().find(|v| v.version == d.active_version) else {
            continue;
        };
        match start(state, &d.id, &version.graph).await {
            Ok(()) => eprintln!("[deploy] '{}' v{} running", d.name, version.version),
            Err(error) => eprintln!("[deploy] '{}' did not start: {error}", d.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(prompt: &str, extra: &str) -> Value {
        json!({
            "name": "Daily report",
            "nodes": [
                {"id": "t", "data": {"kind": "trigger", "title": "Trigger",
                    "config": {"triggerType": "cron", "cronExpr": "0 3 * * *"}}},
                {"id": "in", "data": {"kind": "task_input", "title": "Input",
                    "config": {"prompt": prompt, "note": extra}}}
            ],
            "edges": [{"id": "e", "source": "t", "sourceHandle": "exec", "target": "in"}]
        })
    }

    #[tokio::test]
    async fn publish_restart_roll_back_and_delete() {
        let _env = crate::connections::tests::a_connection::ENV_LOCK
            .lock()
            .await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("LOORS_DATA_DIR", dir.path());
        let state = HeadlessState::new(Some("secret-token-123".to_string()), None);

        let missing = publish(&state, &json!({"graph": graph("a", "${secret:absent}")})).await;
        assert!(missing.unwrap_err().contains("secret 'absent'"));

        let v1 = publish(&state, &json!({"graph": graph("one", "")}))
            .await
            .unwrap();
        assert_eq!(v1["id"], "daily-report");
        let same = publish(&state, &json!({"graph": graph("one", "")}))
            .await
            .unwrap();
        assert_eq!(same["activeVersion"], 1);
        publish(&state, &json!({"graph": graph("two", "")}))
            .await
            .unwrap();

        // A restarted server knows nothing until it restores.
        state.triggers.stop_all();
        let restarted = HeadlessState::new(Some("secret-token-123".to_string()), None);
        restore(&restarted).await;
        let running = format!("{:?}", json!(restarted.triggers.status()));
        assert!(running.contains("deploy-daily-report"), "{running}");

        let back = activate(&restarted, &json!({"id": "daily-report", "version": 1}))
            .await
            .unwrap();
        assert_eq!(back["activeVersion"], 1);
        pause(&restarted, &json!({"id": "daily-report"}))
            .await
            .unwrap();
        delete(&restarted, &json!({"id": "daily-report"}))
            .await
            .unwrap();
        assert_eq!(list().await.unwrap(), json!([]));
        std::env::remove_var("LOORS_DATA_DIR");
    }
}
