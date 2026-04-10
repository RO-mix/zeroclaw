//! Grafeo client for gRPC/REST communication.
//!
//! Supports both gRPC (GWP protocol, preferred) and REST (HTTP/JSON) backends.

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use super::config_traits::{GrafeoConfigProvider, GrafeoConfigSnapshot};
use super::error::{GraphError, GraphResult};

/// Entity node in the knowledge graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEntity {
    pub id: String,
    pub name: String,
    pub entity_type: String,
    pub properties: serde_json::Value,
    pub source_chunk_ids: Vec<String>,
}

/// Relationship between entities.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRelation {
    pub id: String,
    pub source_id: String,
    pub target_id: String,
    pub relation_type: String,
    pub properties: serde_json::Value,
}

/// Result from hybrid search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub entity: GraphEntity,
    pub score: f32,
    pub match_type: MatchType,
}

/// Type of match in search results.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatchType {
    Vector,
    Text,
    Hybrid,
}

/// Grafeo client supporting gRPC (preferred) or REST.
pub struct GrafeoClient {
    config: GrafeoConfigSnapshot,
    http_client: reqwest::Client,
    protocol: Protocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Protocol {
    Grpc,
    Rest,
}

impl GrafeoClient {
    /// Create a new Grafeo client from a config provider.
    ///
    /// Accepts any type implementing `GrafeoConfigProvider`, enabling
    /// dynamic dispatch across binary/library boundaries.
    pub fn new(config: &dyn GrafeoConfigProvider) -> GraphResult<Self> {
        if !config.enabled() {
            return Err(GraphError::NotEnabled);
        }

        let url = config.url();
        let protocol = if url.starts_with("grpc://") {
            Protocol::Grpc
        } else {
            Protocol::Rest
        };

        let http_client = crate::config::build_runtime_proxy_client("graph.grafeo");

        Ok(Self {
            config: GrafeoConfigSnapshot::from_provider(config),
            http_client,
            protocol,
        })
    }

    /// Create from a snapshot directly (for internal use).
    pub fn from_snapshot(config: GrafeoConfigSnapshot) -> GraphResult<Self> {
        if !config.enabled {
            return Err(GraphError::NotEnabled);
        }

        let protocol = if config.url.starts_with("grpc://") {
            Protocol::Grpc
        } else {
            Protocol::Rest
        };

        let http_client = crate::config::build_runtime_proxy_client("graph.grafeo");

        Ok(Self {
            config,
            http_client,
            protocol,
        })
    }

    /// Check if the client is using gRPC protocol.
    pub fn is_grpc(&self) -> bool {
        self.protocol == Protocol::Grpc
    }

    /// Get the base URL for REST calls.
    fn rest_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }

    /// Execute a Cypher query and return raw JSON response.
    pub async fn execute_cypher(
        &self,
        query: &str,
        params: Option<serde_json::Value>,
    ) -> GraphResult<serde_json::Value> {
        match self.protocol {
            Protocol::Grpc => self.execute_cypher_grpc(query, params).await,
            Protocol::Rest => self.execute_cypher_rest(query, params).await,
        }
    }

    async fn execute_cypher_grpc(
        &self,
        query: &str,
        params: Option<serde_json::Value>,
    ) -> GraphResult<serde_json::Value> {
        // TODO: Implement gRPC client using gwp crate
        // For now, fall back to REST-style HTTP call to the gRPC gateway
        warn!("gRPC client not yet implemented, falling back to REST-style call");

        // Convert grpc:// to http:// for the gateway
        let url = self.config.url.replace("grpc://", "http://");
        let endpoint = format!("{}/db/data/cypher", url.trim_end_matches('/'));

        let body = serde_json::json!({
            "query": query,
            "params": params.unwrap_or(serde_json::json!({})),
        });

        let resp = self.http_client.post(&endpoint).json(&body).send().await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(GraphError::query(format!("HTTP {status}: {text}")));
        }

        let result: serde_json::Value = resp.json().await?;
        Ok(result)
    }

    async fn execute_cypher_rest(
        &self,
        query: &str,
        params: Option<serde_json::Value>,
    ) -> GraphResult<serde_json::Value> {
        let endpoint = format!("{}/db/data/cypher", self.rest_url());

        let body = serde_json::json!({
            "query": query,
            "params": params.unwrap_or(serde_json::json!({})),
        });

        let resp = self.http_client.post(&endpoint).json(&body).send().await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(GraphError::query(format!("HTTP {status}: {text}")));
        }

        let result: serde_json::Value = resp.json().await?;
        Ok(result)
    }

    /// Create an entity node in the graph.
    pub async fn create_entity(&self, entity: &GraphEntity) -> GraphResult<String> {
        let props = serde_json::to_string(&entity.properties)?;
        let chunks = serde_json::to_string(&entity.source_chunk_ids)?;

        let query = format!(
            r#"
            CREATE (n:{} {{
                id: $id,
                name: $name,
                properties: $props,
                source_chunk_ids: $chunks
            }})
            RETURN n.id as id
            "#,
            entity.entity_type
        );

        let params = serde_json::json!({
            "id": entity.id,
            "name": entity.name,
            "props": props,
            "chunks": chunks,
        });

        let result = self.execute_cypher(&query, Some(params)).await?;

        // Extract the created ID from result
        let id = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("row"))
            .and_then(|r| r.get(0))
            .and_then(|v| v.as_str())
            .unwrap_or(&entity.id)
            .to_string();

        debug!(entity_id = %id, "Created entity");
        Ok(id)
    }

    /// Create a relationship between entities.
    pub async fn create_relation(&self, relation: &GraphRelation) -> GraphResult<String> {
        let props = serde_json::to_string(&relation.properties)?;

        let query = format!(
            r#"
            MATCH (a {{id: $source_id}}), (b {{id: $target_id}})
            CREATE (a)-[r:{} {{id: $id, properties: $props}}]->(b)
            RETURN r.id as id
            "#,
            relation.relation_type
        );

        let params = serde_json::json!({
            "id": relation.id,
            "source_id": relation.source_id,
            "target_id": relation.target_id,
            "props": props,
        });

        let result = self.execute_cypher(&query, Some(params)).await?;

        let id = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("row"))
            .and_then(|r| r.get(0))
            .and_then(|v| v.as_str())
            .unwrap_or(&relation.id)
            .to_string();

        debug!(relation_id = %id, "Created relation");
        Ok(id)
    }

    /// Find entity by ID.
    pub async fn get_entity(&self, id: &str) -> GraphResult<Option<GraphEntity>> {
        let query = r#"
            MATCH (n {id: $id})
            RETURN n.id as id, n.name as name, labels(n)[0] as type,
                   n.properties as properties, n.source_chunk_ids as chunks
        "#;

        let params = serde_json::json!({ "id": id });
        let result = self.execute_cypher(query, Some(params)).await?;

        let row = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("row"));

        match row {
            Some(row) => {
                let entity = GraphEntity {
                    id: row
                        .get(0)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    name: row
                        .get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    entity_type: row
                        .get(2)
                        .and_then(|v| v.as_str())
                        .unwrap_or("Entity")
                        .to_string(),
                    properties: serde_json::from_str(
                        row.get(3).and_then(|v| v.as_str()).unwrap_or("{}"),
                    )
                    .unwrap_or(serde_json::json!({})),
                    source_chunk_ids: serde_json::from_str(
                        row.get(4).and_then(|v| v.as_str()).unwrap_or("[]"),
                    )
                    .unwrap_or_default(),
                };
                Ok(Some(entity))
            }
            None => Ok(None),
        }
    }

    /// Get relationships for an entity up to a specified depth.
    ///
    /// Returns tuples of (relation_type, target_name, target_id).
    pub async fn get_entity_relations(
        &self,
        entity_id: &str,
        depth: usize,
    ) -> GraphResult<Vec<(String, String, String)>> {
        let query = format!(
            r#"
            MATCH (n {{id: $id}})-[r*1..{}]->(m)
            UNWIND r as rel
            WITH DISTINCT type(rel) as relType, endNode(rel) as target
            RETURN relType, target.name as targetName, target.id as targetId
            "#,
            depth
        );

        let params = serde_json::json!({ "id": entity_id });
        let result = self.execute_cypher(&query, Some(params)).await?;

        let mut relations = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let rel_type = row
                        .first()
                        .and_then(|v| v.as_str())
                        .unwrap_or("RELATES_TO")
                        .to_string();
                    let target_name = row
                        .get(1)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let target_id = row
                        .get(2)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    relations.push((rel_type, target_name, target_id));
                }
            }
        }

        debug!(
            entity_id,
            count = relations.len(),
            "Found entity relations"
        );
        Ok(relations)
    }

    /// Perform hybrid search using Grafeo's built-in capabilities.
    ///
    /// Combines vector similarity and text search for optimal retrieval.
    pub async fn hybrid_search(
        &self,
        query_text: &str,
        embedding: Option<&[f32]>,
        top_k: usize,
    ) -> GraphResult<Vec<SearchResult>> {
        // Use Grafeo's built-in hybrid search if available
        // Fall back to text-only search if no embedding provided
        let query = if embedding.is_some() {
            r#"
            CALL grafeo.search.hybrid($query, $embedding, $top_k)
            YIELD node, score, matchType
            RETURN node.id as id, node.name as name, labels(node)[0] as type,
                   node.properties as properties, node.source_chunk_ids as chunks,
                   score, matchType
            "#
        } else {
            r#"
            CALL grafeo.search.text($query, $top_k)
            YIELD node, score
            RETURN node.id as id, node.name as name, labels(node)[0] as type,
                   node.properties as properties, node.source_chunk_ids as chunks,
                   score, 'text' as matchType
            "#
        };

        let params = serde_json::json!({
            "query": query_text,
            "embedding": embedding,
            "top_k": top_k,
        });

        let result = self.execute_cypher(query, Some(params)).await?;

        let mut results = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let entity = GraphEntity {
                        id: row
                            .get(0)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: row
                            .get(1)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        entity_type: row
                            .get(2)
                            .and_then(|v| v.as_str())
                            .unwrap_or("Entity")
                            .to_string(),
                        properties: serde_json::from_str(
                            row.get(3).and_then(|v| v.as_str()).unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                        source_chunk_ids: serde_json::from_str(
                            row.get(4).and_then(|v| v.as_str()).unwrap_or("[]"),
                        )
                        .unwrap_or_default(),
                    };

                    let score = row.get(5).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    let match_type = match row.get(6).and_then(|v| v.as_str()).unwrap_or("text") {
                        "vector" => MatchType::Vector,
                        "hybrid" => MatchType::Hybrid,
                        _ => MatchType::Text,
                    };

                    results.push(SearchResult {
                        entity,
                        score,
                        match_type,
                    });
                }
            }
        }

        debug!(count = results.len(), "Hybrid search completed");
        Ok(results)
    }

    /// Get k-hop neighbors of an entity.
    pub async fn k_hop_neighbors(
        &self,
        entity_id: &str,
        hops: usize,
    ) -> GraphResult<Vec<GraphEntity>> {
        let query = format!(
            r#"
            MATCH (start {{id: $id}})-[*1..{}]-(neighbor)
            WHERE neighbor.id <> $id
            RETURN DISTINCT neighbor.id as id, neighbor.name as name,
                   labels(neighbor)[0] as type, neighbor.properties as properties,
                   neighbor.source_chunk_ids as chunks
            "#,
            hops
        );

        let params = serde_json::json!({ "id": entity_id });
        let result = self.execute_cypher(&query, Some(params)).await?;

        let mut neighbors = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    neighbors.push(GraphEntity {
                        id: row
                            .get(0)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: row
                            .get(1)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        entity_type: row
                            .get(2)
                            .and_then(|v| v.as_str())
                            .unwrap_or("Entity")
                            .to_string(),
                        properties: serde_json::from_str(
                            row.get(3).and_then(|v| v.as_str()).unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                        source_chunk_ids: serde_json::from_str(
                            row.get(4).and_then(|v| v.as_str()).unwrap_or("[]"),
                        )
                        .unwrap_or_default(),
                    });
                }
            }
        }

        debug!(
            entity_id,
            hops,
            count = neighbors.len(),
            "Got k-hop neighbors"
        );
        Ok(neighbors)
    }

    /// Batch k-hop expansion for multiple entities (N+1 prevention).
    pub async fn batch_k_hop(
        &self,
        entity_ids: &[String],
        hops: usize,
    ) -> GraphResult<Vec<GraphEntity>> {
        if entity_ids.is_empty() {
            return Ok(Vec::new());
        }

        let query = format!(
            r#"
            UNWIND $ids as startId
            MATCH (start {{id: startId}})-[*1..{}]-(neighbor)
            WHERE NOT neighbor.id IN $ids
            RETURN DISTINCT neighbor.id as id, neighbor.name as name,
                   labels(neighbor)[0] as type, neighbor.properties as properties,
                   neighbor.source_chunk_ids as chunks
            "#,
            hops
        );

        let params = serde_json::json!({ "ids": entity_ids });
        let result = self.execute_cypher(&query, Some(params)).await?;

        let mut neighbors = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    neighbors.push(GraphEntity {
                        id: row
                            .get(0)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: row
                            .get(1)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        entity_type: row
                            .get(2)
                            .and_then(|v| v.as_str())
                            .unwrap_or("Entity")
                            .to_string(),
                        properties: serde_json::from_str(
                            row.get(3).and_then(|v| v.as_str()).unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                        source_chunk_ids: serde_json::from_str(
                            row.get(4).and_then(|v| v.as_str()).unwrap_or("[]"),
                        )
                        .unwrap_or_default(),
                    });
                }
            }
        }

        debug!(
            start_count = entity_ids.len(),
            result_count = neighbors.len(),
            "Batch k-hop completed"
        );
        Ok(neighbors)
    }

    /// Run Louvain community detection using Grafeo's built-in algorithm.
    pub async fn run_louvain(&self) -> GraphResult<serde_json::Value> {
        let query = r#"
            CALL grafeo.algorithms.louvain()
            YIELD nodeId, communityId
            RETURN nodeId, communityId
        "#;

        let result = self.execute_cypher(query, None).await?;
        debug!("Louvain clustering completed");
        Ok(result)
    }

    /// Find entities by text similarity (for entity resolution).
    pub async fn find_similar_entities(
        &self,
        name: &str,
        entity_type: &str,
        threshold: f32,
    ) -> GraphResult<Vec<(GraphEntity, f32)>> {
        let query = format!(
            r#"
            MATCH (n:{})
            WHERE grafeo.similarity.text(n.name, $name) >= $threshold
            RETURN n.id as id, n.name as name, labels(n)[0] as type,
                   n.properties as properties, n.source_chunk_ids as chunks,
                   grafeo.similarity.text(n.name, $name) as similarity
            ORDER BY similarity DESC
            "#,
            entity_type
        );

        let params = serde_json::json!({
            "name": name,
            "threshold": threshold,
        });

        let result = self.execute_cypher(&query, Some(params)).await?;

        let mut matches = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let entity = GraphEntity {
                        id: row
                            .get(0)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: row
                            .get(1)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        entity_type: row
                            .get(2)
                            .and_then(|v| v.as_str())
                            .unwrap_or("Entity")
                            .to_string(),
                        properties: serde_json::from_str(
                            row.get(3).and_then(|v| v.as_str()).unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                        source_chunk_ids: serde_json::from_str(
                            row.get(4).and_then(|v| v.as_str()).unwrap_or("[]"),
                        )
                        .unwrap_or_default(),
                    };
                    let similarity = row.get(5).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    matches.push((entity, similarity));
                }
            }
        }

        debug!(
            name,
            entity_type,
            count = matches.len(),
            "Found similar entities"
        );
        Ok(matches)
    }

    /// Find candidate duplicate entity pairs for batch deduplication.
    pub async fn find_duplicate_candidates(
        &self,
        entity_type: &str,
        threshold: f32,
        limit: usize,
    ) -> GraphResult<Vec<(GraphEntity, GraphEntity, f32)>> {
        let query = format!(
            r#"
            MATCH (a:{}), (b:{})
            WHERE a.id < b.id
              AND grafeo.similarity.text(a.name, b.name) >= $threshold
            WITH a, b, grafeo.similarity.text(a.name, b.name) as sim
            ORDER BY sim DESC
            LIMIT $limit
            RETURN a.id, a.name, a.properties, a.source_chunk_ids,
                   b.id, b.name, b.properties, b.source_chunk_ids,
                   sim
            "#,
            entity_type, entity_type
        );

        let params = serde_json::json!({
            "threshold": threshold,
            "limit": limit,
        });

        let result = self.execute_cypher(&query, Some(params)).await?;

        let mut candidates = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let entity_a = GraphEntity {
                        id: row
                            .first()
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: row
                            .get(1)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        entity_type: entity_type.to_string(),
                        properties: serde_json::from_str(
                            row.get(2).and_then(|v| v.as_str()).unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                        source_chunk_ids: serde_json::from_str(
                            row.get(3).and_then(|v| v.as_str()).unwrap_or("[]"),
                        )
                        .unwrap_or_default(),
                    };
                    let entity_b = GraphEntity {
                        id: row
                            .get(4)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: row
                            .get(5)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        entity_type: entity_type.to_string(),
                        properties: serde_json::from_str(
                            row.get(6).and_then(|v| v.as_str()).unwrap_or("{}"),
                        )
                        .unwrap_or(serde_json::json!({})),
                        source_chunk_ids: serde_json::from_str(
                            row.get(7).and_then(|v| v.as_str()).unwrap_or("[]"),
                        )
                        .unwrap_or_default(),
                    };
                    let similarity = row.get(8).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    candidates.push((entity_a, entity_b, similarity));
                }
            }
        }

        debug!(
            entity_type,
            count = candidates.len(),
            "Found duplicate candidates"
        );
        Ok(candidates)
    }

    /// Delete an entity and its relationships.
    pub async fn delete_entity(&self, id: &str) -> GraphResult<()> {
        let query = r#"
            MATCH (n {id: $id})
            DETACH DELETE n
        "#;

        let params = serde_json::json!({ "id": id });
        self.execute_cypher(query, Some(params)).await?;

        debug!(entity_id = id, "Deleted entity");
        Ok(())
    }

    /// Get graph statistics.
    pub async fn get_stats(&self) -> GraphResult<GraphStats> {
        let query = r#"
            MATCH (n)
            WITH count(n) as nodeCount
            MATCH ()-[r]->()
            RETURN nodeCount, count(r) as relCount
        "#;

        let result = self.execute_cypher(query, None).await?;

        let row = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("row"));

        let (node_count, relation_count) = match row {
            Some(row) => {
                let nodes = row.get(0).and_then(|v| v.as_u64()).unwrap_or(0);
                let rels = row.get(1).and_then(|v| v.as_u64()).unwrap_or(0);
                (nodes, rels)
            }
            None => (0, 0),
        };

        Ok(GraphStats {
            node_count,
            relation_count,
        })
    }

    /// Health check - verify connection to Grafeo.
    pub async fn health_check(&self) -> GraphResult<bool> {
        let query = "RETURN 1 as health";
        match self.execute_cypher(query, None).await {
            Ok(_) => Ok(true),
            Err(e) => {
                warn!("Grafeo health check failed: {}", e);
                Ok(false)
            }
        }
    }
}

/// Graph statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphStats {
    pub node_count: u64,
    pub relation_count: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_detection() {
        let grpc_config = GrafeoConfigSnapshot {
            enabled: true,
            url: "grpc://localhost:7688".to_string(),
            namespace: "default".to_string(),
        };
        let client = GrafeoClient::new(&grpc_config).unwrap();
        assert!(client.is_grpc());

        let rest_config = GrafeoConfigSnapshot {
            enabled: true,
            url: "http://localhost:7474".to_string(),
            namespace: "default".to_string(),
        };
        let client = GrafeoClient::new(&rest_config).unwrap();
        assert!(!client.is_grpc());
    }

    #[test]
    fn disabled_config_returns_error() {
        let config = GrafeoConfigSnapshot {
            enabled: false,
            url: "grpc://localhost:7688".to_string(),
            namespace: "default".to_string(),
        };
        let result = GrafeoClient::new(&config);
        assert!(matches!(result, Err(GraphError::NotEnabled)));
    }

    #[test]
    fn graph_entity_serialization() {
        let entity = GraphEntity {
            id: "e1".to_string(),
            name: "Test Entity".to_string(),
            entity_type: "Person".to_string(),
            properties: serde_json::json!({"age": 30}),
            source_chunk_ids: vec!["chunk1".to_string()],
        };

        let json = serde_json::to_string(&entity).unwrap();
        let parsed: GraphEntity = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.id, entity.id);
        assert_eq!(parsed.name, entity.name);
        assert_eq!(parsed.entity_type, entity.entity_type);
    }

    #[test]
    fn match_type_serialization() {
        assert_eq!(
            serde_json::to_string(&MatchType::Vector).unwrap(),
            "\"vector\""
        );
        assert_eq!(serde_json::to_string(&MatchType::Text).unwrap(), "\"text\"");
        assert_eq!(
            serde_json::to_string(&MatchType::Hybrid).unwrap(),
            "\"hybrid\""
        );
    }
}
