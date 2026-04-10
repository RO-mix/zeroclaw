//! Knowledge broker helpers for the Universal AI Stack (P0).
//!
//! Fuses ranked candidate lists from lexical / dense / graph backends using
//! [`crate::memory::vector::reciprocal_rank_fusion`]. Heavy store-specific
//! wiring stays in isolated modules (`sqlite`, `qdrant`, `grafeo`).

pub use crate::memory::vector::reciprocal_rank_fusion;
use async_trait::async_trait;

/// RRF smoothing constant and output cap for [`fuse_ranked_lists`].
#[derive(Debug, Clone)]
pub struct LibrarianConfig {
    /// RRF `k` (typical default 60).
    pub rrf_k: u32,
    /// Max fused IDs to return.
    pub top_n: usize,
}

impl Default for LibrarianConfig {
    fn default() -> Self {
        Self {
            rrf_k: 60,
            top_n: 20,
        }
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

/// Pluggable retrieval surface for multi-backend fusion (lexical / vector / graph).
#[async_trait]
pub trait RetrievalBackend: Send + Sync {
    fn backend_id(&self) -> &'static str;

    /// Ranked document IDs, best first. Scores are opaque hints; RRF uses rank order.
    async fn ranked_search(&self, query: &str, limit: usize) -> anyhow::Result<Vec<(String, f32)>>;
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
}
