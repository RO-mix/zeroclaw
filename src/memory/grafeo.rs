//! Grafeo graph database memory backend.
//!
//! Interacts with the Grafeo (Neo4j-compatible) API to store knowledge nodes
//! and traverse semantic relationships.

use super::traits::{Memory, MemoryCategory, MemoryEntry, ProceduralMessage};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Grafeo API client for memory.
pub struct GrafeoMemory {
    client: reqwest::Client,
    base_url: String,
    namespace: String,
}

#[derive(Serialize)]
struct CypherRequest {
    query: String,
    params: serde_json::Value,
}

#[derive(Deserialize)]
struct CypherResponse {
    results: Vec<serde_json::Value>,
}

/// Represents a parsed node for ingestion
#[derive(Deserialize, Debug)]
struct ExtractedNode {
    id: String,
    name: String,
    label: String,
    #[serde(default)]
    aliases: Vec<String>,
}

/// Represents a parsed edge for ingestion
#[derive(Deserialize, Debug)]
struct ExtractedEdge {
    from: String,
    to: String,
    #[serde(rename = "type")]
    rel_type: String,
    #[serde(default)]
    weight: f64,
}

#[derive(Deserialize, Debug)]
struct GraphExtraction {
    #[serde(default)]
    nodes: Vec<ExtractedNode>,
    #[serde(default)]
    edges: Vec<ExtractedEdge>,
}

impl GrafeoMemory {
    pub fn new(url: &str, namespace: &str) -> Self {
        let base_url = url.trim_end_matches('/').to_string();
        let client = crate::config::build_runtime_proxy_client("memory.grafeo");

        Self {
            client,
            base_url,
            namespace: namespace.to_string(),
        }
    }

    async fn execute_cypher(
        &self,
        query: &str,
        params: serde_json::Value,
    ) -> Result<Vec<serde_json::Value>> {
        let url = format!("{}/cypher", self.base_url);
        // Fallback to /query if /cypher doesn't work, though standard is usually cypher endpoint or we can try both.
        // The skill `grafeo-retrieval.md` used POST `/cypher`. Let's use `/cypher`.

        let req = CypherRequest {
            query: query.to_string(),
            params,
        };

        let resp = self
            .client
            .post(&url)
            .json(&req)
            .send()
            .await
            .context("failed to send Cypher query to Grafeo")?;

        if !resp.status().is_success() {
            // Fallback for some grafeo instances
            let url_alt = format!("{}/query", self.base_url);
            let resp_alt = self.client.post(&url_alt).json(&req).send().await?;
            let data: CypherResponse = resp_alt
                .json()
                .await
                .unwrap_or(CypherResponse { results: vec![] });
            return Ok(data.results);
        }

        let data: CypherResponse = resp
            .json()
            .await
            .context("failed to parse Grafeo response JSON")?;
        Ok(data.results)
    }

    async fn ingest_graph_data(&self, extraction: GraphExtraction) {
        for node in extraction.nodes {
            let cypher = format!(
                "MERGE (n:{} {{name: $name}}) 
                 ON CREATE SET n.id = $id, n.aliases = $aliases, n.timestamp = timestamp(), n.namespace = $ns
                 ON MATCH SET n.aliases = $aliases",
                node.label.replace(|c: char| !c.is_alphanumeric(), "") // basic sanitize
            );
            let params = serde_json::json!({
                "id": node.id,
                "name": node.name,
                "aliases": node.aliases,
                "ns": self.namespace
            });
            let _ = self.execute_cypher(&cypher, params).await;
        }

        for edge in extraction.edges {
            let cypher = format!(
                "MATCH (a {{id: $from}}), (b {{id: $to}}) 
                 MERGE (a)-[r:{} ]->(b) 
                 ON CREATE SET r.weight = $weight, r.timestamp = timestamp()",
                edge.rel_type.replace(|c: char| !c.is_alphanumeric(), "")
            );
            let params = serde_json::json!({
                "from": edge.from,
                "to": edge.to,
                "weight": if edge.weight == 0.0 { 1.0 } else { edge.weight }
            });
            let _ = self.execute_cypher(&cypher, params).await;
        }
    }
}

#[async_trait]
impl Memory for GrafeoMemory {
    fn name(&self) -> &str {
        "grafeo"
    }

    async fn store(
        &self,
        _key: &str,
        content: &str,
        _category: MemoryCategory,
        _session_id: Option<&str>,
    ) -> Result<()> {
        // Try to parse unstructured content if it contains a JSON block representing a graph extraction
        // Look for ```json ... ``` blocks
        if let Some(start) = content.find("```json") {
            if let Some(end) = content[start + 7..].find("```") {
                let json_str = &content[start + 7..start + 7 + end];
                if let Ok(extraction) = serde_json::from_str::<GraphExtraction>(json_str) {
                    self.ingest_graph_data(extraction).await;
                    return Ok(());
                }
            }
        }

        // Also try parsing the raw content directly if it's just JSON
        if let Ok(extraction) = serde_json::from_str::<GraphExtraction>(content) {
            self.ingest_graph_data(extraction).await;
        }

        Ok(())
    }

    async fn store_procedural(
        &self,
        messages: &[ProceduralMessage],
        _session_id: Option<&str>,
    ) -> Result<()> {
        // Procedural traces can contain [SUCCESS_PATTERN] and structured graph extractions
        for msg in messages {
            let _ = self
                .store("", &msg.content, MemoryCategory::Core, None)
                .await;
        }
        Ok(())
    }

    async fn recall(
        &self,
        query: &str,
        limit: usize,
        _session_id: Option<&str>,
        _since: Option<&str>,
        _until: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        // We use keywords extracted from the query to do a neighborhood search.
        let keywords: Vec<&str> = query
            .split_whitespace()
            .filter(|w| w.len() > 3)
            .take(5)
            .collect();

        if keywords.is_empty() {
            return Ok(vec![]);
        }

        let cypher = "
            MATCH (n) 
            WHERE ANY(kw IN $keywords WHERE n.name CONTAINS kw OR ANY(alias IN n.aliases WHERE alias CONTAINS kw)) 
              AND (n.namespace = $ns OR n.namespace IS NULL)
            OPTIONAL MATCH (n)-[r]-(m) 
            RETURN n, r, m 
            LIMIT $limit
        ";

        let params = serde_json::json!({
            "keywords": keywords,
            "ns": self.namespace,
            "limit": limit,
        });

        let results = self
            .execute_cypher(cypher, params)
            .await
            .unwrap_or_default();

        if results.is_empty() {
            return Ok(vec![]);
        }

        // Format the graph neighborhood into a readable context block
        let mut context_lines = Vec::new();
        context_lines.push("## Knowledge Graph Context".to_string());

        let mut seen_nodes = std::collections::HashSet::new();

        for res in results {
            if let Some(n) = res.get("n") {
                let name = n.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown");
                let label = n.get("label").and_then(|v| v.as_str()).unwrap_or("Concept");

                if seen_nodes.insert(name.to_string()) {
                    context_lines.push(format!("Node [{}] ({}): {}", label, name, name));
                }

                if let (Some(r), Some(m)) = (res.get("r"), res.get("m")) {
                    let m_name = m.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown");
                    let rel_type = r
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("RELATED_TO");
                    context_lines.push(format!("  - {} -> {}", rel_type, m_name));
                }
            }
        }

        Ok(vec![MemoryEntry {
            id: "grafeo:neighborhood".into(),
            key: "graph_context".into(),
            content: context_lines.join("\n"),
            category: MemoryCategory::Core,
            timestamp: chrono::Utc::now().to_rfc3339(),
            session_id: None,
            score: Some(0.9), // Structural links are highly relevant
            namespace: self.namespace.clone(),
            importance: Some(0.8),
            superseded_by: None,
        }])
    }

    async fn get(&self, _key: &str) -> Result<Option<MemoryEntry>> {
        Ok(None)
    }

    async fn list(
        &self,
        _category: Option<&MemoryCategory>,
        _session_id: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        Ok(vec![])
    }

    async fn forget(&self, _key: &str) -> Result<bool> {
        Ok(false)
    }

    async fn count(&self) -> Result<usize> {
        Ok(0)
    }

    async fn health_check(&self) -> bool {
        let url = format!(
            "{}/",
            self.base_url
                .trim_end_matches("/query")
                .trim_end_matches("/cypher")
        );
        self.client.get(url).send().await.is_ok()
    }
}
