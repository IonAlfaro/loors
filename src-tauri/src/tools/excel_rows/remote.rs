//! Rows of a workbook in OneDrive or SharePoint, through Microsoft Graph: the file is
//! downloaded, edited like a local one and uploaded only over the version that was read.

use super::{edit_file, is_xlsx, report, MAX_FILE_BYTES};
use base64::Engine as _;
use reqwest::{header, Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde_json::{json, Map, Value};
use std::time::Duration;

pub(super) const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const ATTEMPTS: u32 = 3;

struct Graph<'a> {
    base: &'a str,
    account: &'a str,
    client: Client,
}

struct Item {
    /// `…/drives/{drive}/items/{item}`
    url: String,
    name: String,
    etag: String,
}

impl Graph<'_> {
    async fn request(&self, method: Method, url: &str) -> Result<RequestBuilder, String> {
        let parsed = Url::parse(url).map_err(|e| e.to_string())?;
        let token = crate::connections::authorization_for(self.account, &parsed)
            .await?
            .ok_or_else(|| {
                format!(
                    "Account '{}' is not a Microsoft 365 account for files (it may not call {})",
                    self.account,
                    parsed.host_str().unwrap_or_default()
                )
            })?;
        Ok(self
            .client
            .request(method, parsed)
            .header(header::AUTHORIZATION, token))
    }

    async fn item(&self, link: &str) -> Result<Item, String> {
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(link);
        let url = format!("{}/shares/u!{encoded}/driveItem", self.base);
        let response = self
            .request(Method::GET, &url)
            .await?
            .header("Prefer", "redeemSharingLinkIfNecessary")
            .send()
            .await
            .map_err(unreachable)?;
        let body: Value = check(response)
            .await?
            .json()
            .await
            .map_err(|e| format!("Unexpected answer from Microsoft: {e}"))?;
        let text = |pointer: &str| {
            body.pointer(pointer)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("The link does not lead to a file")
        };
        let name = text("/name")?.to_string();
        if !is_xlsx(&name) {
            return Err(format!(
                "Rows can only be added to an .xlsx file, not {name}"
            ));
        }
        if body["size"].as_u64().unwrap_or(0) > MAX_FILE_BYTES {
            return Err("The workbook is larger than 20 MiB".into());
        }
        Ok(Item {
            url: format!(
                "{}/drives/{}/items/{}",
                self.base,
                text("/parentReference/driveId")?,
                text("/id")?
            ),
            etag: text("/eTag")?.to_string(),
            name,
        })
    }

    async fn download(&self, item: &Item) -> Result<Vec<u8>, String> {
        let url = format!("{}/content", item.url);
        let mut response = self
            .request(Method::GET, &url)
            .await?
            .send()
            .await
            .map_err(unreachable)?;
        // Graph points at a short-lived address that takes no token.
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("Microsoft did not say where the file is")?;
            response = self.client.get(next).send().await.map_err(unreachable)?;
        }
        let mut response = check(response).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > MAX_FILE_BYTES {
                return Err("The workbook is larger than 20 MiB".into());
            }
        }
        Ok(bytes)
    }

    /// `false` when the file is no longer the version that was read.
    async fn upload(&self, item: &Item, bytes: Vec<u8>) -> Result<bool, String> {
        let url = format!("{}/createUploadSession", item.url);
        let response = self
            .request(Method::POST, &url)
            .await?
            .header(header::IF_MATCH, &item.etag)
            .json(&json!({ "item": { "@microsoft.graph.conflictBehavior": "replace" } }))
            .send()
            .await
            .map_err(unreachable)?;
        if response.status() == StatusCode::PRECONDITION_FAILED {
            return Ok(false);
        }
        let session: Value = check(response)
            .await?
            .json()
            .await
            .map_err(|e| format!("Unexpected answer from Microsoft: {e}"))?;
        let target = session["uploadUrl"]
            .as_str()
            .ok_or("Microsoft did not open the upload")?;
        // The upload address carries its own permission; a token there is refused.
        let length = bytes.len();
        let response = self
            .client
            .put(target)
            .header(
                header::CONTENT_RANGE,
                format!("bytes 0-{}/{length}", length.saturating_sub(1)),
            )
            .body(bytes)
            .send()
            .await
            .map_err(unreachable)?;
        if matches!(
            response.status(),
            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT
        ) {
            return Ok(false);
        }
        check(response).await?;
        Ok(true)
    }
}

// Without the address: download and upload ones work on their own.
fn unreachable(error: reqwest::Error) -> String {
    format!("Cannot reach Microsoft 365: {}", error.without_url())
}

async fn check(response: Response) -> Result<Response, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let why = match status.as_u16() {
        401 => "the account needs to be authorized again",
        403 => "the account may not open or change this file",
        404 => "the file was not found; copy its link again",
        423 => "the workbook is open or locked: close it and run again",
        _ => body["error"]["message"]
            .as_str()
            .unwrap_or("request failed"),
    };
    Err(format!("Microsoft 365 ({}): {why}", status.as_u16()))
}

pub(super) async fn write_rows(
    base: &str,
    account: &str,
    link: &str,
    sheet: &str,
    key: &str,
    items: Vec<Map<String, Value>>,
) -> Result<String, String> {
    let link = link.trim();
    if !link.starts_with("https://") {
        return Err("With an account, the workbook is the https link to it".into());
    }
    if items.is_empty() {
        return Ok("No rows to write".into());
    }
    let graph = Graph {
        base,
        account,
        client: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .user_agent("loors-studio/0.1")
            .build()
            .map_err(|e| e.to_string())?,
    };
    for _ in 0..ATTEMPTS {
        let item = graph.item(link).await?;
        let bytes = graph.download(&item).await?;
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
        if graph.upload(&item, bytes).await? {
            return Ok(report(added, updated, &item.name));
        }
    }
    Err("The workbook kept changing while the rows were written: run again".into())
}

#[cfg(test)]
mod tests;
