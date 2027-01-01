//! Optional interface documents and the values workflows explicitly publish to them.

use super::queries::{db_err, open_ro, open_rw};
use super::{with_current, RunStore};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_DOCUMENT_BYTES: usize = 128 * 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const OUTPUTS_PER_PORT: i64 = 100;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MiniApp {
    pub id: String,
    pub name: String,
    pub workflow_name: String,
    pub workflow_path: String,
    pub design: Value,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct MiniAppOutput {
    seq: i64,
    port: String,
    value: Value,
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 80
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

impl RunStore {
    pub(crate) fn list_miniapps(&self) -> Result<Vec<MiniApp>, String> {
        let conn = open_ro(&self.path)?;
        let mut query = conn
            .prepare("SELECT document FROM miniapps ORDER BY rowid")
            .map_err(db_err)?;
        let rows = query
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        rows.map(|row| serde_json::from_str(&row.map_err(db_err)?).map_err(|e| e.to_string()))
            .collect()
    }

    pub(crate) fn save_miniapp(&self, app: MiniApp) -> Result<(), String> {
        if !valid_key(&app.id)
            || app.name.trim().is_empty()
            || app.name.chars().count() > 100
            || app.workflow_name.trim().is_empty()
            || app.workflow_path.trim().is_empty()
            || !app.design.is_object()
        {
            return Err("Invalid miniapp document.".into());
        }
        let document = serde_json::to_string(&app).map_err(|e| e.to_string())?;
        if document.len() > MAX_DOCUMENT_BYTES {
            return Err("The miniapp document is too large.".into());
        }
        let conn = open_rw(&self.path)?;
        conn.execute(
            "INSERT INTO miniapps (id, document) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET document = excluded.document",
            params![app.id, document],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub(crate) fn miniapp_outputs(
        &self,
        app_id: &str,
        after_seq: u64,
    ) -> Result<Vec<MiniAppOutput>, String> {
        if !valid_key(app_id) {
            return Err("Invalid miniapp id.".into());
        }
        let after_seq = i64::try_from(after_seq).map_err(|_| "Invalid miniapp output cursor.")?;
        let conn = open_ro(&self.path)?;
        let mut query = conn
            .prepare(
                "SELECT seq, port, value FROM miniapp_outputs
             WHERE app_id = ?1 AND seq > ?2 ORDER BY seq LIMIT 16",
            )
            .map_err(db_err)?;
        let rows = query
            .query_map(params![app_id, after_seq], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?))
            })
            .map_err(db_err)?;
        rows.map(|row| {
            let (seq, port, serialized) = row.map_err(db_err)?;
            let value = serde_json::from_str(&serialized).map_err(|e| e.to_string())?;
            Ok(MiniAppOutput { seq, port, value })
        })
        .collect()
    }
}

pub(crate) async fn publish_miniapp_output(
    app_id: String,
    port: String,
    run_id: String,
    node_id: String,
    step: u32,
    value: Value,
) -> Result<(), String> {
    if !valid_key(&app_id) || !valid_key(&port) {
        return Err("Invalid miniapp output address.".into());
    }
    let serialized = serde_json::to_string(&value).map_err(|e| e.to_string())?;
    if serialized.len() > MAX_OUTPUT_BYTES {
        return Err("The miniapp output is too large.".into());
    }
    let path = with_current(|store| store.path.clone())
        .ok_or("The miniapp output store is unavailable.")?;
    tokio::task::spawn_blocking(move || {
        let mut conn = open_rw(&path)?;
        let tx = conn.transaction().map_err(db_err)?;
        let document: Option<String> = tx
            .query_row(
                "SELECT document FROM miniapps WHERE id = ?1",
                [&app_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(document) = document else {
            return Ok(());
        };
        let app: MiniApp = serde_json::from_str(&document).map_err(|error| error.to_string())?;
        let connected = app
            .design
            .get("outputs")
            .and_then(Value::as_array)
            .is_some_and(|outputs| {
                outputs.iter().any(|output| {
                    output.get("id").and_then(Value::as_str) == Some(port.as_str())
                        && output.get("nodeId").and_then(Value::as_str) == Some(node_id.as_str())
                })
            });
        if !connected {
            return Ok(());
        }
        tx.execute(
            "INSERT INTO miniapp_outputs (app_id, port, run_id, node_id, step, value)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(app_id, port, run_id, node_id, step) DO NOTHING",
            params![app_id, port, run_id, node_id, step, serialized],
        )
        .map_err(db_err)?;
        tx.execute(
            "DELETE FROM miniapp_outputs WHERE app_id = ?1 AND port = ?2 AND seq IN (
                SELECT seq FROM miniapp_outputs WHERE app_id = ?1 AND port = ?2
                ORDER BY seq DESC LIMIT -1 OFFSET ?3
             )",
            params![app_id, port, OUTPUTS_PER_PORT],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::executor::{execute_graph, OpenGates};
    use crate::engine::types::RunOutcomeKind;
    use crate::hardware::RuntimeBackendKind;
    use crate::inference::llama_cpp::LlamaCppManager;
    use serde_json::json;
    use std::sync::{atomic::AtomicBool, Arc};

    #[tokio::test]
    async fn cron_workflow_publishes_json_without_an_open_interface() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RunStore::open(&dir.path().join("loors.db")).unwrap());
        store
            .save_miniapp(MiniApp {
                id: "app-1".into(),
                name: "Coordinates".into(),
                workflow_name: "coordinates".into(),
                workflow_path: "coordinates.loors.json".into(),
                design: json!({"outputs":[{"id":"places","nodeId":"out"}]}),
                hidden: false,
            })
            .unwrap();
        let coordinates = json!([{"name": "Bilbao", "latitude": 43.263, "longitude": -2.935}]);
        let graph = serde_json::from_value(json!({
            "name": "Coordinates",
            "nodes": [
                {"id":"cron","data":{"kind":"trigger","title":"Cron","config":{"triggerType":"cron","workspace":dir.path()}}},
                {"id":"out","data":{"kind":"output","title":"Output","config":{
                    "miniAppOutput":{"appId":"app-1","port":"places","format":"json","template":coordinates.to_string()}
                }}}
            ],
            "edges":[{"id":"edge","source":"cron","sourceHandle":"exec","target":"out"}]
        })).unwrap();
        let run = execute_graph(
            "cron-run".into(),
            graph,
            RuntimeBackendKind::Auto,
            LlamaCppManager::new(),
            OpenGates::default(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(matches!(
            crate::runstore::with_store(store.clone(), run).await,
            RunOutcomeKind::Completed
        ));
        let records = store.miniapp_outputs("app-1", 0).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].port, "places");
        assert_eq!(records[0].value, coordinates);
        assert!(store.miniapp_outputs("app-2", 0).unwrap().is_empty());

        crate::runstore::with_store(
            store.clone(),
            publish_miniapp_output(
                "app-1".into(),
                "places".into(),
                "cron-run".into(),
                "out".into(),
                2,
                json!(null),
            ),
        )
        .await
        .unwrap();
        assert_eq!(store.miniapp_outputs("app-1", 0).unwrap().len(), 1);
        assert!(store
            .miniapp_outputs("app-1", records[0].seq as u64)
            .unwrap()
            .is_empty());
    }
}
