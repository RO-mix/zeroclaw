//! Dreaming specialists — Deduction and Induction agents (Universal AI Stack P2).
//!
//! Each specialist takes observations (optionally filtered by surprisal hints)
//! and produces new derived observations.

use crate::llm::complete_json;
use crate::memory::observations::{Observation, ObservationLevel, ObservationStore};
use crate::providers::traits::Provider;
use schemars::JsonSchema;
use serde::Deserialize;
use tracing::{debug, warn};

/// LLM response for specialist derivation.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
struct DerivationResult {
    derived: Vec<DerivedObs>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
struct DerivedObs {
    content: String,
    #[serde(default)]
    source_ids: Vec<String>,
}

/// Configuration shared by specialists.
#[derive(Debug, Clone)]
pub struct SpecialistConfig {
    pub model: String,
    pub temperature: f64,
    pub max_iterations: usize,
}

impl Default for SpecialistConfig {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".into(),
            temperature: 0.3,
            max_iterations: 15,
        }
    }
}

/// Result of a specialist run.
#[derive(Debug, Clone, Default)]
pub struct SpecialistResult {
    pub success: bool,
    pub created: usize,
}

/// Deduction specialist — derives logical necessities from explicit facts.
pub struct DeductionSpecialist {
    config: SpecialistConfig,
}

impl DeductionSpecialist {
    pub fn new(config: SpecialistConfig) -> Self {
        Self { config }
    }

    /// Run deduction on explicit observations, optionally guided by surprisal hints.
    pub async fn run<S: ObservationStore>(
        &self,
        provider: &dyn Provider,
        store: &S,
        peer_id: &str,
        hints: Option<&[String]>,
    ) -> anyhow::Result<SpecialistResult> {
        let explicit = store
            .list(peer_id, Some(ObservationLevel::Explicit), 100)
            .await?;

        if explicit.is_empty() {
            return Ok(SpecialistResult::default());
        }

        let facts: Vec<String> = explicit.iter().map(|o| o.content.clone()).collect();
        let facts_block = facts.join("\n- ");

        let hint_block = hints
            .map(|h| {
                format!(
                    "\n\nFocus especially on these anomalous facts:\n- {}",
                    h.join("\n- ")
                )
            })
            .unwrap_or_default();

        let system = format!(
            "You are a deduction specialist. Given explicit facts about a user, derive logical necessities (if X then Y).\n\
             Return JSON: {{\"derived\": [{{\"content\": \"...\", \"source_ids\": [...]}}]}}\n\
             Max {} derivations. Be concise.",
            self.config.max_iterations
        );

        let user = format!("Explicit facts:\n- {facts_block}{hint_block}");

        let result: DerivationResult = complete_json(
            provider,
            &self.config.model,
            self.config.temperature,
            &system,
            &user,
            2,
        )
        .await?;

        let mut created = 0;
        for d in result.derived.into_iter().take(self.config.max_iterations) {
            let obs = Observation::explicit(peer_id, d.content)
                .with_level(ObservationLevel::Deductive)
                .with_sources(d.source_ids);
            if let Err(e) = store.upsert(&obs).await {
                warn!(peer_id, error = %e, "Failed to store deductive observation");
            } else {
                created += 1;
            }
        }

        debug!(peer_id, created, "Deduction specialist finished");
        Ok(SpecialistResult {
            success: true,
            created,
        })
    }
}

/// Induction specialist — finds patterns across observations.
pub struct InductionSpecialist {
    config: SpecialistConfig,
}

impl InductionSpecialist {
    pub fn new(config: SpecialistConfig) -> Self {
        Self { config }
    }

    /// Run induction on all observations to find patterns.
    pub async fn run<S: ObservationStore>(
        &self,
        provider: &dyn Provider,
        store: &S,
        peer_id: &str,
        hints: Option<&[String]>,
    ) -> anyhow::Result<SpecialistResult> {
        let all = store.list(peer_id, None, 200).await?;

        if all.is_empty() {
            return Ok(SpecialistResult::default());
        }

        let obs_block: String = all
            .iter()
            .map(|o| format!("[{:?}] {}", o.level, o.content))
            .collect::<Vec<_>>()
            .join("\n");

        let hint_block = hints
            .map(|h| {
                format!(
                    "\n\nPay attention to these anomalous observations:\n- {}",
                    h.join("\n- ")
                )
            })
            .unwrap_or_default();

        let system = format!(
            "You are an induction specialist. Given observations about a user, find patterns (\"User tends to...\").\n\
             Return JSON: {{\"derived\": [{{\"content\": \"...\", \"source_ids\": [...]}}]}}\n\
             Max {} patterns. Be concise.",
            self.config.max_iterations
        );

        let user = format!("Observations:\n{obs_block}{hint_block}");

        let result: DerivationResult = complete_json(
            provider,
            &self.config.model,
            self.config.temperature,
            &system,
            &user,
            2,
        )
        .await?;

        let mut created = 0;
        for d in result.derived.into_iter().take(self.config.max_iterations) {
            let obs = Observation::explicit(peer_id, d.content)
                .with_level(ObservationLevel::Inductive)
                .with_sources(d.source_ids);
            if let Err(e) = store.upsert(&obs).await {
                warn!(peer_id, error = %e, "Failed to store inductive observation");
            } else {
                created += 1;
            }
        }

        debug!(peer_id, created, "Induction specialist finished");
        Ok(SpecialistResult {
            success: true,
            created,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_specialist_config() {
        let cfg = SpecialistConfig::default();
        assert_eq!(cfg.max_iterations, 15);
        assert!((cfg.temperature - 0.3).abs() < 0.01);
        assert_eq!(cfg.model, "gpt-4o-mini");
    }

    #[test]
    fn specialist_result_default() {
        let result = SpecialistResult::default();
        assert!(!result.success);
        assert_eq!(result.created, 0);
    }

    #[test]
    fn deduction_specialist_creation() {
        let config = SpecialistConfig::default();
        let _specialist = DeductionSpecialist::new(config);
    }

    #[test]
    fn induction_specialist_creation() {
        let config = SpecialistConfig::default();
        let _specialist = InductionSpecialist::new(config);
    }

    #[test]
    fn derivation_result_deserializes() {
        let json = r#"{"derived": [{"content": "test", "source_ids": ["id1"]}]}"#;
        let result: DerivationResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.derived.len(), 1);
        assert_eq!(result.derived[0].content, "test");
    }

    #[test]
    fn derivation_result_empty() {
        let json = r#"{"derived": []}"#;
        let result: DerivationResult = serde_json::from_str(json).unwrap();
        assert!(result.derived.is_empty());
    }

    #[test]
    fn derived_obs_without_sources() {
        let json = r#"{"content": "test"}"#;
        let obs: DerivedObs = serde_json::from_str(json).unwrap();
        assert_eq!(obs.content, "test");
        assert!(obs.source_ids.is_empty());
    }
}
