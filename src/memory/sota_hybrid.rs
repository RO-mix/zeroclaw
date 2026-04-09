/// Multiplexed memory backend: SQLite (episodic + FTS5 + vector) as primary layer,
/// HonchoMemory (cognitive) as secondary layer written asynchronously.
///
/// Used when `backend = "hybrid"` and `[memory.honcho] enabled = true`.
/// If Honcho is disabled the factory returns plain SqliteMemory for backward compat.
use crate::config::schema::HonchoConfig;
use crate::memory::honcho::HonchoMemory;
use crate::memory::sqlite::SqliteMemory;
use crate::memory::traits::{ExportFilter, Memory, MemoryCategory, MemoryEntry, ProceduralMessage};
use async_trait::async_trait;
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

    async fn recall(
        &self,
        query: &str,
        limit: usize,
        session_id: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
    ) -> anyhow::Result<Vec<MemoryEntry>> {
        self.primary
            .recall(query, limit, session_id, since, until)
            .await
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
