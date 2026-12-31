//! Where a workflow may send HTTP requests: no private addresses unless allowed, on redirects too.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn env_http_allow_private() -> bool {
    env_flag("LOORS_HTTP_ALLOW_PRIVATE")
}

/// Whether a request may reach private addresses: the step, server or collection asks for it
/// (`wanted`) or the environment allows it, and the environment does not forbid it.
pub(crate) fn private_network_allowed(wanted: bool) -> bool {
    !env_flag("LOORS_HTTP_BLOCK_PRIVATE") && (wanted || env_http_allow_private())
}

fn is_blocked_ssrf_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    // "This network" 0.0.0.0/8, and multicast, reserved and broadcast from 224.0.0.0 up.
    a == 0
        || a >= 224
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_documentation()
        // CGNAT 100.64.0.0/10
        || (a == 100 && (b & 0b1100_0000) == 64)
        // Protocol assignments 192.0.0.0/24 and the old 6to4 relays 192.88.99.0/24
        || (a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99)))
        // Benchmarking 198.18.0.0/15
        || (a == 198 && (b == 18 || b == 19))
}

/// The IPv4 address an IPv6 one stands for: mapped, compatible, NAT64 or 6to4.
fn embedded_ipv4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let seg = ip.segments();
    let join = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    match seg {
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] => Some(join(high, low)),
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => Some(join(high, low)),
        [0x2002, high, low, ..] => Some(join(high, low)),
        _ => None,
    }
}

fn is_blocked_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ssrf_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = embedded_ipv4(v6) {
                return is_blocked_ssrf_ipv4(v4);
            }
            let seg = v6.segments();
            v6.is_multicast()
                // Unique-local fc00::/7
                || (seg[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10 and the old site-local fec0::/10
                || (seg[0] & 0xff80) == 0xfe80
                // Local NAT64 64:ff9b:1::/48, Teredo 2001::/32 and documentation 2001:db8::/32
                || (seg[0] == 0x64 && seg[1] == 0xff9b)
                || (seg[0] == 0x2001 && (seg[1] == 0 || seg[1] == 0x0db8))
        }
    }
}

/// Addresses where cloud machines hand out their own credentials. Allowing the private network
/// for one step is meant for a service of the company, never for these.
fn is_cloud_metadata_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4 == Ipv4Addr::new(100, 100, 100, 200),
        IpAddr::V6(v6) => match embedded_ipv4(v6) {
            Some(v4) => is_cloud_metadata_ip(IpAddr::V4(v4)),
            None => {
                let seg = v6.segments();
                (seg[0] & 0xffc0) == 0xfe80 || (seg[0] == 0xfd00 && seg[1] == 0x0ec2)
            }
        },
    }
}

fn refused_ip(ip: IpAddr, allow_private: bool) -> bool {
    if allow_private {
        !env_http_allow_private() && is_cloud_metadata_ip(ip)
    } else {
        is_blocked_ssrf_ip(ip)
    }
}

fn plain_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// The guard of one or more requests. [`Outbound::check`] approves an address, and the client
/// made by [`Outbound::client`] looks the name up through the same rules when it connects, so a
/// name that changes its answer after the check still cannot lead inside.
#[derive(Clone)]
pub(crate) struct Outbound {
    allow_private: bool,
    /// Hosts approved so far. Any other name the client looks up is the proxy's.
    targets: Arc<Mutex<HashSet<String>>>,
}

impl Outbound {
    pub(crate) fn new(allow_private: bool) -> Self {
        Self {
            allow_private,
            targets: Arc::default(),
        }
    }

    /// Finishes a client that follows no redirects: each hop has to be checked by the caller.
    pub(crate) fn client(
        &self,
        builder: reqwest::ClientBuilder,
    ) -> Result<reqwest::Client, reqwest::Error> {
        builder
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(self.clone()))
            .build()
    }

    pub(crate) async fn check(&self, raw_url: &str) -> Result<reqwest::Url, String> {
        let url = validate_outbound_http_url(raw_url, self.allow_private).await?;
        if let Some(host) = url.host_str() {
            self.targets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(plain_host(host));
        }
        Ok(url)
    }

    /// The addresses of `host` that may be connected to.
    async fn addresses(&self, host: &str) -> std::io::Result<Vec<SocketAddr>> {
        let is_target = self
            .targets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&plain_host(host));
        let mut found: Vec<SocketAddr> = tokio::net::lookup_host((host, 0)).await?.collect();
        if is_target {
            found.retain(|addr| !refused_ip(addr.ip(), self.allow_private));
            if found.is_empty() {
                return Err(std::io::Error::other(
                    "the host resolved to a blocked address",
                ));
            }
        }
        Ok(found)
    }
}

impl reqwest::dns::Resolve for Outbound {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let guard = self.clone();
        Box::pin(async move {
            let found = guard.addresses(name.as_str()).await?;
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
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
    if allow_private && env_http_allow_private() {
        return Ok(url);
    }

    let lower = plain_host(host);
    let metadata = matches!(
        lower.as_str(),
        "metadata.google.internal" | "metadata.goog" | "instance-data"
    );
    let internal = lower == "localhost"
        || [".localhost", ".local", ".internal"]
            .iter()
            .any(|suffix| lower.ends_with(suffix));
    if metadata || (internal && !allow_private) {
        return Err(format!("Host '{host}' is blocked by SSRF protection"));
    }

    let bare_host = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if refused_ip(ip, allow_private) {
            return Err(format!("IP address '{ip}' is blocked by SSRF protection"));
        }
        return Ok(url);
    }

    let port = url.port_or_known_default().unwrap_or(80);
    let lookup = tokio::net::lookup_host((bare_host, port))
        .await
        .map(|found| found.collect::<Vec<_>>());
    let resolved = match lookup {
        Ok(found) => found,
        // An internal name may be known to the company's proxy only.
        Err(_) if allow_private => return Ok(url),
        Err(_) => return Err(format!("Could not resolve host '{host}'")),
    };
    let mut saw_any = false;
    for addr in resolved {
        saw_any = true;
        if refused_ip(addr.ip(), allow_private) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn private_addresses_are_refused_however_they_are_written() {
        for blocked in [
            "http://169.254.169.254/latest/meta-data/",
            "http://127.0.0.1:8080/admin",
            "http://0.1.2.3/",
            "http://10.0.0.5/internal",
            "http://172.16.0.1/",
            "http://192.168.1.1/",
            "http://192.0.0.1/",
            "http://100.64.0.1/",
            "http://240.0.0.1/",
            "http://[::1]:7700/",
            "http://[::127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://[64:ff9b::10.0.0.5]/",
            "http://[2002:7f00:1::1]/",
            "http://[2001:0:1::1]/",
            "http://[fc00::1]/",
            "http://[fe80::1]/",
            "http://[fec0::1]/",
            "http://localhost:7700/api/health",
            "http://metadata.google.internal/computeMetadata/v1/",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_outbound_http_url(blocked, false).await.is_err(),
                "expected SSRF guard to block {blocked}"
            );
        }
        for open in [
            "https://93.184.216.34/",
            "https://[2606:4700::1111]/",
            // A public address as an IPv6-only network with NAT64 sees it.
            "https://[64:ff9b::93.184.216.34]/",
        ] {
            assert!(
                validate_outbound_http_url(open, false).await.is_ok(),
                "{open}"
            );
        }
    }

    #[tokio::test]
    async fn allowing_the_private_network_does_not_open_cloud_credentials() {
        for blocked in [
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/",
            "http://[fd00:ec2::254]/",
            "http://100.100.100.200/",
            "http://metadata.google.internal/",
        ] {
            assert!(
                validate_outbound_http_url(blocked, true).await.is_err(),
                "{blocked}"
            );
        }
        for open in [
            "http://127.0.0.1:8080/ok",
            "http://10.0.0.5/erp",
            "http://localhost:9/",
        ] {
            assert!(
                validate_outbound_http_url(open, true).await.is_ok(),
                "{open}"
            );
        }
    }

    #[tokio::test]
    async fn a_name_that_changes_after_the_check_is_refused_when_connecting() {
        let guard = Outbound::new(false);
        // Not a target: a proxy on the private network keeps working.
        assert!(guard.addresses("localhost").await.is_ok());
        // As if `localhost` had answered with a public address when it was checked.
        guard.targets.lock().unwrap().insert("localhost".into());
        assert!(guard.addresses("LOCALHOST").await.is_err());
        let client = guard.client(reqwest::Client::builder().no_proxy()).unwrap();
        assert!(client.get("http://localhost:9/").send().await.is_err());
    }
}
