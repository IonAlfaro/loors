pub(crate) fn env_http_allow_private_pub() -> bool {
    env_http_allow_private()
}

pub(super) fn env_http_allow_private() -> bool {
    std::env::var("LOORS_HTTP_ALLOW_PRIVATE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

pub(super) fn is_blocked_ssrf_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        // CGNAT 100.64.0.0/10
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        // Benchmarking 198.18.0.0/15
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
}

pub(crate) fn is_blocked_ssrf_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_blocked_ssrf_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ssrf_ipv4(mapped);
            }
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique-local fc00::/7
                || (seg[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10
                || (seg[0] & 0xffc0) == 0xfe80
        }
    }
}

pub(crate) async fn validate_outbound_http_url(
    raw_url: &str,
    allow_private: bool,
) -> Result<reqwest::Url, String> {
    let url =
        reqwest::Url::parse(raw_url.trim()).map_err(|_| "Invalid outbound HTTP URL".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("Unsupported URL scheme '{}'", url.scheme()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| "Outbound URL is missing a host".to_string())?;
    if allow_private {
        return Ok(url);
    }

    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "metadata.google.internal"
        || lower == "metadata.goog"
        || lower == "instance-data"
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err(format!("Host '{host}' is blocked by SSRF protection"));
    }

    let bare_host = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = bare_host.parse::<std::net::IpAddr>() {
        if is_blocked_ssrf_ip(ip) {
            return Err(format!("IP address '{ip}' is blocked by SSRF protection"));
        }
        return Ok(url);
    }

    let port = url.port_or_known_default().unwrap_or(80);
    let resolved = tokio::net::lookup_host((bare_host, port))
        .await
        .map_err(|_| format!("Could not resolve host '{host}'"))?;
    let mut saw_any = false;
    for addr in resolved {
        saw_any = true;
        if is_blocked_ssrf_ip(addr.ip()) {
            return Err(format!(
                "Host '{host}' resolved to private/restricted IP '{}'",
                addr.ip()
            ));
        }
    }
    if !saw_any {
        return Err(format!("Host '{host}' resolved to no addresses"));
    }
    Ok(url)
}
