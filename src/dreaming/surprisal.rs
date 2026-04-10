//! Surprisal sampling — find anomalous observations (Universal AI Stack P2).
//!
//! Uses a simple k-NN approach over embeddings to compute geometric surprisal.
//! High-surprisal observations are candidates for deeper reasoning.

use crate::memory::observations::{Observation, ObservationStore};
use crate::memory::vector::cosine_similarity;

/// Configuration for surprisal sampling.
#[derive(Debug, Clone)]
pub struct SurprisalConfig {
    /// Number of neighbors for k-NN density estimation.
    pub k: usize,
    /// Top percentage of observations by surprisal to return (0.0–1.0).
    pub top_percent: f32,
}

impl Default for SurprisalConfig {
    fn default() -> Self {
        Self {
            k: 10,
            top_percent: 0.2,
        }
    }
}

/// An observation with its computed surprisal score.
#[derive(Debug, Clone)]
pub struct SurprisalScore {
    pub observation: Observation,
    /// Surprisal value (higher = more anomalous).
    pub surprisal: f32,
}

/// Sampler that identifies high-surprisal observations.
pub struct SurprisalSampler {
    config: SurprisalConfig,
}

impl SurprisalSampler {
    pub fn new(config: SurprisalConfig) -> Self {
        Self { config }
    }

    /// Sample high-surprisal observations for a peer.
    ///
    /// Requires observations to have embeddings; those without are skipped.
    pub async fn sample<S: ObservationStore>(
        &self,
        store: &S,
        peer_id: &str,
    ) -> anyhow::Result<Vec<SurprisalScore>> {
        let all = store.list(peer_id, None, 10_000).await?;

        let with_emb: Vec<_> = all.into_iter().filter(|o| o.embedding.is_some()).collect();

        if with_emb.len() < self.config.k + 1 {
            return Ok(Vec::new());
        }

        let mut scores: Vec<SurprisalScore> = with_emb
            .iter()
            .map(|obs| {
                let emb = obs.embedding.as_ref().unwrap();
                let surprisal = self.compute_surprisal(emb, &with_emb);
                SurprisalScore {
                    observation: obs.clone(),
                    surprisal,
                }
            })
            .collect();

        scores.sort_by(|a, b| {
            b.surprisal
                .partial_cmp(&a.surprisal)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let take_n = ((scores.len() as f32) * self.config.top_percent).ceil() as usize;
        scores.truncate(take_n.max(1));

        Ok(scores)
    }

    /// Compute surprisal as negative log of local density (approximated by avg distance to k neighbors).
    fn compute_surprisal(&self, emb: &[f32], all: &[Observation]) -> f32 {
        let mut dists: Vec<f32> = all
            .iter()
            .filter_map(|o| o.embedding.as_ref())
            .filter(|e| e.as_slice() != emb)
            .map(|e| 1.0 - cosine_similarity(emb, e))
            .collect();

        dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let k = self.config.k.min(dists.len());
        if k == 0 {
            return 0.0;
        }

        let avg_dist: f32 = dists.iter().take(k).sum::<f32>() / (k as f32);

        if avg_dist < f32::EPSILON {
            0.0
        } else {
            -avg_dist.ln()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config() {
        let cfg = SurprisalConfig::default();
        assert_eq!(cfg.k, 10);
        assert!((cfg.top_percent - 0.2).abs() < 0.01);
    }
}
