//! Retrieval funnel for GraphRAG queries.

use tracing::debug;

use crate::graph::client::{GrafeoClient, GraphEntity};
use crate::graph::config_traits::RetrievalConfigView;
use crate::graph::error::GraphResult;

/// Multi-stage retrieval funnel.
///
/// Combines vector search, score filtering, graph expansion, and topology boosting.
pub struct RetrievalFunnel {
    config: RetrievalConfigView,
}

/// Result from the retrieval funnel.
#[derive(Debug, Clone)]
pub struct RetrievalResult {
    pub entity: GraphEntity,
    pub score: f32,
    pub source: RetrievalSource,
}

/// Source of a retrieved entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrievalSource {
    /// Direct match from hybrid search.
    Direct,
    /// Expanded from graph traversal.
    Expanded,
}

impl RetrievalFunnel {
    /// Create from a view struct (preferred for dynamic dispatch).
    pub fn from_view(config: &RetrievalConfigView) -> Self {
        Self {
            config: config.clone(),
        }
    }

    /// Create with default configuration.
    pub fn new() -> Self {
        Self {
            config: RetrievalConfigView::default(),
        }
    }

    /// Execute the retrieval funnel.
    ///
    /// 1. Hybrid search (vector + text) for initial candidates
    /// 2. Score cutoff filter
    /// 3. Graph expansion (k-hop neighbors)
    /// 4. Topology boost for expanded entities
    /// 5. Final top-k selection
    pub async fn retrieve(
        &self,
        client: &GrafeoClient,
        query: &str,
        embedding: Option<&[f32]>,
    ) -> GraphResult<Vec<RetrievalResult>> {
        // Layer 1: Hybrid search
        let search_results = client
            .hybrid_search(query, embedding, self.config.vector_top_k)
            .await?;

        debug!(
            initial_count = search_results.len(),
            "Layer 1: Hybrid search"
        );

        // Layer 2: Score cutoff
        let filtered: Vec<_> = search_results
            .into_iter()
            .filter(|r| r.score >= self.config.score_cutoff)
            .collect();

        debug!(
            filtered_count = filtered.len(),
            cutoff = self.config.score_cutoff,
            "Layer 2: Score cutoff"
        );

        if filtered.is_empty() {
            return Ok(vec![]);
        }

        // Collect direct results
        let mut results: Vec<RetrievalResult> = filtered
            .iter()
            .map(|r| RetrievalResult {
                entity: r.entity.clone(),
                score: r.score,
                source: RetrievalSource::Direct,
            })
            .collect();

        // Layer 2.5: Graph expansion
        if self.config.graph_hops > 0 {
            let pivot_ids: Vec<String> = filtered.iter().map(|r| r.entity.id.clone()).collect();

            let neighbors = client
                .batch_k_hop(&pivot_ids, self.config.graph_hops)
                .await?;

            debug!(
                neighbor_count = neighbors.len(),
                hops = self.config.graph_hops,
                "Layer 2.5: Graph expansion"
            );

            // Add neighbors with topology boost
            let base_score = filtered
                .iter()
                .map(|r| r.score)
                .fold(0.0f32, |a, b| a.max(b));

            for neighbor in neighbors {
                // Skip if already in results
                if results.iter().any(|r| r.entity.id == neighbor.id) {
                    continue;
                }

                results.push(RetrievalResult {
                    entity: neighbor,
                    score: base_score * self.config.topology_boost,
                    source: RetrievalSource::Expanded,
                });
            }
        }

        // Layer 3: Sort by score and take final top-k
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(self.config.final_top_k);

        debug!(final_count = results.len(), "Layer 3: Final selection");

        Ok(results)
    }
}

impl Default for RetrievalFunnel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retrieval_source_equality() {
        assert_eq!(RetrievalSource::Direct, RetrievalSource::Direct);
        assert_ne!(RetrievalSource::Direct, RetrievalSource::Expanded);
    }

    #[test]
    fn config_defaults() {
        let config = RetrievalConfigView::default();
        let funnel = RetrievalFunnel::from_view(&config);

        assert_eq!(funnel.config.vector_top_k, 50);
        assert_eq!(funnel.config.graph_hops, 2);
        assert_eq!(funnel.config.final_top_k, 5);
    }
}
