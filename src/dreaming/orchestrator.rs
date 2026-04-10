//! Dreaming cycle orchestrator (Universal AI Stack P2).
//!
//! Coordinates: Surprisal sampling → Deduction → Induction.

use super::specialists::{DeductionSpecialist, InductionSpecialist, SpecialistConfig};
use super::surprisal::{SurprisalConfig, SurprisalSampler};
use crate::memory::observations::ObservationStore;
use crate::providers::traits::Provider;
use tracing::{debug, info};

/// Configuration for the dreaming cycle.
#[derive(Debug, Clone)]
pub struct DreamingConfig {
    pub surprisal: SurprisalConfig,
    pub deduction: SpecialistConfig,
    pub induction: SpecialistConfig,
    /// Whether to run surprisal sampling before specialists.
    pub surprisal_enabled: bool,
}

impl Default for DreamingConfig {
    fn default() -> Self {
        Self {
            surprisal: SurprisalConfig::default(),
            deduction: SpecialistConfig::default(),
            induction: SpecialistConfig::default(),
            surprisal_enabled: true,
        }
    }
}

/// Result of a dreaming cycle run.
#[derive(Debug, Clone, Default)]
pub struct DreamResult {
    pub deduction_success: bool,
    pub induction_success: bool,
    pub observations_created: usize,
}

/// Orchestrates the full dreaming cycle for a peer.
pub struct DreamingCycle<P> {
    provider: P,
    config: DreamingConfig,
}

impl<P: Provider + Clone> DreamingCycle<P> {
    pub fn new(provider: P, config: DreamingConfig) -> Self {
        Self { provider, config }
    }

    /// Run the full dreaming cycle for a peer.
    ///
    /// Phases:
    /// 0. Surprisal sampling (optional) — find anomalous observations
    /// 1. Deduction specialist — derive logical necessities
    /// 2. Induction specialist — find patterns
    pub async fn run<S: ObservationStore>(
        &self,
        store: &S,
        peer_id: &str,
    ) -> anyhow::Result<DreamResult> {
        info!(peer_id, "Starting dreaming cycle");

        let hints: Option<Vec<String>> = if self.config.surprisal_enabled {
            let sampler = SurprisalSampler::new(self.config.surprisal.clone());
            let scores = sampler.sample(store, peer_id).await?;
            if scores.is_empty() {
                None
            } else {
                debug!(peer_id, count = scores.len(), "Surprisal hints generated");
                Some(scores.into_iter().map(|s| s.observation.content).collect())
            }
        } else {
            None
        };

        let hints_ref = hints.as_deref();

        let deduction =
            DeductionSpecialist::new(self.provider.clone(), self.config.deduction.clone());
        let deduction_result = deduction.run(store, peer_id, hints_ref).await?;

        let induction =
            InductionSpecialist::new(self.provider.clone(), self.config.induction.clone());
        let induction_result = induction.run(store, peer_id, hints_ref).await?;

        let total = deduction_result.created + induction_result.created;
        info!(peer_id, total, "Dreaming cycle complete");

        Ok(DreamResult {
            deduction_success: deduction_result.success,
            induction_success: induction_result.success,
            observations_created: total,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_dreaming_config() {
        let cfg = DreamingConfig::default();
        assert!(cfg.surprisal_enabled);
    }
}
