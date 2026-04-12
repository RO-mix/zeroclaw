use super::embeddings::EmbeddingProvider;
use super::traits::{Memory, MemoryCategory, MemoryEntry};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::OnceCell;
use uuid::Uuid;

/// Qdrant vector database memory backend.
///
/// Uses Qdrant's REST API for vector storage and semantic search.
/// Requires an embedding provider for converting text to vectors.
///
/// When `use_named_vectors` is enabled, the collection uses named vector
/// fields (`"dense"`, `"sparse"`) which enables hybrid search via RRF fusion.
/// Legacy mode (default) uses a single unnamed vector for backward compatibility.
pub struct QdrantMemory {
    client: reqwest::Client,
    base_url: String,
    collection: String,
    api_key: Option<String>,
    embedder: Arc<dyn EmbeddingProvider>,
    /// Tracks whether collection has been initialized (lazy init for sync factory).
    initialized: OnceCell<()>,
    /// When true, collection uses named vectors ("dense"+"sparse") for hybrid search.
    use_named_vectors: bool,
}

impl QdrantMemory {
    /// Create a new Qdrant memory backend.
    ///
    /// # Arguments
    /// * `url` - Qdrant server URL (e.g., "http://localhost:6333")
    /// * `collection` - Collection name for storing memories
    /// * `api_key` - Optional API key for Qdrant Cloud
    /// * `embedder` - Embedding provider for vector conversion
    pub async fn new(
        url: &str,
        collection: &str,
        api_key: Option<String>,
        embedder: Arc<dyn EmbeddingProvider>,
    ) -> Result<Self> {
        let mem = Self::new_lazy(url, collection, api_key, embedder);
        mem.ensure_collection().await?;
        mem.initialized.set(()).ok();
        Ok(mem)
    }

    /// Create a Qdrant memory backend with lazy initialization.
    ///
    /// Collection will be created on first operation. Use this when calling
    /// from a synchronous context (e.g., the memory factory).
    pub fn new_lazy(
        url: &str,
        collection: &str,
        api_key: Option<String>,
        embedder: Arc<dyn EmbeddingProvider>,
    ) -> Self {
        Self::new_lazy_ex(url, collection, api_key, embedder, false)
    }

    /// Create with explicit named-vectors mode.
    ///
    /// When `named_vectors` is true, the collection uses `"dense"` + `"sparse"`
    /// named vector fields, enabling Qdrant-native RRF hybrid search.
    pub fn new_lazy_ex(
        url: &str,
        collection: &str,
        api_key: Option<String>,
        embedder: Arc<dyn EmbeddingProvider>,
        named_vectors: bool,
    ) -> Self {
        let base_url = url.trim_end_matches('/').to_string();
        let client = crate::config::build_runtime_proxy_client("memory.qdrant");

        Self {
            client,
            base_url,
            collection: collection.to_string(),
            api_key,
            embedder,
            initialized: OnceCell::new(),
            use_named_vectors: named_vectors,
        }
    }

    /// Ensure the collection is initialized (called lazily on first operation).
    async fn ensure_initialized(&self) -> Result<()> {
        self.initialized
            .get_or_try_init(|| async {
                self.ensure_collection().await?;
                Ok::<(), anyhow::Error>(())
            })
            .await?;
        Ok(())
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.request(method, &url);

        if let Some(ref key) = self.api_key {
            req = req.header("api-key", key);
        }

        req.header("Content-Type", "application/json")
    }

    async fn ensure_collection(&self) -> Result<()> {
        let dims = self.embedder.dimensions();
        if dims == 0 {
            tracing::warn!(
                "Qdrant memory using noop embedder (0 dimensions); vector search disabled"
            );
            return Ok(());
        }

        let resp = self
            .request(
                reqwest::Method::GET,
                &format!("/collections/{}", self.collection),
            )
            .send()
            .await;

        match resp {
            Ok(r) if r.status().is_success() => return Ok(()),
            Ok(r) if r.status().as_u16() == 404 => { /* create below */ }
            Ok(r) => {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                anyhow::bail!("Qdrant collection check failed ({status}): {text}");
            }
            Err(e) => {
                anyhow::bail!("Qdrant connection failed: {e}");
            }
        }

        let create_body = if self.use_named_vectors {
            serde_json::json!({
                "vectors": {
                    "dense": {
                        "size": dims,
                        "distance": "Cosine"
                    }
                },
                "sparse_vectors": {
                    "sparse": {
                        "modifier": "idf"
                    }
                }
            })
        } else {
            serde_json::json!({
                "vectors": {
                    "size": dims,
                    "distance": "Cosine"
                }
            })
        };

        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/collections/{}", self.collection),
            )
            .json(&create_body)
            .send()
            .await
            .context("failed to create Qdrant collection")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant collection creation failed ({status}): {text}");
        }

        tracing::info!(
            "Created Qdrant collection '{}' (dims={}, named_vectors={})",
            self.collection,
            dims,
            self.use_named_vectors
        );

        Ok(())
    }

    fn category_to_str(category: &MemoryCategory) -> String {
        match category {
            MemoryCategory::Core => "core".to_string(),
            MemoryCategory::Daily => "daily".to_string(),
            MemoryCategory::Conversation => "conversation".to_string(),
            MemoryCategory::Custom(name) => name.clone(),
        }
    }

    fn parse_category(value: &str) -> MemoryCategory {
        match value {
            "core" => MemoryCategory::Core,
            "daily" => MemoryCategory::Daily,
            "conversation" => MemoryCategory::Conversation,
            other => MemoryCategory::Custom(other.to_string()),
        }
    }

    /// Build a Qdrant Prefetch query body for dense-only search.
    ///
    /// Uses the Query API (v1.10+) with prefetch. When `use_named_vectors`
    /// is enabled, references the `"dense"` named vector explicitly.
    fn build_prefetch_search(
        &self,
        embedding: &[f32],
        limit: usize,
        filter: Option<&serde_json::Value>,
    ) -> serde_json::Value {
        let prefetch = if self.use_named_vectors {
            serde_json::json!({
                "query": embedding,
                "using": "dense",
                "limit": limit * 2
            })
        } else {
            serde_json::json!({
                "query": embedding,
                "limit": limit * 2
            })
        };

        let mut body = serde_json::json!({
            "prefetch": [prefetch],
            "query": { "fusion": "rrf" },
            "limit": limit,
            "with_payload": true
        });

        if let Some(f) = filter {
            body["filter"] = f.clone();
        }

        body
    }

    /// Build a hybrid search query with dense and sparse vectors.
    ///
    /// Requires the collection to have named vectors "dense" and "sparse".
    /// Uses RRF (Reciprocal Rank Fusion) to combine results.
    #[allow(dead_code)]
    fn build_hybrid_search(
        &self,
        dense_embedding: &[f32],
        sparse_indices: &[u32],
        sparse_values: &[f32],
        limit: usize,
        filter: Option<&serde_json::Value>,
        rrf_k: Option<u32>,
    ) -> serde_json::Value {
        let mut body = serde_json::json!({
            "prefetch": [
                {
                    "query": {
                        "indices": sparse_indices,
                        "values": sparse_values
                    },
                    "using": "sparse",
                    "limit": limit * 2
                },
                {
                    "query": dense_embedding,
                    "using": "dense",
                    "limit": limit * 2
                }
            ],
            "limit": limit,
            "with_payload": true
        });

        // Use parameterized RRF if k is specified
        if let Some(k) = rrf_k {
            body["query"] = serde_json::json!({
                "rrf": { "k": k }
            });
        } else {
            body["query"] = serde_json::json!({
                "fusion": "rrf"
            });
        }

        if let Some(f) = filter {
            body["filter"] = f.clone();
        }

        body
    }

    /// Perform a hybrid search combining dense and sparse vectors.
    ///
    /// This method requires the collection to be configured with named vectors.
    /// Falls back to dense-only search if sparse vectors are not available.
    #[allow(dead_code)]
    pub async fn hybrid_recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        _rrf_k: Option<u32>,
    ) -> Result<Vec<MemoryEntry>> {
        self.ensure_initialized().await?;

        let embedding = self.embedder.embed_one(query).await?;
        if embedding.is_empty() {
            return self.list(None, session_id).await;
        }

        let filter = session_id.map(|sid| {
            serde_json::json!({
                "must": [{
                    "key": "session_id",
                    "match": { "value": sid }
                }]
            })
        });

        // For now, use dense-only search since we don't have sparse embeddings.
        // When sparse embeddings are available, use build_hybrid_search instead.
        let search_body = self.build_prefetch_search(&embedding, limit, filter.as_ref());

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/query", self.collection),
            )
            .json(&search_body)
            .send()
            .await;

        let resp = match resp {
            Ok(r) if r.status().is_success() => r,
            _ => {
                let fallback_vector = if self.use_named_vectors {
                    serde_json::json!({ "dense": embedding })
                } else {
                    serde_json::json!(embedding)
                };
                let fallback_body = serde_json::json!({
                    "vector": fallback_vector,
                    "limit": limit,
                    "with_payload": true,
                    "filter": filter,
                });
                self.request(
                    reqwest::Method::POST,
                    &format!("/collections/{}/points/search", self.collection),
                )
                .json(&fallback_body)
                .send()
                .await
                .context("failed to search Qdrant")?
            }
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant hybrid search failed ({status}): {text}");
        }

        self.parse_query_response(resp).await
    }

    /// Upsert a point with both dense and sparse vectors (named-vectors mode).
    ///
    /// The sparse vector uses BM25 indices/values computed externally.
    /// Falls back to dense-only if sparse data is not provided.
    #[allow(dead_code)]
    pub async fn store_hybrid(
        &self,
        key: &str,
        content: &str,
        category: MemoryCategory,
        session_id: Option<&str>,
        sparse_indices: Option<&[u32]>,
        sparse_values: Option<&[f32]>,
        extra_entity_ids: Vec<String>,
        extra_doc_id: Option<String>,
        extra_chunk_id: Option<String>,
    ) -> Result<()> {
        self.ensure_initialized().await?;

        let combined_text = format!("{}\n{}", key, content);
        let embedding = self.embedder.embed_one(&combined_text).await?;
        if embedding.is_empty() {
            anyhow::bail!("Qdrant requires non-zero dimensional embeddings");
        }

        let id = Uuid::new_v4().to_string();
        let timestamp = Utc::now().to_rfc3339();

        let payload = MemoryPayload {
            key: key.to_string(),
            content: content.to_string(),
            category: Self::category_to_str(&category),
            timestamp,
            session_id: session_id.map(str::to_string),
            entity_ids: extra_entity_ids,
            doc_id: extra_doc_id,
            chunk_id: extra_chunk_id,
            section: None,
            headings: Vec::new(),
            namespace: None,
        };

        let _ = self.forget(key).await;

        let vector_value =
            if let (Some(si), Some(sv)) = (sparse_indices, sparse_values) {
                serde_json::json!({
                    "dense": embedding,
                    "sparse": { "indices": si, "values": sv }
                })
            } else if self.use_named_vectors {
                serde_json::json!({ "dense": embedding })
            } else {
                serde_json::json!(embedding)
            };

        let upsert_body = serde_json::json!({
            "points": [{
                "id": id,
                "vector": vector_value,
                "payload": payload
            }]
        });

        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/collections/{}/points", self.collection),
            )
            .query(&[("wait", "true")])
            .json(&upsert_body)
            .send()
            .await
            .context("failed to upsert point to Qdrant")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant hybrid upsert failed ({status}): {text}");
        }

        Ok(())
    }

    /// Retrieve chunks by entity ID from payload filter.
    ///
    /// Scrolls for points whose `entity_ids` payload field contains the given ID.
    #[allow(dead_code)]
    pub async fn get_chunks_by_entity(&self, entity_id: &str) -> Result<Vec<MemoryEntry>> {
        self.ensure_initialized().await?;

        let scroll_body = serde_json::json!({
            "filter": {
                "must": [{
                    "key": "entity_ids",
                    "match": { "any": [entity_id] }
                }]
            },
            "limit": 100,
            "with_payload": true
        });

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/scroll", self.collection),
            )
            .json(&scroll_body)
            .send()
            .await
            .context("failed to scroll Qdrant by entity_id")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant entity scroll failed ({status}): {text}");
        }

        let result: QdrantScrollResult = resp.json().await?;
        Ok(Self::scroll_points_to_entries(result.result.points))
    }

    /// Retrieve specific chunks by their chunk_id payload values.
    #[allow(dead_code)]
    pub async fn get_chunks_by_ids(&self, chunk_ids: &[String]) -> Result<Vec<MemoryEntry>> {
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_initialized().await?;

        let scroll_body = serde_json::json!({
            "filter": {
                "should": chunk_ids.iter().map(|cid| {
                    serde_json::json!({
                        "key": "chunk_id",
                        "match": { "value": cid }
                    })
                }).collect::<Vec<_>>()
            },
            "limit": chunk_ids.len().min(1000),
            "with_payload": true
        });

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/scroll", self.collection),
            )
            .json(&scroll_body)
            .send()
            .await
            .context("failed to scroll Qdrant by chunk_ids")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant chunk_id scroll failed ({status}): {text}");
        }

        let result: QdrantScrollResult = resp.json().await?;
        Ok(Self::scroll_points_to_entries(result.result.points))
    }

    /// Extract entity_ids from a set of memory entries (Direction 2 linking).
    #[allow(dead_code)]
    pub fn extract_entity_ids_from_payloads(
        raw_payloads: &[serde_json::Value],
    ) -> Vec<String> {
        let mut ids = Vec::new();
        for p in raw_payloads {
            if let Some(arr) = p.get("entity_ids").and_then(|v| v.as_array()) {
                for id in arr.iter().filter_map(|v| v.as_str()) {
                    if !ids.contains(&id.to_string()) {
                        ids.push(id.to_string());
                    }
                }
            }
        }
        ids
    }

    /// Parse a Qdrant /query or /search response into MemoryEntry list.
    async fn parse_query_response(&self, resp: reqwest::Response) -> Result<Vec<MemoryEntry>> {
        let text = resp.text().await?;
        let result: QdrantSearchResult = serde_json::from_str(&text).or_else(|_| {
            #[derive(Deserialize)]
            struct QueryResponse {
                result: QueryPoints,
            }
            #[derive(Deserialize)]
            struct QueryPoints {
                points: Vec<QdrantScoredPoint>,
            }
            let qr: QueryResponse = serde_json::from_str(&text)?;
            Ok::<_, serde_json::Error>(QdrantSearchResult {
                result: qr.result.points,
            })
        })?;

        Ok(result
            .result
            .into_iter()
            .filter_map(|point| {
                let payload = point.payload?;
                let id = match &point.id {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    _ => return None,
                };

                Some(MemoryEntry {
                    id,
                    key: payload.key,
                    content: payload.content,
                    category: Self::parse_category(&payload.category),
                    timestamp: payload.timestamp,
                    session_id: payload.session_id,
                    score: Some(point.score),
                    namespace: "default".into(),
                    importance: None,
                    superseded_by: None,
                })
            })
            .collect())
    }

    fn scroll_points_to_entries(points: Vec<QdrantPoint>) -> Vec<MemoryEntry> {
        points
            .into_iter()
            .filter_map(|point| {
                let payload = point.payload?;
                let id = match &point.id {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                Some(MemoryEntry {
                    id,
                    key: payload.key,
                    content: payload.content,
                    category: Self::parse_category(&payload.category),
                    timestamp: payload.timestamp,
                    session_id: payload.session_id,
                    score: None,
                    namespace: "default".into(),
                    importance: None,
                    superseded_by: None,
                })
            })
            .collect()
    }
}

/// Qdrant point payload structure.
///
/// New fields for graph-vector bidirectional linking are all optional/defaulted
/// so that existing points without them deserialize correctly.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MemoryPayload {
    key: String,
    content: String,
    category: String,
    timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    entity_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chunk_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
}

/// Qdrant search result
#[derive(Debug, Deserialize)]
struct QdrantSearchResult {
    result: Vec<QdrantScoredPoint>,
}

#[derive(Debug, Deserialize)]
struct QdrantScoredPoint {
    id: serde_json::Value,
    score: f64,
    payload: Option<MemoryPayload>,
}

/// Qdrant scroll result
#[derive(Debug, Deserialize)]
struct QdrantScrollResult {
    result: QdrantScrollPoints,
}

#[derive(Debug, Deserialize)]
struct QdrantScrollPoints {
    points: Vec<QdrantPoint>,
}

#[derive(Debug, Deserialize)]
struct QdrantPoint {
    id: serde_json::Value,
    payload: Option<MemoryPayload>,
}

#[async_trait]
impl Memory for QdrantMemory {
    fn name(&self) -> &str {
        "qdrant"
    }

    async fn store(
        &self,
        key: &str,
        content: &str,
        category: MemoryCategory,
        session_id: Option<&str>,
    ) -> Result<()> {
        self.ensure_initialized().await?;

        // Generate embedding for the content
        let combined_text = format!("{}\n{}", key, content);
        let embedding = self.embedder.embed_one(&combined_text).await?;

        if embedding.is_empty() {
            anyhow::bail!("Qdrant requires non-zero dimensional embeddings");
        }

        let id = Uuid::new_v4().to_string();
        let timestamp = Utc::now().to_rfc3339();

        let payload = MemoryPayload {
            key: key.to_string(),
            content: content.to_string(),
            category: Self::category_to_str(&category),
            timestamp,
            session_id: session_id.map(str::to_string),
            entity_ids: Vec::new(),
            doc_id: None,
            chunk_id: None,
            section: None,
            headings: Vec::new(),
            namespace: None,
        };

        // Delete any existing point with the same key first
        let _ = self.forget(key).await;

        let vector_value = if self.use_named_vectors {
            serde_json::json!({ "dense": embedding })
        } else {
            serde_json::json!(embedding)
        };

        let upsert_body = serde_json::json!({
            "points": [{
                "id": id,
                "vector": vector_value,
                "payload": payload
            }]
        });

        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/collections/{}/points", self.collection),
            )
            .query(&[("wait", "true")])
            .json(&upsert_body)
            .send()
            .await
            .context("failed to upsert point to Qdrant")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant upsert failed ({status}): {text}");
        }

        Ok(())
    }

    async fn recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        if query.trim().is_empty() {
            let mut entries = self.list(None, session_id).await?;
            if let Some(s) = since {
                entries.retain(|e| e.timestamp.as_str() >= s);
            }
            if let Some(u) = until {
                entries.retain(|e| e.timestamp.as_str() <= u);
            }
            entries.truncate(limit);
            return Ok(entries);
        }

        self.ensure_initialized().await?;

        // Generate embedding for the query
        let embedding = self.embedder.embed_one(query).await?;

        if embedding.is_empty() {
            // Fallback to listing if embeddings aren't available
            return self.list(None, session_id).await;
        }

        // Build filter for session_id if provided
        let filter = session_id.map(|sid| {
            serde_json::json!({
                "must": [{
                    "key": "session_id",
                    "match": { "value": sid }
                }]
            })
        });

        // Use Qdrant Prefetch API for dense+sparse fusion when available.
        // Prefetch allows fetching candidates from multiple sources (dense vector,
        // sparse BM25) in a single request, then RRF-fusing them server-side.
        // Fallback: plain dense vector search if prefetch fails.
        let search_body = self.build_prefetch_search(&embedding, limit, filter.as_ref());

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/query", self.collection),
            )
            .json(&search_body)
            .send()
            .await;

        let resp = match resp {
            Ok(r) if r.status().is_success() => r,
            _ => {
                let fallback_vector = if self.use_named_vectors {
                    serde_json::json!({ "dense": embedding })
                } else {
                    serde_json::json!(embedding)
                };
                let fallback_body = serde_json::json!({
                    "vector": fallback_vector,
                    "limit": limit,
                    "with_payload": true,
                    "filter": filter,
                });
                self.request(
                    reqwest::Method::POST,
                    &format!("/collections/{}/points/search", self.collection),
                )
                .json(&fallback_body)
                .send()
                .await
                .context("failed to search Qdrant")?
            }
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant search failed ({status}): {text}");
        }

        let mut entries = self.parse_query_response(resp).await?;

        if let Some(s) = since {
            entries.retain(|e| e.timestamp.as_str() >= s);
        }
        if let Some(u) = until {
            entries.retain(|e| e.timestamp.as_str() <= u);
        }

        Ok(entries)
    }

    async fn get(&self, key: &str) -> Result<Option<MemoryEntry>> {
        self.ensure_initialized().await?;

        // Scroll with filter for exact key match
        let scroll_body = serde_json::json!({
            "filter": {
                "must": [{
                    "key": "key",
                    "match": { "value": key }
                }]
            },
            "limit": 1,
            "with_payload": true
        });

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/scroll", self.collection),
            )
            .json(&scroll_body)
            .send()
            .await
            .context("failed to scroll Qdrant")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant scroll failed ({status}): {text}");
        }

        let result: QdrantScrollResult = resp.json().await?;
        let mut entries = Self::scroll_points_to_entries(result.result.points);
        Ok(entries.pop())
    }

    async fn list(
        &self,
        category: Option<&MemoryCategory>,
        session_id: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        self.ensure_initialized().await?;

        // Build filter conditions
        let mut must_conditions = Vec::new();

        if let Some(cat) = category {
            must_conditions.push(serde_json::json!({
                "key": "category",
                "match": { "value": Self::category_to_str(cat) }
            }));
        }

        if let Some(sid) = session_id {
            must_conditions.push(serde_json::json!({
                "key": "session_id",
                "match": { "value": sid }
            }));
        }

        let mut scroll_body = serde_json::json!({
            "limit": 1000,
            "with_payload": true
        });

        if !must_conditions.is_empty() {
            scroll_body["filter"] = serde_json::json!({ "must": must_conditions });
        }

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/scroll", self.collection),
            )
            .json(&scroll_body)
            .send()
            .await
            .context("failed to scroll Qdrant")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant scroll failed ({status}): {text}");
        }

        let result: QdrantScrollResult = resp.json().await?;
        Ok(Self::scroll_points_to_entries(result.result.points))
    }

    async fn forget(&self, key: &str) -> Result<bool> {
        self.ensure_initialized().await?;

        // Delete points matching the key
        let delete_body = serde_json::json!({
            "filter": {
                "must": [{
                    "key": "key",
                    "match": { "value": key }
                }]
            }
        });

        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/collections/{}/points/delete", self.collection),
            )
            .query(&[("wait", "true")])
            .json(&delete_body)
            .send()
            .await
            .context("failed to delete from Qdrant")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant delete failed ({status}): {text}");
        }

        // Qdrant doesn't return deleted count easily, assume success
        Ok(true)
    }

    async fn count(&self) -> Result<usize> {
        self.ensure_initialized().await?;

        let resp = self
            .request(
                reqwest::Method::GET,
                &format!("/collections/{}", self.collection),
            )
            .send()
            .await
            .context("failed to get Qdrant collection info")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Qdrant collection info failed ({status}): {text}");
        }

        let json: serde_json::Value = resp.json().await?;

        let count = json
            .get("result")
            .and_then(|r| r.get("points_count"))
            .and_then(|c| c.as_u64())
            .unwrap_or(0);

        let count =
            usize::try_from(count).context("Qdrant returned a points count that exceeds usize")?;
        Ok(count)
    }

    async fn health_check(&self) -> bool {
        let resp = self.request(reqwest::Method::GET, "/").send().await;

        matches!(resp, Ok(r) if r.status().is_success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_to_str_maps_known_categories() {
        assert_eq!(QdrantMemory::category_to_str(&MemoryCategory::Core), "core");
        assert_eq!(
            QdrantMemory::category_to_str(&MemoryCategory::Daily),
            "daily"
        );
        assert_eq!(
            QdrantMemory::category_to_str(&MemoryCategory::Conversation),
            "conversation"
        );
        assert_eq!(
            QdrantMemory::category_to_str(&MemoryCategory::Custom("notes".into())),
            "notes"
        );
    }

    #[test]
    fn parse_category_maps_known_and_custom_values() {
        assert_eq!(QdrantMemory::parse_category("core"), MemoryCategory::Core);
        assert_eq!(QdrantMemory::parse_category("daily"), MemoryCategory::Daily);
        assert_eq!(
            QdrantMemory::parse_category("conversation"),
            MemoryCategory::Conversation
        );
        assert_eq!(
            QdrantMemory::parse_category("custom_notes"),
            MemoryCategory::Custom("custom_notes".into())
        );
    }

    #[test]
    fn memory_payload_serializes_correctly() {
        let payload = MemoryPayload {
            key: "test_key".into(),
            content: "test content".into(),
            category: "core".into(),
            timestamp: "2026-02-20T00:00:00Z".into(),
            session_id: Some("session-1".into()),
            entity_ids: Vec::new(),
            doc_id: None,
            chunk_id: None,
            section: None,
            headings: Vec::new(),
            namespace: None,
        };

        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("test_key"));
        assert!(json.contains("test content"));
        assert!(json.contains("session-1"));
    }

    #[test]
    fn memory_payload_skips_none_session_id() {
        let payload = MemoryPayload {
            key: "test_key".into(),
            content: "test content".into(),
            category: "core".into(),
            timestamp: "2026-02-20T00:00:00Z".into(),
            session_id: None,
            entity_ids: Vec::new(),
            doc_id: None,
            chunk_id: None,
            section: None,
            headings: Vec::new(),
            namespace: None,
        };

        let json = serde_json::to_string(&payload).unwrap();
        assert!(!json.contains("session_id"));
    }

    #[test]
    fn memory_payload_skips_empty_graph_fields() {
        let payload = MemoryPayload {
            key: "k".into(),
            content: "c".into(),
            category: "core".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            session_id: None,
            entity_ids: Vec::new(),
            doc_id: None,
            chunk_id: None,
            section: None,
            headings: Vec::new(),
            namespace: None,
        };

        let json = serde_json::to_string(&payload).unwrap();
        assert!(!json.contains("entity_ids"));
        assert!(!json.contains("doc_id"));
        assert!(!json.contains("chunk_id"));
        assert!(!json.contains("section"));
        assert!(!json.contains("headings"));
        assert!(!json.contains("namespace"));
    }

    #[test]
    fn memory_payload_serializes_graph_fields_when_present() {
        let payload = MemoryPayload {
            key: "k".into(),
            content: "c".into(),
            category: "core".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            session_id: None,
            entity_ids: vec!["ent_abc".into(), "ent_def".into()],
            doc_id: Some("sota-hybrid-memory.md".into()),
            chunk_id: Some("ch_003".into()),
            section: Some("Architecture".into()),
            headings: vec!["SOTA Memory".into()],
            namespace: Some("sota_benchmark".into()),
        };

        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("ent_abc"));
        assert!(json.contains("ent_def"));
        assert!(json.contains("sota-hybrid-memory.md"));
        assert!(json.contains("ch_003"));
        assert!(json.contains("Architecture"));
        assert!(json.contains("SOTA Memory"));
        assert!(json.contains("sota_benchmark"));
    }

    #[test]
    fn memory_payload_deserializes_old_format_without_graph_fields() {
        let old_json = r#"{
            "key": "old_key",
            "content": "old content",
            "category": "core",
            "timestamp": "2025-01-01T00:00:00Z",
            "session_id": "sess-1"
        }"#;

        let payload: MemoryPayload = serde_json::from_str(old_json).unwrap();
        assert_eq!(payload.key, "old_key");
        assert_eq!(payload.content, "old content");
        assert!(payload.entity_ids.is_empty());
        assert!(payload.doc_id.is_none());
        assert!(payload.chunk_id.is_none());
        assert!(payload.section.is_none());
        assert!(payload.headings.is_empty());
        assert!(payload.namespace.is_none());
    }

    #[test]
    fn memory_payload_roundtrips_with_graph_fields() {
        let payload = MemoryPayload {
            key: "k".into(),
            content: "c".into(),
            category: "core".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            session_id: None,
            entity_ids: vec!["e1".into(), "e2".into()],
            doc_id: Some("doc.md".into()),
            chunk_id: Some("ch_001".into()),
            section: Some("Intro".into()),
            headings: vec!["H1".into(), "H2".into()],
            namespace: Some("ns".into()),
        };

        let json = serde_json::to_string(&payload).unwrap();
        let restored: MemoryPayload = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.entity_ids, vec!["e1", "e2"]);
        assert_eq!(restored.doc_id.as_deref(), Some("doc.md"));
        assert_eq!(restored.chunk_id.as_deref(), Some("ch_001"));
        assert_eq!(restored.section.as_deref(), Some("Intro"));
        assert_eq!(restored.headings, vec!["H1", "H2"]);
        assert_eq!(restored.namespace.as_deref(), Some("ns"));
    }

    #[test]
    fn build_prefetch_search_creates_valid_json() {
        use super::super::embeddings::NoopEmbedding;

        let embedder = Arc::new(NoopEmbedding);
        let qdrant = QdrantMemory::new_lazy("http://localhost:6333", "test", None, embedder);

        let embedding = vec![0.1, 0.2, 0.3];
        let body = qdrant.build_prefetch_search(&embedding, 10, None);

        assert!(body["prefetch"].is_array());
        assert_eq!(body["limit"], 10);
        assert!(body["with_payload"].as_bool().unwrap());
    }

    #[test]
    fn build_hybrid_search_includes_both_vectors() {
        use super::super::embeddings::NoopEmbedding;

        let embedder = Arc::new(NoopEmbedding);
        let qdrant = QdrantMemory::new_lazy("http://localhost:6333", "test", None, embedder);

        let dense = vec![0.1, 0.2, 0.3];
        let sparse_indices = vec![1, 42, 100];
        let sparse_values = vec![0.5, 0.3, 0.2];

        let body =
            qdrant.build_hybrid_search(&dense, &sparse_indices, &sparse_values, 10, None, None);

        let prefetch = body["prefetch"].as_array().unwrap();
        assert_eq!(prefetch.len(), 2);
        assert_eq!(prefetch[0]["using"], "sparse");
        assert_eq!(prefetch[1]["using"], "dense");
    }

    #[test]
    fn build_hybrid_search_with_rrf_k() {
        use super::super::embeddings::NoopEmbedding;

        let embedder = Arc::new(NoopEmbedding);
        let qdrant = QdrantMemory::new_lazy("http://localhost:6333", "test", None, embedder);

        let dense = vec![0.1, 0.2, 0.3];
        let sparse_indices = vec![1, 42];
        let sparse_values = vec![0.5, 0.3];

        let body =
            qdrant.build_hybrid_search(&dense, &sparse_indices, &sparse_values, 10, None, Some(60));

        assert_eq!(body["query"]["rrf"]["k"], 60);
    }

    #[test]
    fn new_lazy_ex_sets_named_vectors_flag() {
        use super::super::embeddings::NoopEmbedding;
        let embedder = Arc::new(NoopEmbedding);

        let legacy = QdrantMemory::new_lazy("http://localhost:6333", "test", None, embedder.clone());
        assert!(!legacy.use_named_vectors);

        let named = QdrantMemory::new_lazy_ex(
            "http://localhost:6333", "test", None, embedder, true,
        );
        assert!(named.use_named_vectors);
    }

    #[test]
    fn build_prefetch_search_legacy_has_no_using() {
        use super::super::embeddings::NoopEmbedding;
        let embedder = Arc::new(NoopEmbedding);
        let qdrant = QdrantMemory::new_lazy("http://localhost:6333", "test", None, embedder);

        let body = qdrant.build_prefetch_search(&[0.1, 0.2], 5, None);
        let pf = &body["prefetch"][0];
        assert!(pf.get("using").is_none());
    }

    #[test]
    fn build_prefetch_search_named_uses_dense() {
        use super::super::embeddings::NoopEmbedding;
        let embedder = Arc::new(NoopEmbedding);
        let qdrant = QdrantMemory::new_lazy_ex(
            "http://localhost:6333", "test", None, embedder, true,
        );

        let body = qdrant.build_prefetch_search(&[0.1, 0.2], 5, None);
        let pf = &body["prefetch"][0];
        assert_eq!(pf["using"], "dense");
    }

    #[test]
    fn extract_entity_ids_from_payloads_deduplicates() {
        let payloads = vec![
            serde_json::json!({"entity_ids": ["a", "b"]}),
            serde_json::json!({"entity_ids": ["b", "c"]}),
            serde_json::json!({"other": 123}),
        ];

        let ids = QdrantMemory::extract_entity_ids_from_payloads(&payloads);
        assert_eq!(ids, vec!["a", "b", "c"]);
    }

    #[test]
    fn extract_entity_ids_from_empty_payloads() {
        let ids = QdrantMemory::extract_entity_ids_from_payloads(&[]);
        assert!(ids.is_empty());
    }

    #[test]
    fn scroll_points_to_entries_handles_mixed_ids() {
        let points = vec![
            QdrantPoint {
                id: serde_json::json!("uuid-str"),
                payload: Some(MemoryPayload {
                    key: "k1".into(),
                    content: "c1".into(),
                    category: "core".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                    session_id: None,
                    entity_ids: vec!["e1".into()],
                    doc_id: None,
                    chunk_id: Some("ch_001".into()),
                    section: None,
                    headings: Vec::new(),
                    namespace: None,
                }),
            },
            QdrantPoint {
                id: serde_json::json!(42),
                payload: Some(MemoryPayload {
                    key: "k2".into(),
                    content: "c2".into(),
                    category: "daily".into(),
                    timestamp: "2026-01-02T00:00:00Z".into(),
                    session_id: None,
                    entity_ids: Vec::new(),
                    doc_id: None,
                    chunk_id: None,
                    section: None,
                    headings: Vec::new(),
                    namespace: None,
                }),
            },
        ];

        let entries = QdrantMemory::scroll_points_to_entries(points);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "uuid-str");
        assert_eq!(entries[1].id, "42");
    }
}
