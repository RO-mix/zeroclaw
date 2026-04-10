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
pub struct DreamingCycle {
    config: DreamingConfig,
}

impl DreamingCycle {
    pub fn new(config: DreamingConfig) -> Self {
        Self { config }
    }

    /// Run the full dreaming cycle for a peer.
    ///
    /// Phases:
    /// 0. Surprisal sampling (optional) — find anomalous observations
    /// 1. Deduction specialist — derive logical necessities
    /// 2. Induction specialist — find patterns
    pub async fn run<S: ObservationStore>(
        &self,
        provider: &dyn Provider,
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

        let deduction = DeductionSpecialist::new(self.config.deduction.clone());
        let deduction_result = deduction.run(provider, store, peer_id, hints_ref).await?;

        let induction = InductionSpecialist::new(self.config.induction.clone());
        let induction_result = induction.run(provider, store, peer_id, hints_ref).await?;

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

    #[test]
    fn dreaming_config_custom() {
        let cfg = DreamingConfig {
            surprisal_enabled: false,
            ..Default::default()
        };
        assert!(!cfg.surprisal_enabled);
    }

    #[test]
    fn dream_result_default() {
        let result = DreamResult::default();
        assert!(!result.deduction_success);
        assert!(!result.induction_success);
        assert_eq!(result.observations_created, 0);
    }

    #[test]
    fn dreaming_cycle_creation() {
        let config = DreamingConfig::default();
        let _cycle = DreamingCycle::new(config);
    }
}
