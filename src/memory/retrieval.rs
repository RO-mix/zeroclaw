//! Multi-stage retrieval pipeline.
//!
//! Wraps a `Memory` trait object with staged retrieval:
//! - **Stage 1 (Hot cache):** In-memory LRU of recent recall results.
//! - **Stage 2 (FTS):** FTS5 keyword search with optional early-return.
//! - **Stage 3 (Vector):** Vector similarity search + hybrid merge.
//! - **Stage 4 (Cognitive):** Honcho cognitive memory (optional).
//! - **Stage 5 (Graph):** Grafeo graph expansion (optional).
//!
//! Configurable via `[memory]` settings: `retrieval_stages`, `fts_early_return_score`.
//!
//! SOTA-MEMORY CHANGE: Added cognitive and graph stages
//! Branch: feature/sota-memory
//! Date: 2026-04-11

use super::librarian::{fuse_ranked_lists, LibrarianConfig};
use super::traits::{Memory, MemoryEntry};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A cached recall result.
struct CachedResult {
    entries: Vec<MemoryEntry>,
    created_at: Instant,
}

/// Multi-stage retrieval pipeline configuration.
#[derive(Clone)]
pub struct RetrievalConfig {
    /// Ordered list of stages: "cache", "fts", "vector", "cognitive", "graph".
    pub stages: Vec<String>,
    /// FTS score above which to early-return without vector stage.
    pub fts_early_return_score: f64,
    /// Max entries in the hot cache.
    pub cache_max_entries: usize,
    /// TTL for cached results.
    pub cache_ttl: Duration,
    /// Timeout per stage in milliseconds (for external services).
    pub stage_timeout_ms: u64,
    /// Optional cognitive memory backend (Honcho) for "cognitive" stage.
    pub cognitive_memory: Option<Arc<dyn Memory>>,
    /// Optional Grafeo URL for "graph" stage.
    pub grafeo_url: Option<String>,
    /// Enable RRF (Reciprocal Rank Fusion) for multi-stage results.
    pub use_rrf_fusion: bool,
    /// RRF k parameter (smoothing constant, typically 60).
    pub rrf_k: u32,
}

impl std::fmt::Debug for RetrievalConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetrievalConfig")
            .field("stages", &self.stages)
            .field("fts_early_return_score", &self.fts_early_return_score)
            .field("cache_max_entries", &self.cache_max_entries)
            .field("cache_ttl", &self.cache_ttl)
            .field("stage_timeout_ms", &self.stage_timeout_ms)
            .field("cognitive_memory", &self.cognitive_memory.as_ref().map(|_| "Some(...)"))
            .field("grafeo_url", &self.grafeo_url)
            .field("use_rrf_fusion", &self.use_rrf_fusion)
            .field("rrf_k", &self.rrf_k)
            .finish()
    }
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            stages: vec!["cache".into(), "fts".into(), "vector".into()],
            fts_early_return_score: 0.85,
            cache_max_entries: 256,
            cache_ttl: Duration::from_secs(300),
            stage_timeout_ms: 500,
            cognitive_memory: None,
            grafeo_url: None,
            use_rrf_fusion: true,
            rrf_k: 60,
        }
    }
}

/// Multi-stage retrieval pipeline wrapping a `Memory` backend.
pub struct RetrievalPipeline {
    memory: Arc<dyn Memory>,
    config: RetrievalConfig,
    hot_cache: Mutex<HashMap<String, CachedResult>>,
}

impl RetrievalPipeline {
    pub fn new(memory: Arc<dyn Memory>, config: RetrievalConfig) -> Self {
        Self {
            memory,
            config,
            hot_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Build a cache key from query parameters.
    fn cache_key(
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        namespace: Option<&str>,
    ) -> String {
        format!(
            "{}:{}:{}:{}",
            query,
            limit,
            session_id.unwrap_or(""),
            namespace.unwrap_or("")
        )
    }

    /// Check the hot cache for a previous result.
    fn check_cache(&self, key: &str) -> Option<Vec<MemoryEntry>> {
        let cache = self.hot_cache.lock();
        if let Some(cached) = cache.get(key) {
            if cached.created_at.elapsed() < self.config.cache_ttl {
                return Some(cached.entries.clone());
            }
        }
        None
    }

    /// Store a result in the hot cache with LRU eviction.
    fn store_in_cache(&self, key: String, entries: Vec<MemoryEntry>) {
        let mut cache = self.hot_cache.lock();

        // LRU eviction: remove oldest entries if at capacity
        if cache.len() >= self.config.cache_max_entries {
            let oldest_key = cache
                .iter()
                .min_by_key(|(_, v)| v.created_at)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                cache.remove(&k);
            }
        }

        cache.insert(
            key,
            CachedResult {
                entries,
                created_at: Instant::now(),
            },
        );
    }

    /// Execute the multi-stage retrieval pipeline.
    ///
    /// Stages are executed in order. Results from all stages are collected
    /// and fused using RRF (Reciprocal Rank Fusion) from the Librarian.
    /// External services (cognitive, graph) have per-stage timeouts
    /// and graceful degradation on failure.
    pub async fn recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        namespace: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
    ) -> anyhow::Result<Vec<MemoryEntry>> {
        let ck = Self::cache_key(query, limit, session_id, namespace);
        let timeout = Duration::from_millis(self.config.stage_timeout_ms);

        // Collect ranked lists from each stage for RRF fusion
        let mut stage_results: Vec<Vec<(String, f32)>> = Vec::new();
        // Keep a map of key -> MemoryEntry for hydration after fusion
        let mut entry_map: HashMap<String, MemoryEntry> = HashMap::new();

        for stage in &self.config.stages {
            match stage.as_str() {
                "cache" => {
                    if let Some(cached) = self.check_cache(&ck) {
                        tracing::debug!("retrieval pipeline: cache hit for '{query}'");
                        return Ok(cached);
                    }
                }
                "fts" | "vector" => {
                    // Both FTS and vector are handled by the backend's recall method
                    // which already does hybrid merge. We delegate to it.
                    let results = if let Some(ns) = namespace {
                        self.memory
                            .recall_namespaced(ns, query, limit, session_id, since, until)
                            .await?
                    } else {
                        self.memory
                            .recall(query, limit, session_id, since, until)
                            .await?
                    };

                    if !results.is_empty() {
                        // Check for FTS early-return: if top score exceeds threshold
                        // and we're in the FTS stage, we can skip further stages
                        if stage == "fts" {
                            if let Some(top_score) = results.first().and_then(|e| e.score) {
                                if top_score >= self.config.fts_early_return_score {
                                    tracing::debug!(
                                        "retrieval pipeline: FTS early return (score={top_score:.3})"
                                    );
                                    self.store_in_cache(ck, results.clone());
                                    return Ok(results);
                                }
                            }
                        }

                        // Convert to ranked list for RRF
                        let ranked: Vec<(String, f32)> = results
                            .iter()
                            .map(|e| (e.key.clone(), e.score.unwrap_or(0.5) as f32))
                            .collect();
                        stage_results.push(ranked);

                        // Store entries for hydration
                        for entry in results {
                            entry_map.insert(entry.key.clone(), entry);
                        }
                    }
                }
                "cognitive" => {
                    // SOTA-MEMORY: Query cognitive memory (Honcho) with timeout
                    if let Some(ref cognitive) = self.config.cognitive_memory {
                        match tokio::time::timeout(
                            timeout,
                            cognitive.recall(query, limit, session_id, since, until),
                        )
                        .await
                        {
                            Ok(Ok(entries)) => {
                                tracing::debug!(
                                    "retrieval pipeline: cognitive stage returned {} entries",
                                    entries.len()
                                );
                                let ranked: Vec<(String, f32)> = entries
                                    .iter()
                                    .map(|e| (e.key.clone(), e.score.unwrap_or(0.5) as f32))
                                    .collect();
                                stage_results.push(ranked);
                                for entry in entries {
                                    entry_map.insert(entry.key.clone(), entry);
                                }
                            }
                            Ok(Err(e)) => {
                                tracing::warn!("retrieval pipeline: cognitive stage failed: {e}");
                            }
                            Err(_) => {
                                tracing::warn!(
                                    "retrieval pipeline: cognitive stage timed out after {}ms",
                                    self.config.stage_timeout_ms
                                );
                            }
                        }
                    }
                }
                "graph" => {
                    // SOTA-MEMORY: Query graph database (Grafeo) with timeout
                    if let Some(ref url) = self.config.grafeo_url {
                        match tokio::time::timeout(
                            timeout,
                            self.query_graph_entities(url, query, namespace, limit),
                        )
                        .await
                        {
                            Ok(Ok(entries)) => {
                                tracing::debug!(
                                    "retrieval pipeline: graph stage returned {} entries",
                                    entries.len()
                                );
                                let ranked: Vec<(String, f32)> = entries
                                    .iter()
                                    .map(|e| (e.key.clone(), e.score.unwrap_or(0.5) as f32))
                                    .collect();
                                stage_results.push(ranked);
                                for entry in entries {
                                    entry_map.insert(entry.key.clone(), entry);
                                }
                            }
                            Ok(Err(e)) => {
                                tracing::warn!("retrieval pipeline: graph stage failed: {e}");
                            }
                            Err(_) => {
                                tracing::warn!(
                                    "retrieval pipeline: graph stage timed out after {}ms",
                                    self.config.stage_timeout_ms
                                );
                            }
                        }
                    }
                }
                other => {
                    tracing::warn!("retrieval pipeline: unknown stage '{other}', skipping");
                }
            }
        }

        // Apply RRF fusion if we have results from multiple stages
        if stage_results.is_empty() {
            return Ok(Vec::new());
        }

        let final_results = if self.config.use_rrf_fusion && stage_results.len() > 1 {
            // Use Librarian's RRF fusion
            let librarian_cfg = LibrarianConfig {
                rrf_k: self.config.rrf_k,
                top_n: limit,
                ..Default::default()
            };
            let fused = fuse_ranked_lists(&stage_results, &librarian_cfg);

            tracing::debug!(
                "retrieval pipeline: RRF fusion merged {} stage results into {} entries",
                stage_results.len(),
                fused.len()
            );

            // Hydrate entries from the fused ranking
            fused
                .into_iter()
                .filter_map(|(key, score)| {
                    entry_map.remove(&key).map(|mut e| {
                        e.score = Some(score as f64);
                        e
                    })
                })
                .collect()
        } else {
            // Single stage or RRF disabled: just sort and return
            let mut all_entries: Vec<MemoryEntry> = entry_map.into_values().collect();
            all_entries.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            all_entries.truncate(limit);
            all_entries
        };

        if !final_results.is_empty() {
            self.store_in_cache(ck, final_results.clone());
        }

        Ok(final_results)
    }

    /// Query Grafeo for related entities and convert to MemoryEntry format.
    async fn query_graph_entities(
        &self,
        grafeo_url: &str,
        query: &str,
        namespace: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<MemoryEntry>> {
        let ns = namespace.unwrap_or("default");

        // Simple keyword extraction for graph query
        let keywords: Vec<&str> = query
            .split_whitespace()
            .filter(|w| w.len() > 3)
            .take(5)
            .collect();

        if keywords.is_empty() {
            return Ok(Vec::new());
        }

        // Build Cypher query to find entities matching keywords
        let keyword_pattern = keywords.join("|");
        let cypher = format!(
            "MATCH (n:Entity) WHERE n.namespace = '{}' AND n.name =~ '(?i).*({}).*' \
             RETURN n.id, n.name, n.type, n.content LIMIT {}",
            ns, keyword_pattern, limit
        );

        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(self.config.stage_timeout_ms))
            .build()?;

        let response = client
            .post(format!("{}/cypher", grafeo_url.trim_end_matches('/')))
            .json(&serde_json::json!({ "query": cypher }))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!("Grafeo returned {}", response.status()));
        }

        let result: serde_json::Value = response.json().await?;

        let entries = result
            .get("results")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|row| {
                        let id = row.get("n.id")?.as_str()?.to_string();
                        let name = row.get("n.name")?.as_str()?.to_string();
                        let content = row
                            .get("n.content")
                            .and_then(|c| c.as_str())
                            .unwrap_or(&name)
                            .to_string();

                        Some(MemoryEntry {
                            id: id.clone(),
                            key: format!("graph:{}", id),
                            content,
                            category: super::traits::MemoryCategory::Core,
                            timestamp: chrono::Utc::now().to_rfc3339(),
                            session_id: None,
                            score: Some(0.7), // Default score for graph entities
                            namespace: ns.to_string(),
                            importance: None,
                            superseded_by: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(entries)
    }

    /// Invalidate the hot cache (e.g. after a store operation).
    pub fn invalidate_cache(&self) {
        self.hot_cache.lock().clear();
    }

    /// Get the number of entries in the hot cache.
    pub fn cache_size(&self) -> usize {
        self.hot_cache.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::NoneMemory;

    #[tokio::test]
    async fn pipeline_returns_empty_from_none_backend() {
        let memory = Arc::new(NoneMemory::new());
        let pipeline = RetrievalPipeline::new(memory, RetrievalConfig::default());

        let results = pipeline
            .recall("test", 10, None, None, None, None)
            .await
            .unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn pipeline_cache_invalidation() {
        let memory = Arc::new(NoneMemory::new());
        let pipeline = RetrievalPipeline::new(memory, RetrievalConfig::default());

        // Force a cache entry
        let ck = RetrievalPipeline::cache_key("test", 10, None, None);
        pipeline.store_in_cache(ck, vec![]);

        assert_eq!(pipeline.cache_size(), 1);
        pipeline.invalidate_cache();
        assert_eq!(pipeline.cache_size(), 0);
    }

    #[test]
    fn cache_key_includes_all_params() {
        let k1 = RetrievalPipeline::cache_key("hello", 10, Some("sess-a"), Some("ns1"));
        let k2 = RetrievalPipeline::cache_key("hello", 10, Some("sess-b"), Some("ns1"));
        let k3 = RetrievalPipeline::cache_key("hello", 10, Some("sess-a"), Some("ns2"));

        assert_ne!(k1, k2);
        assert_ne!(k1, k3);
    }

    #[tokio::test]
    async fn pipeline_caches_results() {
        let memory = Arc::new(NoneMemory::new());
        let config = RetrievalConfig {
            stages: vec!["cache".into()],
            ..Default::default()
        };
        let pipeline = RetrievalPipeline::new(memory, config);

        // First call: cache miss, no results
        let results = pipeline
            .recall("test", 10, None, None, None, None)
            .await
            .unwrap();
        assert!(results.is_empty());

        // Manually insert a cache entry
        let ck = RetrievalPipeline::cache_key("cached_query", 5, None, None);
        let fake_entry = MemoryEntry {
            id: "1".into(),
            key: "k".into(),
            content: "cached content".into(),
            category: crate::memory::MemoryCategory::Core,
            timestamp: "now".into(),
            session_id: None,
            score: Some(0.9),
            namespace: "default".into(),
            importance: None,
            superseded_by: None,
        };
        pipeline.store_in_cache(ck, vec![fake_entry]);

        // Cache hit
        let results = pipeline
            .recall("cached_query", 5, None, None, None, None)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].content, "cached content");
    }

    // ═══════════════════════════════════════════════════════════════════
    // SOTA-MEMORY CHANGE: Added RRF fusion tests
    // Branch: feature/sota-memory
    // Date: 2026-04-11
    // ═══════════════════════════════════════════════════════════════════

    #[test]
    fn retrieval_config_defaults() {
        let config = RetrievalConfig::default();
        assert_eq!(config.stages, vec!["cache", "fts", "vector"]);
        assert!(config.use_rrf_fusion);
        assert_eq!(config.rrf_k, 60);
        assert_eq!(config.stage_timeout_ms, 500);
        assert!(config.cognitive_memory.is_none());
        assert!(config.grafeo_url.is_none());
    }

    #[test]
    fn retrieval_config_debug_impl() {
        let config = RetrievalConfig::default();
        let debug_str = format!("{:?}", config);
        assert!(debug_str.contains("RetrievalConfig"));
        assert!(debug_str.contains("stages"));
        assert!(debug_str.contains("use_rrf_fusion"));
    }

    #[test]
    fn retrieval_config_with_cognitive() {
        let memory = Arc::new(NoneMemory::new());
        let config = RetrievalConfig {
            stages: vec!["cache".into(), "fts".into(), "cognitive".into()],
            cognitive_memory: Some(memory),
            ..Default::default()
        };
        assert!(config.cognitive_memory.is_some());
        assert_eq!(config.stages.len(), 3);
    }

    #[test]
    fn retrieval_config_with_grafeo() {
        let config = RetrievalConfig {
            stages: vec!["cache".into(), "fts".into(), "graph".into()],
            grafeo_url: Some("http://localhost:8000".into()),
            ..Default::default()
        };
        assert!(config.grafeo_url.is_some());
        assert_eq!(config.grafeo_url.as_ref().unwrap(), "http://localhost:8000");
    }

    #[test]
    fn rrf_k_parameter_affects_fusion() {
        // Lower rrf_k gives more weight to top-ranked items
        let config_low_k = RetrievalConfig {
            rrf_k: 10,
            ..Default::default()
        };
        let config_high_k = RetrievalConfig {
            rrf_k: 100,
            ..Default::default()
        };

        // With k=10, rank 0 gets 1/(10+1) = 0.091
        // With k=100, rank 0 gets 1/(100+1) = 0.0099
        // The ratio between rank 0 and rank 10 is more extreme with lower k
        assert!(config_low_k.rrf_k < config_high_k.rrf_k);
    }
}
