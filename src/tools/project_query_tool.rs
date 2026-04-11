//! Project knowledge base query tool.
//!
//! Provides agent access to project-specific knowledge bases via:
//! - query_librarian: Get initial context from court_model Librarian
//! - query_qdrant: Direct vector search in project namespace
//! - query_grafeo: Direct graph query in project namespace
//! - ingest_document: Trigger document ingestion

use super::traits::{Tool, ToolResult};
use crate::config::Config;
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Tool for querying project knowledge bases.
pub struct ProjectQueryTool {
    config: Arc<RwLock<Config>>,
}

impl ProjectQueryTool {
    pub fn new(config: Arc<RwLock<Config>>) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Tool for ProjectQueryTool {
    fn name(&self) -> &str {
        "project_knowledge"
    }

    fn description(&self) -> &str {
        "Query project-specific knowledge bases. Actions: query_librarian (get context from Librarian API), query_qdrant (vector search), query_grafeo (graph query), ingest_document (trigger ingestion), list_namespaces, stats."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["query_librarian", "query_qdrant", "query_grafeo", "ingest_document", "list_namespaces", "stats"],
                    "description": "The action to perform"
                },
                "query": {
                    "type": "string",
                    "description": "Query text for search operations"
                },
                "namespace": {
                    "type": "string",
                    "description": "Project namespace (default: 'default')"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum results to return (default: 10)"
                },
                "url": {
                    "type": "string",
                    "description": "URL to ingest (for ingest_document action)"
                },
                "entity_type": {
                    "type": "string",
                    "description": "Filter by entity type (for query_grafeo)"
                },
                "case_id": {
                    "type": "string",
                    "description": "Case ID for Librarian queries"
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("missing 'action' parameter"))?;

        match action {
            "query_librarian" => self.handle_query_librarian(&args).await,
            "query_qdrant" => self.handle_query_qdrant(&args).await,
            "query_grafeo" => self.handle_query_grafeo(&args).await,
            "ingest_document" => self.handle_ingest_document(&args).await,
            "list_namespaces" => self.handle_list_namespaces().await,
            "stats" => self.handle_stats(&args).await,
            other => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("unknown action: {other}")),
            }),
        }
    }
}

impl ProjectQueryTool {
    async fn handle_query_librarian(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let config = self.config.read().await;

        let librarian_url = match &config.memory.project.librarian_api_url {
            Some(url) => url.clone(),
            None => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("Librarian API URL not configured".into()),
                });
            }
        };

        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let case_id = args.get("case_id").and_then(|v| v.as_str());

        let client = reqwest::Client::new();
        let request = client.post(format!("{}/api/query", librarian_url));

        let body = if let Some(cid) = case_id {
            json!({ "query": query, "case_id": cid })
        } else {
            json!({ "query": query })
        };

        let response = request
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Librarian request failed: {}", e))?;

        if !response.status().is_success() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("Librarian returned {}", response.status())),
            });
        }

        let result: serde_json::Value = response.json().await?;

        Ok(ToolResult {
            success: true,
            output: serde_json::to_string_pretty(&result)?,
            error: None,
        })
    }

    async fn handle_query_qdrant(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let _config = self.config.read().await;
        let namespace = args
            .get("namespace")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let limit = args.get("limit").and_then(|v| v.as_i64()).unwrap_or(10) as usize;

        if query.is_empty() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("'query' is required for query_qdrant".into()),
            });
        }

        Ok(ToolResult {
            success: true,
            output: json!({
                "message": "Direct Qdrant query requires embedding generation. Use query_librarian for full RAG pipeline.",
                "namespace": namespace,
                "query": query,
                "limit": limit,
                "hint": "Configure embedding service or use Librarian API"
            }).to_string(),
            error: None,
        })
    }

    async fn handle_query_grafeo(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let config = self.config.read().await;
        let namespace = args
            .get("namespace")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let entity_type = args.get("entity_type").and_then(|v| v.as_str());
        let limit = args.get("limit").and_then(|v| v.as_i64()).unwrap_or(20);

        let grafeo_url = &config.memory.grafeo.url;

        let query = if let Some(etype) = entity_type {
            format!(
                "MATCH (n:Entity {{namespace: '{}', type: '{}'}}) RETURN n.id, n.name, n.type, n.properties LIMIT {}",
                namespace, etype, limit
            )
        } else {
            format!(
                "MATCH (n:Entity {{namespace: '{}'}}) RETURN n.id, n.name, n.type, n.properties LIMIT {}",
                namespace, limit
            )
        };

        let client = reqwest::Client::new();
        let response = client
            .post(format!("{}/cypher", grafeo_url.trim_end_matches('/')))
            .json(&json!({ "query": query }))
            .send()
            .await;

        match response {
            Ok(resp) if resp.status().is_success() => {
                let result: serde_json::Value = resp.json().await?;
                Ok(ToolResult {
                    success: true,
                    output: serde_json::to_string_pretty(&result)?,
                    error: None,
                })
            }
            Ok(resp) => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("Grafeo returned {}", resp.status())),
            }),
            Err(e) => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("Grafeo request failed: {}", e)),
            }),
        }
    }

    #[cfg(feature = "graph-grpc")]
    async fn handle_ingest_document(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        use crate::ingest::{IngestionClient, ProjectIngestOptions};

        let config = self.config.read().await;
        let grpc_url = &config.memory.project.ingestion_grpc_url;

        let url = args.get("url").and_then(|v| v.as_str());
        let namespace = args
            .get("namespace")
            .and_then(|v| v.as_str())
            .unwrap_or("default");

        let url = match url {
            Some(u) => u,
            None => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("'url' is required for ingest_document".into()),
                });
            }
        };

        let mut client: IngestionClient = IngestionClient::connect(grpc_url).await?;

        let options = ProjectIngestOptions {
            namespace: namespace.to_string(),
            build_graph: config.memory.project.build_graph_on_ingest,
            graph_use_llm: config.memory.project.use_llm_extraction,
            store_to_qdrant: true,
            store_to_grafeo: config.memory.project.build_graph_on_ingest,
            vectorize: true,
            incremental: true,
            ..Default::default()
        };

        let response = client.ingest_url(url, options).await?;

        Ok(ToolResult {
            success: true,
            output: json!({
                "job_id": response.job_id,
                "doc_id": response.doc_id,
                "status": response.status,
                "cached": response.cached
            })
            .to_string(),
            error: None,
        })
    }

    #[cfg(not(feature = "graph-grpc"))]
    #[allow(clippy::unused_async)]
    async fn handle_ingest_document(
        &self,
        _args: &serde_json::Value,
    ) -> anyhow::Result<ToolResult> {
        Ok(ToolResult {
            success: false,
            output: String::new(),
            error: Some("ingest_document requires graph-grpc feature".into()),
        })
    }

    #[cfg(feature = "graph-grpc")]
    async fn handle_list_namespaces(&self) -> anyhow::Result<ToolResult> {
        use crate::ingest::IngestionClient;

        let config = self.config.read().await;
        let grpc_url = &config.memory.project.ingestion_grpc_url;

        let mut client: IngestionClient = IngestionClient::connect(grpc_url).await?;
        let namespaces = client.list_namespaces().await?;

        let output: Vec<serde_json::Value> = namespaces
            .iter()
            .map(|ns| {
                json!({
                    "namespace": ns.namespace,
                    "documents": ns.document_count,
                    "chunks": ns.chunk_count,
                    "nodes": ns.node_count
                })
            })
            .collect();

        Ok(ToolResult {
            success: true,
            output: json!({ "namespaces": output, "count": output.len() }).to_string(),
            error: None,
        })
    }

    #[cfg(not(feature = "graph-grpc"))]
    #[allow(clippy::unused_async)]
    async fn handle_list_namespaces(&self) -> anyhow::Result<ToolResult> {
        Ok(ToolResult {
            success: false,
            output: String::new(),
            error: Some("list_namespaces requires graph-grpc feature".into()),
        })
    }

    #[cfg(feature = "graph-grpc")]
    async fn handle_stats(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        use crate::ingest::IngestionClient;

        let config = self.config.read().await;
        let grpc_url = &config.memory.project.ingestion_grpc_url;
        let namespace = args.get("namespace").and_then(|v| v.as_str());

        let mut client: IngestionClient = IngestionClient::connect(grpc_url).await?;
        let namespaces = client.list_namespaces().await?;

        let filtered: Vec<_> = if let Some(ns) = namespace {
            namespaces
                .into_iter()
                .filter(|n| n.namespace == ns)
                .collect()
        } else {
            namespaces
        };

        if filtered.is_empty() {
            return Ok(ToolResult {
                success: true,
                output: json!({ "message": "No namespaces found" }).to_string(),
                error: None,
            });
        }

        let total_docs: i32 = filtered.iter().map(|n| n.document_count).sum();
        let total_chunks: i32 = filtered.iter().map(|n| n.chunk_count).sum();
        let total_nodes: i32 = filtered.iter().map(|n| n.node_count).sum();

        Ok(ToolResult {
            success: true,
            output: json!({
                "namespace_count": filtered.len(),
                "total_documents": total_docs,
                "total_chunks": total_chunks,
                "total_nodes": total_nodes,
                "namespaces": filtered.iter().map(|n| json!({
                    "namespace": n.namespace,
                    "documents": n.document_count,
                    "chunks": n.chunk_count,
                    "nodes": n.node_count
                })).collect::<Vec<_>>()
            })
            .to_string(),
            error: None,
        })
    }

    #[cfg(not(feature = "graph-grpc"))]
    #[allow(clippy::unused_async)]
    async fn handle_stats(&self, _args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        Ok(ToolResult {
            success: false,
            output: String::new(),
            error: Some("stats requires graph-grpc feature".into()),
        })
    }
}
