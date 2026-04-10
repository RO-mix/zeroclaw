//! Entity extraction from text using LLM.

use serde::{Deserialize, Serialize};

use crate::graph::error::GraphResult;

/// Extracted entity from text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedEntity {
    pub name: String,
    pub entity_type: String,
    pub properties: serde_json::Value,
}

/// Extracted relationship from text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedRelation {
    pub source_name: String,
    pub target_name: String,
    pub relation_type: String,
    pub properties: serde_json::Value,
}

/// Result of entity extraction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub entities: Vec<ExtractedEntity>,
    pub relations: Vec<ExtractedRelation>,
}

/// Entity extractor using LLM.
pub struct EntityExtractor {
    // TODO: Add LLM provider reference
}

impl EntityExtractor {
    pub fn new() -> Self {
        Self {}
    }

    /// Extract entities and relations from text.
    pub async fn extract(&self, _text: &str) -> GraphResult<ExtractionResult> {
        // TODO: Implement LLM-based extraction
        Ok(ExtractionResult {
            entities: vec![],
            relations: vec![],
        })
    }
}

impl Default for EntityExtractor {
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
