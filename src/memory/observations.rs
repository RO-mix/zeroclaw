//! Observation-based memory (Universal AI Stack P1, Honcho-style).
//!
//! Observations are facts extracted from conversations at different confidence levels.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Confidence / derivation level of an observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationLevel {
    /// Direct fact stated by the user ("I live in Berlin").
    Explicit,
    /// Logical necessity derived from explicit facts ("If X then Y").
    Deductive,
    /// Pattern inferred across multiple observations ("User tends to…").
    Inductive,
    /// Conflicting statements detected — needs resolution.
    Contradiction,
}

/// A single observation about a peer (user or agent).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    /// The factual content.
    pub content: String,
    /// Derivation level.
    pub level: ObservationLevel,
    /// IDs of source messages that contributed to this observation.
    #[serde(default)]
    pub source_message_ids: Vec<String>,
    /// Optional embedding vector (for similarity search).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Vec<f32>>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Peer ID this observation belongs to.
    pub peer_id: String,
}

impl Observation {
    /// Create a new explicit observation.
    pub fn explicit(peer_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            content: content.into(),
            level: ObservationLevel::Explicit,
            source_message_ids: Vec::new(),
            embedding: None,
            created_at: Utc::now(),
            peer_id: peer_id.into(),
        }
    }

    /// Attach source message IDs.
    #[must_use]
    pub fn with_sources(mut self, ids: Vec<String>) -> Self {
        self.source_message_ids = ids;
        self
    }

    /// Attach an embedding vector.
    #[must_use]
    pub fn with_embedding(mut self, emb: Vec<f32>) -> Self {
        self.embedding = Some(emb);
        self
    }

    /// Change level (e.g. promote explicit → deductive).
    #[must_use]
    pub fn with_level(mut self, level: ObservationLevel) -> Self {
        self.level = level;
        self
    }
}

/// Async store for observations (pluggable backend).
#[async_trait::async_trait]
pub trait ObservationStore: Send + Sync {
    /// Insert or update an observation.
    async fn upsert(&self, obs: &Observation) -> anyhow::Result<()>;

    /// Retrieve observations for a peer, optionally filtered by level.
    async fn list(
        &self,
        peer_id: &str,
        level: Option<ObservationLevel>,
        limit: usize,
    ) -> anyhow::Result<Vec<Observation>>;

    /// Similarity search over observations (requires embeddings).
    async fn search(
        &self,
        peer_id: &str,
        query_embedding: &[f32],
        limit: usize,
    ) -> anyhow::Result<Vec<Observation>>;

    /// Delete an observation by ID.
    async fn delete(&self, id: &str) -> anyhow::Result<bool>;

    /// Count observations for a peer.
    async fn count(&self, peer_id: &str) -> anyhow::Result<usize>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_builder() {
        let obs = Observation::explicit("user-1", "Lives in Berlin")
            .with_sources(vec!["msg-42".into()])
            .with_level(ObservationLevel::Deductive);
        assert_eq!(obs.level, ObservationLevel::Deductive);
        assert_eq!(obs.source_message_ids.len(), 1);
    }
}
