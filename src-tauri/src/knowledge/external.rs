//! Search in a company's own knowledge services instead of indexing local files: Meilisearch,
//! Qdrant and OpenSearch / Elasticsearch, over their REST APIs.
//!
//! Collections are declared by the administrator in `<data dir>/rag-collections.json`; a
//! workflow only names one (`knowledge_rag` with `mode: "external"` and `collection`), so a
//! workflow author cannot point the server at an arbitrary address or read a collection that
//! was not opened to them. Each collection lists who may query it (`allow`, matched against
//! the person or token that started the run), how to authenticate (a named connection, or an
//! API key read from an environment variable) and, for Qdrant, where to turn the question
//! into a vector (any OpenAI-compatible embeddings endpoint). Indexing the documents is done
//! with the service's own tools; the model used there must be the one named here, or the
//! vectors will not be comparable.
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Embeddings {
    pub url: String,
    pub model: String,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub name: String,
    /// `meilisearch`, `qdrant` or `opensearch` (also Elasticsearch).
    pub provider: String,
    pub url: String,
    /// Index (Meilisearch, OpenSearch) or collection (Qdrant) name.
    pub index: String,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key_header: Option<String>,
    /// Who may query it: `*`, an exact name, or a prefix ending in `*` (`studio:*`, `token:ops-*`).
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default = "default_text_field")]
    pub text_field: String,
    #[serde(default = "default_source_field")]
    pub source_field: String,
    /// A filter sent with every query (provider's own syntax), e.g. Meilisearch `"dept = 'sales'"`.
    #[serde(default)]
    pub filter: Option<Value>,
    #[serde(default)]
    pub embeddings: Option<Embeddings>,
    /// OpenSearch: fields searched (default: all).
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub allow_private_network: bool,
}

fn default_text_field() -> String {
    "text".into()
}

fn default_source_field() -> String {
    "source".into()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub text: String,
    pub source: String,
    pub score: Option<f64>,
}

pub fn config_path() -> std::path::PathBuf {
    crate::loors_data_dir().join("rag-collections.json")
}

pub fn parse_collections(raw: &str) -> Result<Vec<Collection>, String> {
    let list: Vec<Collection> =
        serde_json::from_str(raw).map_err(|e| format!("rag-collections.json is not valid: {e}"))?;
    for c in &list {
        if !matches!(c.provider.as_str(), "meilisearch" | "qdrant" | "opensearch") {
            return Err(format!(
                "collection '{}': unknown provider '{}' (meilisearch, qdrant, opensearch)",
                c.name, c.provider
            ));
        }
        if c.provider == "qdrant" && c.embeddings.is_none() {
            return Err(format!(
                "collection '{}': Qdrant needs \"embeddings\" to turn the question into a vector",
                c.name
            ));
        }
        if c.name.trim().is_empty() || c.index.trim().is_empty() || c.url.trim().is_empty() {
            return Err("every collection needs name, url and index".into());
        }
    }
    Ok(list)
}

pub fn load_collection(name: &str) -> Result<Collection, String> {
    let raw = std::fs::read_to_string(config_path()).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("There is no rag-collections.json in the data directory, so '{name}' is not defined")
        } else {
            format!("Cannot read rag-collections.json: {e}")
        }
    })?;
    // The same answer for "missing" and "not yours" would hide typos; a missing name is reported plainly.
    parse_collections(&raw)?
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| format!("No knowledge collection named '{name}'"))
}

/// Whether `principal` may query a collection with this `allow` list. An empty list allows nobody.
pub fn allowed(allow: &[String], principal: &str) -> bool {
    allow.iter().any(|rule| {
        let rule = rule.trim();
        rule == "*"
            || rule == principal
            || rule
                .strip_suffix('*')
                .is_some_and(|prefix| !prefix.is_empty() && principal.starts_with(prefix))
    })
}

pub fn search_url(c: &Collection) -> String {
    let base = c.url.trim_end_matches('/');
    match c.provider.as_str() {
        "meilisearch" => format!("{base}/indexes/{}/search", c.index),
        "qdrant" => format!("{base}/collections/{}/points/search", c.index),
        _ => format!("{base}/{}/_search", c.index),
    }
}

pub fn search_body(c: &Collection, query: &str, vector: Option<&[f64]>, top_k: usize) -> Value {
    match c.provider.as_str() {
        "meilisearch" => {
            let mut body = json!({"q": query, "limit": top_k, "showRankingScore": true});
            if let Some(filter) = &c.filter {
                body["filter"] = filter.clone();
            }
            body
        }
        "qdrant" => {
            let mut body =
                json!({"vector": vector.unwrap_or(&[]), "limit": top_k, "with_payload": true});
            if let Some(filter) = &c.filter {
                body["filter"] = filter.clone();
            }
            body
        }
        _ => {
            let multi = if c.fields.is_empty() {
                json!({"query": query})
            } else {
                json!({"query": query, "fields": c.fields})
            };
            let search = json!({"multi_match": multi});
            let query = match &c.filter {
                Some(filter) => json!({"bool": {"must": [search], "filter": [filter]}}),
                None => search,
            };
            json!({"size": top_k, "query": query})
        }
    }
}

fn field<'a>(object: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(object, |cur, part| cur.get(part))
}

fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

type HitFields<'a> = (
    Vec<&'a Value>,
    fn(&Value) -> Option<f64>,
    fn(&Value) -> &Value,
);

pub fn parse_hits(c: &Collection, response: &Value) -> Vec<Hit> {
    let (items, score_of, doc_of): HitFields<'_> = match c.provider.as_str() {
        "meilisearch" => (
            response
                .get("hits")
                .and_then(Value::as_array)
                .map(|a| a.iter().collect())
                .unwrap_or_default(),
            |h| h.get("_rankingScore").and_then(Value::as_f64),
            |h| h,
        ),
        "qdrant" => (
            response
                .get("result")
                .and_then(Value::as_array)
                .map(|a| a.iter().collect())
                .unwrap_or_default(),
            |h| h.get("score").and_then(Value::as_f64),
            |h| h.get("payload").unwrap_or(&Value::Null),
        ),
        _ => (
            response
                .pointer("/hits/hits")
                .and_then(Value::as_array)
                .map(|a| a.iter().collect())
                .unwrap_or_default(),
            |h| h.get("_score").and_then(Value::as_f64),
            |h| h.get("_source").unwrap_or(&Value::Null),
        ),
    };
    items
        .into_iter()
        .filter_map(|item| {
            let doc = doc_of(item);
            let text = field(doc, &c.text_field)
                .map(as_text)
                .filter(|t| !t.trim().is_empty())?;
            let source = field(doc, &c.source_field)
                .map(as_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| c.name.clone());
            Some(Hit {
                text,
                source,
                score: score_of(item),
            })
        })
        .collect()
}

/// The hits as the text a model node receives in `{{rag_context}}`, cut at `max_chars`.
pub fn format_hits(hits: &[Hit], max_chars: usize) -> String {
    let mut out = String::new();
    for hit in hits {
        let score = hit
            .score
            .map(|s| format!(" (relevance={s:.3})"))
            .unwrap_or_default();
        let block = format!(
            "### {}{score}\n```\n{}\n```\n\n",
            hit.source,
            hit.text.trim()
        );
        if out.chars().count() + block.chars().count() > max_chars {
            let room = max_chars.saturating_sub(out.chars().count());
            if room > 200 {
                out.push_str(&block.chars().take(room).collect::<String>());
            }
            break;
        }
        out.push_str(&block);
    }
    out
}

async fn authorization(
    connection: &Option<String>,
    api_key_env: &Option<String>,
    header: Option<&str>,
    url: &reqwest::Url,
) -> Result<Option<(String, String)>, String> {
    if let Some(id) = connection.as_deref().filter(|c| !c.trim().is_empty()) {
        return match crate::connections::authorization_for(id.trim(), url).await? {
            Some(value) => Ok(Some(("Authorization".to_string(), value))),
            None => Err(format!(
                "Connection '{id}' is not allowed to talk to {}",
                url.host_str().unwrap_or("")
            )),
        };
    }
    if let Some(var) = api_key_env.as_deref().filter(|v| !v.trim().is_empty()) {
        let key = std::env::var(var.trim())
            .map_err(|_| format!("The environment variable {var} (API key) is not set"))?;
        let name = header.unwrap_or("Authorization");
        let value = if name.eq_ignore_ascii_case("authorization") {
            format!("Bearer {key}")
        } else {
            key
        };
        return Ok(Some((name.to_string(), value)));
    }
    Ok(None)
}

async fn post_json(
    url: &str,
    auth: &Option<(String, String)>,
    body: &Value,
    allow_private: bool,
) -> Result<Value, String> {
    let outbound = crate::engine::executor::Outbound::new(allow_private);
    let url = outbound.check(url).await?;
    let client = outbound
        .client(reqwest::Client::builder().timeout(REQUEST_TIMEOUT))
        .map_err(|e| format!("Cannot create the HTTP client: {e}"))?;
    let mut request = client.post(url).json(body);
    if let Some((name, value)) = auth {
        request = request.header(name.as_str(), value.as_str());
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| format!("The knowledge service did not answer: {e}"))?;
    let status = response.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("The knowledge service's answer was cut: {e}"))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err("The knowledge service's answer is too large".into());
        }
    }
    if !status.is_success() {
        let why: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
        return Err(format!("The knowledge service answered {status}: {why}"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("The knowledge service's answer is not JSON: {e}"))
}

async fn embed(e: &Embeddings, query: &str, allow_private: bool) -> Result<Vec<f64>, String> {
    let url = crate::engine::executor::validate_outbound_http_url(&e.url, allow_private).await?;
    let auth = authorization(&e.connection, &e.api_key_env, None, &url).await?;
    let response = post_json(
        url.as_str(),
        &auth,
        &json!({"model": e.model, "input": query}),
        allow_private,
    )
    .await?;
    let vector: Vec<f64> = response
        .pointer("/data/0/embedding")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if vector.is_empty() {
        return Err("The embeddings service returned no vector".into());
    }
    Ok(vector)
}

/// Queries a collection on behalf of `principal` and returns the context text.
pub async fn search(
    c: &Collection,
    principal: &str,
    query: &str,
    top_k: usize,
    max_chars: usize,
) -> Result<String, String> {
    if !allowed(&c.allow, principal) {
        return Err(format!(
            "'{principal}' is not allowed to query the collection '{}'",
            c.name
        ));
    }
    if query.trim().is_empty() {
        return Err("The knowledge query is empty".into());
    }
    let allow_private = crate::engine::executor::private_network_allowed(c.allow_private_network);
    let vector = match (&c.provider[..], &c.embeddings) {
        ("qdrant", Some(e)) => Some(embed(e, query, allow_private).await?),
        _ => None,
    };
    let url = search_url(c);
    let parsed =
        reqwest::Url::parse(&url).map_err(|_| "The collection's url is not valid".to_string())?;
    let default_header = match c.provider.as_str() {
        "qdrant" => Some("api-key"),
        _ => None,
    };
    let auth = authorization(
        &c.connection,
        &c.api_key_env,
        c.api_key_header.as_deref().or(default_header),
        &parsed,
    )
    .await?;
    let body = search_body(c, query, vector.as_deref(), top_k.clamp(1, 50));
    let response = post_json(&url, &auth, &body, allow_private).await?;
    let hits = parse_hits(c, &response);
    if hits.is_empty() {
        return Ok(String::new());
    }
    Ok(format_hits(&hits, max_chars.max(200)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn collection(provider: &str, url: &str) -> Collection {
        parse_collections(&json!([{
            "name": "policies", "provider": provider, "url": url, "index": "docs", "allow": ["studio:*", "token:ops"],
            "textField": "body", "sourceField": "meta.file", "allowPrivateNetwork": true,
            "embeddings": {"url": format!("{url}/v1/embeddings"), "model": "emb-1"}
        }]).to_string()).unwrap().remove(0)
    }

    /// Answers every request with `reply` and keeps the requests it saw.
    async fn serve(replies: Vec<Value>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            let mut n = 0;
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 65536];
                let mut len = 0;
                loop {
                    let read = stream.read(&mut buf[len..]).await.unwrap_or(0);
                    len += read;
                    let text = String::from_utf8_lossy(&buf[..len]).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let wanted = text[..split]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if len >= split + 4 + wanted || read == 0 {
                            break;
                        }
                    } else if read == 0 {
                        break;
                    }
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..len]).to_string());
                let body = replies[n.min(replies.len() - 1)].to_string();
                n += 1;
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        (url, seen)
    }

    #[test]
    fn collections_are_validated_and_access_is_by_who_started_the_run() {
        assert!(parse_collections(
            r#"[{"name":"a","provider":"solr","url":"http://x","index":"i"}]"#
        )
        .unwrap_err()
        .contains("unknown provider"));
        assert!(parse_collections(
            r#"[{"name":"a","provider":"qdrant","url":"http://x","index":"i"}]"#
        )
        .unwrap_err()
        .contains("embeddings"));
        assert!(parse_collections(
            r#"[{"name":"","provider":"meilisearch","url":"http://x","index":"i"}]"#
        )
        .is_err());
        let allow = vec!["studio:*".to_string(), "token:ops".to_string()];
        assert!(allowed(&allow, "studio:ana") && allowed(&allow, "token:ops"));
        assert!(
            !allowed(&allow, "token:ops2") && !allowed(&allow, "local") && !allowed(&allow, "")
        );
        assert!(
            allowed(&["*".into()], "anyone")
                && !allowed(&[], "anyone")
                && !allowed(&["*x".into()], "ax"),
            "a bare * prefix would allow everybody"
        );
    }

    #[test]
    fn each_provider_gets_its_own_request_and_its_hits_are_read_back() {
        let mut meili = collection("meilisearch", "http://m:7700/");
        meili.filter = Some(json!("dept = 'sales'"));
        assert_eq!(search_url(&meili), "http://m:7700/indexes/docs/search");
        assert_eq!(
            search_body(&meili, "refund", None, 3),
            json!({"q": "refund", "limit": 3, "showRankingScore": true, "filter": "dept = 'sales'"})
        );
        let hits = parse_hits(
            &meili,
            &json!({"hits": [{"body": "Refunds within 30 days", "meta": {"file": "policy.pdf"}, "_rankingScore": 0.91}, {"nobody": 1}]}),
        );
        assert_eq!(
            hits,
            [Hit {
                text: "Refunds within 30 days".into(),
                source: "policy.pdf".into(),
                score: Some(0.91)
            }]
        );

        let qdrant = collection("qdrant", "http://q:6333");
        assert_eq!(
            search_url(&qdrant),
            "http://q:6333/collections/docs/points/search"
        );
        assert_eq!(
            search_body(&qdrant, "x", Some(&[0.1, 0.2]), 2),
            json!({"vector": [0.1, 0.2], "limit": 2, "with_payload": true})
        );
        let hits = parse_hits(
            &qdrant,
            &json!({"result": [{"score": 0.5, "payload": {"body": "t", "meta": {"file": "a"}}}]}),
        );
        assert_eq!((hits[0].source.as_str(), hits[0].score), ("a", Some(0.5)));

        let mut os = collection("opensearch", "http://o:9200");
        os.fields = vec!["body".into()];
        os.filter = Some(json!({"term": {"dept": "sales"}}));
        assert_eq!(search_url(&os), "http://o:9200/docs/_search");
        let body = search_body(&os, "q", None, 4);
        assert_eq!(body["size"], json!(4));
        assert_eq!(
            body["query"]["bool"]["filter"][0],
            json!({"term": {"dept": "sales"}})
        );
        assert_eq!(
            body["query"]["bool"]["must"][0]["multi_match"]["fields"],
            json!(["body"])
        );
        let hits = parse_hits(
            &os,
            &json!({"hits": {"hits": [{"_score": 2.0, "_source": {"body": "b"}}]}}),
        );
        assert_eq!(
            (hits[0].source.as_str(), hits[0].text.as_str()),
            ("policies", "b"),
            "no source field falls back to the collection name"
        );
    }

    #[test]
    fn context_is_cut_at_the_limit_without_splitting_the_first_hit_to_nothing() {
        let hit = |n: usize| Hit {
            text: "x".repeat(n),
            source: "s".into(),
            score: Some(0.5),
        };
        assert!(
            format_hits(&[hit(100), hit(100)], 10_000)
                .matches("### s")
                .count()
                == 2
        );
        let cut = format_hits(&[hit(100), hit(1000)], 700);
        assert!(
            cut.chars().count() <= 700 && cut.matches("### s").count() == 2,
            "{}",
            cut.len()
        );
        assert_eq!(format_hits(&[hit(900)], 300).matches("### s").count(), 1);
        assert!(format_hits(&[], 100).is_empty());
    }

    #[tokio::test]
    async fn a_search_goes_to_the_service_with_the_key_and_refuses_people_it_was_not_opened_to() {
        let (url, seen) = serve(vec![json!({"hits": [{"body": "Refunds within 30 days", "meta": {"file": "policy.pdf"}, "_rankingScore": 0.8}]})]).await;
        std::env::set_var("LOORS_TEST_RAG_KEY", "k-123");
        let mut c = collection("meilisearch", &url);
        c.api_key_env = Some("LOORS_TEST_RAG_KEY".into());
        let text = search(&c, "studio:ana", "refund policy", 3, 4000)
            .await
            .unwrap();
        assert!(
            text.contains("policy.pdf")
                && text.contains("Refunds within 30 days")
                && text.contains("0.800"),
            "{text}"
        );
        let request = seen.lock().unwrap()[0].to_lowercase();
        assert!(
            request.starts_with("post /indexes/docs/search")
                && request.contains("authorization: bearer k-123")
                && request.contains("\"q\":\"refund policy\""),
            "{request}"
        );
        let before = seen.lock().unwrap().len();
        let denied = search(&c, "token:intern", "refund", 3, 4000)
            .await
            .unwrap_err();
        assert!(
            denied.contains("not allowed") && seen.lock().unwrap().len() == before,
            "a refused person never reaches the service"
        );
        assert!(search(&c, "studio:ana", "  ", 3, 4000)
            .await
            .unwrap_err()
            .contains("empty"));
        std::env::remove_var("LOORS_TEST_RAG_KEY");
    }

    #[tokio::test]
    async fn qdrant_embeds_the_question_first_and_searches_with_the_vector() {
        let (url, seen) = serve(vec![json!({"data": [{"embedding": [0.25, 0.5, 0.75]}]}), json!({"result": [{"score": 0.7, "payload": {"body": "found", "meta": {"file": "f.md"}}}]})]).await;
        let c = collection("qdrant", &url);
        let text = search(&c, "token:ops", "where", 2, 4000).await.unwrap();
        assert!(text.contains("found") && text.contains("f.md"), "{text}");
        let requests = seen.lock().unwrap().clone();
        assert!(
            requests[0].contains("/v1/embeddings")
                && requests[0].contains("\"model\":\"emb-1\"")
                && requests[0].contains("\"input\":\"where\""),
            "{}",
            requests[0]
        );
        assert!(
            requests[1].contains("/collections/docs/points/search")
                && requests[1].contains("[0.25,0.5,0.75]"),
            "{}",
            requests[1]
        );
    }

    #[tokio::test]
    async fn service_errors_and_private_addresses_are_reported_not_hidden() {
        let (url, _) = serve(vec![json!("not an object")]).await;
        let mut c = collection("opensearch", &url);
        assert_eq!(
            search(&c, "token:ops", "q", 3, 1000).await.unwrap(),
            "",
            "no hits is an empty context, not an error"
        );
        c.allow_private_network = false;
        let err = search(&c, "token:ops", "q", 3, 1000).await.unwrap_err();
        assert!(
            !err.is_empty() && !err.contains("not allowed"),
            "a loopback address is refused unless the collection opts in: {err}"
        );
    }

    /// Real services (docker): `LOORS_REAL_RAG=1 cargo test real_services -- --ignored --nocapture`.
    /// Ports and keys come from LOORS_REAL_MEILI_URL / _KEY, LOORS_REAL_QDRANT_URL, LOORS_REAL_OS_URL, LOORS_REAL_EMBED_URL.
    #[tokio::test]
    #[ignore]
    async fn real_services_answer_in_the_shapes_we_parse() {
        let env = |k: &str| std::env::var(k).ok();
        if let Some(url) = env("LOORS_REAL_MEILI_URL") {
            std::env::set_var(
                "LOORS_REAL_MEILI_KEY_VAR",
                env("LOORS_REAL_MEILI_KEY").unwrap_or_default(),
            );
            let mut c = collection("meilisearch", &url);
            c.text_field = "text".into();
            c.api_key_env = Some("LOORS_REAL_MEILI_KEY_VAR".into());
            c.allow_private_network = true;
            c.text_field = "text".into();
            c.source_field = "source".into();
            let text = search(&c, "token:ops", "refunds", 3, 4000).await.unwrap();
            assert!(
                text.contains("policy.pdf") && text.contains("30 days"),
                "meili: {text}"
            );
            c.filter = Some(json!("dept = 'finance'"));
            let text = search(&c, "token:ops", "invoices", 3, 4000).await.unwrap();
            assert!(
                text.contains("finance.pdf") && !text.contains("policy.pdf"),
                "meili filter: {text}"
            );
            println!(
                "meili ok:
{text}"
            );
        }
        if let (Some(url), Some(embed)) =
            (env("LOORS_REAL_QDRANT_URL"), env("LOORS_REAL_EMBED_URL"))
        {
            let mut c = collection("qdrant", &url);
            c.embeddings = Some(Embeddings {
                url: embed,
                model: "m".into(),
                connection: None,
                api_key_env: None,
            });
            c.allow_private_network = true;
            c.text_field = "text".into();
            c.source_field = "source".into();
            let text = search(&c, "token:ops", "refunds", 1, 4000).await.unwrap();
            assert!(text.contains("policy.pdf"), "qdrant: {text}");
            println!(
                "qdrant ok:
{text}"
            );
        }
        if let Some(url) = env("LOORS_REAL_OS_URL") {
            let mut c = collection("opensearch", &url);
            c.allow_private_network = true;
            c.text_field = "text".into();
            c.source_field = "source".into();
            let text = search(&c, "token:ops", "refunds", 3, 4000).await.unwrap();
            assert!(
                text.contains("policy.pdf") && text.contains("30 days"),
                "opensearch: {text}"
            );
            println!(
                "opensearch ok:
{text}"
            );
        }
    }
}
