//! Signed, single-use links that approve or reject a Human Gate from any e-mail client.
//!
//! A link names one gate, one recipient and one action, expires, and carries a random nonce that
//! the history lets through once. Opening a link only shows a confirmation page: mail scanners
//! and previews fetch links, so nothing may change on a GET.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const CONTEXT: &[u8] = b"loors-approval-link-v1.";
const MIN_SECRET_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkClaims {
    /// Gate request id.
    pub r: String,
    /// Who the link was sent to (the identity recorded as the decider).
    pub u: String,
    /// `approve` or `reject`.
    pub a: String,
    /// Expiry, in epoch milliseconds.
    pub e: u64,
    /// Random, one use.
    pub n: String,
}

impl LinkClaims {
    pub fn approves(&self) -> bool {
        self.a == "approve"
    }
}

/// The signing secret (`LOORS_APPROVAL_LINK_SECRET`, at least 32 characters). Without it links
/// are off: nothing is issued and every link is refused.
pub fn secret() -> Option<Vec<u8>> {
    let value = std::env::var("LOORS_APPROVAL_LINK_SECRET").ok()?;
    (value.trim().len() >= MIN_SECRET_LEN).then(|| value.trim().as_bytes().to_vec())
}

fn mac(secret: &[u8], payload: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(CONTEXT);
    mac.update(payload.as_bytes());
    mac
}

pub fn issue(
    secret: &[u8],
    request_id: &str,
    recipient: &str,
    approve: bool,
    expires_ms: u64,
) -> String {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).expect("Operating system random source unavailable");
    let claims = LinkClaims {
        r: request_id.to_string(),
        u: recipient.to_string(),
        a: if approve { "approve" } else { "reject" }.to_string(),
        e: expires_ms,
        n: hex::encode(nonce),
    };
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap_or_default());
    let signature = URL_SAFE_NO_PAD.encode(mac(secret, &payload).finalize().into_bytes());
    format!("{payload}.{signature}")
}

/// Why a token was refused is deliberately not reported to the caller.
pub fn verify(secret: &[u8], token: &str, now_ms: u64) -> Result<LinkClaims, ()> {
    if token.len() > 2048 {
        return Err(());
    }
    let (payload, signature) = token.split_once('.').ok_or(())?;
    let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| ())?;
    mac(secret, payload)
        .verify_slice(&signature)
        .map_err(|_| ())?;
    let claims: LinkClaims =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).map_err(|_| ())?)
            .map_err(|_| ())?;
    if claims.e < now_ms
        || !matches!(claims.a.as_str(), "approve" | "reject")
        || claims.n.len() != 32
    {
        return Err(());
    }
    Ok(claims)
}

pub fn url(base: &str, token: &str) -> String {
    format!("{}/approve/{token}", base.trim().trim_end_matches('/'))
}

/// A `https://` (or loopback `http://`) address that the recipients can reach.
pub fn valid_base_url(base: &str) -> bool {
    reqwest::Url::parse(base.trim()).is_ok_and(|u| {
        u.host_str().is_some()
            && (u.scheme() == "https"
                || (u.scheme() == "http"
                    && crate::email::is_loopback_host(u.host_str().unwrap_or(""))))
    })
}

/// The approve and reject links for one recipient, or `None` when links are off or the base URL
/// is unusable.
pub fn links_for(
    base: &str,
    request_id: &str,
    recipient: &str,
    expires_ms: u64,
) -> Option<(String, String)> {
    let secret = secret()?;
    valid_base_url(base).then(|| {
        (
            url(
                base,
                &issue(&secret, request_id, recipient, true, expires_ms),
            ),
            url(
                base,
                &issue(&secret, request_id, recipient, false, expires_ms),
            ),
        )
    })
}

pub fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            c => c.to_string(),
        })
        .collect()
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{t}</title>\
         <style>body{{font:16px system-ui,sans-serif;max-width:34rem;margin:3rem auto;padding:0 1rem;color:#222}}\
         button{{font:inherit;padding:.6rem 1.2rem;border:0;border-radius:.4rem;background:#2b6cb0;color:#fff;cursor:pointer}}\
         button.reject{{background:#c53030}}textarea{{width:100%;font:inherit}}pre{{white-space:pre-wrap;background:#f4f4f4;padding:.6rem;border-radius:.4rem}}</style>\
         </head><body><h1>{t}</h1>{body}</body></html>",
        t = escape(title),
    )
}

/// The page a link opens: what is being decided and a button. Nothing happens until it is pressed.
pub fn confirm_page(title: &str, message: &str, iteration: u32, approve: bool) -> String {
    let action = if approve { "Approve" } else { "Reject" };
    let reason = if approve {
        String::new()
    } else {
        "<p><label>Reason (optional)<br><textarea name=\"feedback\" rows=\"4\" maxlength=\"2000\"></textarea></label></p>".to_string()
    };
    page(
        &format!("{action}: {title}"),
        &format!(
            "<p>Human Gate, iteration {iteration}.</p><pre>{}</pre><form method=\"post\">{reason}<button type=\"submit\" class=\"{}\">{action}</button></form>",
            escape(message),
            if approve { "approve" } else { "reject" },
        ),
    )
}

pub fn notice_page(title: &str, text: &str) -> String {
    page(title, &format!("<p>{}</p>", escape(text)))
}

/// Pulls `feedback` out of an `application/x-www-form-urlencoded` body.
pub fn form_feedback(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body.get(..body.len().min(8 * 1024))?).ok()?;
    let raw = text
        .split('&')
        .find_map(|pair| pair.strip_prefix("feedback="))?;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut chars = raw.bytes();
    while let Some(b) = chars.next() {
        match b {
            b'+' => bytes.push(b' '),
            b'%' => {
                let hi = chars.next()?;
                let lo = chars.next()?;
                bytes.push(u8::from_str_radix(std::str::from_utf8(&[hi, lo]).ok()?, 16).ok()?);
            }
            other => bytes.push(other),
        }
    }
    let value: String = String::from_utf8(bytes)
        .ok()?
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(2000)
        .collect();
    let value = value.trim().to_string();
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

    #[test]
    fn a_link_round_trips_and_names_its_gate_recipient_and_action() {
        let token = issue(KEY, "req-1", "ana@corp.com", true, 10_000);
        let claims = verify(KEY, &token, 5_000).unwrap();
        assert_eq!(
            (claims.r.as_str(), claims.u.as_str(), claims.approves()),
            ("req-1", "ana@corp.com", true)
        );
        assert!(!verify(
            KEY,
            &issue(KEY, "req-1", "ana@corp.com", false, 10_000),
            5_000
        )
        .unwrap()
        .approves());
        assert_ne!(
            token,
            issue(KEY, "req-1", "ana@corp.com", true, 10_000),
            "every link has its own nonce"
        );
    }

    #[test]
    fn tampered_expired_and_foreign_links_are_refused() {
        let token = issue(KEY, "req-1", "ana@corp.com", true, 10_000);
        assert!(verify(KEY, &token, 10_001).is_err(), "expired");
        assert!(
            verify(b"another-secret-another-secret-0000", &token, 5_000).is_err(),
            "other key"
        );
        let (payload, signature) = token.split_once('.').unwrap();
        let forged = URL_SAFE_NO_PAD.encode(br#"{"r":"req-2","u":"mallory","a":"approve","e":99999999999,"n":"00000000000000000000000000000000"}"#);
        assert!(
            verify(KEY, &format!("{forged}.{signature}"), 5_000).is_err(),
            "payload swapped"
        );
        assert!(verify(KEY, &format!("{payload}.{}", &signature[1..]), 5_000).is_err());
        assert!(verify(KEY, "garbage", 5_000).is_err());
        assert!(verify(KEY, &"a".repeat(5000), 5_000).is_err());
    }

    #[test]
    fn pages_escape_what_they_show_and_the_form_reads_the_reason() {
        let page = confirm_page("<b>x</b>", "\"quoted\" <script>alert(1)</script>", 2, false);
        assert!(
            !page.contains("<script>") && !page.contains("<b>x"),
            "{page}"
        );
        assert!(
            page.contains("&lt;script&gt;")
                && page.contains("method=\"post\"")
                && page.contains("name=\"feedback\"")
        );
        assert!(!confirm_page("t", "m", 1, true).contains("<textarea"));
        assert_eq!(
            form_feedback(b"feedback=falta+el+IVA%21%0A"),
            Some("falta el IVA!".into())
        );
        assert_eq!(form_feedback(b"feedback="), None);
        assert_eq!(form_feedback(b"other=1"), None);
        assert_eq!(form_feedback(b"feedback=%zz"), None);
    }

    #[test]
    fn the_base_url_must_be_https_or_loopback() {
        assert!(valid_base_url("https://loors.corp.com"));
        assert!(valid_base_url("http://127.0.0.1:8080"));
        assert!(!valid_base_url("http://loors.corp.com"));
        assert!(!valid_base_url("javascript:alert(1)"));
        assert_eq!(url("https://x.com/", "T"), "https://x.com/approve/T");
    }
}
