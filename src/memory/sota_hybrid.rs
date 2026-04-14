/// Multiplexed memory backend: 5-layer architecture.
///
/// Used when `backend = "hybrid"`.
/// - SQLite: Always enabled (primary storage + FTS5 + local vectors)
/// - Qdrant: Enabled when `[memory.qdrant].url` is configured
/// - Grafeo: Enabled when `[memory.grafeo].enabled = true`
/// - Honcho: Enabled when `[memory.honcho].enabled = true`
/// - KnowledgeGraph: Enabled when `[knowledge].enabled = true` (local SQLite graph)
///
/// Includes `hybrid_recall` for graph-first retrieval strategy.
use crate::config::schema::{GrafeoConfig, HonchoConfig, QdrantConfig};
use crate::memory::embeddings::EmbeddingProvider;
use crate::memory::grafeo::GrafeoMemory;
use crate::memory::honcho::HonchoMemory;
use crate::memory::knowledge_graph::KnowledgeGraph;
use crate::memory::qdrant::QdrantMemory;
use crate::memory::sqlite::SqliteMemory;
use crate::memory::traits::{ExportFilter, Memory, MemoryCategory, MemoryEntry, ProceduralMessage};
use crate::observability::{log_memory_op, log_retrieval};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

pub struct MultiplexMemory {
    primary: Arc<SqliteMemory>,
    vector: Option<Arc<QdrantMemory>>,
    graph: Option<Arc<GrafeoMemory>>,
    cognitive: Option<Arc<HonchoMemory>>,
    local_graph: Option<Arc<KnowledgeGraph>>,
}

impl MultiplexMemory {
    pub fn new(
        primary: SqliteMemory,
        vector: Option<QdrantMemory>,
        graph: Option<GrafeoMemory>,
        cognitive: Option<HonchoMemory>,
    ) -> Self {
        Self {
            primary: Arc::new(primary),
            vector: vector.map(Arc::new),
            graph: graph.map(Arc::new),
            cognitive: cognitive.map(Arc::new),
            local_graph: None,
        }
    }

    pub fn with_knowledge_graph(mut self, kg: Arc<KnowledgeGraph>) -> Self {
        self.local_graph = Some(kg);
        self
    }

    /// Inject a KnowledgeGraph after construction (e.g. when shared with tools).
    pub fn set_knowledge_graph(&mut self, kg: Arc<KnowledgeGraph>) {
        self.local_graph = Some(kg);
    }
}

#[async_trait]
impl Memory for MultiplexMemory {
    fn name(&self) -> &str {
        "sota_hybrid"
    }

    async fn store(
        &self,
        key: &str,
        content: &str,
        category: MemoryCategory,
        session_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let t0 = std::time::Instant::now();

        // Store to Qdrant (vector) asynchronously if enabled
        if let Some(vector) = &self.vector {
            let vector = vector.clone();
            let key_owned = key.to_string();
            let content_owned = content.to_string();
            let category_clone = category.clone();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = vector
                    .store(
                        &key_owned,
                        &content_owned,
                        category_clone,
                        session_owned.as_deref(),
                    )
                    .await
                {
                    tracing::warn!("qdrant store skipped: {e}");
                }
            });
        }

        // Store to Grafeo (graph) asynchronously if enabled
        if let Some(graph) = &self.graph {
            let graph = graph.clone();
            let key_owned = key.to_string();
            let content_owned = content.to_string();
            let category_clone = category.clone();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = graph
                    .store(
                        &key_owned,
                        &content_owned,
                        category_clone,
                        session_owned.as_deref(),
                    )
                    .await
                {
                    tracing::warn!("grafeo store skipped: {e}");
                }
            });
        }

        // Store to Honcho (cognitive) asynchronously if enabled
        if let Some(cognitive) = &self.cognitive {
            let cognitive = cognitive.clone();
            let key_owned = key.to_string();
            let content_owned = content.to_string();
            let category_clone = category.clone();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = cognitive
                    .store(
                        &key_owned,
                        &content_owned,
                        category_clone,
                        session_owned.as_deref(),
                    )
                    .await
                {
                    tracing::warn!("honcho store skipped: {e}");
                }
            });
        }

        let result = self.primary.store(key, content, category, session_id).await;
        log_memory_op(
            "store",
            key,
            result.is_ok(),
            t0.elapsed().as_millis() as u64,
        );
        result
    }

    // SOTA-MEMORY: Query SQLite + Qdrant + Honcho in parallel, merge with RRF-like fusion
    // Branch: feature/sota-memory
    // Date: 2026-04-11
    async fn recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
    ) -> anyhow::Result<Vec<MemoryEntry>> {
        let t0 = std::time::Instant::now();

        // Query all backends in parallel
        let primary_future = self.primary.recall(query, limit, session_id, since, until);

        let vector_future = async {
            if let Some(vector) = &self.vector {
                vector.recall(query, limit, session_id, since, until).await
            } else {
                Ok(Vec::new())
            }
        };

        let graph_future = async {
            if let Some(graph) = &self.graph {
                graph
                    .recall(query, limit / 2, session_id, since, until)
                    .await
            } else {
                Ok(Vec::new())
            }
        };

        let cognitive_future = async {
            if let Some(cognitive) = &self.cognitive {
                cognitive
                    .recall(query, limit, session_id, since, until)
                    .await
            } else {
                Ok(Vec::new())
            }
        };

        let (primary_result, vector_result, graph_result, cognitive_result) = tokio::join!(
            primary_future,
            vector_future,
            graph_future,
            cognitive_future
        );

        // Primary (SQLite) is required
        let mut results = primary_result?;

        // Vector (Qdrant) is optional — graceful degradation
        match vector_result {
            Ok(vector_entries) => {
                for entry in vector_entries {
                    if let Some(existing) = results.iter_mut().find(|e| e.key == entry.key) {
                        if entry.score.unwrap_or(0.0) > existing.score.unwrap_or(0.0) {
                            *existing = entry;
                        }
                    } else {
                        results.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Qdrant recall failed (degraded mode): {e}");
            }
        }

        // Graph (Grafeo) is optional — graceful degradation
        match graph_result {
            Ok(graph_entries) => {
                for entry in graph_entries {
                    if !results.iter().any(|e| e.key == entry.key) {
                        results.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Grafeo recall failed (degraded mode): {e}");
            }
        }

        // Cognitive (Honcho) is optional — graceful degradation
        match cognitive_result {
            Ok(cognitive_entries) => {
                for entry in cognitive_entries {
                    if let Some(existing) = results.iter_mut().find(|e| e.key == entry.key) {
                        if entry.score.unwrap_or(0.0) > existing.score.unwrap_or(0.0) {
                            *existing = entry;
                        }
                    } else {
                        results.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Honcho recall failed (degraded mode): {e}");
            }
        }

        // Deduplicate by content (keep highest-scored entry for each unique content)
        let mut seen_content = std::collections::HashSet::new();
        results.retain(|e| seen_content.insert(e.content.clone()));

        // Re-sort by score descending, truncate to limit
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(limit);

        log_retrieval(query, results.len(), t0.elapsed().as_millis() as u64);
        Ok(results)
    }

    async fn get(&self, key: &str) -> anyhow::Result<Option<MemoryEntry>> {
        self.primary.get(key).await
    }

    async fn list(
        &self,
        category: Option<&MemoryCategory>,
        session_id: Option<&str>,
    ) -> anyhow::Result<Vec<MemoryEntry>> {
        self.primary.list(category, session_id).await
    }

    async fn forget(&self, key: &str) -> anyhow::Result<bool> {
        if let Some(vector) = &self.vector {
            let vector = vector.clone();
            let key_owned = key.to_string();
            tokio::spawn(async move {
                if let Err(e) = vector.forget(&key_owned).await {
                    tracing::debug!("qdrant forget skipped for {key_owned}: {e}");
                }
            });
        }
        if let Some(graph) = &self.graph {
            let graph = graph.clone();
            let key_owned = key.to_string();
            tokio::spawn(async move {
                if let Err(e) = graph.forget(&key_owned).await {
                    tracing::debug!("grafeo forget skipped for {key_owned}: {e}");
                }
            });
        }
        if let Some(cognitive) = &self.cognitive {
            let cognitive = cognitive.clone();
            let key_owned = key.to_string();
            tokio::spawn(async move {
                if let Err(e) = cognitive.forget(&key_owned).await {
                    tracing::debug!("honcho forget skipped for {key_owned}: {e}");
                }
            });
        }
        self.primary.forget(key).await
    }

    async fn purge_namespace(&self, namespace: &str) -> anyhow::Result<usize> {
        self.primary.purge_namespace(namespace).await
    }

    async fn purge_session(&self, session_id: &str) -> anyhow::Result<usize> {
        self.primary.purge_session(session_id).await
    }

    async fn count(&self) -> anyhow::Result<usize> {
        self.primary.count().await
    }

    async fn health_check(&self) -> bool {
        self.primary.health_check().await
    }

    async fn store_procedural(
        &self,
        messages: &[ProceduralMessage],
        session_id: Option<&str>,
    ) -> anyhow::Result<()> {
        // Store to Qdrant asynchronously if enabled
        if let Some(vector) = &self.vector {
            let vector = vector.clone();
            let messages_owned = messages.to_vec();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = vector
                    .store_procedural(&messages_owned, session_owned.as_deref())
                    .await
                {
                    tracing::warn!("qdrant store_procedural skipped: {e}");
                }
            });
        }

        // Store to Grafeo asynchronously if enabled
        if let Some(graph) = &self.graph {
            let graph = graph.clone();
            let messages_owned = messages.to_vec();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = graph
                    .store_procedural(&messages_owned, session_owned.as_deref())
                    .await
                {
                    tracing::warn!("grafeo store_procedural skipped: {e}");
                }
            });
        }

        // Store to Honcho asynchronously if enabled
        if let Some(cognitive) = &self.cognitive {
            let cognitive = cognitive.clone();
            let messages_owned = messages.to_vec();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = cognitive
                    .store_procedural(&messages_owned, session_owned.as_deref())
                    .await
                {
                    tracing::warn!("honcho store_procedural skipped: {e}");
                }
            });
        }

        self.primary.store_procedural(messages, session_id).await
    }

    async fn export(&self, filter: &ExportFilter) -> anyhow::Result<Vec<MemoryEntry>> {
        self.primary.export(filter).await
    }

    async fn store_with_metadata(
        &self,
        key: &str,
        content: &str,
        category: MemoryCategory,
        session_id: Option<&str>,
        namespace: Option<&str>,
        importance: Option<f64>,
    ) -> anyhow::Result<()> {
        let t0 = std::time::Instant::now();
        // Store to Qdrant asynchronously if enabled
        if let Some(vector) = &self.vector {
            let vector = vector.clone();
            let key_owned = key.to_string();
            let content_owned = content.to_string();
            let category_clone = category.clone();
            let session_owned = session_id.map(str::to_string);
            let namespace_owned = namespace.map(str::to_string);
            let importance_clone = importance;

            tokio::spawn(async move {
                if let Err(e) = vector
                    .store_with_metadata(
                        &key_owned,
                        &content_owned,
                        category_clone,
                        session_owned.as_deref(),
                        namespace_owned.as_deref(),
                        importance_clone,
                    )
                    .await
                {
                    tracing::warn!("qdrant store_with_metadata skipped: {e}");
                }
            });
        }

        // Store to Honcho asynchronously if enabled
        if let Some(cognitive) = &self.cognitive {
            let cognitive = cognitive.clone();
            let key_owned = key.to_string();
            let content_owned = content.to_string();
            let category_clone = category.clone();
            let session_owned = session_id.map(str::to_string);

            tokio::spawn(async move {
                if let Err(e) = cognitive
                    .store(
                        &key_owned,
                        &content_owned,
                        category_clone,
                        session_owned.as_deref(),
                    )
                    .await
                {
                    tracing::warn!("honcho store_with_metadata skipped: {e}");
                }
            });
        }

        let result = self
            .primary
            .store_with_metadata(key, content, category, session_id, namespace, importance)
            .await;
        log_memory_op(
            "store_meta",
            key,
            result.is_ok(),
            t0.elapsed().as_millis() as u64,
        );
        result
    }
}

/// Result from hybrid recall combining graph and vector sources.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HybridRecallResult {
    pub entries: Vec<MemoryEntry>,
    pub graph_entities: Vec<GraphEntity>,
    pub sources: RecallSources,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RecallSources {
    pub sqlite_count: usize,
    pub qdrant_count: usize,
    pub honcho_count: usize,
    pub graph_count: usize,
    pub knowledge_graph_count: usize,
    pub degraded: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEntity {
    pub id: String,
    pub name: String,
    pub entity_type: String,
    pub properties: HashMap<String, serde_json::Value>,
}

impl MultiplexMemory {
    /// Graph-first hybrid recall: query all 5 layers in parallel,
    /// merge results, populate graph_entities. Graceful degradation on failures.
    pub async fn hybrid_recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
    ) -> anyhow::Result<HybridRecallResult> {
        let t0 = std::time::Instant::now();
        let mut sources = RecallSources::default();
        let mut all_entries = Vec::new();

        let sqlite_future = self.primary.recall(query, limit, session_id, None, None);

        let qdrant_future = async {
            if let Some(vector) = &self.vector {
                vector
                    .recall(query, limit / 2, session_id, None, None)
                    .await
            } else {
                Ok(Vec::new())
            }
        };

        let grafeo_future = async {
            if let Some(graph) = &self.graph {
                graph.recall(query, limit / 2, session_id, None, None).await
            } else {
                Ok(Vec::new())
            }
        };

        let honcho_future = async {
            if let Some(cognitive) = &self.cognitive {
                cognitive
                    .recall(query, limit / 2, session_id, None, None)
                    .await
            } else {
                Ok(Vec::new())
            }
        };

        let kg = self.local_graph.clone();
        let kg_query = query.to_string();
        let kg_limit = limit / 2;
        let kg_future = async move {
            let Some(kg) = kg else {
                return Ok::<_, anyhow::Error>((Vec::new(), Vec::new()));
            };
            tokio::task::spawn_blocking(move || {
                let search_results = kg.query_by_similarity(&kg_query, kg_limit)?;

                let mut entities = Vec::new();
                let mut entries = Vec::new();

                for sr in search_results {
                    let node = &sr.node;
                    let mut props = HashMap::new();
                    for tag in &node.tags {
                        props
                            .entry("tags".to_string())
                            .and_modify(|v: &mut serde_json::Value| {
                                if let Some(arr) = v.as_array_mut() {
                                    arr.push(serde_json::Value::String(tag.clone()));
                                }
                            })
                            .or_insert_with(|| serde_json::json!([tag]));
                    }
                    if let Some(ref proj) = node.source_project {
                        props.insert(
                            "source_project".to_string(),
                            serde_json::Value::String(proj.clone()),
                        );
                    }

                    entities.push(GraphEntity {
                        id: node.id.clone(),
                        name: node.title.clone(),
                        entity_type: node.node_type.as_str().to_string(),
                        properties: props,
                    });

                    entries.push(MemoryEntry {
                        id: node.id.clone(),
                        key: format!("kg:{}", node.title),
                        content: node.content.clone(),
                        category: MemoryCategory::Core,
                        timestamp: node.updated_at.to_rfc3339(),
                        session_id: None,
                        score: Some(sr.score),
                        namespace: "knowledge_graph".into(),
                        importance: Some(sr.score),
                        superseded_by: None,
                    });
                }

                Ok((entities, entries))
            })
            .await?
        };

        let (sqlite_result, qdrant_result, grafeo_result, honcho_result, kg_result) = tokio::join!(
            sqlite_future,
            qdrant_future,
            grafeo_future,
            honcho_future,
            kg_future
        );

        match sqlite_result {
            Ok(entries) => {
                sources.sqlite_count = entries.len();
                all_entries.extend(entries);
            }
            Err(e) => {
                sources.errors.push(format!("sqlite: {}", e));
                sources.degraded = true;
            }
        }

        match qdrant_result {
            Ok(entries) => {
                sources.qdrant_count = entries.len();
                for entry in entries {
                    if !all_entries.iter().any(|e| e.key == entry.key) {
                        all_entries.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::debug!("qdrant recall skipped: {}", e);
            }
        }

        match grafeo_result {
            Ok(entries) => {
                sources.graph_count = entries.len();
                for entry in entries {
                    if !all_entries.iter().any(|e| e.key == entry.key) {
                        all_entries.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::debug!("grafeo recall skipped: {}", e);
            }
        }

        match honcho_result {
            Ok(entries) => {
                sources.honcho_count = entries.len();
                for entry in entries {
                    if !all_entries.iter().any(|e| e.key == entry.key) {
                        all_entries.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::debug!("honcho recall skipped: {}", e);
            }
        }

        let mut graph_entities = Vec::new();
        match kg_result {
            Ok((entities, entries)) => {
                sources.knowledge_graph_count = entities.len();
                graph_entities = entities;
                for entry in entries {
                    if !all_entries.iter().any(|e| e.key == entry.key) {
                        all_entries.push(entry);
                    }
                }
            }
            Err(e) => {
                tracing::debug!("knowledge_graph recall skipped: {}", e);
            }
        }

        all_entries.sort_by(|a, b| {
            b.importance
                .partial_cmp(&a.importance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        all_entries.truncate(limit);

        let elapsed = t0.elapsed().as_millis() as u64;
        log_retrieval(query, all_entries.len(), elapsed);
        tracing::info!(
            sqlite = sources.sqlite_count,
            qdrant = sources.qdrant_count,
            grafeo = sources.graph_count,
            honcho = sources.honcho_count,
            knowledge_graph = sources.knowledge_graph_count,
            degraded = sources.degraded,
            elapsed_ms = elapsed,
            "hybrid_recall complete"
        );

        Ok(HybridRecallResult {
            entries: all_entries,
            graph_entities,
            sources,
        })
    }
}

/// Build the sota_hybrid memory backend.
///
/// Returns `MultiplexMemory` with up to 5 layers:
/// - SQLite (always enabled)
/// - Qdrant (if url configured)
/// - Grafeo (if enabled)
/// - Honcho (if enabled)
/// - KnowledgeGraph (if provided)
pub fn build_sota_hybrid(
    sqlite: SqliteMemory,
    qdrant_cfg: &QdrantConfig,
    grafeo_cfg: &GrafeoConfig,
    honcho_cfg: &HonchoConfig,
    embedder: Arc<dyn EmbeddingProvider>,
) -> anyhow::Result<Box<dyn Memory>> {
    build_sota_hybrid_with_kg(sqlite, qdrant_cfg, grafeo_cfg, honcho_cfg, embedder, None)
}

/// Build with an optional pre-created KnowledgeGraph (shared with tools).
pub fn build_sota_hybrid_with_kg(
    sqlite: SqliteMemory,
    qdrant_cfg: &QdrantConfig,
    grafeo_cfg: &GrafeoConfig,
    honcho_cfg: &HonchoConfig,
    embedder: Arc<dyn EmbeddingProvider>,
    knowledge_graph: Option<Arc<KnowledgeGraph>>,
) -> anyhow::Result<Box<dyn Memory>> {
    let qdrant = qdrant_cfg
        .url
        .as_ref()
        .filter(|u| !u.trim().is_empty())
        .map(|url| {
            tracing::info!(
                "sota_hybrid: Qdrant vector layer enabled (url: {}, collection: {})",
                url,
                qdrant_cfg.collection
            );
            QdrantMemory::new_lazy(
                url,
                &qdrant_cfg.collection,
                qdrant_cfg.api_key.clone(),
                embedder,
            )
        });

    let grafeo = if grafeo_cfg.enabled {
        tracing::info!(
            "sota_hybrid: Grafeo graph layer enabled (url: {}, namespace: {})",
            grafeo_cfg.url,
            grafeo_cfg.namespace
        );
        Some(GrafeoMemory::new(&grafeo_cfg.url, &grafeo_cfg.namespace))
    } else {
        None
    };

    let honcho = if honcho_cfg.enabled {
        tracing::info!(
            "sota_hybrid: Honcho cognitive layer enabled (url: {})",
            honcho_cfg.url
        );
        Some(HonchoMemory::new(honcho_cfg.clone()))
    } else {
        None
    };

    let has_kg = knowledge_graph.is_some();

    let mut mux = MultiplexMemory::new(sqlite, qdrant, grafeo, honcho);
    if let Some(kg) = knowledge_graph {
        mux = mux.with_knowledge_graph(kg);
    }

    let layers = vec![
        "SQLite (primary)".to_string(),
        if mux.vector.is_some() {
            "Qdrant (vector)".to_string()
        } else {
            "Qdrant (disabled)".to_string()
        },
        if mux.graph.is_some() {
            "Grafeo (graph)".to_string()
        } else {
            "Grafeo (disabled)".to_string()
        },
        if mux.cognitive.is_some() {
            "Honcho (cognitive)".to_string()
        } else {
            "Honcho (disabled)".to_string()
        },
        if has_kg {
            "KnowledgeGraph (local)".to_string()
        } else {
            "KnowledgeGraph (disabled)".to_string()
        },
    ];
    tracing::info!("sota_hybrid: Memory layers: {}", layers.join(" + "));

    Ok(Box::new(mux))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::sqlite::SqliteMemory;
    use crate::memory::traits::MemoryCategory;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_multiplex_memory_new() {
        let dir = tempdir().unwrap();
        let sqlite = SqliteMemory::new(dir.path()).unwrap();

        let mux = MultiplexMemory::new(sqlite, None, None, None);

        assert_eq!(mux.name(), "sota_hybrid");
        assert!(mux.vector.is_none());
        assert!(mux.graph.is_none());
        assert!(mux.cognitive.is_none());
    }

    #[tokio::test]
    async fn test_multiplex_memory_store_basic() {
        let dir = tempdir().unwrap();
        let sqlite = SqliteMemory::new(dir.path()).unwrap();

        let mux = MultiplexMemory::new(sqlite, None, None, None);

        let res = mux
            .store("key1", "content1", MemoryCategory::Conversation, None)
            .await;
        assert!(res.is_ok());

        let recall = mux.recall("content1", 1, None, None, None).await.unwrap();
        assert!(!recall.is_empty());
        assert_eq!(recall[0].key, "key1");
    }
}
