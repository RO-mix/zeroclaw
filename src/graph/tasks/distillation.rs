//! Memory distillation ("dreaming") for session consolidation.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tracing::{debug, info};

use crate::graph::client::GrafeoClient;
use crate::graph::error::GraphResult;

/// Session distillation record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDistillation {
    pub session_id: String,
    pub summary: String,
    pub key_entities: Vec<String>,
    pub key_relations: Vec<String>,
    pub lessons_learned: Vec<String>,
    pub distilled_at: chrono::DateTime<chrono::Utc>,
}

/// Error resolution record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResolution {
    pub error_type: String,
    pub error_message: String,
    pub resolution: String,
    pub context: String,
    pub recorded_at: chrono::DateTime<chrono::Utc>,
}

/// Memory distiller for session consolidation.
pub struct MemoryDistiller {
    client: Arc<GrafeoClient>,
}

impl MemoryDistiller {
    pub fn new(client: Arc<GrafeoClient>) -> Self {
        Self { client }
    }

    /// Distill a session into consolidated knowledge.
    pub async fn distill_session(
        &self,
        session_id: &str,
        summary: &str,
        entities: Vec<String>,
        relations: Vec<String>,
        lessons: Vec<String>,
    ) -> GraphResult<SessionDistillation> {
        let distillation = SessionDistillation {
            session_id: session_id.to_string(),
            summary: summary.to_string(),
            key_entities: entities,
            key_relations: relations,
            lessons_learned: lessons,
            distilled_at: chrono::Utc::now(),
        };

        // Store distillation in graph
        let query = r#"
            CREATE (d:SessionDistillation {
                id: $id,
                session_id: $session_id,
                summary: $summary,
                key_entities: $entities,
                key_relations: $relations,
                lessons_learned: $lessons,
                distilled_at: $timestamp
            })
            RETURN d.id
        "#;

        let params = serde_json::json!({
            "id": format!("distill_{}", session_id),
            "session_id": distillation.session_id,
            "summary": distillation.summary,
            "entities": serde_json::to_string(&distillation.key_entities)?,
            "relations": serde_json::to_string(&distillation.key_relations)?,
            "lessons": serde_json::to_string(&distillation.lessons_learned)?,
            "timestamp": distillation.distilled_at.to_rfc3339(),
        });

        self.client.execute_cypher(query, Some(params)).await?;

        info!(session_id, "Session distilled");
        Ok(distillation)
    }

    /// Record an error resolution for future reference.
    pub async fn record_error_resolution(
        &self,
        error_type: &str,
        error_message: &str,
        resolution: &str,
        context: &str,
    ) -> GraphResult<ErrorResolution> {
        let record = ErrorResolution {
            error_type: error_type.to_string(),
            error_message: error_message.to_string(),
            resolution: resolution.to_string(),
            context: context.to_string(),
            recorded_at: chrono::Utc::now(),
        };

        let query = r#"
            CREATE (e:ErrorResolution {
                id: $id,
                error_type: $error_type,
                error_message: $error_message,
                resolution: $resolution,
                context: $context,
                recorded_at: $timestamp
            })
            RETURN e.id
        "#;

        let params = serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "error_type": record.error_type,
            "error_message": record.error_message,
            "resolution": record.resolution,
            "context": record.context,
            "timestamp": record.recorded_at.to_rfc3339(),
        });

        self.client.execute_cypher(query, Some(params)).await?;

        info!(error_type, "Error resolution recorded");
        Ok(record)
    }

    /// Find similar past error resolutions.
    pub async fn find_similar_errors(
        &self,
        error_message: &str,
    ) -> GraphResult<Vec<ErrorResolution>> {
        let query = r#"
            MATCH (e:ErrorResolution)
            WHERE e.error_message CONTAINS $keyword
            RETURN e.error_type, e.error_message, e.resolution, e.context, e.recorded_at
            ORDER BY e.recorded_at DESC
            LIMIT 5
        "#;

        // Extract first significant word as keyword
        let keyword = error_message
            .split_whitespace()
            .find(|w| w.len() > 3)
            .unwrap_or(error_message);

        let params = serde_json::json!({ "keyword": keyword });
        let result = self.client.execute_cypher(query, Some(params)).await?;

        let mut resolutions = Vec::new();

        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let resolution = ErrorResolution {
                        error_type: row
                            .get(0)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        error_message: row
                            .get(1)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        resolution: row
                            .get(2)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        context: row
                            .get(3)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        recorded_at: row
                            .get(4)
                            .and_then(|v| v.as_str())
                            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                            .map(|dt| dt.with_timezone(&chrono::Utc))
                            .unwrap_or_else(chrono::Utc::now),
                    };
                    resolutions.push(resolution);
                }
            }
        }

        debug!(count = resolutions.len(), "Found similar error resolutions");
        Ok(resolutions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_distillation_serialization() {
        let distillation = SessionDistillation {
            session_id: "session1".to_string(),
            summary: "Test session".to_string(),
            key_entities: vec!["entity1".to_string()],
            key_relations: vec!["rel1".to_string()],
            lessons_learned: vec!["lesson1".to_string()],
            distilled_at: chrono::Utc::now(),
        };

        let json = serde_json::to_string(&distillation).unwrap();
        let parsed: SessionDistillation = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.session_id, "session1");
        assert_eq!(parsed.key_entities.len(), 1);
    }

    #[test]
    fn error_resolution_serialization() {
        let resolution = ErrorResolution {
            error_type: "ConnectionError".to_string(),
            error_message: "Failed to connect".to_string(),
            resolution: "Check network".to_string(),
            context: "During API call".to_string(),
            recorded_at: chrono::Utc::now(),
        };

        let json = serde_json::to_string(&resolution).unwrap();
        let parsed: ErrorResolution = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.error_type, "ConnectionError");
    }
}
