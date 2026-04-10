//! Repair manager — self-correction using past error resolutions (Universal AI Stack P3).
//!
//! Queries the knowledge graph for similar past errors and suggests alternative approaches.

use std::sync::Arc;

use tracing::{debug, info};

use crate::graph::client::GrafeoClient;
use crate::graph::tasks::distillation::{ErrorResolution, MemoryDistiller};
use crate::llm::complete_json;
use crate::providers::traits::Provider;
use schemars::JsonSchema;
use serde::Deserialize;

/// Configuration for the repair manager.
#[derive(Debug, Clone)]
pub struct RepairConfig {
    pub model: String,
    pub temperature: f64,
    pub max_retries: usize,
    /// Whether to query similar errors from the graph.
    pub query_similar_errors: bool,
}

impl Default for RepairConfig {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".into(),
            temperature: 0.3,
            max_retries: 2,
            query_similar_errors: true,
        }
    }
}

/// LLM response for repair suggestion.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
struct RepairSuggestion {
    /// Alternative approach to try.
    approach: String,
    /// Explanation of why this might work.
    rationale: String,
    /// Confidence level (0.0–1.0).
    #[serde(default)]
    confidence: f32,
}

/// Result of a repair attempt.
#[derive(Debug, Clone)]
pub struct RepairResult {
    pub suggestion: String,
    pub rationale: String,
    pub confidence: f32,
    pub similar_resolutions: Vec<ErrorResolution>,
}

/// Repair manager for self-correction.
pub struct RepairManager {
    distiller: Arc<MemoryDistiller>,
    config: RepairConfig,
}

impl RepairManager {
    pub fn new(client: Arc<GrafeoClient>, config: RepairConfig) -> Self {
        let distiller = Arc::new(MemoryDistiller::new(client));
        Self { distiller, config }
    }

    /// Attempt to repair a failed action.
    ///
    /// Queries past error resolutions and uses LLM to suggest an alternative approach.
    /// `provider` is passed as a parameter to avoid trait object conflicts.
    pub async fn repair(
        &self,
        provider: &dyn Provider,
        error_type: &str,
        error_message: &str,
        context: &str,
    ) -> anyhow::Result<RepairResult> {
        let similar = if self.config.query_similar_errors {
            self.distiller
                .find_similar_errors(error_message)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let past_resolutions = if similar.is_empty() {
            String::new()
        } else {
            let items: Vec<String> = similar
                .iter()
                .map(|r| {
                    format!(
                        "- Error: {}\n  Resolution: {}",
                        r.error_message, r.resolution
                    )
                })
                .collect();
            format!("\n\nPast similar resolutions:\n{}", items.join("\n"))
        };

        let system = "You are a repair specialist. Given an error and context, suggest an alternative approach.\n\
                      Return JSON: {\"approach\": \"...\", \"rationale\": \"...\", \"confidence\": 0.0-1.0}";

        let user = format!(
            "Error type: {error_type}\nError message: {error_message}\nContext: {context}{past_resolutions}"
        );

        let suggestion: RepairSuggestion = complete_json(
            provider,
            &self.config.model,
            self.config.temperature,
            system,
            &user,
            2,
        )
        .await?;

        debug!(
            error_type,
            confidence = suggestion.confidence,
            "Repair suggestion generated"
        );

        Ok(RepairResult {
            suggestion: suggestion.approach,
            rationale: suggestion.rationale,
            confidence: suggestion.confidence,
            similar_resolutions: similar,
        })
    }

    /// Record a successful repair for future reference.
    pub async fn record_success(
        &self,
        error_type: &str,
        error_message: &str,
        resolution: &str,
        context: &str,
    ) -> anyhow::Result<()> {
        self.distiller
            .record_error_resolution(error_type, error_message, resolution, context)
            .await?;
        info!(error_type, "Repair success recorded");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_repair_config() {
        let cfg = RepairConfig::default();
        assert_eq!(cfg.max_retries, 2);
        assert!(cfg.query_similar_errors);
    }
}
