//! Checks who signed in: the claims and the signature of the ID token.

use super::*;

#[derive(Debug, PartialEq)]
pub(crate) struct Identity {
    pub subject: String,
    pub email: String,
}

/// Checks the ID token's claims (its signature is checked by `verify_id_token_signature`).
pub(crate) fn check_id_token(
    id_token: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Identity, String> {
    let payload = id_token
        .split('.')
        .nth(1)
        .ok_or("OpenAI sent an invalid ID token.")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| "OpenAI sent an invalid ID token.")?;
    let claims: Value =
        serde_json::from_slice(&bytes).map_err(|_| "OpenAI sent an invalid ID token.")?;
    if claims.get("iss").and_then(Value::as_str) != Some(ISSUER) {
        return Err("The ID token was not issued by OpenAI.".into());
    }
    let audience_ok = match claims.get("aud") {
        Some(Value::String(aud)) => aud == client_id,
        Some(Value::Array(list)) => list.iter().any(|a| a.as_str() == Some(client_id)),
        _ => false,
    };
    if !audience_ok {
        return Err("The ID token is for another application.".into());
    }
    if claims
        .get("exp")
        .and_then(Value::as_u64)
        .is_none_or(|exp| exp + 60 < now)
    {
        return Err("The ID token has expired; try again.".into());
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err("The ID token does not belong to this sign-in; try again.".into());
    }
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("The ID token has no subject.")?
        .to_string();
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok(Identity { subject, email })
}

/// Checks the ID token's RS256 signature against OpenAI's published keys (JWKS).
pub(crate) fn verify_id_token_signature(id_token: &str, jwks: &Value) -> Result<(), String> {
    let invalid = || "OpenAI sent an ID token whose signature could not be verified.".to_string();
    let mut parts = id_token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let header: Value = URL_SAFE_NO_PAD
        .decode(header)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(invalid)?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(invalid());
    }
    let kid = header.get("kid").and_then(Value::as_str);
    let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| invalid())?;
    let signed = format!(
        "{}.{payload}",
        id_token.split('.').next().unwrap_or_default()
    );
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let verified = keys
        .iter()
        .filter(|k| k.get("kty").and_then(Value::as_str) == Some("RSA"))
        .filter(|k| {
            k.get("use")
                .and_then(Value::as_str)
                .is_none_or(|u| u == "sig")
        })
        .filter(|k| kid.is_none() || k.get("kid").and_then(Value::as_str) == kid)
        .any(|k| {
            let part = |name: &str| {
                k.get(name)
                    .and_then(Value::as_str)
                    .and_then(|v| URL_SAFE_NO_PAD.decode(v).ok())
            };
            let (Some(n), Some(e)) = (part("n"), part("e")) else {
                return false;
            };
            ring::signature::RsaPublicKeyComponents { n, e }
                .verify(
                    &ring::signature::RSA_PKCS1_2048_8192_SHA256,
                    signed.as_bytes(),
                    &signature,
                )
                .is_ok()
        });
    if verified {
        Ok(())
    } else {
        Err(invalid())
    }
}
