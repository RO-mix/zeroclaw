/// Multiplexed memory backend: SQLite (episodic + FTS5 + vector) as primary layer,
/// HonchoMemory (cognitive) as secondary layer written asynchronously.
///
/// Used when `backend = "hybrid"` and `[memory.honcho] enabled = true`.
/// If Honcho is disabled the factory returns plain SqliteMemory for backward compat.
///
/// Includes `hybrid_recall` for graph-first retrieval strategy.
use crate::config::schema::HonchoConfig;
use crate::memory::honcho::HonchoMemory;
use crate::memory::sqlite::SqliteMemory;
use crate::memory::traits::{ExportFilter, Memory, MemoryCategory, MemoryEntry, ProceduralMessage};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

pub struct MultiplexMemory {
    primary: Arc<SqliteMemory>,
    cognitive: Arc<HonchoMemory>,
}

impl MultiplexMemory {
    pub fn new(primary: SqliteMemory, cognitive: HonchoMemory) -> Self {
        Self {
            primary: Arc::new(primary),
            cognitive: Arc::new(cognitive),
        }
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
        let cognitive = self.cognitive.clone();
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

        self.primary.store(key, content, category, session_id).await
    }

    // SOTA-MEMORY CHANGE: Fixed recall to query both SQLite and Honcho
    // Branch: feature/sota-memory
    // Date: 2026-04-11
    // What: Query both primary (SQLite) and cognitive (Honcho) in parallel, merge results
    // Why: Previously Honcho was WRITE-ONLY — data went in but never came back
    // Revert: Remove tokio::join!, just call self.primary.recall()
    async fn recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
    ) -> anyhow::Result<Vec<MemoryEntry>> {
        // Query both backends in parallel
        let (primary_result, cognitive_result) = tokio::join!(
            self.primary.recall(query, limit, session_id, since, until),
            self.cognitive.recall(query, limit, session_id, since, until)
        );

        // Primary (SQLite) is required
        let mut results = primary_result?;

        // Cognitive (Honcho) is optional — graceful degradation
        match cognitive_result {
            Ok(cognitive_entries) => {
                for entry in cognitive_entries {
                    // Dedupe by key, prefer higher score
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

        // Re-sort by score descending, truncate to limit
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(limit);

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
        let cognitive = self.cognitive.clone();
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
        let cognitive = self.cognitive.clone();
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

        self.primary
            .store_with_metadata(key, content, category, session_id, namespace, importance)
            .await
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
    pub honcho_count: usize,
    pub graph_count: usize,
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
    /// Graph-first hybrid recall: query graph for structured facts,
    /// then expand with vector/FTS search. Graceful degradation on failures.
    pub async fn hybrid_recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        grafeo_url: Option<&str>,
        namespace: Option<&str>,
    ) -> anyhow::Result<HybridRecallResult> {
        let mut sources = RecallSources::default();
        let mut all_entries = Vec::new();
        let mut graph_entities = Vec::new();

        // Parallel queries with graceful degradation
        let sqlite_future = self.primary.recall(query, limit, session_id, None, None);
        let honcho_future = self
            .cognitive
            .recall(query, limit / 2, session_id, None, None);
        let graph_future = self.query_graph_if_available(grafeo_url, query, namespace, limit);

        let (sqlite_result, honcho_result, graph_result) =
            tokio::join!(sqlite_future, honcho_future, graph_future);

        // SQLite (primary) - always required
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

        // Honcho (cognitive) - optional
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

        // Graph (optional)
        match graph_result {
            Ok(entities) => {
                sources.graph_count = entities.len();
                graph_entities = entities;
            }
            Err(e) => {
                tracing::debug!("graph recall skipped: {}", e);
            }
        }

        // Sort by importance/relevance and limit
        all_entries.sort_by(|a, b| {
            b.importance
                .partial_cmp(&a.importance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        all_entries.truncate(limit);

        Ok(HybridRecallResult {
            entries: all_entries,
            graph_entities,
            sources,
        })
    }

    async fn query_graph_if_available(
        &self,
        grafeo_url: Option<&str>,
        query: &str,
        namespace: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<GraphEntity>> {
        let url = match grafeo_url {
            Some(u) => u,
            None => return Ok(Vec::new()),
        };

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
             RETURN n.id, n.name, n.type, n.properties LIMIT {}",
            ns, keyword_pattern, limit
        );

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()?;

        let response = client
            .post(format!("{}/cypher", url.trim_end_matches('/')))
            .json(&serde_json::json!({ "query": cypher }))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!("Grafeo returned {}", response.status()));
        }

        let result: serde_json::Value = response.json().await?;

        let entities = result
            .get("results")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|row| {
                        Some(GraphEntity {
                            id: row.get("n.id")?.as_str()?.to_string(),
                            name: row.get("n.name")?.as_str()?.to_string(),
                            entity_type: row.get("n.type")?.as_str()?.to_string(),
                            properties: row
                                .get("n.properties")
                                .and_then(|p| serde_json::from_value(p.clone()).ok())
                                .unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(entities)
    }
}

/// Build the sota_hybrid memory backend.
///
/// Returns `MultiplexMemory` if Honcho is enabled, otherwise plain `SqliteMemory`.
pub fn build_sota_hybrid(
    sqlite: SqliteMemory,
    honcho_cfg: &HonchoConfig,
) -> anyhow::Result<Box<dyn Memory>> {
    if honcho_cfg.enabled {
        tracing::info!(
            "sota_hybrid: SQLite primary + Honcho cognitive (url: {})",
            honcho_cfg.url
        );
        let honcho = HonchoMemory::new(honcho_cfg.clone());
        Ok(Box::new(MultiplexMemory::new(sqlite, honcho)))
    } else {
        tracing::info!("sota_hybrid: Honcho disabled, using SQLite only");
        Ok(Box::new(sqlite))
    }
}
