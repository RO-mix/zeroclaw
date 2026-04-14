//! Stage 9 — wire [`super::pipeline::graph_rag_query_rust_native`] from [`crate::config::Config`].
//!
//! Resolves project Qdrant using the same URL policy as the Qdrant memory backend
//! (`[memory.qdrant].url`, else `QDRANT_URL`), plus `[memory.project].qdrant_collection_prefix`,
//! and default [`PassageAdjacencyGraphBuilder`] + [`GraphHeuristicAgreeEngine`].

use crate::config::Config;
use crate::query::agree::GraphHeuristicAgreeEngine;
use crate::query::local_graph::PassageAdjacencyGraphBuilder;
use crate::query::project_qdrant::ProjectQdrantVectorRetriever;

/// Resolves Qdrant base URL the same way as the Qdrant memory backend (`[memory.qdrant].url`, else `QDRANT_URL`).
#[must_use]
pub fn resolve_qdrant_base_url(config: &Config) -> Option<String> {
    config
        .memory
        .qdrant
        .url
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("QDRANT_URL").ok())
        .filter(|s| !s.trim().is_empty())
}

fn resolve_qdrant_api_key(config: &Config) -> Option<String> {
    config
        .memory
        .qdrant
        .api_key
        .clone()
        .or_else(|| std::env::var("QDRANT_API_KEY").ok())
        .filter(|s| !s.trim().is_empty())
}

/// [`ProjectQdrantVectorRetriever`] from config, or `None` if no Qdrant URL is configured.
#[must_use]
pub fn project_qdrant_retriever_from_config(
    config: &Config,
) -> Option<ProjectQdrantVectorRetriever> {
    let base = resolve_qdrant_base_url(config)?;
    Some(ProjectQdrantVectorRetriever::new(
        base,
        resolve_qdrant_api_key(config),
        config.memory.project.qdrant_collection_prefix.clone(),
    ))
}

/// Owned adapters for the Rust-native pipeline (vector + graph + AgREE).
pub struct RustNativeGraphRagOwnedStack {
    /// Vector search against project collections (`{prefix}{namespace}`).
    pub vector: ProjectQdrantVectorRetriever,
    /// Ephemeral passage adjacency graph (stage 7).
    pub graph: PassageAdjacencyGraphBuilder,
    /// Keyword / node-count heuristic AgREE (stage 8).
    pub agree: GraphHeuristicAgreeEngine,
}

impl RustNativeGraphRagOwnedStack {
    /// Builds the stack when a Qdrant URL is available; otherwise `None` (tests can use [`NoopVectorRetriever`](crate::query::NoopVectorRetriever)).
    #[must_use]
    pub fn from_config(config: &Config) -> Option<Self> {
        Some(Self {
            vector: project_qdrant_retriever_from_config(config)?,
            graph: PassageAdjacencyGraphBuilder::new(),
            agree: GraphHeuristicAgreeEngine::default(),
        })
    }
}
