//! Files in Google Drive, through its REST API, for the "Cloud File" step. A file or folder is
//! named by the link a person copies from the share button, or by its id.

use super::graph_files::{encode, TRANSFER_TIMEOUT};
use reqwest::{header, Client, Method, RequestBuilder, Response, Url};
use serde_json::{json, Value};
use std::time::Duration;

pub(crate) const API: &str = "https://www.googleapis.com";
const FIELDS: &str = "id,name,mimeType,size,webViewLink";
const FOLDER: &str = "application/vnd.google-apps.folder";
const SHEET: &str = "application/vnd.google-apps.spreadsheet";
const DOC: &str = "application/vnd.google-apps.document";
const SLIDES: &str = "application/vnd.google-apps.presentation";

pub(crate) struct Drive<'a> {
    base: &'a str,
    account: &'a str,
    client: Client,
}

pub(crate) struct Item {
    id: String,
    pub(crate) name: String,
    mime: String,
    pub(crate) size: u64,
    pub(crate) folder: bool,
}

/// The id inside a Drive, Docs or Sheets link, or the id itself.
pub(crate) fn file_id(link: &str) -> Result<String, String> {
    let link = link.trim();
    let valid = |id: &str| {
        id.len() >= 10
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if valid(link) {
        return Ok(link.to_string());
    }
    let url = Url::parse(link).map_err(|_| "That is not a link to a Google Drive file")?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" || !matches!(host, "drive.google.com" | "docs.google.com") {
        return Err("That is not a link to a Google Drive file".into());
    }
    let parts: Vec<&str> = url.path_segments().map(|p| p.collect()).unwrap_or_default();
    let from_path = parts
        .iter()
        .position(|p| matches!(*p, "d" | "folders"))
        .and_then(|at| parts.get(at + 1));
    let from_query = url
        .query_pairs()
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.into_owned());
    from_path
        .map(|s| s.to_string())
        .or(from_query)
        .filter(|id| valid(id))
        .ok_or_else(|| "The link has no file in it: copy it again from Share".into())
}

impl<'a> Drive<'a> {
    pub(crate) fn new(base: &'a str, account: &'a str) -> Result<Self, String> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .user_agent("loors-studio/0.1")
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            base,
            account,
            client,
        })
    }

    pub(crate) async fn request(
        &self,
        method: Method,
        url: &str,
    ) -> Result<RequestBuilder, String> {
        let parsed = Url::parse(url).map_err(|e| e.to_string())?;
        let token = crate::connections::authorization_for(self.account, &parsed)
            .await?
            .ok_or_else(|| {
                format!(
                    "Account '{}' is not a Google account for Drive (it may not call {})",
                    self.account,
                    parsed.host_str().unwrap_or_default()
                )
            })?;
        Ok(self
            .client
            .request(method, parsed)
            .header(header::AUTHORIZATION, token))
    }

    pub(crate) async fn item(&self, link: &str) -> Result<Item, String> {
        let id = file_id(link)?;
        let url = format!(
            "{}/drive/v3/files/{id}?fields={FIELDS}&supportsAllDrives=true",
            self.base
        );
        let response = self
            .request(Method::GET, &url)
            .await?
            .send()
            .await
            .map_err(unreachable)?;
        let body: Value = check(response)
            .await?
            .json()
            .await
            .map_err(|e| format!("Unexpected answer from Google: {e}"))?;
        let text = |key: &str| body[key].as_str().unwrap_or_default().to_string();
        let mime = text("mimeType");
        Ok(Item {
            id: text("id"),
            name: text("name"),
            // Google sends sizes as text.
            size: text("size").parse().unwrap_or(0),
            folder: mime == FOLDER,
            mime,
        })
    }

    pub(crate) async fn download(&self, item: &Item, max: u64) -> Result<Vec<u8>, String> {
        if item.folder {
            return Err(format!("'{}' is a folder, not a file", item.name));
        }
        if item.size > max {
            return Err(format!("'{}' is larger than {} MiB", item.name, max >> 20));
        }
        let url = match export_type(&item.mime) {
            Some(kind) => format!(
                "{}/drive/v3/files/{}/export?mimeType={}",
                self.base,
                item.id,
                encode(kind)
            ),
            None if item.mime.starts_with("application/vnd.google-apps.") => {
                return Err(format!(
                    "'{}' is a Google file that cannot be downloaded (only Sheets, Docs and Slides can)",
                    item.name
                ))
            }
            None => format!(
                "{}/drive/v3/files/{}?alt=media&supportsAllDrives=true",
                self.base, item.id
            ),
        };
        let mut response = check(
            self.request(Method::GET, &url)
                .await?
                .timeout(TRANSFER_TIMEOUT)
                .send()
                .await
                .map_err(unreachable)?,
        )
        .await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > max {
                return Err(format!("'{}' is larger than {} MiB", item.name, max >> 20));
            }
        }
        Ok(bytes)
    }

    /// Replaces the content of a file.
    pub(crate) async fn overwrite(&self, item: &Item, bytes: Vec<u8>) -> Result<String, String> {
        if item.folder || item.mime.starts_with("application/vnd.google-apps.") {
            return Err(format!(
                "'{}' is a folder or a Google file: its content cannot be replaced; give the link to a folder",
                item.name
            ));
        }
        let url = format!(
            "{}/upload/drive/v3/files/{}?uploadType=resumable&supportsAllDrives=true&fields={FIELDS}",
            self.base, item.id
        );
        let start = self.request(Method::PATCH, &url).await?.json(&json!({}));
        self.send(start, bytes).await
    }

    /// Puts a file in a folder, replacing one of the same name.
    pub(crate) async fn put_in(
        &self,
        folder: &Item,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, String> {
        let escaped = name.replace('\\', "\\\\").replace('\'', "\\'");
        let query = format!(
            "name = '{escaped}' and '{}' in parents and trashed = false",
            folder.id
        );
        let url = format!(
            "{}/drive/v3/files?q={}&fields=files(id,mimeType)&supportsAllDrives=true&includeItemsFromAllDrives=true",
            self.base,
            encode(&query)
        );
        let found: Value = check(
            self.request(Method::GET, &url)
                .await?
                .send()
                .await
                .map_err(unreachable)?,
        )
        .await?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from Google: {e}"))?;
        if let Some(existing) = found["files"].as_array().and_then(|f| f.first()) {
            let id = existing["id"].as_str().unwrap_or_default().to_string();
            let target = Item {
                id,
                name: name.to_string(),
                mime: existing["mimeType"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                size: 0,
                folder: false,
            };
            return self.overwrite(&target, bytes).await;
        }
        let url = format!(
            "{}/upload/drive/v3/files?uploadType=resumable&supportsAllDrives=true&fields={FIELDS}",
            self.base
        );
        let start = self
            .request(Method::POST, &url)
            .await?
            .json(&json!({ "name": name, "parents": [folder.id] }));
        self.send(start, bytes).await
    }

    /// Opens an upload session and sends everything in one request.
    async fn send(&self, start: RequestBuilder, bytes: Vec<u8>) -> Result<String, String> {
        let response = check(start.send().await.map_err(unreachable)?).await?;
        let session = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("Google did not open the upload")?
            .to_string();
        // The session address carries its own permission.
        let response = self
            .client
            .put(&session)
            .timeout(TRANSFER_TIMEOUT)
            .body(bytes)
            .send()
            .await
            .map_err(unreachable)?;
        let done: Value = check(response).await?.json().await.unwrap_or(Value::Null);
        Ok(done["webViewLink"].as_str().unwrap_or_default().to_string())
    }
}

/// What a Google Sheet, Doc or Slides file is downloaded as.
fn export_type(mime: &str) -> Option<&'static str> {
    match mime {
        SHEET => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        DOC => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        SLIDES => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        _ => None,
    }
}

// Without the address: it may carry the name of a file.
pub(crate) fn unreachable(error: reqwest::Error) -> String {
    format!("Cannot reach Google: {}", error.without_url())
}

pub(crate) async fn check(response: Response) -> Result<Response, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let why = match status.as_u16() {
        401 => "the account needs to be authorized again",
        403 => "the account may not open or change this file",
        // With the drive.file permission Google hides every file the app did not open itself.
        404 => "not found, or hidden from this account: copy the link again, and give the account the https://www.googleapis.com/auth/drive permission to use files it did not create",
        _ => body["error"]["message"].as_str().unwrap_or("request failed"),
    };
    Err(format!("Google ({}): {why}", status.as_u16()))
}

#[cfg(test)]
mod tests;
