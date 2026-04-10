//! Entity extraction from text using LLM (Universal AI Stack P3).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::graph::error::{GraphError, GraphResult};
use crate::llm::complete_json;
use crate::providers::traits::Provider;

/// Extracted entity from text.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExtractedEntity {
    pub name: String,
    pub entity_type: String,
    #[serde(default)]
    pub properties: serde_json::Value,
}

/// Extracted relationship from text.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExtractedRelation {
    pub source_name: String,
    pub target_name: String,
    pub relation_type: String,
    #[serde(default)]
    pub properties: serde_json::Value,
}

/// Result of entity extraction.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExtractionResult {
    pub entities: Vec<ExtractedEntity>,
    pub relations: Vec<ExtractedRelation>,
}

/// Configuration for entity extraction.
#[derive(Debug, Clone)]
pub struct ExtractorConfig {
    pub model: String,
    pub temperature: f64,
    pub max_entities: usize,
    pub max_relations: usize,
}

impl Default for ExtractorConfig {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".into(),
            temperature: 0.2,
            max_entities: 50,
            max_relations: 100,
        }
    }
}

/// Entity extractor using LLM.
pub struct EntityExtractor<P> {
    provider: P,
    config: ExtractorConfig,
}

impl<P: Provider> EntityExtractor<P> {
    pub fn new(provider: P, config: ExtractorConfig) -> Self {
        Self { provider, config }
    }

    /// Extract entities and relations from text.
    pub async fn extract(&self, text: &str) -> GraphResult<ExtractionResult> {
        if text.trim().is_empty() {
            return Ok(ExtractionResult {
                entities: vec![],
                relations: vec![],
            });
        }

        let system = format!(
            "You extract entities and relationships from text.\n\
             Return JSON: {{\"entities\": [{{\"name\": \"...\", \"entity_type\": \"...\", \"properties\": {{}}}}], \
             \"relations\": [{{\"source_name\": \"...\", \"target_name\": \"...\", \"relation_type\": \"...\", \"properties\": {{}}}}]}}\n\
             Max {} entities, {} relations. Be precise and concise.",
            self.config.max_entities, self.config.max_relations
        );

        let result: ExtractionResult = complete_json(
            &self.provider,
            &self.config.model,
            self.config.temperature,
            &system,
            text,
            2,
        )
        .await
        .map_err(|e| GraphError::extraction(e.to_string()))?;

        debug!(
            entities = result.entities.len(),
            relations = result.relations.len(),
            "Extraction complete"
        );

        Ok(result)
    }
}

/// Stateless extractor for backward compatibility (returns empty results).
pub struct StatelessExtractor;

impl StatelessExtractor {
    pub fn new() -> Self {
        Self
    }

    pub async fn extract(&self, _text: &str) -> GraphResult<ExtractionResult> {
        Ok(ExtractionResult {
            entities: vec![],
            relations: vec![],
        })
    }
}

impl Default for StatelessExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_result_serialization() {
        let result = ExtractionResult {
            entities: vec![ExtractedEntity {
                name: "Alice".to_string(),
                entity_type: "Person".to_string(),
                properties: serde_json::json!({}),
            }],
            relations: vec![],
        };

        let json = serde_json::to_string(&result).unwrap();
        let parsed: ExtractionResult = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.entities.len(), 1);
    }
}
