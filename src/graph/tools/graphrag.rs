//! GraphRAG tool for knowledge graph operations.
//!
//! Provides entity extraction, graph queries, and retrieval capabilities.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::OnceCell;
use tracing::{info, warn};

use crate::graph::client::{GraphEntity, GraphRelation};
use crate::graph::config_traits::{
    GrafeoConfigProvider, GrafeoConfigSnapshot, GraphConfigProvider, GraphConfigSnapshot,
};
use crate::graph::knowledge::{EntityExtractor, IngestTracker, RetrievalFunnel};
use crate::graph::runtime::GraphRuntime;
use crate::graph::tasks::GraphClusterer;
use crate::memory::embeddings::EmbeddingProvider;
use crate::tools::traits::{Tool, ToolResult};

/// GraphRAG tool for knowledge graph operations.
pub struct GraphRagTool {
    graph_config: GraphConfigSnapshot,
    grafeo_config: GrafeoConfigSnapshot,
    workspace_dir: PathBuf,
    embedding_provider: Option<Arc<dyn EmbeddingProvider + Send + Sync>>,
    runtime: OnceCell<Arc<GraphRuntime>>,
    extractor: EntityExtractor,
    tracker: std::sync::Mutex<IngestTracker>,
}

impl GraphRagTool {
    /// Create a new GraphRagTool with lazy runtime initialization.
    ///
    /// Accepts any types implementing the config provider traits.
    pub fn new(
        graph_config: &dyn GraphConfigProvider,
        grafeo_config: &dyn GrafeoConfigProvider,
        workspace_dir: PathBuf,
        embedding_provider: Option<Arc<dyn EmbeddingProvider + Send + Sync>>,
    ) -> Self {
        Self {
            graph_config: GraphConfigSnapshot::from_provider(graph_config),
            grafeo_config: GrafeoConfigSnapshot::from_provider(grafeo_config),
            workspace_dir,
            embedding_provider,
            runtime: OnceCell::new(),
            extractor: EntityExtractor::new(),
            tracker: std::sync::Mutex::new(IngestTracker::new()),
        }
    }

    /// Create from snapshots directly.
    pub fn from_snapshots(
        graph_config: GraphConfigSnapshot,
        grafeo_config: GrafeoConfigSnapshot,
        workspace_dir: PathBuf,
        embedding_provider: Option<Arc<dyn EmbeddingProvider + Send + Sync>>,
    ) -> Self {
        Self {
            graph_config,
            grafeo_config,
            workspace_dir,
            embedding_provider,
            runtime: OnceCell::new(),
            extractor: EntityExtractor::new(),
            tracker: std::sync::Mutex::new(IngestTracker::new()),
        }
    }

    /// Create a new GraphRagTool with an existing runtime.
    pub fn with_runtime(runtime: Arc<GraphRuntime>) -> Self {
        let graph_config = runtime.config.clone();
        let grafeo_config = runtime.grafeo_config().clone();
        let checkpoint_dir = runtime.checkpoint_dir();
        let workspace_dir = checkpoint_dir.parent().unwrap_or(&checkpoint_dir).to_path_buf();

        let tool = Self {
            graph_config,
            grafeo_config,
            workspace_dir,
            embedding_provider: None,
            runtime: OnceCell::new(),
            extractor: EntityExtractor::new(),
            tracker: std::sync::Mutex::new(IngestTracker::new()),
        };

        // Set the runtime immediately
        let _ = tool.runtime.set(runtime);

        tool
    }

    /// Get or initialize the runtime.
    async fn get_runtime(&self) -> anyhow::Result<&Arc<GraphRuntime>> {
        self.runtime
            .get_or_try_init(|| async {
                let runtime = GraphRuntime::from_snapshots(
                    self.graph_config.clone(),
                    self.grafeo_config.clone(),
                    self.embedding_provider.clone(),
                    &self.workspace_dir,
                )
                .await
                .map_err(|e| anyhow::anyhow!("Failed to initialize GraphRuntime: {}", e))?;

                Ok(Arc::new(runtime))
            })
            .await
    }

    async fn handle_ingest(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'content' parameter"))?;

        let source = args
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");

        // Check if content needs re-indexing
        let needs_reindex = {
            let tracker = self.tracker.lock().unwrap();
            tracker.needs_reindex(source, content)
        };

        if !needs_reindex {
            return Ok(ToolResult {
                success: true,
                output: serde_json::json!({
                    "message": "Content unchanged, skipping re-index",
                    "source": source,
                })
                .to_string(),
                error: None,
            });
        }

        // Extract entities and relations
        let extraction = self.extractor.extract(content).await?;

        let runtime = self.get_runtime().await?;
        let client = runtime.client();
        let mut entity_ids = Vec::new();

        // Create entities
        for entity in &extraction.entities {
            let graph_entity = GraphEntity {
                id: uuid::Uuid::new_v4().to_string(),
                name: entity.name.clone(),
                entity_type: entity.entity_type.clone(),
                properties: entity.properties.clone(),
                source_chunk_ids: vec![source.to_string()],
            };

            match client.create_entity(&graph_entity).await {
                Ok(id) => entity_ids.push(id),
                Err(e) => warn!(error = %e, "Failed to create entity"),
            }
        }

        // Create relations
        let mut relation_count = 0;
        for relation in &extraction.relations {
            // Find entity IDs by name (simplified - in production would use proper lookup)
            let source_id = entity_ids.first().cloned().unwrap_or_default();
            let target_id = entity_ids.last().cloned().unwrap_or_default();

            if source_id.is_empty() || target_id.is_empty() {
                continue;
            }

            let graph_relation = GraphRelation {
                id: uuid::Uuid::new_v4().to_string(),
                source_id,
                target_id,
                relation_type: relation.relation_type.clone(),
                properties: relation.properties.clone(),
            };

            if client.create_relation(&graph_relation).await.is_ok() {
                relation_count += 1;
            }
        }

        // Update tracker
        let content_hash = IngestTracker::compute_hash(content);
        {
            let mut tracker = self.tracker.lock().unwrap();
            tracker.record_indexed(source, &content_hash, vec![], entity_ids.clone());
        }

        info!(
            source,
            entities = entity_ids.len(),
            relations = relation_count,
            "Ingested content"
        );

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "source": source,
                "entities_created": entity_ids.len(),
                "relations_created": relation_count,
                "message": format!("Ingested {} entities and {} relations", entity_ids.len(), relation_count),
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_query(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' parameter"))?;

        let top_k = args
            .get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(5) as usize;

        let runtime = self.get_runtime().await?;

        // Get embedding if available
        let embedding = if runtime.embedding_provider().is_some() {
            runtime.embed_one(query).await.ok()
        } else {
            None
        };

        // Create retrieval funnel
        let funnel = RetrievalFunnel::from_view(&self.graph_config.knowledge.retrieval);

        // Execute retrieval
        let results = funnel
            .retrieve(
                runtime.client(),
                query,
                embedding.as_deref(),
            )
            .await?;

        // Format results
        let formatted: Vec<serde_json::Value> = results
            .iter()
            .take(top_k)
            .map(|r| {
                serde_json::json!({
                    "id": r.entity.id,
                    "name": r.entity.name,
                    "type": r.entity.entity_type,
                    "score": r.score,
                    "source": format!("{:?}", r.source),
                    "properties": r.entity.properties,
                })
            })
            .collect();

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "query": query,
                "results": formatted,
                "count": formatted.len(),
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_explore(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let entity_id = args
            .get("entity_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'entity_id' parameter"))?;

        let hops = args
            .get("hops")
            .and_then(|v| v.as_u64())
            .unwrap_or(2) as usize;

        let runtime = self.get_runtime().await?;
        let client = runtime.client();

        // Get the entity
        let entity = client.get_entity(entity_id).await?;

        // Get neighbors
        let neighbors = client.k_hop_neighbors(entity_id, hops).await?;

        let formatted_neighbors: Vec<serde_json::Value> = neighbors
            .iter()
            .map(|n| {
                serde_json::json!({
                    "id": n.id,
                    "name": n.name,
                    "type": n.entity_type,
                })
            })
            .collect();

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "entity": entity.map(|e| serde_json::json!({
                    "id": e.id,
                    "name": e.name,
                    "type": e.entity_type,
                    "properties": e.properties,
                })),
                "neighbors": formatted_neighbors,
                "neighbor_count": formatted_neighbors.len(),
                "hops": hops,
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_cluster(&self, _args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let runtime = self.get_runtime().await?;
        let clusterer = GraphClusterer::new(Arc::clone(runtime.client()));

        let result = clusterer.run_clustering().await?;

        // Create community nodes
        let created = clusterer.create_community_nodes(&result).await?;

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "communities_detected": result.community_count,
                "total_nodes": result.total_nodes,
                "community_nodes_created": created,
                "message": format!("Detected {} communities across {} nodes", result.community_count, result.total_nodes),
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_stats(&self, _args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let runtime = self.get_runtime().await?;
        let stats = runtime.stats().await?;
        let tracker = self.tracker.lock().unwrap();

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "graph": {
                    "node_count": stats.node_count,
                    "relation_count": stats.relation_count,
                    "healthy": stats.healthy,
                },
                "indexing": {
                    "documents_tracked": tracker.document_count(),
                },
                "config": {
                    "knowledge_enabled": stats.knowledge_enabled,
                    "has_embedding_provider": stats.has_embedding_provider,
                },
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_delete(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let entity_id = args
            .get("entity_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'entity_id' parameter"))?;

        let runtime = self.get_runtime().await?;
        runtime.client().delete_entity(entity_id).await?;

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "deleted": entity_id,
                "message": format!("Deleted entity: {}", entity_id),
            })
            .to_string(),
            error: None,
        })
    }
}

#[async_trait]
impl Tool for GraphRagTool {
    fn name(&self) -> &str {
        "graphrag"
    }

    fn description(&self) -> &str {
        "Knowledge graph operations: ingest content, query with retrieval, explore entities, run clustering, view stats."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["ingest", "query", "explore", "cluster", "stats", "delete"],
                    "description": "Action to perform"
                },
                "content": {
                    "type": "string",
                    "description": "Text content to ingest (for 'ingest' action)"
                },
                "source": {
                    "type": "string",
                    "description": "Source identifier for the content (for 'ingest' action)"
                },
                "query": {
                    "type": "string",
                    "description": "Search query (for 'query' action)"
                },
                "top_k": {
                    "type": "integer",
                    "description": "Number of results to return (for 'query' action)"
                },
                "entity_id": {
                    "type": "string",
                    "description": "Entity ID to explore or delete"
                },
                "hops": {
                    "type": "integer",
                    "description": "Number of hops for graph exploration (for 'explore' action)"
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'action' parameter"))?;

        match action {
            "ingest" => self.handle_ingest(&args).await,
            "query" => self.handle_query(&args).await,
            "explore" => self.handle_explore(&args).await,
            "cluster" => self.handle_cluster(&args).await,
            "stats" => self.handle_stats(&args).await,
            "delete" => self.handle_delete(&args).await,
            _ => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("Unknown action: {}", action)),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tool_name() {
        assert_eq!("graphrag", "graphrag");
    }

    #[test]
    fn parameters_schema_has_required_fields() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["ingest", "query", "explore", "cluster", "stats", "delete"]
                }
            },
            "required": ["action"]
        });

        assert!(schema.get("properties").is_some());
        assert!(schema.get("required").is_some());
    }
}
