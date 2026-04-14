//! Project-corpus Qdrant search aligned with `services/ingestion_service/core/qdrant_client.py`:
//! collections named `{prefix}{namespace}` (e.g. `project_default`), payload with `chunk_id`, `text`, `doc_id`.
//!
//! Use the **same** embedding model and vector dimensionality as ingestion when indexing; otherwise
//! scores and recall will not match Python `execute_graph_rag_query`.

use super::retrieval::{PassageHit, VectorRetriever};
use async_trait::async_trait;
use serde::Deserialize;

/// Vector search against ingestion-style project collections in Qdrant (REST API).
#[derive(Debug, Clone)]
pub struct ProjectQdrantVectorRetriever {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    collection_prefix: String,
}

impl ProjectQdrantVectorRetriever {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        collection_prefix: impl Into<String>,
    ) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            client: crate::config::build_runtime_proxy_client("memory.qdrant"),
            base_url,
            api_key,
            collection_prefix: collection_prefix.into(),
        }
    }

    fn collection_name(&self, namespace: &str) -> String {
        format!("{}{}", self.collection_prefix, namespace)
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut r = self
            .client
            .request(method, format!("{}{}", self.base_url, path));
        if let Some(ref key) = self.api_key {
            r = r.header("api-key", key);
        }
        r
    }
}

#[derive(Debug, Deserialize)]
struct SearchApiResponse {
    result: Vec<SearchPoint>,
}

#[derive(Debug, Deserialize)]
struct SearchPoint {
    score: f64,
    payload: Option<serde_json::Value>,
}

fn hit_from_point(p: SearchPoint) -> Option<PassageHit> {
    let pl = p.payload?;
    let chunk_id = pl
        .get("chunk_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if chunk_id.is_empty() {
        return None;
    }
    Some(PassageHit {
        chunk_id,
        text: pl
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        doc_id: pl
            .get("doc_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        score: p.score,
    })
}

#[async_trait]
impl VectorRetriever for ProjectQdrantVectorRetriever {
    async fn search_by_embedding(
        &self,
        namespace: &str,
        query_embedding: &[f32],
        limit: usize,
    ) -> anyhow::Result<Vec<PassageHit>> {
        if query_embedding.is_empty() {
            return Ok(vec![]);
        }

        let collection = self.collection_name(namespace);
        let path = format!(
            "/collections/{}/points/search",
            urlencoding::encode(&collection)
        );

        let body = serde_json::json!({
            "vector": query_embedding,
            "limit": limit.max(1),
            "with_payload": true,
        });

        let resp = self
            .request(reqwest::Method::POST, &path)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant project search failed ({status}): {text}");
        }

        let text = resp.text().await?;
        let parsed: SearchApiResponse = serde_json::from_str(&text)?;

        Ok(parsed
            .result
            .into_iter()
            .filter_map(hit_from_point)
            .collect())
    }
}
