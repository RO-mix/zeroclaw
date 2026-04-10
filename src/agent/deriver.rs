//! Deriver agent — extracts observations from messages (Universal AI Stack P1).
//!
//! Runs asynchronously after message ingestion to populate [`ObservationStore`]
//! and update [`PeerCard`].

use crate::llm::complete_json;
use crate::memory::observations::{Observation, ObservationLevel, ObservationStore};
use crate::memory::peer_card::{PeerCard, PeerCardStore};
use crate::providers::traits::Provider;
use schemars::JsonSchema;
use serde::Deserialize;
use tracing::{debug, warn};

/// LLM response schema for observation extraction.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
struct ExtractionResult {
    /// Extracted observations (may be empty).
    observations: Vec<ExtractedObs>,
    /// Updated peer card facts (replaces existing).
    #[serde(default)]
    peer_card_facts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
struct ExtractedObs {
    content: String,
    #[serde(default)]
    level: String,
}

/// Configuration for the deriver.
#[derive(Debug, Clone)]
pub struct DeriverConfig {
    /// Model to use for extraction.
    pub model: String,
    /// Max observations per message batch.
    pub max_observations: usize,
    /// Temperature for LLM call.
    pub temperature: f64,
}

impl Default for DeriverConfig {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".into(),
            max_observations: 10,
            temperature: 0.2,
        }
    }
}

/// Deriver agent that extracts observations from conversation turns.
pub struct Deriver<O, C> {
    obs_store: O,
    card_store: C,
    config: DeriverConfig,
}

impl<O, C> Deriver<O, C>
where
    O: ObservationStore,
    C: PeerCardStore,
{
    pub fn new(obs_store: O, card_store: C, config: DeriverConfig) -> Self {
        Self {
            obs_store,
            card_store,
            config,
        }
    }

    /// Extract observations from a batch of messages for a peer.
    ///
    /// `messages` should be recent conversation turns (user + assistant).
    /// `provider` is passed as a parameter to avoid trait object conflicts.
    pub async fn derive(
        &self,
        provider: &dyn Provider,
        peer_id: &str,
        messages: &[String],
        source_ids: &[String],
    ) -> anyhow::Result<usize> {
        if messages.is_empty() {
            return Ok(0);
        }

        let joined = messages.join("\n---\n");
        let system = format!(
            "You extract factual observations about the user from conversation messages.\n\
             Return JSON with:\n\
             - observations: array of {{content, level}} where level is one of: explicit, deductive, inductive, contradiction\n\
             - peer_card_facts: array of short bullet-point facts summarizing the user (max 40)\n\
             Be concise. Max {} observations.",
            self.config.max_observations
        );

        let result: ExtractionResult = complete_json(
            provider,
            &self.config.model,
            self.config.temperature,
            &system,
            &joined,
            2,
        )
        .await?;

        let mut count = 0;
        for ext in result
            .observations
            .into_iter()
            .take(self.config.max_observations)
        {
            let level = match ext.level.to_ascii_lowercase().as_str() {
                "deductive" => ObservationLevel::Deductive,
                "inductive" => ObservationLevel::Inductive,
                "contradiction" => ObservationLevel::Contradiction,
                _ => ObservationLevel::Explicit,
            };
            let obs = Observation::explicit(peer_id, ext.content)
                .with_level(level)
                .with_sources(source_ids.to_vec());

            if let Err(e) = self.obs_store.upsert(&obs).await {
                warn!(peer_id, error = %e, "Failed to store observation");
            } else {
                count += 1;
            }
        }

        if !result.peer_card_facts.is_empty() {
            let mut card = self
                .card_store
                .get(peer_id)
                .await
                .unwrap_or_else(|_| PeerCard::new(peer_id));
            card.set_facts(result.peer_card_facts);
            if let Err(e) = self.card_store.save(&card).await {
                warn!(peer_id, error = %e, "Failed to save peer card");
            }
        }

        debug!(peer_id, count, "Derived observations");
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config() {
        let cfg = DeriverConfig::default();
        assert_eq!(cfg.max_observations, 10);
    }
}
