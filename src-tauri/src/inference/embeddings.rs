//! Text turned into vectors for semantic search, with a cache per workspace.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub fn normalize_l2(mut v: Vec<f32>) -> Vec<f32> {
    let norm_sq: f32 = v.iter().map(|x| x * x).sum();
    if norm_sq > 1e-12 {
        let inv = 1.0 / norm_sq.sqrt();
        for x in &mut v {
            *x *= inv;
        }
    }
    v
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

pub fn chunk_text_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    hex::encode(digest)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct VectorCacheFile {
    version: u32,
    model: String,
    vectors: HashMap<String, Vec<f32>>,
}

pub(super) fn parse_embedding_response(
    val: &serde_json::Value,
    expected: usize,
) -> Result<Vec<Vec<f32>>, String> {
    let arr = val
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| val.as_array())
        .ok_or_else(|| "Invalid embeddings response (missing 'data' field).".to_string())?;
    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(arr.len());
    for (fallback_idx, item) in arr.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(fallback_idx);
        let vec_raw = item
            .get("embedding")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Embedding item without a numeric vector.".to_string())?;
        let vec: Vec<f32> = vec_raw
            .iter()
            .map(|n| n.as_f64().map(|f| f as f32).filter(|f| f.is_finite()))
            .collect::<Option<_>>()
            .ok_or("The embedding contains a non-numeric or out-of-range value.")?;
        if vec.is_empty() {
            return Err("The provider returned an empty embedding vector.".into());
        }
        indexed.push((idx, normalize_l2(vec)));
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    if indexed
        .iter()
        .enumerate()
        .any(|(i, (idx, v))| i != *idx || v.len() != indexed[0].1.len())
    {
        return Err("Inconsistent indices or dimensions in the embeddings batch.".into());
    }
    let vectors: Vec<Vec<f32>> = indexed.into_iter().map(|(_, v)| v).collect();
    if vectors.len() != expected {
        return Err(format!(
            "Number of embeddings returned ({}) does not match the batch sent ({expected}).",
            vectors.len()
        ));
    }
    Ok(vectors)
}

async fn embed_texts_local_gguf(
    binary_path: &Path,
    model_path: &Path,
    inputs: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if !binary_path.is_file() {
        return Err(format!(
            "llama-server runtime not found at '{}'.",
            binary_path.display()
        ));
    }
    if !model_path.is_file() {
        return Err(format!(
            "GGUF embeddings model not found at '{}'.",
            model_path.display()
        ));
    }
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Could not assign a local port for embeddings: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Could not read the local port: {e}"))?
        .port();
    drop(listener);

    let mut cmd = crate::host_env::host(Command::new(binary_path));
    cmd.arg("-m")
        .arg(model_path)
        .args([
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--embeddings",
            "-ngl",
            "99",
            "-c",
            "2048",
            "-b",
            "512",
            "-ub",
            "512",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start llama-server --embeddings: {e}"))?;

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Local HTTP client error: {e}"))?;

    let health_url = format!("http://127.0.0.1:{port}/health");
    let mut ready = false;
    for _ in 0..100 {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "llama-server --embeddings exited unexpectedly ({status})."
            ));
        }
        if let Ok(resp) = client.get(&health_url).send().await {
            if resp.status().is_success() {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !ready {
        let _ = child.kill().await;
        return Err("Timed out waiting for llama-server --embeddings.".into());
    }

    let emb_url = format!("http://127.0.0.1:{port}/v1/embeddings");
    let mut all_vecs = Vec::with_capacity(inputs.len());
    for batch in inputs.chunks(32) {
        let resp = client
            .post(&emb_url)
            .json(&serde_json::json!({ "input": batch }))
            .send()
            .await
            .map_err(|e| format!("Could not call the local /v1/embeddings: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let _ = child.kill().await;
            return Err(format!(
                "llama-server /v1/embeddings returned HTTP {status}."
            ));
        }
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid JSON from local embeddings: {e}"))?;
        all_vecs.extend(parse_embedding_response(&val, batch.len())?);
    }

    let _ = child.kill().await;
    Ok(all_vecs)
}

/// Computes and caches L2-normalized embedding vectors in `.loors/rag-vectors.json`
/// keyed by SHA-256 of each text, only requesting uncached items.
pub async fn embed_with_workspace_cache(
    workspace: &Path,
    model_spec: &str,
    binary_path: Option<&Path>,
    texts: &[String],
) -> Result<HashMap<String, Vec<f32>>, String> {
    let trimmed_model = model_spec.trim();
    if trimmed_model.is_empty() || texts.is_empty() {
        return Ok(HashMap::new());
    }

    let cache_path =
        crate::tools::resolve_safe_path(&workspace.to_string_lossy(), ".loors/rag-vectors.json")?;
    let mut cache: VectorCacheFile = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<VectorCacheFile>(&raw).ok())
        .filter(|c| c.version == 1 && c.model == trimmed_model)
        .unwrap_or_else(|| VectorCacheFile {
            version: 1,
            model: trimmed_model.to_string(),
            vectors: HashMap::new(),
        });

    let mut missing_pairs: Vec<(String, String)> = Vec::new();
    let mut seen_missing = std::collections::HashSet::new();
    for t in texts {
        let h = chunk_text_hash(t);
        if !cache.vectors.contains_key(&h) && seen_missing.insert(h.clone()) {
            missing_pairs.push((h, t.clone()));
        }
    }

    if !missing_pairs.is_empty() {
        let raw_inputs: Vec<String> = missing_pairs.iter().map(|(_, t)| t.clone()).collect();
        let computed = if crate::inference::cloud::is_cloud_model(trimmed_model) {
            crate::inference::cloud::embed_texts_cloud(trimmed_model, &raw_inputs).await?
        } else {
            let bin = binary_path.ok_or_else(|| {
                "To use a local GGUF embeddings model, install llama.cpp in Runtime.".to_string()
            })?;
            embed_texts_local_gguf(bin, Path::new(trimmed_model), &raw_inputs).await?
        };

        for ((h, _), vec) in missing_pairs.into_iter().zip(computed) {
            cache.vectors.insert(h, vec);
        }

        if cache.vectors.len() > 15_000 {
            let needed: std::collections::HashSet<String> =
                texts.iter().map(|t| chunk_text_hash(t)).collect();
            cache.vectors.retain(|k, _| needed.contains(k));
        }

        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = serde_json::to_string(&cache) {
            if let Some(parent) = cache_path.parent() {
                if let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) {
                    if std::io::Write::write_all(&mut temp, serialized.as_bytes()).is_ok() {
                        let _ = temp.persist(&cache_path);
                    }
                }
            }
        }
    }

    let mut result = HashMap::with_capacity(texts.len());
    for t in texts {
        let h = chunk_text_hash(t);
        if let Some(vec) = cache.vectors.get(&h) {
            result.insert(h, vec.clone());
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_invalid_batches_and_restores_input_order() {
        let response =
            json!({"data": [{"index": 1, "embedding": [0,2]}, {"index": 0, "embedding": [3,0]}]});
        assert_eq!(
            parse_embedding_response(&response, 2).unwrap(),
            vec![vec![1.0, 0.0], vec![0.0, 1.0]]
        );
        for invalid in [
            json!([{"index": 1,"embedding":[1]}]),
            json!([{"embedding":[1,"bad"]}]),
        ] {
            assert!(parse_embedding_response(&invalid, 1).is_err());
        }
    }
}
