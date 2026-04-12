//! Grafeo graph database memory backend.
//!
//! Interacts with the Grafeo (Neo4j-compatible) API to store knowledge nodes
//! and traverse semantic relationships.

use super::traits::{Memory, MemoryCategory, MemoryEntry, ProceduralMessage};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Grafeo API client for memory.
pub struct GrafeoMemory {
    client: reqwest::Client,
    base_url: String,
    namespace: String,
}

#[derive(Serialize)]
struct CypherRequest {
    query: String,
}

#[derive(Deserialize)]
struct CypherResponse {
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    rows: Vec<Vec<serde_json::Value>>,
}

/// Enriched node for ingestion with provenance and semantic meta-properties.
///
/// All new fields are `#[serde(default)]` for backward compat with old JSON.
#[derive(Deserialize, Serialize, Debug, Clone)]
struct ExtractedNode {
    id: String,
    name: String,
    label: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    source_chunk_ids: Vec<String>,
    #[serde(default)]
    source_doc_ids: Vec<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    extraction_tier: Option<String>,
    #[serde(default)]
    properties: serde_json::Map<String, serde_json::Value>,
}

/// Enriched edge for ingestion with provenance and evidence metadata.
#[derive(Deserialize, Serialize, Debug, Clone)]
struct ExtractedEdge {
    from: String,
    to: String,
    #[serde(rename = "type")]
    rel_type: String,
    #[serde(default)]
    weight: f64,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    source_chunk_ids: Vec<String>,
    #[serde(default)]
    evidence_text: Option<String>,
    #[serde(default)]
    extraction_tier: Option<String>,
    #[serde(default)]
    bidirectional: bool,
    #[serde(default)]
    properties: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize, Serialize, Debug)]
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

    fn escape_cypher(value: &str) -> String {
        value.replace('\\', "\\\\").replace('\'', "\\'")
    }

    async fn execute_cypher(&self, query: &str) -> Result<Vec<serde_json::Value>> {
        let url = format!("{}/cypher", self.base_url);
        let req = CypherRequest {
            query: query.to_string(),
        };

        let resp = self
            .client
            .post(&url)
            .json(&req)
            .send()
            .await
            .context("failed to send Cypher query to Grafeo")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            tracing::debug!(status = %status, body = %body, "Grafeo cypher error");
            anyhow::bail!("Grafeo returned {status}: {body}");
        }

        let data: CypherResponse = resp
            .json()
            .await
            .context("failed to parse Grafeo response JSON")?;

        let results: Vec<serde_json::Value> = data
            .rows
            .into_iter()
            .map(|row| {
                let mut obj = serde_json::Map::new();
                for (i, col) in data.columns.iter().enumerate() {
                    if let Some(val) = row.get(i) {
                        obj.insert(col.clone(), val.clone());
                    }
                }
                serde_json::Value::Object(obj)
            })
            .collect();
        Ok(results)
    }

    async fn ingest_graph_data(&self, extraction: GraphExtraction) {
        let ns = Self::escape_cypher(&self.namespace);

        for node in extraction.nodes {
            let label = node
                .label
                .replace(|c: char| !c.is_alphanumeric(), "");
            if label.is_empty() {
                continue;
            }
            let name = Self::escape_cypher(&node.name);
            let id = Self::escape_cypher(&node.id);
            let aliases_str = node
                .aliases
                .iter()
                .map(|a| format!("'{}'", Self::escape_cypher(a)))
                .collect::<Vec<_>>()
                .join(", ");
            let chunk_ids_str = node
                .source_chunk_ids
                .iter()
                .map(|c| format!("'{}'", Self::escape_cypher(c)))
                .collect::<Vec<_>>()
                .join(", ");
            let doc_ids_str = node
                .source_doc_ids
                .iter()
                .map(|d| format!("'{}'", Self::escape_cypher(d)))
                .collect::<Vec<_>>()
                .join(", ");
            let desc = node
                .description
                .as_deref()
                .map(|d| Self::escape_cypher(d))
                .unwrap_or_default();
            let conf = node.confidence.unwrap_or(0.5);
            let tier = Self::escape_cypher(
                node.extraction_tier.as_deref().unwrap_or("unknown"),
            );

            let cypher = format!(
                "MERGE (n:{label} {{name: '{name}'}}) \
                 ON CREATE SET n.id = '{id}', n.aliases = [{aliases_str}], \
                 n.source_chunk_ids = [{chunk_ids_str}], \
                 n.source_doc_ids = [{doc_ids_str}], \
                 n.description = '{desc}', n.confidence = {conf}, \
                 n.extraction_tier = '{tier}', \
                 n.timestamp = timestamp(), n.namespace = '{ns}' \
                 ON MATCH SET n.aliases = [{aliases_str}], \
                 n.source_chunk_ids = [{chunk_ids_str}], \
                 n.source_doc_ids = [{doc_ids_str}], \
                 n.description = '{desc}', n.confidence = {conf}, \
                 n.extraction_tier = '{tier}'"
            );
            if let Err(e) = self.execute_cypher(&cypher).await {
                tracing::debug!(label, name, "grafeo node ingest failed: {e}");
            }
        }

        for edge in extraction.edges {
            let rel_type = edge
                .rel_type
                .replace(|c: char| !c.is_alphanumeric(), "");
            if rel_type.is_empty() {
                continue;
            }
            let from = Self::escape_cypher(&edge.from);
            let to = Self::escape_cypher(&edge.to);
            let weight = if edge.weight == 0.0 { 1.0 } else { edge.weight };
            let conf = edge.confidence.unwrap_or(0.5);
            let chunk_ids_str = edge
                .source_chunk_ids
                .iter()
                .map(|c| format!("'{}'", Self::escape_cypher(c)))
                .collect::<Vec<_>>()
                .join(", ");
            let evidence = edge
                .evidence_text
                .as_deref()
                .map(|e| Self::escape_cypher(e))
                .unwrap_or_default();
            let tier = Self::escape_cypher(
                edge.extraction_tier.as_deref().unwrap_or("unknown"),
            );

            let cypher = format!(
                "MATCH (a {{id: '{from}'}}), (b {{id: '{to}'}}) \
                 MERGE (a)-[r:{rel_type}]->(b) \
                 ON CREATE SET r.weight = {weight}, r.confidence = {conf}, \
                 r.source_chunk_ids = [{chunk_ids_str}], \
                 r.evidence_text = '{evidence}', r.extraction_tier = '{tier}', \
                 r.timestamp = timestamp() \
                 ON MATCH SET r.weight = {weight}, r.confidence = {conf}, \
                 r.source_chunk_ids = [{chunk_ids_str}], \
                 r.evidence_text = '{evidence}', r.extraction_tier = '{tier}'"
            );
            if let Err(e) = self.execute_cypher(&cypher).await {
                tracing::debug!(rel_type, from, to, "grafeo edge ingest failed: {e}");
            }

            if edge.bidirectional {
                let cypher_rev = format!(
                    "MATCH (a {{id: '{to}'}}), (b {{id: '{from}'}}) \
                     MERGE (a)-[r:{rel_type}]->(b) \
                     ON CREATE SET r.weight = {weight}, r.confidence = {conf}, \
                     r.source_chunk_ids = [{chunk_ids_str}], \
                     r.evidence_text = '{evidence}', r.extraction_tier = '{tier}', \
                     r.timestamp = timestamp()"
                );
                if let Err(e) = self.execute_cypher(&cypher_rev).await {
                    tracing::debug!(rel_type, from, to, "grafeo reverse edge ingest failed: {e}");
                }
            }
        }
    }

    /// Find entities matching keywords, returning their linked chunk IDs.
    ///
    /// Used for Direction 1 (entity -> chunks) in graph-vector linking.
    pub async fn find_entities_with_chunks(
        &self,
        keywords: &[&str],
        limit: usize,
    ) -> Result<Vec<HashMap<String, serde_json::Value>>> {
        if keywords.is_empty() {
            return Ok(vec![]);
        }

        let ns = Self::escape_cypher(&self.namespace);
        let where_clauses: Vec<String> = keywords
            .iter()
            .map(|kw| {
                let kw_esc = Self::escape_cypher(kw);
                format!("n.name =~ '(?i).*{kw_esc}.*'")
            })
            .collect();
        let where_expr = where_clauses.join(" OR ");

        let cypher = format!(
            "MATCH (n) \
             WHERE ({where_expr}) \
             AND (n.namespace = '{ns}' OR n.namespace IS NULL) \
             RETURN n.id AS id, n.name AS name, labels(n)[0] AS label, \
             n.description AS description, n.source_chunk_ids AS source_chunk_ids, \
             n.confidence AS confidence \
             LIMIT {limit}"
        );

        let rows = self.execute_cypher(&cypher).await?;
        let mut results = Vec::with_capacity(rows.len());
        for row in rows {
            if let serde_json::Value::Object(map) = row {
                results.push(map.into_iter().collect());
            }
        }
        Ok(results)
    }

    /// Get 1-hop relations from a set of entity IDs.
    ///
    /// Returns entity metadata + relationship type for BFS expansion.
    pub async fn get_entity_relations(
        &self,
        entity_ids: &[&str],
        hops: usize,
    ) -> Result<Vec<HashMap<String, serde_json::Value>>> {
        if entity_ids.is_empty() {
            return Ok(vec![]);
        }

        let ns = Self::escape_cypher(&self.namespace);
        let ids_str = entity_ids
            .iter()
            .map(|id| format!("'{}'", Self::escape_cypher(id)))
            .collect::<Vec<_>>()
            .join(", ");

        let hop_pattern = if hops <= 1 {
            "(a)-[r]-(b)".to_string()
        } else {
            format!("(a)-[r*1..{hops}]-(b)")
        };

        let cypher = format!(
            "MATCH {hop_pattern} \
             WHERE a.id IN [{ids_str}] \
             AND (b.namespace = '{ns}' OR b.namespace IS NULL) \
             RETURN b.id AS id, b.name AS name, labels(b)[0] AS label, \
             b.description AS description, b.source_chunk_ids AS source_chunk_ids, \
             b.confidence AS confidence, type(r) AS rel_type \
             LIMIT 50"
        );

        let rows = self.execute_cypher(&cypher).await.unwrap_or_default();
        let mut results = Vec::with_capacity(rows.len());
        for row in rows {
            if let serde_json::Value::Object(map) = row {
                results.push(map.into_iter().collect());
            }
        }
        Ok(results)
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

        let ns = Self::escape_cypher(&self.namespace);
        let where_clauses: Vec<String> = keywords
            .iter()
            .map(|kw| {
                let kw_esc = Self::escape_cypher(kw);
                format!("n.name CONTAINS '{kw_esc}'")
            })
            .collect();
        let where_expr = where_clauses.join(" OR ");

        let cypher = format!(
            "MATCH (n) \
             WHERE ({where_expr}) \
             AND (n.namespace = '{ns}' OR n.namespace IS NULL) \
             OPTIONAL MATCH (n)-[r]-(m) \
             RETURN n, r, m \
             LIMIT {limit}"
        );

        let results = self
            .execute_cypher(&cypher)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracted_node_deserializes_old_format_without_meta() {
        let json = r#"{"id":"abc","name":"Foo","label":"Concept"}"#;
        let node: ExtractedNode = serde_json::from_str(json).unwrap();
        assert_eq!(node.id, "abc");
        assert_eq!(node.name, "Foo");
        assert!(node.source_chunk_ids.is_empty());
        assert!(node.description.is_none());
        assert!(node.confidence.is_none());
        assert!(node.extraction_tier.is_none());
        assert!(node.properties.is_empty());
    }

    #[test]
    fn extracted_node_deserializes_enriched_format() {
        let json = r#"{
            "id": "abc123",
            "name": "MultiplexMemory",
            "label": "Component",
            "aliases": ["MuxMemory"],
            "namespace": "sota_benchmark",
            "source_chunk_ids": ["chunk_003", "chunk_007"],
            "source_doc_ids": ["doc_001"],
            "description": "4-layer memory aggregator",
            "confidence": 0.95,
            "extraction_tier": "rule_based",
            "properties": {"layer_count": 4}
        }"#;
        let node: ExtractedNode = serde_json::from_str(json).unwrap();
        assert_eq!(node.id, "abc123");
        assert_eq!(node.source_chunk_ids, vec!["chunk_003", "chunk_007"]);
        assert_eq!(node.description.as_deref(), Some("4-layer memory aggregator"));
        assert!((node.confidence.unwrap() - 0.95).abs() < f64::EPSILON);
        assert_eq!(node.extraction_tier.as_deref(), Some("rule_based"));
        assert_eq!(node.properties.get("layer_count").and_then(|v| v.as_i64()), Some(4));
    }

    #[test]
    fn extracted_edge_deserializes_old_format() {
        let json = r#"{"from":"a","to":"b","type":"USES","weight":0.8}"#;
        let edge: ExtractedEdge = serde_json::from_str(json).unwrap();
        assert_eq!(edge.from, "a");
        assert_eq!(edge.to, "b");
        assert_eq!(edge.rel_type, "USES");
        assert!(edge.source_chunk_ids.is_empty());
        assert!(edge.evidence_text.is_none());
        assert!(!edge.bidirectional);
    }

    #[test]
    fn extracted_edge_deserializes_enriched_format() {
        let json = r#"{
            "from": "abc123",
            "to": "def456",
            "type": "USES",
            "weight": 0.8,
            "id": "abc123_USES_def456",
            "confidence": 0.9,
            "source_chunk_ids": ["chunk_003"],
            "evidence_text": "MultiplexMemory uses Qdrant for vector search",
            "extraction_tier": "lightweight_llm",
            "bidirectional": false,
            "properties": {"strength": "strong"}
        }"#;
        let edge: ExtractedEdge = serde_json::from_str(json).unwrap();
        assert_eq!(edge.id.as_deref(), Some("abc123_USES_def456"));
        assert!((edge.confidence.unwrap() - 0.9).abs() < f64::EPSILON);
        assert_eq!(edge.source_chunk_ids, vec!["chunk_003"]);
        assert_eq!(
            edge.evidence_text.as_deref(),
            Some("MultiplexMemory uses Qdrant for vector search")
        );
        assert!(!edge.bidirectional);
    }

    #[test]
    fn graph_extraction_roundtrip_enriched() {
        let extraction = GraphExtraction {
            nodes: vec![ExtractedNode {
                id: "abc".into(),
                name: "Test".into(),
                label: "Concept".into(),
                aliases: vec!["T".into()],
                namespace: Some("ns".into()),
                source_chunk_ids: vec!["c1".into()],
                source_doc_ids: vec!["d1".into()],
                description: Some("A test node".into()),
                confidence: Some(0.8),
                extraction_tier: Some("rule_based".into()),
                properties: serde_json::Map::new(),
            }],
            edges: vec![ExtractedEdge {
                from: "abc".into(),
                to: "def".into(),
                rel_type: "RELATES".into(),
                weight: 0.5,
                id: Some("abc_RELATES_def".into()),
                confidence: Some(0.7),
                source_chunk_ids: vec!["c1".into()],
                evidence_text: Some("evidence".into()),
                extraction_tier: Some("rule_based".into()),
                bidirectional: true,
                properties: serde_json::Map::new(),
            }],
        };

        let json = serde_json::to_string(&extraction).unwrap();
        let parsed: GraphExtraction = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.nodes.len(), 1);
        assert_eq!(parsed.edges.len(), 1);
        assert_eq!(parsed.nodes[0].source_chunk_ids, vec!["c1"]);
        assert!(parsed.edges[0].bidirectional);
    }

    #[test]
    fn escape_cypher_handles_special_chars() {
        assert_eq!(GrafeoMemory::escape_cypher("it's"), "it\\'s");
        assert_eq!(GrafeoMemory::escape_cypher("a\\b"), "a\\\\b");
        assert_eq!(GrafeoMemory::escape_cypher("normal"), "normal");
    }
}
