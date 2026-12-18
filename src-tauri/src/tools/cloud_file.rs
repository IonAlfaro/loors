//! The "Cloud File" step: a file of the workspace goes to OneDrive or SharePoint, or one from
//! there comes into the workspace.

use super::drive_files::{self, Drive, Item as DriveItem};
use super::graph_files::{check_name, Graph, Item, GRAPH};
use std::io::Write;

const MAX_BYTES: u64 = 50 * 1024 * 1024;

/// Returns what the next step needs: the path saved, or the link to the uploaded file.
/// The file or folder a link leads to, with the service that holds it.
enum Remote<'a> {
    Microsoft(Graph<'a>, Item),
    Google(Drive<'a>, DriveItem),
}

impl Remote<'_> {
    fn folder(&self) -> bool {
        match self {
            Remote::Microsoft(_, item) => item.folder,
            Remote::Google(_, item) => item.folder,
        }
    }

    async fn download(&self) -> Result<Vec<u8>, String> {
        match self {
            Remote::Microsoft(graph, item) => graph.download(item, MAX_BYTES).await,
            Remote::Google(drive, item) => drive.download(item, MAX_BYTES).await,
        }
    }

    async fn overwrite(&self, bytes: Vec<u8>) -> Result<String, String> {
        match self {
            Remote::Microsoft(graph, item) => graph.overwrite(item, bytes).await,
            Remote::Google(drive, item) => drive.overwrite(item, bytes).await,
        }
    }

    async fn put_in(&self, name: &str, bytes: Vec<u8>) -> Result<String, String> {
        match self {
            Remote::Microsoft(graph, item) => graph.put_in(item, name, bytes).await,
            Remote::Google(drive, item) => drive.put_in(item, name, bytes).await,
        }
    }
}

/// Returns what the next step needs: the path saved, or the link to the uploaded file.
pub(crate) async fn run(
    workspace: &str,
    account: &str,
    operation: &str,
    link: &str,
    local: &str,
    name: &str,
) -> Result<String, String> {
    let google = crate::connections::preset_of(account)? == "google";
    let base = if google { drive_files::API } else { GRAPH };
    run_at(base, workspace, account, operation, link, local, name).await
}

pub(super) async fn run_at(
    base: &str,
    workspace: &str,
    account: &str,
    operation: &str,
    link: &str,
    local: &str,
    name: &str,
) -> Result<String, String> {
    if local.trim().is_empty() {
        return Err("Say which file of the workspace this is about".into());
    }
    let file = super::resolve_safe_path(workspace, local.trim())?;
    let remote = if crate::connections::preset_of(account)? == "google" {
        let drive = Drive::new(base, account)?;
        let item = drive.item(link).await?;
        Remote::Google(drive, item)
    } else {
        let graph = Graph::new(base, account)?;
        let item = graph.item(link).await?;
        Remote::Microsoft(graph, item)
    };
    match operation {
        "download" => {
            let bytes = remote.download().await?;
            tokio::task::spawn_blocking(move || {
                let parent = file.parent().ok_or("Invalid destination")?;
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                let mut staged = tempfile::Builder::new()
                    .prefix(".loors-cloud-")
                    .tempfile_in(parent)
                    .map_err(|e| e.to_string())?;
                staged.write_all(&bytes).map_err(|e| e.to_string())?;
                staged
                    .persist(&file)
                    .map_err(|e| format!("Cannot save the file: {}", e.error))?;
                Ok::<_, String>(())
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(local.trim().to_string())
        }
        "upload" => {
            let source = file.clone();
            let bytes = tokio::task::spawn_blocking(move || {
                let meta = std::fs::metadata(&source)
                    .map_err(|e| format!("Cannot open the file to upload: {e}"))?;
                if !meta.is_file() || meta.len() > MAX_BYTES {
                    return Err("The file is not a file or is larger than 50 MiB".to_string());
                }
                std::fs::read(&source).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())??;
            if remote.folder() {
                let default = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let name = if name.trim().is_empty() {
                    default
                } else {
                    name
                };
                remote.put_in(check_name(name)?, bytes).await
            } else {
                // The link names a file: its content is replaced, keeping its name and place.
                remote.overwrite(bytes).await
            }
        }
        other => Err(format!(
            "Unknown operation '{other}': use download or upload"
        )),
    }
}

#[cfg(test)]
mod tests;
