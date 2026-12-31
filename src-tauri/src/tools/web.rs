//! The web tools: search and reading pages, never private addresses.

use super::docs;

pub(super) fn public_web_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192
                    && (b == 168 || (b == 0 && (c == 0 || c == 2)) || (b == 88 && c == 99)))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        std::net::IpAddr::V6(v) => {
            let seg = v.segments();
            // Only ordinary global unicast; exclude transition and special ranges.
            (seg[0] & 0xe000) == 0x2000
                && seg[0] != 0x2002
                && !(seg[0] == 0x2001 && (seg[1] < 0x0200 || seg[1] == 0x0db8))
        }
    }
}

const WEB_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// Reads at most `limit` bytes of the body; the flag says whether there was more.
async fn read_web_body(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<(String, bool), String> {
    let mut bytes = Vec::new();
    let mut cut = false;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "HTTP body read failed")?
    {
        let room = limit - bytes.len();
        if chunk.len() > room {
            bytes.extend_from_slice(&chunk[..room]);
            cut = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

/// The whole body, or an error when it is over the limit (JSON and RSS are useless when cut).
pub(super) async fn bounded_web_text(response: reqwest::Response) -> Result<String, String> {
    match read_web_body(response, WEB_BODY_LIMIT).await? {
        (_, true) => Err("HTTP body exceeds 8 MiB".into()),
        (text, false) => Ok(text),
    }
}

/// Drops what a cut left half open at the end of a page: a script, style, svg or noscript block
/// without its closing tag (its code would be read as page text), or an unfinished tag.
fn trim_cut_html(html: &str) -> &str {
    let open =
        regex::Regex::new(r"(?i)<(script|style|svg|noscript)\b").expect("static regex is valid");
    let close =
        regex::Regex::new(r"(?i)</(script|style|svg|noscript)\s*>").expect("static regex is valid");
    // Block by block, each up to its own closing tag: a whole block inside the text of an
    // unfinished script does not end that script.
    let mut end = html.len();
    let mut from = 0;
    while let Some(opened) = open.captures_at(html, from) {
        let start = opened.get(0).map_or(from, |tag| tag.start());
        let closing = close
            .captures_iter(&html[start..])
            .find(|closed| closed[1].eq_ignore_ascii_case(&opened[1]));
        match closing.and_then(|closed| closed.get(0)) {
            Some(tag) => from = start + tag.end(),
            None => {
                end = start;
                break;
            }
        }
    }
    let html = &html[..end];
    match html.rfind('<') {
        Some(start) if !html[start..].contains('>') => &html[..start],
        _ => html,
    }
}

/// User-editable identity for `fetch_url`, stored next to the other app settings.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebFetchSettings {
    /// Empty means the built-in browser-like User-Agent.
    pub user_agent: String,
    /// Extra request headers, one `Name: value` per line.
    pub headers: String,
}

pub const DEFAULT_FETCH_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn web_fetch_settings_path() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("loors").join("web_fetch.json"))
}

pub fn load_web_fetch_settings() -> WebFetchSettings {
    web_fetch_settings_path()
        .and_then(|path| std::fs::read(path).ok())
        .filter(|raw| raw.len() <= 16 * 1024)
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn parse_fetch_headers(text: &str) -> Result<reqwest::header::HeaderMap, String> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, ACCEPT_LANGUAGE};

    let mut headers = HeaderMap::new();
    for (index, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!("Line {}: use the format Name: value.", index + 1));
        };
        let name = HeaderName::from_bytes(name.trim().as_bytes())
            .map_err(|_| format!("Line {}: invalid header name.", index + 1))?;
        // These preferences apply to every origin, including URLs selected by the agent.
        if name != ACCEPT && name != ACCEPT_LANGUAGE {
            return Err(format!(
                "Line {}: only Accept and Accept-Language are supported.",
                index + 1
            ));
        }
        let value = HeaderValue::from_str(value.trim())
            .map_err(|_| format!("Line {}: invalid header value.", index + 1))?;
        if headers.insert(name, value).is_some() {
            return Err(format!("Line {}: duplicate header.", index + 1));
        }
    }
    Ok(headers)
}

pub fn save_web_fetch_settings(settings: &WebFetchSettings) -> Result<(), String> {
    use std::io::Write;
    if settings.user_agent.len() > 512 || settings.headers.len() > 8 * 1024 {
        return Err("The User-Agent or headers are too long.".into());
    }
    if !settings.user_agent.trim().is_empty() {
        reqwest::header::HeaderValue::from_str(settings.user_agent.trim())
            .map_err(|_| "Invalid User-Agent.".to_string())?;
    }
    parse_fetch_headers(&settings.headers)?;
    let path = web_fetch_settings_path().ok_or("Application data directory unavailable")?;
    let dir = path.parent().ok_or("Invalid settings path")?;
    std::fs::create_dir_all(dir).map_err(|_| "Cannot create settings directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot write web settings")?;
    let clean = WebFetchSettings {
        user_agent: settings.user_agent.trim().into(),
        headers: settings.headers.clone(),
    };
    tmp.write_all(
        serde_json::to_string(&clean)
            .map_err(|_| "Cannot write web settings")?
            .as_bytes(),
    )
    .and_then(|_| tmp.as_file().sync_all())
    .map_err(|_| "Cannot write web settings")?;
    tmp.persist(&path).map_err(|_| "Cannot save web settings")?;
    Ok(())
}

fn web_fetch_headers(settings: &WebFetchSettings) -> reqwest::header::HeaderMap {
    let mut headers = parse_fetch_headers(&settings.headers).unwrap_or_default();
    headers
        .entry(reqwest::header::ACCEPT)
        .or_insert(reqwest::header::HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        ));
    headers.entry(reqwest::header::ACCEPT_LANGUAGE).or_insert(
        reqwest::header::HeaderValue::from_static("en-US,en;q=0.9,es;q=0.8"),
    );
    headers
}

pub(super) async fn fetch_clean_text(raw_url: &str) -> Result<String, String> {
    let custom = load_web_fetch_settings();
    let mut url = match reqwest::Url::parse(raw_url) {
        Ok(u) => u,
        _ => return Err("Error: invalid public HTTP URL".into()),
    };
    // Redirects are followed by hand so every hop passes the same public-address checks.
    let mut hops = 0;
    let resp = loop {
        if !(matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none())
        {
            return Err("Error: invalid public HTTP URL".into());
        }
        let Some(host) = url.host_str() else {
            return Err("Error: missing host".into());
        };
        let port = url.port_or_known_default().unwrap_or(0);
        if !matches!(port, 80 | 443) {
            return Err("Error: unsupported web port".into());
        }
        let dns_host = host.trim_matches(&['[', ']'][..]).to_string();
        let addresses = match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tokio::net::lookup_host((dns_host.as_str(), port)),
        )
        .await
        {
            Ok(Ok(addrs)) => addrs.collect::<Vec<_>>(),
            _ => return Err("Error: DNS resolution failed".into()),
        };
        if addresses.is_empty() || addresses.iter().any(|a| !public_web_ip(a.ip())) {
            return Err("Error: non-public destination rejected".into());
        }
        let Ok(client) = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&dns_host, &addresses)
            .user_agent(if custom.user_agent.is_empty() {
                DEFAULT_FETCH_USER_AGENT
            } else {
                custom.user_agent.as_str()
            })
            .timeout(std::time::Duration::from_secs(20))
            .build()
        else {
            return Err("Error initializing HTTP client".into());
        };
        let resp = match client
            .get(url.clone())
            .headers(web_fetch_headers(&custom))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => return Err("Error: HTTP request failed".into()),
        };
        if resp.status().is_redirection() {
            let next = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|loc| url.join(loc).ok());
            hops += 1;
            match next {
                Some(next) if hops <= 5 => {
                    url = next;
                    continue;
                }
                _ => {
                    return Err(format!(
                        "Error: HTTP {} (too many or invalid redirects)",
                        resp.status()
                    ))
                }
            }
        }
        break resp;
    };
    if !resp.status().is_success() {
        let status = resp.status();
        // Tell the model not to burn rounds retrying a site that refuses automated reads.
        let hint = status_hint(status.as_u16());
        return Err(format!("Error: HTTP {status}{hint}"));
    }
    let (body, cut) = match read_web_body(resp, WEB_BODY_LIMIT).await {
        Ok(read) => read,
        Err(e) => return Err(format!("Error: {e}")),
    };
    // The notice goes first: the end of a long page is dropped below.
    let (raw, notice) = if cut {
        (
            trim_cut_html(&body),
            "[Page over 8 MiB: only its first part was read, so content may be missing. If what you need is not here, use another source or open the page with the browser]\n\n",
        )
    } else {
        (body.as_str(), "")
    };
    let combined = format!(
        "{notice}{}{}{}",
        docs::extract_product_prices(raw),
        docs::extract_html_page_meta(raw),
        docs::html_to_clean_markdown(raw)
    );
    Ok(if combined.len() > 16_000 {
        format!(
            "{}... [truncated]",
            &combined[..combined.floor_char_boundary(16_000)]
        )
    } else {
        combined
    })
}

fn unwrap_bing_news_url(raw: &str) -> String {
    let decoded_amp = raw.replace("&amp;", "&");
    if let Some(idx) = decoded_amp.find("url=") {
        let rest = &decoded_amp[idx + 4..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let mut out = Vec::with_capacity(encoded.len());
        let bytes = encoded.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let (Ok(s), Ok(v)) = (
                    std::str::from_utf8(&bytes[i + 1..i + 3]),
                    u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16),
                ) {
                    let _ = s;
                    out.push(v);
                    i += 3;
                    continue;
                }
            } else if bytes[i] == b'+' {
                out.push(b' ');
                i += 1;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        }
        let unescaped = String::from_utf8_lossy(&out).to_string();
        if unescaped.starts_with("http://") || unescaped.starts_with("https://") {
            return unescaped;
        }
    }
    decoded_amp
}

fn parse_rss_search_results(xml: &str, max_items: usize) -> Vec<String> {
    let re_item =
        regex::Regex::new(r"(?is)<item\b[^>]*>(.*?)</item>").expect("static regex is valid");
    let re_title =
        regex::Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>").expect("static regex is valid");
    let re_link =
        regex::Regex::new(r"(?is)<link\b[^>]*>(.*?)</link>").expect("static regex is valid");
    let re_pub =
        regex::Regex::new(r"(?is)<pubDate\b[^>]*>(.*?)</pubDate>").expect("static regex is valid");
    let re_desc = regex::Regex::new(r"(?is)<description\b[^>]*>(.*?)</description>")
        .expect("static regex is valid");
    let re_tags = regex::Regex::new(r"<[^>]+>").expect("static regex is valid");

    let clean_field = |raw: &str| -> String {
        let no_cdata = raw
            .trim()
            .trim_start_matches("<![CDATA[")
            .trim_end_matches("]]>");
        let stripped = re_tags.replace_all(no_cdata, " ");
        stripped
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&apos;", "'")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };

    let mut results = Vec::new();
    for cap in re_item.captures_iter(xml) {
        let block = &cap[1];
        let title = re_title
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default();
        let raw_link = re_link
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default();
        if title.is_empty() || raw_link.is_empty() {
            continue;
        }
        let link = unwrap_bing_news_url(&raw_link);
        let pub_date = re_pub
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default();
        let desc: String = re_desc
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default()
            .chars()
            .take(220)
            .collect();

        let date_part = if pub_date.is_empty() {
            String::new()
        } else {
            format!(" ({pub_date})")
        };
        let desc_part = if desc.is_empty() {
            String::new()
        } else {
            format!(" — {desc}")
        };
        results.push(format!("- [{title}]({link}){date_part}{desc_part}"));
        if results.len() >= max_items {
            break;
        }
    }
    results
}

/// The results of a DuckDuckGo Lite page, as Markdown: the instant answer (when there is one) and
/// the numbered results, without the region and date menus before them or the sponsored links.
/// Empty when the page holds no numbered result.
fn ddg_lite_results(page: &str) -> String {
    let lines: Vec<&str> = page.lines().collect();
    let is_number = |line: &str| {
        let line = line.trim();
        line.len() > 1
            && line.ends_with('.')
            && line[..line.len() - 1].chars().all(|c| c.is_ascii_digit())
    };
    let Some(first_result) = lines.iter().position(|l| is_number(l)) else {
        return String::new();
    };
    let start = lines[..first_result]
        .iter()
        .position(|l| l.trim_start().starts_with("Zero-click info:"))
        .unwrap_or(first_result);
    let mut out: Vec<&str> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    fn flush<'a>(block: &mut Vec<&'a str>, out: &mut Vec<&'a str>) {
        let sponsored = block
            .iter()
            .any(|l| l.contains("duckduckgo.com/y.js") || l.contains("(Sponsored link"));
        if !sponsored {
            out.append(block);
        }
        block.clear();
    }
    for line in &lines[start..] {
        if is_number(line) {
            flush(&mut block, &mut out);
        }
        if !line.trim().is_empty() {
            block.push(line);
        }
    }
    flush(&mut block, &mut out);
    if !out.iter().any(|l| is_number(l)) {
        return String::new();
    }
    out.join("\n")
}

pub(super) async fn web_search_ddg(query: &str) -> Result<String, String> {
    let Ok(client) = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return Err("Could not initialise the HTTP client.".into());
    };

    // 1. Try DuckDuckGo Lite first
    if let Ok(resp) = client
        .get("https://lite.duckduckgo.com/lite/")
        .query(&[("q", query)])
        .send()
        .await
    {
        if resp.status().is_success() {
            let raw = bounded_web_text(resp).await.unwrap_or_default();
            let page = docs::html_to_clean_markdown(&raw);
            let low = page.to_lowercase();
            let blocked = low.contains("bots use duckduckgo") || low.contains("anomaly.js");
            let cleaned = if blocked {
                String::new()
            } else {
                ddg_lite_results(&page)
            };
            if cleaned.len() >= 150 && cleaned.contains("http") {
                return Ok(if cleaned.len() > 10_000 {
                    let end = cleaned.floor_char_boundary(10_000);
                    format!("{}... [truncated]", &cleaned[..end])
                } else {
                    cleaned
                });
            }
        }
    }

    // The engines below know less, and for products often answer something else: a model that is
    // told so looks for another way instead of concluding that there is nothing.
    let warning = "[The main search engine did not answer, maybe because of too many searches in a short time. These results come from another one and may have nothing to do with the query. If they do not help, do not repeat the search: open the site you need and use its own search.]";

    // 2. Fallback: Bing News RSS + Bing Web RSS (clean XML with direct unwrapped URLs)
    let mut combined: Vec<String> = Vec::new();
    for (label, endpoint) in [
        ("Noticias (Bing News)", "https://www.bing.com/news/search"),
        ("Web (Bing)", "https://www.bing.com/search"),
    ] {
        if let Ok(resp) = client
            .get(endpoint)
            .query(&[("q", query), ("format", "rss")])
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(xml) = bounded_web_text(resp).await {
                    let items = parse_rss_search_results(&xml, 8);
                    if !items.is_empty() {
                        combined.push(format!("### {label}\n{}", items.join("\n")));
                    }
                }
            }
        }
    }

    if !combined.is_empty() {
        return Ok(format!("{warning}\n\n{}", combined.join("\n\n")));
    }

    // 3. Last-resort fallback: Google News RSS
    if let Ok(resp) = client
        .get("https://news.google.com/rss/search")
        .query(&[
            ("q", query),
            ("hl", "en-US"),
            ("gl", "US"),
            ("ceid", "US:en"),
        ])
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(xml) = bounded_web_text(resp).await {
                let items = parse_rss_search_results(&xml, 10);
                if !items.is_empty() {
                    return Ok(format!(
                        "{warning}\n\n### Noticias (Google News)\n{}",
                        items.join("\n")
                    ));
                }
            }
        }
    }

    Ok(format!(
        "{warning}\n\nNo web results available for '{query}'."
    ))
}

/// What the model should do differently after a refused or missing page, so it does not burn
/// rounds retrying or guessing variants of the same address.
fn status_hint(status: u16) -> &'static str {
    match status {
        401 | 403 | 429 => " - the site blocks automated fetches; do not retry fetch_url on this URL. Open it with the browser if it is essential (enable it with enable_tools {\"names\":[\"browser_action\"]} if it is not loaded, then browser_action navigate and read the page), otherwise use another source or web_search",
        404 | 410 => " - this address does not exist; do not guess variants of it or add query strings. Find the real address first: open the parent page or the repository's file listing, or use web_search with plain keywords",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_pages_tell_the_model_not_to_guess_variants() {
        assert!(super::status_hint(404).contains("does not exist"));
        assert!(super::status_hint(410).contains("do not guess"));
        assert!(super::status_hint(403).contains("blocks automated fetches"));
        assert_eq!(super::status_hint(500), "");
    }

    use super::*;

    async fn local_response(body: &'static str) -> reqwest::Response {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0u8; 4096]).await;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        });
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn an_oversized_page_is_cut_instead_of_lost() {
        let read = read_web_body(local_response("0123456789").await, 4).await;
        assert_eq!(read, Ok(("0123".to_string(), true)));
        // Exactly at the limit nothing is missing.
        let read = read_web_body(local_response("0123456789").await, 10).await;
        assert_eq!(read, Ok(("0123456789".to_string(), false)));
    }

    #[test]
    fn a_cut_page_does_not_leak_code_as_text() {
        let head = "<script>a()</script><p>News</p>";
        for tail in [
            "<script>var x = 1 > 0;",
            "<script>const tpl = '<style>.a{}</style>'; window.data = 1 > 0;",
            "<STYLE>.a{",
            "<a href=\"https://x",
            "</scr",
            "<",
        ] {
            assert_eq!(trim_cut_html(&format!("{head}{tail}")), head, "{tail}");
        }
        let whole = "<p>News</p> and more";
        assert_eq!(trim_cut_html(whole), whole);
        assert_eq!(trim_cut_html(""), "");
    }

    #[test]
    fn a_script_that_mentions_other_closing_tags_is_dropped_whole() {
        let page = "<script>a('<svg></svg>', '</style>'); leak()</script><p>News</p>\
            <svg><style>.b{}</style><path/></svg><p>More</p>";
        assert_eq!(docs::html_to_clean_markdown(page), "News\nMore");
    }

    /// Reads a real page over 2 MiB: `cargo test --lib heavy_front_page -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn heavy_front_page_is_read() {
        let start = std::time::Instant::now();
        let text = fetch_clean_text("https://cnnespanol.cnn.com/")
            .await
            .unwrap();
        println!("{:?}\n{text}", start.elapsed());
        assert!(text.len() > 1_000);
        assert!(!text.contains("window."), "code read as text");
    }

    #[test]
    fn ddg_lite_results_drop_the_menus_and_sponsored_links() {
        let page = "Search at DuckDuckGo\nAll Regions\nArgentina\nAny Time\nPast Day\n\
            Zero-click info: [Rust](https://en.wikipedia.org/wiki/Rust)\nA language.\n\
            1.\n[Course](https://duckduckgo.com/y.js?ad_domain=x.com)\n(Sponsored link - [more info](https://duckduckgo.com/help))\nBuy it.\nx.com\n\
            2.\n[Rust](https://rust-lang.org/)\nFast and reliable.\nrust-lang.org\n\
            3.\n[Book](https://doc.rust-lang.org/book/)\nThe book.\ndoc.rust-lang.org/book/";
        let out = ddg_lite_results(page);
        assert!(out.starts_with("Zero-click info:"), "{out}");
        assert!(
            !out.contains("Argentina") && !out.contains("Past Day"),
            "{out}"
        );
        assert!(
            !out.contains("y.js") && !out.contains("Sponsored") && !out.contains("Buy it"),
            "{out}"
        );
        assert!(
            out.contains("2.\n[Rust](https://rust-lang.org/)\nFast and reliable."),
            "{out}"
        );
        assert!(
            out.contains("[Book](https://doc.rust-lang.org/book/)"),
            "{out}"
        );
        // A page without numbered results (a block page, a changed layout) yields nothing,
        // so the search falls back to the next engine.
        assert_eq!(ddg_lite_results("DuckDuckGo\nAll Regions\nArgentina"), "");
    }

    #[test]
    fn only_reserved_blocks_of_192_0_are_non_public() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        // 192.0.66.0/24 is ordinary public space (it hosts real news sites).
        assert!(public_web_ip(ip("192.0.66.145")));
        assert!(public_web_ip(ip("192.0.1.1")));
        for blocked in [
            "192.0.0.8",
            "192.0.2.10",
            "192.168.1.1",
            "10.0.0.1",
            "127.0.0.1",
            "198.18.0.1",
            "100.64.1.1",
        ] {
            assert!(!public_web_ip(ip(blocked)), "{blocked}");
        }
    }

    #[test]
    fn only_public_preferences_reach_outgoing_requests() {
        let mut settings = WebFetchSettings {
            headers: "Accept-Language: es".into(),
            ..Default::default()
        };
        let headers = web_fetch_headers(&settings);
        assert_eq!(headers["accept-language"], "es");
        assert_eq!(headers.get_all("accept-language").iter().count(), 1);
        assert!(headers.contains_key("accept"));

        settings.headers = "Authorization: old-value".into();
        assert_eq!(
            web_fetch_headers(&settings),
            web_fetch_headers(&WebFetchSettings::default())
        );
    }

    #[test]
    fn extra_headers_are_validated() {
        assert_eq!(parse_fetch_headers("").unwrap().len(), 0);
        let ok = parse_fetch_headers("Accept: text/plain\n\naccept-language: es").unwrap();
        assert_eq!(ok["accept-language"], "es");
        for name in [
            "Authorization",
            "COOKIE",
            "X-Api-Key",
            "Proxy-Authorization",
            "Referer",
        ] {
            assert!(parse_fetch_headers(&format!("Accept: text/plain\n{name}: private")).is_err());
        }
        assert!(parse_fetch_headers("Accept: text/plain\naccept: text/html").is_err());
        assert!(parse_fetch_headers("no colon").is_err());
        assert!(parse_fetch_headers("Host: evil.example").is_err());
        assert!(parse_fetch_headers("Bad Name: x").is_err());
        assert!(parse_fetch_headers("Accept: a\u{7f}b").is_err());
    }
}
