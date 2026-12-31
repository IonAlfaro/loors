//! HTTP triggers: signatures, the listener of a service and the webhook endpoint.

use super::manager::{dispatch_keyed, spawn_async, DispatchResult, Service};
use super::payload::inject_payload;
use super::types::{now_epoch_secs, ServiceRuntime, MAX_WEBHOOK_BODY_BYTES};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

/// Largest clock difference accepted when a request carries a signed timestamp.
pub(super) const SIGNATURE_MAX_SKEW_SECS: u64 = 300;

/// Checks an HMAC-SHA256 request signature, in the form most senders use (`sha256=<hex>` in
/// `X-Loors-Signature`, or `X-Hub-Signature-256` as GitHub sends it). The signature covers the
/// raw body. If the request also has an `X-Loors-Timestamp` (Unix seconds), the signature must
/// cover `<timestamp>.<body>` and the timestamp must be within 5 minutes of now, which stops a
/// captured request from being replayed later.
pub(super) fn verify_signature(secret: &str, req: &TriggerHttpRequest) -> bool {
    use hmac::{Hmac, Mac};
    let Some(signature) = req.signature.as_deref() else {
        return false;
    };
    let Ok(expected) = hex::decode(
        signature
            .trim()
            .strip_prefix("sha256=")
            .unwrap_or(signature.trim()),
    ) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    if let Some(raw_timestamp) = req.timestamp.as_deref() {
        let Ok(timestamp) = raw_timestamp.trim().parse::<u64>() else {
            return false;
        };
        if now_epoch_secs().abs_diff(timestamp) > SIGNATURE_MAX_SKEW_SECS {
            return false;
        }
        mac.update(timestamp.to_string().as_bytes());
        mac.update(b".");
    }
    mac.update(&req.body);
    mac.verify_slice(&expected).is_ok()
}

/// How a webhook sender signs its requests. All schemes are HMAC-SHA256 over the raw body
/// (some with a timestamp), compared in constant time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureScheme {
    /// `X-Loors-Signature` / `X-Hub-Signature-256` with optional `X-Loors-Timestamp`.
    Loors,
    /// GitHub: `X-Hub-Signature-256: sha256=<hex>`.
    Github,
    /// Stripe: `Stripe-Signature: t=<unix>,v1=<hex>` over `<t>.<body>`, within 5 minutes.
    Stripe,
    /// Slack: `X-Slack-Signature: v0=<hex>` over `v0:<timestamp>:<body>`, within 5 minutes.
    Slack,
    /// Any other sender: the hex digest of the body in `header`, after an optional `prefix`.
    Generic { header: String, prefix: String },
}

impl SignatureScheme {
    pub(super) fn from_config(mode: &str, header: &str, prefix: &str) -> Result<Self, String> {
        Ok(match mode.trim().to_ascii_lowercase().as_str() {
            "" | "loors" => Self::Loors,
            "github" => Self::Github,
            "stripe" => Self::Stripe,
            "slack" => Self::Slack,
            "generic" => {
                let header = header.trim().to_ascii_lowercase();
                if header.is_empty() || !header.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err("Webhook trigger: webhookSignatureHeader is required (and must be a header name) for the generic mode".into());
                }
                Self::Generic { header, prefix: prefix.trim().to_string() }
            }
            other => return Err(format!("Webhook trigger: unknown webhookSignatureMode '{other}' (loors, github, stripe, slack, generic)")),
        })
    }

    pub(super) fn verify(&self, secret: &str, req: &TriggerHttpRequest) -> bool {
        use hmac::{Hmac, Mac};
        let header = |name: &str| req.headers.get(name).map(|v| v.trim().to_string());
        let fresh = |ts: &str| {
            ts.parse::<u64>()
                .is_ok_and(|t| now_epoch_secs().abs_diff(t) <= SIGNATURE_MAX_SKEW_SECS)
        };
        let check = |signed: Vec<u8>, candidates: Vec<String>| -> bool {
            let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else {
                return false;
            };
            mac.update(&signed);
            let expected = mac.finalize().into_bytes();
            // Every candidate is compared, so timing does not reveal which one was close.
            candidates.iter().fold(false, |ok, candidate| {
                let matches = hex::decode(candidate).is_ok_and(|bytes| {
                    let Ok(mut m) = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()) else {
                        return false;
                    };
                    m.update(&signed);
                    m.verify_slice(&bytes).is_ok() && bytes.len() == expected.len()
                });
                ok | matches
            })
        };
        match self {
            Self::Loors => verify_signature(secret, req),
            Self::Github => header("x-hub-signature-256")
                .and_then(|v| v.strip_prefix("sha256=").map(str::to_string))
                .is_some_and(|sig| check(req.body.clone(), vec![sig])),
            Self::Stripe => {
                let Some(value) = header("stripe-signature") else {
                    return false;
                };
                let mut timestamp = None;
                let mut signatures = Vec::new();
                for part in value.split(',') {
                    match part.trim().split_once('=') {
                        Some(("t", t)) => timestamp = Some(t.to_string()),
                        Some(("v1", sig)) => signatures.push(sig.to_string()),
                        _ => {}
                    }
                }
                let Some(timestamp) = timestamp.filter(|t| fresh(t)) else {
                    return false;
                };
                let mut signed = format!("{timestamp}.").into_bytes();
                signed.extend_from_slice(&req.body);
                check(signed, signatures)
            }
            Self::Slack => {
                let (Some(sig), Some(timestamp)) = (
                    header("x-slack-signature"),
                    header("x-slack-request-timestamp"),
                ) else {
                    return false;
                };
                let Some(sig) = sig.strip_prefix("v0=") else {
                    return false;
                };
                if !fresh(&timestamp) {
                    return false;
                }
                let mut signed = format!("v0:{timestamp}:").into_bytes();
                signed.extend_from_slice(&req.body);
                check(signed, vec![sig.to_string()])
            }
            Self::Generic {
                header: name,
                prefix,
            } => header(name)
                .and_then(|v| v.strip_prefix(prefix.as_str()).map(str::to_string))
                .is_some_and(|sig| check(req.body.clone(), vec![sig])),
        }
    }
}

pub(super) fn verify_bearer_hmac(expected_token: &str, authorization_header: Option<&str>) -> bool {
    use hmac::{Hmac, Mac};
    let Some(candidate) = authorization_header.and_then(|v| {
        v.strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("bearer "))
    }) else {
        return false;
    };
    let Ok(mut expected_mac) = Hmac::<sha2::Sha256>::new_from_slice(expected_token.as_bytes())
    else {
        return false;
    };
    expected_mac.update(b"loors-trigger-auth-v1");
    let Ok(mut candidate_mac) = Hmac::<sha2::Sha256>::new_from_slice(candidate.as_bytes()) else {
        return false;
    };
    candidate_mac.update(b"loors-trigger-auth-v1");
    expected_mac
        .verify_slice(&candidate_mac.finalize().into_bytes())
        .is_ok()
}

pub(super) struct TriggerHttpRequest {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) authorization: Option<String>,
    pub(super) idempotency_key: Option<String>,
    pub(super) signature: Option<String>,
    pub(super) timestamp: Option<String>,
    /// Every request header, lower-cased (signature schemes read their own).
    pub(super) headers: HashMap<String, String>,
    pub(super) body: Vec<u8>,
}

impl TriggerHttpRequest {
    pub(super) fn from_parsed(req: &crate::gateway::ParsedRequest, path: &str) -> Self {
        let header = |name: &str| req.headers.get(name).cloned();
        Self {
            method: req.method.clone(),
            path: path.to_string(),
            authorization: header("authorization"),
            idempotency_key: header("idempotency-key"),
            signature: header("x-loors-signature").or_else(|| header("x-hub-signature-256")),
            timestamp: header("x-loors-timestamp"),
            headers: req.headers.clone(),
            body: req.body.clone(),
        }
    }
}

pub(super) type EndpointFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = (u16, Value)> + Send>>;
/// What a webhook-style service does with an HTTP request: an HTTP status and a JSON answer.
pub(super) type Endpoint = Arc<dyn Fn(TriggerHttpRequest) -> EndpointFuture + Send + Sync>;

/// Accepts connections for a service on its own port and serves them through the gateway.
pub(super) async fn run_endpoint_listener(
    listener: TcpListener,
    runtime: Arc<ServiceRuntime>,
    endpoint: Endpoint,
) {
    let limit = Arc::new(Semaphore::new(32));
    while !runtime.stop_flag.load(Ordering::SeqCst) {
        let accepted = tokio::select! {
            res = listener.accept() => res,
            _ = runtime.stop_notify.notified() => break,
        };
        let Ok((socket, _)) = accepted else {
            // Out of file descriptors, usually: asking again at once would only spin.
            tokio::time::sleep(crate::gateway::ACCEPT_RETRY_PAUSE).await;
            continue;
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let endpoint = endpoint.clone();
        spawn_async(async move {
            let _permit = permit;
            let _ = crate::gateway::serve_connection_limited(
                socket,
                MAX_WEBHOOK_BODY_BYTES,
                move |req, _| {
                    let endpoint = endpoint.clone();
                    async move {
                        let path = req.path.clone();
                        let (status, body) =
                            endpoint(TriggerHttpRequest::from_parsed(&req, &path)).await;
                        crate::gateway::Reply::json(status, &body)
                    }
                },
            )
            .await;
        });
    }
}

/// Answers `POST /trigger`, authorized by the bearer token or by a signature of the body.
pub(super) fn webhook_endpoint(
    auth_token: String,
    signing_secret: Option<String>,
    signature_scheme: SignatureScheme,
    service: Service,
) -> Endpoint {
    Arc::new(move |req: TriggerHttpRequest| {
        let (auth_token, signing_secret) = (auth_token.clone(), signing_secret.clone());
        let signature_scheme = signature_scheme.clone();
        let service = service.clone();
        Box::pin(async move {
            if req.method != "POST" || req.path != "/trigger" {
                return (405u16, json!({"ok": false, "error": "Use POST /trigger"}));
            }
            let bearer_ok = !auth_token.is_empty()
                && verify_bearer_hmac(&auth_token, req.authorization.as_deref());
            let signature_ok = signing_secret
                .as_deref()
                .is_some_and(|secret| signature_scheme.verify(secret, &req));
            if !(bearer_ok || signature_ok) {
                return (401, json!({"ok": false, "error": "Unauthorized"}));
            }
            let body_text = String::from_utf8_lossy(&req.body).to_string();
            let mut run_graph = service.target.graph.clone();
            inject_payload(&mut run_graph, "Webhook Payload", &body_text);
            match dispatch_keyed(&service, run_graph, req.idempotency_key.as_deref()) {
                Ok(DispatchResult::Duplicate(event_id)) => (
                    200,
                    json!({"status": "duplicate", "service_id": service.runtime.id, "event_id": event_id}),
                ),
                Ok(DispatchResult::Started(run_id)) => (
                    200,
                    json!({"status": "triggered", "service_id": service.runtime.id, "run_id": run_id}),
                ),
                Ok(DispatchResult::Queued) => (
                    202,
                    json!({"status": "queued", "service_id": service.runtime.id}),
                ),
                Ok(DispatchResult::Skipped) => (
                    409,
                    json!({"status": "skipped", "service_id": service.runtime.id, "reason": "service busy"}),
                ),
                Err(err) => (503, json!({"status": "error", "error": err})),
            }
        }) as EndpointFuture
    })
}
