//! Knowledge broker helpers for the Universal AI Stack (P0).
//!
//! Fuses ranked candidate lists from lexical / dense / graph backends using
//! [`crate::memory::vector::reciprocal_rank_fusion`]. Heavy store-specific
//! wiring stays in isolated modules (`sqlite`, `qdrant`, `grafeo`).
//!
//! # Multi-Subgraph Support
//!
//! The [`Librarian`] struct provides project-aware retrieval across multiple
//! subgraphs (knowledge, cognitive, documents) with configurable fusion strategies.

pub use crate::memory::vector::reciprocal_rank_fusion;
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;

/// RRF smoothing constant and output cap for [`fuse_ranked_lists`].
#[derive(Debug, Clone)]
pub struct LibrarianConfig {
    /// RRF `k` (typical default 60).
    pub rrf_k: u32,
    /// Max fused IDs to return.
    pub top_n: usize,
    /// Subgraph weights for fusion (default: equal weights).
    pub subgraph_weights: HashMap<String, f32>,
    /// Default subgraphs to search if none specified.
    pub default_subgraphs: Vec<String>,
}

impl Default for LibrarianConfig {
    fn default() -> Self {
        Self {
            rrf_k: 60,
            top_n: 20,
            subgraph_weights: HashMap::new(),
            default_subgraphs: vec!["knowledge".into(), "documents".into()],
        }
    }
}

impl LibrarianConfig {
    /// Create a new config with custom top_n.
    pub fn with_top_n(mut self, top_n: usize) -> Self {
        self.top_n = top_n;
        self
    }

    /// Set weight for a specific subgraph.
    pub fn with_subgraph_weight(mut self, subgraph: impl Into<String>, weight: f32) -> Self {
        self.subgraph_weights.insert(subgraph.into(), weight);
        self
    }

    /// Set default subgraphs to search.
    pub fn with_default_subgraphs(mut self, subgraphs: Vec<String>) -> Self {
        self.default_subgraphs = subgraphs;
        self
    }

    /// Get weight for a subgraph (default 1.0).
    pub fn weight_for(&self, subgraph: &str) -> f32 {
        *self.subgraph_weights.get(subgraph).unwrap_or(&1.0)
    }
}

/// Merge several best-first ranked ID lists into one fused ordering.
#[must_use]
pub fn fuse_ranked_lists(
    lists: &[Vec<(String, f32)>],
    cfg: &LibrarianConfig,
) -> Vec<(String, f32)> {
    reciprocal_rank_fusion(lists, cfg.rrf_k, cfg.top_n)
}

/// Merge ranked lists with per-list weights.
#[must_use]
pub fn fuse_weighted_lists(
    lists: &[(Vec<(String, f32)>, f32)],
    cfg: &LibrarianConfig,
) -> Vec<(String, f32)> {
    let mut scores: HashMap<String, f32> = HashMap::new();

    for (list, weight) in lists {
        for (rank, (id, _score)) in list.iter().enumerate() {
            let rrf_score = weight / (cfg.rrf_k as f32 + rank as f32 + 1.0);
            *scores.entry(id.clone()).or_insert(0.0) += rrf_score;
        }
    }

    let mut results: Vec<_> = scores.into_iter().collect();
    results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    results.truncate(cfg.top_n);
    results
}

/// Pluggable retrieval surface for multi-backend fusion (lexical / vector / graph).
#[async_trait]
pub trait RetrievalBackend: Send + Sync {
    fn backend_id(&self) -> &'static str;

    /// Ranked document IDs, best first. Scores are opaque hints; RRF uses rank order.
    async fn ranked_search(&self, query: &str, limit: usize) -> anyhow::Result<Vec<(String, f32)>>;
}

/// Subgraph-aware retrieval backend.
#[async_trait]
pub trait SubgraphBackend: Send + Sync {
    /// Backend identifier.
    fn backend_id(&self) -> &'static str;

    /// Search within a specific subgraph.
    async fn search_subgraph(
        &self,
        subgraph: &str,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// List available subgraphs.
    fn available_subgraphs(&self) -> Vec<String>;
}

/// Knowledge broker for project-centric multi-subgraph retrieval.
///
/// Coordinates retrieval across multiple subgraphs (knowledge, cognitive, documents)
/// and fuses results using weighted RRF.
pub struct Librarian {
    config: LibrarianConfig,
    backends: Vec<Arc<dyn SubgraphBackend>>,
}

impl Librarian {
    /// Create a new Librarian with the given configuration.
    pub fn new(config: LibrarianConfig) -> Self {
        Self {
            config,
            backends: Vec::new(),
        }
    }

    /// Add a subgraph backend.
    pub fn add_backend(&mut self, backend: Arc<dyn SubgraphBackend>) {
        self.backends.push(backend);
    }

    /// Search across all default subgraphs and fuse results.
    pub async fn search(&self, query: &str, limit: usize) -> anyhow::Result<Vec<(String, f32)>> {
        self.search_subgraphs(&self.config.default_subgraphs, query, limit)
            .await
    }

    /// Search specific subgraphs and fuse results.
    pub async fn search_subgraphs(
        &self,
        subgraphs: &[String],
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let mut weighted_lists = Vec::new();

        for backend in &self.backends {
            for subgraph in subgraphs {
                if backend.available_subgraphs().contains(subgraph) {
                    let results = backend.search_subgraph(subgraph, query, limit).await?;
                    let weight = self.config.weight_for(subgraph);
                    weighted_lists.push((results, weight));
                }
            }
        }

        Ok(fuse_weighted_lists(&weighted_lists, &self.config))
    }

    /// Search a single subgraph without fusion.
    pub async fn search_single_subgraph(
        &self,
        subgraph: &str,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        for backend in &self.backends {
            if backend
                .available_subgraphs()
                .contains(&subgraph.to_string())
            {
                return backend.search_subgraph(subgraph, query, limit).await;
            }
        }

        anyhow::bail!("No backend available for subgraph: {}", subgraph)
    }

    /// Get all available subgraphs across all backends.
    pub fn available_subgraphs(&self) -> Vec<String> {
        let mut subgraphs: Vec<String> = self
            .backends
            .iter()
            .flat_map(|b| b.available_subgraphs())
            .collect();
        subgraphs.sort();
        subgraphs.dedup();
        subgraphs
    }
}

/// Result item from Librarian search.
#[derive(Debug, Clone)]
pub struct LibrarianResult {
    /// Document/entity ID.
    pub id: String,
    /// Fused relevance score.
    pub score: f32,
    /// Source subgraph.
    pub subgraph: String,
    /// Optional content snippet.
    pub snippet: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuse_uses_defaults() {
        let lists = vec![
            vec![("a".into(), 1.0), ("b".into(), 0.5)],
            vec![("b".into(), 1.0), ("c".into(), 0.5)],
        ];
        let cfg = LibrarianConfig::default();
        let out = fuse_ranked_lists(&lists, &cfg);
        assert!(!out.is_empty());
        assert_eq!(out[0].0, "b");
    }

    #[test]
    fn config_builder_pattern() {
        let cfg = LibrarianConfig::default()
            .with_top_n(50)
            .with_subgraph_weight("knowledge", 2.0)
            .with_subgraph_weight("documents", 1.0)
            .with_default_subgraphs(vec!["knowledge".into()]);

        assert_eq!(cfg.top_n, 50);
        assert_eq!(cfg.weight_for("knowledge"), 2.0);
        assert_eq!(cfg.weight_for("documents"), 1.0);
        assert_eq!(cfg.weight_for("unknown"), 1.0);
        assert_eq!(cfg.default_subgraphs, vec!["knowledge"]);
    }

    #[test]
    fn fuse_weighted_lists_applies_weights() {
        let cfg = LibrarianConfig::default();

        // List with weight 2.0 should contribute more
        let lists = vec![
            (vec![("a".into(), 1.0), ("b".into(), 0.5)], 2.0),
            (vec![("c".into(), 1.0), ("a".into(), 0.5)], 1.0),
        ];

        let out = fuse_weighted_lists(&lists, &cfg);
        assert!(!out.is_empty());

        // "a" appears in both lists, should be ranked high
        let a_pos = out.iter().position(|(id, _)| id == "a");
        assert!(a_pos.is_some());
    }

    #[test]
    fn fuse_weighted_empty_lists() {
        let cfg = LibrarianConfig::default();
        let lists: Vec<(Vec<(String, f32)>, f32)> = vec![];
        let out = fuse_weighted_lists(&lists, &cfg);
        assert!(out.is_empty());
    }

    #[test]
    fn librarian_result_struct() {
        let result = LibrarianResult {
            id: "doc-123".into(),
            score: 0.85,
            subgraph: "knowledge".into(),
            snippet: Some("relevant text...".into()),
        };

        assert_eq!(result.id, "doc-123");
        assert_eq!(result.subgraph, "knowledge");
        assert!(result.snippet.is_some());
    }

    struct MockSubgraphBackend {
        subgraphs: Vec<String>,
        results: HashMap<String, Vec<(String, f32)>>,
    }

    #[async_trait]
    impl SubgraphBackend for MockSubgraphBackend {
        fn backend_id(&self) -> &'static str {
            "mock"
        }

        async fn search_subgraph(
            &self,
            subgraph: &str,
            _query: &str,
            _limit: usize,
        ) -> anyhow::Result<Vec<(String, f32)>> {
            Ok(self.results.get(subgraph).cloned().unwrap_or_default())
        }

        fn available_subgraphs(&self) -> Vec<String> {
            self.subgraphs.clone()
        }
    }

    #[tokio::test]
    async fn librarian_search_single_subgraph() {
        let mut results = HashMap::new();
        results.insert(
            "knowledge".into(),
            vec![("doc1".into(), 1.0), ("doc2".into(), 0.8)],
        );

        let backend = Arc::new(MockSubgraphBackend {
            subgraphs: vec!["knowledge".into(), "documents".into()],
            results,
        });

        let mut librarian = Librarian::new(LibrarianConfig::default());
        librarian.add_backend(backend);

        let results = librarian
            .search_single_subgraph("knowledge", "test", 10)
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "doc1");
    }

    #[tokio::test]
    async fn librarian_search_multiple_subgraphs() {
        let mut results = HashMap::new();
        results.insert(
            "knowledge".into(),
            vec![("doc1".into(), 1.0), ("doc2".into(), 0.8)],
        );
        results.insert(
            "documents".into(),
            vec![("doc2".into(), 1.0), ("doc3".into(), 0.7)],
        );

        let backend = Arc::new(MockSubgraphBackend {
            subgraphs: vec!["knowledge".into(), "documents".into()],
            results,
        });

        let mut librarian = Librarian::new(LibrarianConfig::default());
        librarian.add_backend(backend);

        let results = librarian.search("test", 10).await.unwrap();

        // doc2 appears in both, should be ranked higher
        assert!(!results.is_empty());
        let doc2_pos = results.iter().position(|(id, _)| id == "doc2");
        assert!(doc2_pos.is_some());
    }

    #[tokio::test]
    async fn librarian_available_subgraphs() {
        let backend = Arc::new(MockSubgraphBackend {
            subgraphs: vec!["knowledge".into(), "cognitive".into()],
            results: HashMap::new(),
        });

        let mut librarian = Librarian::new(LibrarianConfig::default());
        librarian.add_backend(backend);

        let subgraphs = librarian.available_subgraphs();
        assert!(subgraphs.contains(&"knowledge".to_string()));
        assert!(subgraphs.contains(&"cognitive".to_string()));
    }

    #[tokio::test]
    async fn librarian_missing_subgraph_error() {
        let backend = Arc::new(MockSubgraphBackend {
            subgraphs: vec!["knowledge".into()],
            results: HashMap::new(),
        });

        let mut librarian = Librarian::new(LibrarianConfig::default());
        librarian.add_backend(backend);

        let result = librarian
            .search_single_subgraph("nonexistent", "test", 10)
            .await;
        assert!(result.is_err());
    }
}
