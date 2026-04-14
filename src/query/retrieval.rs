//! Vector / Qdrant retrieval stage (stage 6 — implement with project Qdrant client).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// One hit from vector search (aligned with ingestion passage shape).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PassageHit {
    pub chunk_id: String,
    pub text: String,
    pub doc_id: String,
    pub score: f64,
}

/// Abstraction over Qdrant (or future backends) for Graph-RAG retrieval.
#[async_trait]
pub trait VectorRetriever: Send + Sync {
    async fn search_by_embedding(
        &self,
        namespace: &str,
        query_embedding: &[f32],
        limit: usize,
    ) -> anyhow::Result<Vec<PassageHit>>;
}
