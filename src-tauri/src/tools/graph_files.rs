//! Files in OneDrive and SharePoint, through Microsoft Graph, for the steps that read or write
//! them. A file or folder is named by the link a person copies from the share button.

use base64::Engine as _;
use reqwest::{header, Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde_json::{json, Value};
use std::time::Duration;

pub(crate) const GRAPH: &str = "https://graph.microsoft.com/v1.0";

/// For moving a whole file, up to 50 MiB: on a home line that is minutes, not one.
pub(crate) const TRANSFER_TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub(crate) struct Graph<'a> {
    base: &'a str,
    account: &'a str,
    client: Client,
}

/// A file or folder, as Graph knows it.
pub(crate) struct Item {
    /// `…/drives/{drive}/items/{item}`
    url: String,
    pub(crate) name: String,
    etag: String,
    pub(crate) size: u64,
    pub(crate) folder: bool,
}

/// How an upload over a version that was read ended.
pub(crate) enum Upload {
    /// Someone saved the file in between: read it again.
    Stale,
    /// Where the person can open it.
    Done(String),
}

impl<'a> Graph<'a> {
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

    /// What a link leads to.
    pub(crate) async fn item(&self, link: &str) -> Result<Item, String> {
        let link = link.trim();
        if !link.starts_with("https://") {
            return Err("With an account, the file is the https link to it".into());
        }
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
                .ok_or("The link does not lead to a file or folder")
        };
        Ok(Item {
            url: format!(
                "{}/drives/{}/items/{}",
                self.base,
                text("/parentReference/driveId")?,
                text("/id")?
            ),
            name: text("/name")?.to_string(),
            etag: body["eTag"].as_str().unwrap_or_default().to_string(),
            size: body["size"].as_u64().unwrap_or(0),
            folder: body.get("folder").is_some(),
        })
    }

    pub(crate) async fn download(&self, item: &Item, max: u64) -> Result<Vec<u8>, String> {
        if item.folder {
            return Err(format!("'{}' is a folder, not a file", item.name));
        }
        if item.size > max {
            return Err(format!("'{}' is larger than {} MiB", item.name, max >> 20));
        }
        let url = format!("{}/content", item.url);
        let mut response = self
            .request(Method::GET, &url)
            .await?
            .timeout(TRANSFER_TIMEOUT)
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
            response = self
                .client
                .get(next)
                .timeout(TRANSFER_TIMEOUT)
                .send()
                .await
                .map_err(unreachable)?;
        }
        let mut response = check(response).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > max {
                return Err(format!("'{}' is larger than {} MiB", item.name, max >> 20));
            }
        }
        Ok(bytes)
    }

    /// Replaces a file, but only the version that was read.
    pub(crate) async fn replace(&self, item: &Item, bytes: Vec<u8>) -> Result<Upload, String> {
        let url = format!("{}/createUploadSession", item.url);
        let request = self
            .request(Method::POST, &url)
            .await?
            .header(header::IF_MATCH, &item.etag)
            .json(&json!({ "item": { "@microsoft.graph.conflictBehavior": "replace" } }));
        self.send_session(request, bytes).await
    }

    /// Replaces a file whatever its version: the upload is meant to overwrite it.
    pub(crate) async fn overwrite(&self, item: &Item, bytes: Vec<u8>) -> Result<String, String> {
        let url = format!("{}/createUploadSession", item.url);
        let request = self
            .request(Method::POST, &url)
            .await?
            .json(&json!({ "item": { "@microsoft.graph.conflictBehavior": "replace" } }));
        self.finish(request, bytes, &item.name).await
    }

    /// Puts a file in a folder, replacing one of the same name.
    pub(crate) async fn put_in(
        &self,
        folder: &Item,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, String> {
        let url = format!("{}:/{}:/createUploadSession", folder.url, encode(name));
        let request = self
            .request(Method::POST, &url)
            .await?
            .json(&json!({ "item": { "@microsoft.graph.conflictBehavior": "replace" } }));
        self.finish(request, bytes, name).await
    }

    async fn finish(
        &self,
        request: RequestBuilder,
        bytes: Vec<u8>,
        name: &str,
    ) -> Result<String, String> {
        match self.send_session(request, bytes).await? {
            Upload::Done(link) => Ok(link),
            Upload::Stale => Err(format!(
                "'{name}' is being changed by someone else: run again"
            )),
        }
    }

    async fn send_session(
        &self,
        request: RequestBuilder,
        bytes: Vec<u8>,
    ) -> Result<Upload, String> {
        if bytes.is_empty() {
            return Err("OneDrive does not take an empty file this way".into());
        }
        let response = request.send().await.map_err(unreachable)?;
        if response.status() == StatusCode::PRECONDITION_FAILED {
            return Ok(Upload::Stale);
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
            .timeout(TRANSFER_TIMEOUT)
            .header(
                header::CONTENT_RANGE,
                format!("bytes 0-{}/{length}", length - 1),
            )
            .body(bytes)
            .send()
            .await
            .map_err(unreachable)?;
        if matches!(
            response.status(),
            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT
        ) {
            return Ok(Upload::Stale);
        }
        let done: Value = check(response).await?.json().await.unwrap_or(Value::Null);
        Ok(Upload::Done(
            done["webUrl"].as_str().unwrap_or_default().to_string(),
        ))
    }
}

/// A file name as one piece of a Graph address.
pub(crate) fn encode(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// A name OneDrive accepts and that cannot leave the folder.
pub(crate) fn check_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    let bad = name.is_empty()
        || name.len() > 200
        || name == "."
        || name == ".."
        || name
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c));
    if bad {
        return Err(format!("'{name}' cannot be the name of a file in OneDrive"));
    }
    Ok(name)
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
        423 => "the file is open or locked: close it and run again",
        _ => body["error"]["message"]
            .as_str()
            .unwrap_or("request failed"),
    };
    Err(format!("Microsoft 365 ({}): {why}", status.as_u16()))
}

#[cfg(test)]
pub(crate) mod tests;
