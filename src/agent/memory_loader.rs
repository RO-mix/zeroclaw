use crate::memory::{self, Memory, RetrievalConfig, RetrievalPipeline, decay, retrieval_hints};
use async_trait::async_trait;
use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

#[async_trait]
pub trait MemoryLoader: Send + Sync {
    async fn load_context(
        &self,
        memory: &dyn Memory,
        user_message: &str,
        session_id: Option<&str>,
    ) -> anyhow::Result<String>;
}

pub struct DefaultMemoryLoader {
    limit: usize,
    min_relevance_score: f64,
}

impl Default for DefaultMemoryLoader {
    fn default() -> Self {
        Self {
            limit: 5,
            min_relevance_score: 0.4,
        }
    }
}

impl DefaultMemoryLoader {
    pub fn new(limit: usize, min_relevance_score: f64) -> Self {
        Self {
            limit: limit.max(1),
            min_relevance_score,
        }
    }
}

#[async_trait]
impl MemoryLoader for DefaultMemoryLoader {
    async fn load_context(
        &self,
        memory: &dyn Memory,
        user_message: &str,
        session_id: Option<&str>,
    ) -> anyhow::Result<String> {
        let mut entries = memory
            .recall(user_message, self.limit, session_id, None, None)
            .await?;
        if entries.is_empty() {
            return Ok(String::new());
        }

        // Apply time decay: older non-Core memories score lower
        decay::apply_time_decay(&mut entries, decay::DEFAULT_HALF_LIFE_DAYS);

        let mut context = String::from("[Memory context]\n");
        for entry in entries {
            if memory::is_assistant_autosave_key(&entry.key) {
                continue;
            }
            if memory::should_skip_autosave_content(&entry.content) {
                continue;
            }
            if let Some(score) = entry.score {
                if score < self.min_relevance_score {
                    continue;
                }
            }
            let _ = writeln!(context, "- {}: {}", entry.key, entry.content);
        }

        // If all entries were below threshold, return empty
        if context == "[Memory context]\n" {
            return Ok(String::new());
        }

        context.push_str("[/Memory context]\n\n");
        Ok(context)
    }
}

// ═══════════════════════════════════════════════════════════════════
// SOTA-MEMORY CHANGE: Added PipelinedMemoryLoader
// Branch: feature/sota-memory
// Date: 2026-04-11
// What: Memory loader that uses RetrievalPipeline with multi-stage retrieval
// Why: Enable cognitive/graph stages and RRF fusion for better recall
// Revert: Remove this struct and its impl
// ═══════════════════════════════════════════════════════════════════

/// Memory loader that uses the multi-stage RetrievalPipeline.
///
/// Supports stages: cache, fts, vector, cognitive, graph.
/// Falls back to direct memory.recall() if pipeline fails.
pub struct PipelinedMemoryLoader {
    pipeline: Arc<RetrievalPipeline>,
    fallback_memory: Arc<dyn Memory>,
    limit: usize,
    min_relevance_score: f64,
}

impl PipelinedMemoryLoader {
    /// Create a new pipelined memory loader.
    ///
    /// # Arguments
    /// * `memory` - The underlying memory backend
    /// * `stages` - Retrieval stages to execute (e.g., `cache`, `fts`, `vector`, `cognitive`)
    /// * `stage_timeout_ms` - Timeout per stage in milliseconds
    /// * `limit` - Max entries to return
    /// * `min_relevance_score` - Minimum score threshold
    pub fn new(
        memory: Arc<dyn Memory>,
        stages: Vec<String>,
        stage_timeout_ms: u64,
        fts_early_return_score: f64,
        limit: usize,
        min_relevance_score: f64,
    ) -> Self {
        let config = RetrievalConfig {
            stages,
            fts_early_return_score,
            cache_max_entries: 256,
            cache_ttl: Duration::from_secs(300),
            stage_timeout_ms,
            cognitive_memory: None,
            grafeo_url: None,
            grafeo_namespace: None,
            use_rrf_fusion: true,
            rrf_k: 60,
            graph_rag_hops: 2,
            graph_rag_rel_type_allowlist: Vec::new(),
            graph_rag_min_expansion_confidence: 0.0,
            graph_rag_sample_first_drop_reason: false,
        };

        Self {
            pipeline: Arc::new(RetrievalPipeline::new(memory.clone(), config)),
            fallback_memory: memory,
            limit: limit.max(1),
            min_relevance_score,
        }
    }

    /// Create with cognitive and graph backends configured.
    pub fn with_backends(
        memory: Arc<dyn Memory>,
        stages: Vec<String>,
        stage_timeout_ms: u64,
        fts_early_return_score: f64,
        limit: usize,
        min_relevance_score: f64,
        cognitive_memory: Option<Arc<dyn Memory>>,
        grafeo_url: Option<String>,
    ) -> Self {
        let config = RetrievalConfig {
            stages,
            fts_early_return_score,
            cache_max_entries: 256,
            cache_ttl: Duration::from_secs(300),
            stage_timeout_ms,
            cognitive_memory,
            grafeo_url: grafeo_url.clone(),
            grafeo_namespace: None,
            use_rrf_fusion: true,
            rrf_k: 60,
            graph_rag_hops: 2,
            graph_rag_rel_type_allowlist: Vec::new(),
            graph_rag_min_expansion_confidence: 0.0,
            graph_rag_sample_first_drop_reason: false,
        };

        Self {
            pipeline: Arc::new(RetrievalPipeline::new(memory.clone(), config)),
            fallback_memory: memory,
            limit: limit.max(1),
            min_relevance_score,
        }
    }

    /// Build retrieval config from `[memory]` (stages, timeouts, Grafeo when enabled).
    ///
    /// When `[memory.grafeo] enabled = true` and `url` is non-empty after trim, sets
    /// `RetrievalConfig.grafeo_url` / `grafeo_namespace` so `graph` and `graph_rag` stages
    /// can query Grafeo during automatic recall.
    pub fn from_memory_section(memory: Arc<dyn Memory>, cfg: &crate::config::MemoryConfig) -> Self {
        Self::from_memory_section_with_hint(memory, cfg, None)
    }

    /// Same as [`Self::from_memory_section`], but applies [`crate::config::RetrievalHintOverride`]
    /// when `query_hint` matches (from query classification).
    pub fn from_memory_section_with_hint(
        memory: Arc<dyn Memory>,
        cfg: &crate::config::MemoryConfig,
        query_hint: Option<&str>,
    ) -> Self {
        let base = retrieval_hints::base_retrieval_config(cfg);
        if let Some(ref url) = base.grafeo_url {
            tracing::info!(
                target: "memory",
                %url,
                namespace = ?base.grafeo_namespace,
                "PipelinedMemoryLoader: Grafeo configured for retrieval pipeline"
            );
        }
        let config = retrieval_hints::apply_retrieval_hint_overrides(cfg, base, query_hint);

        Self {
            pipeline: Arc::new(RetrievalPipeline::new(memory.clone(), config)),
            fallback_memory: memory,
            limit: 5,
            min_relevance_score: cfg.min_relevance_score,
        }
    }

    /// Create from MemoryConfig settings (alias for [`Self::from_memory_section`]).
    pub fn from_config(memory: Arc<dyn Memory>, config: &crate::config::MemoryConfig) -> Self {
        Self::from_memory_section(memory, config)
    }

    /// Get a reference to the underlying pipeline.
    pub fn pipeline(&self) -> &Arc<RetrievalPipeline> {
        &self.pipeline
    }

    /// Invalidate the pipeline's cache.
    pub fn invalidate_cache(&self) {
        self.pipeline.invalidate_cache();
    }

    #[cfg(test)]
    pub fn retrieval_config_for_test(&self) -> &RetrievalConfig {
        self.pipeline.config_for_test()
    }
}

#[async_trait]
impl MemoryLoader for PipelinedMemoryLoader {
    async fn load_context(
        &self,
        memory: &dyn Memory,
        user_message: &str,
        session_id: Option<&str>,
    ) -> anyhow::Result<String> {
        // Try pipeline first
        let entries_result = self
            .pipeline
            .recall(user_message, self.limit, session_id, None, None, None)
            .await;

        let mut entries = match entries_result {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("Pipeline recall failed, falling back to direct: {e}");
                // Graceful degradation: fall back to direct memory recall
                memory
                    .recall(user_message, self.limit, session_id, None, None)
                    .await?
            }
        };

        if entries.is_empty() {
            return Ok(String::new());
        }

        // Apply time decay: older non-Core memories score lower
        decay::apply_time_decay(&mut entries, decay::DEFAULT_HALF_LIFE_DAYS);

        let mut context = String::from("[Memory context]\n");
        for entry in entries {
            if memory::is_assistant_autosave_key(&entry.key) {
                continue;
            }
            if memory::should_skip_autosave_content(&entry.content) {
                continue;
            }
            if let Some(score) = entry.score {
                if score < self.min_relevance_score {
                    continue;
                }
            }
            let _ = writeln!(context, "- {}: {}", entry.key, entry.content);
        }

        // If all entries were below threshold, return empty
        if context == "[Memory context]\n" {
            return Ok(String::new());
        }

        context.push_str("[/Memory context]\n\n");
        Ok(context)
    }
}

/// Load memory context using the same rules as [`crate::agent::Agent::from_config`]:
/// [`PipelinedMemoryLoader`] when `[memory] use_retrieval_pipeline` is true, otherwise
/// [`DefaultMemoryLoader`]. Use this from gateway / `process_message` paths so retrieval
/// stages apply consistently.
pub async fn load_memory_context_unified(
    config: &crate::config::Config,
    memory: Arc<dyn Memory>,
    user_message: &str,
    session_id: Option<&str>,
    query_hint: Option<&str>,
) -> anyhow::Result<String> {
    let t0 = std::time::Instant::now();
    let profile_label =
        retrieval_hints::effective_retrieval_profile_label(&config.memory, query_hint);

    let result = if config.memory.use_retrieval_pipeline {
        tracing::info!(
            target: "memory",
            stages = ?config.memory.retrieval_stages,
            query_hint = ?query_hint,
            "Using PipelinedMemoryLoader for context (unified path)"
        );
        let loader = PipelinedMemoryLoader::from_memory_section_with_hint(
            memory.clone(),
            &config.memory,
            query_hint,
        );
        loader
            .load_context(memory.as_ref(), user_message, session_id)
            .await
    } else {
        let loader = DefaultMemoryLoader::new(5, config.memory.min_relevance_score);
        loader
            .load_context(memory.as_ref(), user_message, session_id)
            .await
    };

    if let Ok(ref body) = result {
        tracing::info!(
            target: "memory",
            layer = "semantic",
            retrieval_profile = %profile_label,
            hint = ?query_hint,
            grafeo_namespace = %config.memory.grafeo.namespace,
            duration_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX),
            out_chars = body.len(),
            "load_memory_context_unified"
        );
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Memory, MemoryCategory, MemoryEntry};
    use std::sync::Arc;

    struct MockMemory;
    struct MockMemoryWithEntries {
        entries: Arc<Vec<MemoryEntry>>,
    }

    #[async_trait]
    impl Memory for MockMemory {
        async fn store(
            &self,
            _key: &str,
            _content: &str,
            _category: MemoryCategory,
            _session_id: Option<&str>,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn recall(
            &self,
            _query: &str,
            limit: usize,
            _session_id: Option<&str>,
            _since: Option<&str>,
            _until: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            if limit == 0 {
                return Ok(vec![]);
            }
            Ok(vec![MemoryEntry {
                id: "1".into(),
                key: "k".into(),
                content: "v".into(),
                category: MemoryCategory::Conversation,
                timestamp: "now".into(),
                session_id: None,
                score: None,
                namespace: "default".into(),
                importance: None,
                superseded_by: None,
            }])
        }

        async fn get(&self, _key: &str) -> anyhow::Result<Option<MemoryEntry>> {
            Ok(None)
        }

        async fn list(
            &self,
            _category: Option<&MemoryCategory>,
            _session_id: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(vec![])
        }

        async fn forget(&self, _key: &str) -> anyhow::Result<bool> {
            Ok(true)
        }

        async fn count(&self) -> anyhow::Result<usize> {
            Ok(0)
        }

        async fn health_check(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            "mock"
        }
    }

    #[async_trait]
    impl Memory for MockMemoryWithEntries {
        async fn store(
            &self,
            _key: &str,
            _content: &str,
            _category: MemoryCategory,
            _session_id: Option<&str>,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn recall(
            &self,
            _query: &str,
            _limit: usize,
            _session_id: Option<&str>,
            _since: Option<&str>,
            _until: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(self.entries.as_ref().clone())
        }

        async fn get(&self, _key: &str) -> anyhow::Result<Option<MemoryEntry>> {
            Ok(None)
        }

        async fn list(
            &self,
            _category: Option<&MemoryCategory>,
            _session_id: Option<&str>,
        ) -> anyhow::Result<Vec<MemoryEntry>> {
            Ok(vec![])
        }

        async fn forget(&self, _key: &str) -> anyhow::Result<bool> {
            Ok(true)
        }

        async fn count(&self) -> anyhow::Result<usize> {
            Ok(self.entries.len())
        }

        async fn health_check(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            "mock-with-entries"
        }
    }

    #[tokio::test]
    async fn default_loader_formats_context() {
        let loader = DefaultMemoryLoader::default();
        let context = loader
            .load_context(&MockMemory, "hello", None)
            .await
            .unwrap();
        assert!(context.starts_with("[Memory context]\n"));
        assert!(context.contains("- k: v"));
        assert!(context.contains("[/Memory context]\n\n"));
    }

    #[tokio::test]
    async fn pipelined_loader_retrieval_config_matches_hints_helper() {
        let mut cfg = crate::config::MemoryConfig::default();
        cfg.backend = "hybrid".into();
        cfg.grafeo.enabled = true;
        cfg.grafeo.url = "http://localhost:9".into();
        cfg.retrieval_hint_overrides
            .push(crate::config::RetrievalHintOverride {
                hint: "t".into(),
                stages: Some(vec!["cache".into(), "fts".into()]),
                graph_rag_hops: None,
            });
        let mem = Arc::new(MockMemory);
        let loader = PipelinedMemoryLoader::from_memory_section_with_hint(mem, &cfg, Some("t"));
        let expected = crate::memory::retrieval_hints::apply_retrieval_hint_overrides(
            &cfg,
            crate::memory::retrieval_hints::base_retrieval_config(&cfg),
            Some("t"),
        );
        assert_eq!(loader.retrieval_config_for_test().stages, expected.stages);
        assert_eq!(
            loader.retrieval_config_for_test().graph_rag_hops,
            expected.graph_rag_hops
        );
        assert_eq!(
            loader
                .retrieval_config_for_test()
                .graph_rag_rel_type_allowlist,
            expected.graph_rag_rel_type_allowlist
        );
        assert_eq!(
            loader
                .retrieval_config_for_test()
                .graph_rag_min_expansion_confidence,
            expected.graph_rag_min_expansion_confidence
        );
    }

    #[tokio::test]
    async fn default_loader_skips_legacy_assistant_autosave_entries() {
        let loader = DefaultMemoryLoader::new(5, 0.0);
        let memory = MockMemoryWithEntries {
            entries: Arc::new(vec![
                MemoryEntry {
                    id: "1".into(),
                    key: "assistant_resp_legacy".into(),
                    content: "fabricated detail".into(),
                    category: MemoryCategory::Daily,
                    timestamp: "now".into(),
                    session_id: None,
                    score: Some(0.95),
                    namespace: "default".into(),
                    importance: None,
                    superseded_by: None,
                },
                MemoryEntry {
                    id: "2".into(),
                    key: "user_fact".into(),
                    content: "User prefers concise answers".into(),
                    category: MemoryCategory::Conversation,
                    timestamp: "now".into(),
                    session_id: None,
                    score: Some(0.9),
                    namespace: "default".into(),
                    importance: None,
                    superseded_by: None,
                },
            ]),
        };

        let context = loader
            .load_context(&memory, "answer style", None)
            .await
            .unwrap();
        assert!(context.contains("user_fact"));
        assert!(!context.contains("assistant_resp_legacy"));
        assert!(!context.contains("fabricated detail"));
    }
}
