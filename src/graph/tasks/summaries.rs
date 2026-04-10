//! Community summaries — LLM-generated summaries for Louvain clusters (Universal AI Stack P3).
//!
//! After clustering, each community can be summarized for global reasoning queries.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tracing::{debug, info};

use crate::graph::client::GrafeoClient;
use crate::graph::error::{GraphError, GraphResult};
use crate::llm::complete_json;
use crate::providers::traits::Provider;
use schemars::JsonSchema;

#[allow(unused_imports)]
use std::marker::PhantomData;

/// A community summary stored in the graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommunitySummary {
    pub community_id: String,
    pub title: String,
    pub summary: String,
    pub key_entities: Vec<String>,
    pub key_themes: Vec<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// LLM response for community summarization.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
struct SummaryResponse {
    title: String,
    summary: String,
    key_themes: Vec<String>,
}

/// Configuration for community summarization.
#[derive(Debug, Clone)]
pub struct SummaryConfig {
    pub model: String,
    pub temperature: f64,
    pub max_entities_per_community: usize,
}

impl Default for SummaryConfig {
    fn default() -> Self {
        Self {
            model: "gpt-4o-mini".into(),
            temperature: 0.3,
            max_entities_per_community: 50,
        }
    }
}

/// Community summarizer using LLM.
pub struct CommunitySummarizer {
    client: Arc<GrafeoClient>,
    config: SummaryConfig,
}

impl CommunitySummarizer {
    pub fn new(client: Arc<GrafeoClient>, config: SummaryConfig) -> Self {
        Self { client, config }
    }

    /// Summarize a single community by its ID.
    pub async fn summarize_community(
        &self,
        provider: &dyn Provider,
        community_id: &str,
    ) -> GraphResult<CommunitySummary> {
        let entities = self.fetch_community_entities(community_id).await?;

        if entities.is_empty() {
            return Err(GraphError::query(format!(
                "Community {community_id} has no entities"
            )));
        }

        let entity_list = entities
            .iter()
            .take(self.config.max_entities_per_community)
            .map(|(name, etype)| format!("- {name} ({etype})"))
            .collect::<Vec<_>>()
            .join("\n");

        let system = "You summarize a community of related entities from a knowledge graph.\n\
                      Return JSON: {\"title\": \"...\", \"summary\": \"...\", \"key_themes\": [\"...\"]}\n\
                      Be concise but informative.";

        let user = format!("Community entities:\n{entity_list}");

        let response: SummaryResponse = complete_json(
            provider,
            &self.config.model,
            self.config.temperature,
            system,
            &user,
            2,
        )
        .await
        .map_err(|e| GraphError::query(e.to_string()))?;

        let summary = CommunitySummary {
            community_id: community_id.to_string(),
            title: response.title,
            summary: response.summary,
            key_entities: entities.iter().take(10).map(|(n, _)| n.clone()).collect(),
            key_themes: response.key_themes,
            created_at: chrono::Utc::now(),
        };

        self.store_summary(&summary).await?;

        debug!(community_id, "Community summarized");
        Ok(summary)
    }

    /// Summarize all communities in the graph.
    pub async fn summarize_all(
        &self,
        provider: &dyn Provider,
    ) -> GraphResult<Vec<CommunitySummary>> {
        let community_ids = self.fetch_community_ids().await?;
        let mut summaries = Vec::new();

        for cid in community_ids {
            match self.summarize_community(provider, &cid).await {
                Ok(s) => summaries.push(s),
                Err(e) => {
                    debug!(community_id = %cid, error = %e, "Failed to summarize community");
                }
            }
        }

        info!(count = summaries.len(), "All communities summarized");
        Ok(summaries)
    }

    /// Fetch entity names and types for a community.
    async fn fetch_community_entities(
        &self,
        community_id: &str,
    ) -> GraphResult<Vec<(String, String)>> {
        let query = r#"
            MATCH (n {community_id: $cid})
            RETURN n.name as name, labels(n)[0] as type
            LIMIT 100
        "#;

        let params = serde_json::json!({ "cid": community_id });
        let result = self.client.execute_cypher(query, Some(params)).await?;

        let mut entities = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let name = row
                        .first()
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let etype = row
                        .get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or("Entity")
                        .to_string();
                    if !name.is_empty() {
                        entities.push((name, etype));
                    }
                }
            }
        }

        Ok(entities)
    }

    /// Fetch all community IDs from the graph.
    async fn fetch_community_ids(&self) -> GraphResult<Vec<String>> {
        let query = r#"
            MATCH (n)
            WHERE n.community_id IS NOT NULL
            RETURN DISTINCT n.community_id as cid
        "#;

        let result = self.client.execute_cypher(query, None).await?;

        let mut ids = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(cid) = item
                    .get("row")
                    .and_then(|r| r.get(0))
                    .and_then(|v| v.as_str())
                {
                    ids.push(cid.to_string());
                }
            }
        }

        Ok(ids)
    }

    /// Store a community summary in the graph.
    async fn store_summary(&self, summary: &CommunitySummary) -> GraphResult<()> {
        let query = r#"
            MERGE (s:CommunitySummary {community_id: $cid})
            SET s.title = $title,
                s.summary = $summary,
                s.key_entities = $entities,
                s.key_themes = $themes,
                s.created_at = $timestamp
            RETURN s.community_id
        "#;

        let params = serde_json::json!({
            "cid": summary.community_id,
            "title": summary.title,
            "summary": summary.summary,
            "entities": serde_json::to_string(&summary.key_entities)?,
            "themes": serde_json::to_string(&summary.key_themes)?,
            "timestamp": summary.created_at.to_rfc3339(),
        });

        self.client.execute_cypher(query, Some(params)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn community_summary_serialization() {
        let summary = CommunitySummary {
            community_id: "c1".into(),
            title: "Test Community".into(),
            summary: "A test".into(),
            key_entities: vec!["e1".into()],
            key_themes: vec!["theme1".into()],
            created_at: chrono::Utc::now(),
        };

        let json = serde_json::to_string(&summary).unwrap();
        let parsed: CommunitySummary = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.community_id, "c1");
    }
}
