//! Rows of a workbook in OneDrive or SharePoint, through Microsoft Graph: the file is
//! downloaded, edited like a local one and uploaded only over the version that was read.

use super::{edit_file, is_xlsx, report, MAX_FILE_BYTES};
use crate::tools::graph_files::{Graph, Upload};
use serde_json::{Map, Value};

const ATTEMPTS: u32 = 3;

/// The workbook a link leads to, if it is an `.xlsx` of a size the editor takes.
async fn workbook(
    graph: &Graph<'_>,
    link: &str,
) -> Result<crate::tools::graph_files::Item, String> {
    let item = graph.item(link).await?;
    if item.folder || !is_xlsx(&item.name) {
        return Err(format!(
            "Rows can only be added to an .xlsx file, not {}",
            item.name
        ));
    }
    Ok(item)
}

pub(super) async fn write_rows(
    base: &str,
    account: &str,
    link: &str,
    sheet: &str,
    key: &str,
    items: Vec<Map<String, Value>>,
) -> Result<String, String> {
    if items.is_empty() {
        return Ok("No rows to write".into());
    }
    let graph = Graph::new(base, account)?;
    for _ in 0..ATTEMPTS {
        let item = workbook(&graph, link).await?;
        let bytes = graph.download(&item, MAX_FILE_BYTES).await?;
        let (sheet, key, items) = (sheet.to_string(), key.to_string(), items.clone());
        let (bytes, added, updated) = tokio::task::spawn_blocking(move || {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let file = dir.path().join("workbook.xlsx");
            std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
            let (added, updated) = edit_file(&file, sheet.trim(), key.trim(), &items)?;
            let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
            Ok::<_, String>((bytes, added, updated))
        })
        .await
        .map_err(|e| e.to_string())??;
        if let Upload::Done(_) = graph.replace(&item, bytes).await? {
            return Ok(report(added, updated, &item.name));
        }
    }
    Err("The workbook kept changing while the rows were written: run again".into())
}

#[cfg(test)]
mod tests;
