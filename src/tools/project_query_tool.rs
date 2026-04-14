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
use uuid::Uuid;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn env_bool(name: &str, default: bool) -> bool {
    match std::env::var(name).ok().as_deref() {
        Some("1" | "true" | "yes") => true,
        Some("0" | "false" | "no") => false,
        _ => default,
    }
}

fn maybe_truncate_output(s: String, max: usize) -> String {
    if s.len() <= max {
        return s;
    }
    let note = format!(
        "\n\n[output truncated: {} chars → {}; increase ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS]",
        s.len(),
        max
    );
    let take = max.saturating_sub(note.len());
    let mut out = s;
    out.truncate(take);
    out.push_str(&note);
    out
}

/// Tool for querying project knowledge bases.
pub struct ProjectQueryTool {
    config: Arc<Config>,
}

impl ProjectQueryTool {
    pub fn new(config: Arc<Config>) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Tool for ProjectQueryTool {
    fn name(&self) -> &str {
        "project_knowledge"
    }

    fn description(&self) -> &str {
        "Query project-specific knowledge bases. Actions: query_librarian (Librarian API), query_ingestion_graph_rag (Graph-RAG + AgREE: gRPC GraphRagQuery when built with `graph-grpc`, else POST /v1/query), query_ingestion_chunks (gRPC GetChunks or POST /v1/chunks), query_qdrant (placeholder), query_grafeo (Cypher), ingest_document, list_namespaces, stats. INGEST_API_KEY required for Ingestion. Defaults: ZEROCLAW_PROJECT_QUERY_TOP_K, _MAX_AGREE, _INCLUDE_ANALYSIS, _PIPELINE_DEBUG, _MAX_OUTPUT_CHARS, _MAX_CHUNK_IDS. gRPC: `memory.project.ingestion_grpc_url`."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["query_librarian", "query_ingestion_graph_rag", "query_ingestion_chunks", "query_qdrant", "query_grafeo", "ingest_document", "list_namespaces", "stats"],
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
                "top_k": {
                    "type": "integer",
                    "description": "Vector top_k for query_ingestion_graph_rag (default: 10 or ZEROCLAW_PROJECT_QUERY_TOP_K)"
                },
                "max_agree_iterations": {
                    "type": "integer",
                    "description": "AgREE max iterations for query_ingestion_graph_rag (default: 3 or ZEROCLAW_PROJECT_QUERY_MAX_AGREE)"
                },
                "include_analysis": {
                    "type": "boolean",
                    "description": "Include pipeline analysis in Ingestion response (default: true or ZEROCLAW_PROJECT_QUERY_INCLUDE_ANALYSIS)"
                },
                "include_pipeline_debug": {
                    "type": "boolean",
                    "description": "Include pipeline_debug block from Ingestion /v1/query (vector per sub-question, graph seeds, AgREE signals; default: false or ZEROCLAW_PROJECT_QUERY_PIPELINE_DEBUG)"
                },
                "chunk_ids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Chunk ids for query_ingestion_chunks (POST /v1/chunks); typically from graph_rag passages or evidence_chains"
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
            "query_ingestion_graph_rag" => self.handle_query_ingestion_graph_rag(&args).await,
            "query_ingestion_chunks" => self.handle_query_ingestion_chunks(&args).await,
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
    async fn ingestion_graph_rag_http_post(
        base: &str,
        api_key: &str,
        request_id: &str,
        query: &str,
        namespace: &str,
        top_k: i64,
        max_agree: i64,
        include_analysis: bool,
        include_pipeline_debug: bool,
    ) -> anyhow::Result<serde_json::Value> {
        let body = json!({
            "query": query,
            "namespace": namespace,
            "top_k": top_k,
            "max_agree_iterations": max_agree,
            "include_analysis": include_analysis,
            "include_pipeline_debug": include_pipeline_debug,
        });
        let client = reqwest::Client::new();
        let url = format!("{base}/v1/query");
        let response = client
            .post(&url)
            .header("X-API-Key", api_key)
            .header("X-Request-ID", request_id)
            .json(&body)
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            anyhow::bail!("Ingestion /v1/query returned {status}: {text}");
        }
        Ok(response.json().await?)
    }

    async fn ingestion_chunks_http_post(
        base: &str,
        api_key: &str,
        request_id: &str,
        chunk_ids: &[String],
        namespace: &str,
    ) -> anyhow::Result<serde_json::Value> {
        let body = json!({
            "chunk_ids": chunk_ids,
            "namespace": namespace,
        });
        let client = reqwest::Client::new();
        let url = format!("{base}/v1/chunks");
        let response = client
            .post(&url)
            .header("X-API-Key", api_key)
            .header("X-Request-ID", request_id)
            .json(&body)
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            anyhow::bail!("Ingestion /v1/chunks returned {status}: {text}");
        }
        Ok(response.json().await?)
    }

    async fn handle_query_librarian(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let config = &*self.config;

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

    async fn handle_query_ingestion_graph_rag(
        &self,
        args: &serde_json::Value,
    ) -> anyhow::Result<ToolResult> {
        let config = &*self.config;
        let base = config
            .memory
            .project
            .ingestion_http_url
            .trim_end_matches('/');
        let api_key = std::env::var("INGEST_API_KEY").unwrap_or_default();
        if api_key.is_empty() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(
                    "INGEST_API_KEY is not set (required for X-API-Key on Ingestion Service)"
                        .into(),
                ),
            });
        }

        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        if query.is_empty() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("'query' is required for query_ingestion_graph_rag".into()),
            });
        }

        let namespace = args
            .get("namespace")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let top_k =
            args.get("top_k")
                .and_then(|v| v.as_u64())
                .unwrap_or_else(|| env_u64("ZEROCLAW_PROJECT_QUERY_TOP_K", 10)) as i64;
        let max_agree = args
            .get("max_agree_iterations")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| env_u64("ZEROCLAW_PROJECT_QUERY_MAX_AGREE", 3))
            as i64;
        let include_analysis = match args.get("include_analysis") {
            Some(v) => v.as_bool().unwrap_or(true),
            None => env_bool("ZEROCLAW_PROJECT_QUERY_INCLUDE_ANALYSIS", true),
        };
        let include_pipeline_debug = match args.get("include_pipeline_debug") {
            Some(v) => v.as_bool().unwrap_or(false),
            None => env_bool("ZEROCLAW_PROJECT_QUERY_PIPELINE_DEBUG", false),
        };
        let max_out = env_u64("ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS", 200_000) as usize;

        let request_id = std::env::var("ZEROCLAW_FORCE_REQUEST_ID")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        #[cfg(feature = "graph-grpc")]
        {
            let grpc_base = config
                .memory
                .project
                .ingestion_grpc_url
                .trim_end_matches('/');
            tracing::info!(
                target: "zeroclaw.tools.project_knowledge",
                request_id = %request_id,
                namespace = %namespace,
                top_k = top_k,
                max_agree = max_agree,
                query_chars = query.len(),
                endpoint = %grpc_base,
                "ingestion GraphRagQuery gRPC"
            );

            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let top_k_i = top_k.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let max_agree_i = max_agree.clamp(i32::MIN as i64, i32::MAX as i64) as i32;

            match crate::ingest::IngestionClient::connect_with_config(
                crate::ingest::IngestionConfig {
                    endpoint: grpc_base.to_string(),
                    http_base_url: base.to_string(),
                    api_key: Some(api_key.clone()),
                    ..Default::default()
                },
            )
            .await
            {
                Ok(mut client) => {
                    match client
                        .graph_rag_query(
                            query,
                            namespace,
                            top_k_i,
                            max_agree_i,
                            include_analysis,
                            include_pipeline_debug,
                        )
                        .await
                    {
                        Ok(result) => {
                            let pretty = serde_json::to_string_pretty(&result)?;
                            Ok(ToolResult {
                                success: true,
                                output: maybe_truncate_output(pretty, max_out),
                                error: None,
                            })
                        }
                        Err(e) => {
                            tracing::warn!(
                                target: "zeroclaw.tools.project_knowledge",
                                request_id = %request_id,
                                error = %e,
                                "ingestion GraphRagQuery gRPC failed; falling back to HTTP POST /v1/query"
                            );
                            match Self::ingestion_graph_rag_http_post(
                                base,
                                &api_key,
                                &request_id,
                                query,
                                namespace,
                                top_k,
                                max_agree,
                                include_analysis,
                                include_pipeline_debug,
                            )
                            .await
                            {
                                Ok(result) => {
                                    let pretty = serde_json::to_string_pretty(&result)?;
                                    Ok(ToolResult {
                                        success: true,
                                        output: maybe_truncate_output(pretty, max_out),
                                        error: None,
                                    })
                                }
                                Err(e2) => Ok(ToolResult {
                                    success: false,
                                    output: String::new(),
                                    error: Some(format!(
                                        "Ingestion GraphRagQuery gRPC failed ({e}); HTTP fallback failed ({e2})"
                                    )),
                                }),
                            }
                        }
                    }
                }
                Err(connect_err) => {
                    tracing::warn!(
                        target: "zeroclaw.tools.project_knowledge",
                        request_id = %request_id,
                        error = %connect_err,
                        "ingestion gRPC connect failed; falling back to HTTP POST /v1/query"
                    );
                    match Self::ingestion_graph_rag_http_post(
                        base,
                        &api_key,
                        &request_id,
                        query,
                        namespace,
                        top_k,
                        max_agree,
                        include_analysis,
                        include_pipeline_debug,
                    )
                    .await
                    {
                        Ok(result) => {
                            let pretty = serde_json::to_string_pretty(&result)?;
                            Ok(ToolResult {
                                success: true,
                                output: maybe_truncate_output(pretty, max_out),
                                error: None,
                            })
                        }
                        Err(e2) => Ok(ToolResult {
                            success: false,
                            output: String::new(),
                            error: Some(format!(
                                "Ingestion gRPC connect failed ({connect_err}); HTTP fallback failed ({e2})"
                            )),
                        }),
                    }
                }
            }
        }

        #[cfg(not(feature = "graph-grpc"))]
        {
            tracing::info!(
                target: "zeroclaw.tools.project_knowledge",
                request_id = %request_id,
                namespace = %namespace,
                top_k = top_k,
                max_agree = max_agree,
                query_chars = query.len(),
                "ingestion POST /v1/query"
            );

            let body = json!({
                "query": query,
                "namespace": namespace,
                "top_k": top_k,
                "max_agree_iterations": max_agree,
                "include_analysis": include_analysis,
                "include_pipeline_debug": include_pipeline_debug,
            });

            let client = reqwest::Client::new();
            let url = format!("{base}/v1/query");
            let response = client
                .post(&url)
                .header("X-API-Key", api_key)
                .header("X-Request-ID", &request_id)
                .json(&body)
                .send()
                .await;

            match response {
                Ok(resp) if resp.status().is_success() => {
                    let result: serde_json::Value = resp.json().await?;
                    let pretty = serde_json::to_string_pretty(&result)?;
                    Ok(ToolResult {
                        success: true,
                        output: maybe_truncate_output(pretty, max_out),
                        error: None,
                    })
                }
                Ok(resp) => {
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    tracing::warn!(
                        target: "zeroclaw.tools.project_knowledge",
                        request_id = %request_id,
                        status = %status,
                        "ingestion /v1/query error response"
                    );
                    Ok(ToolResult {
                        success: false,
                        output: String::new(),
                        error: Some(format!("Ingestion /v1/query returned {status}: {text}")),
                    })
                }
                Err(e) => {
                    tracing::warn!(
                        target: "zeroclaw.tools.project_knowledge",
                        request_id = %request_id,
                        error = %e,
                        "ingestion /v1/query request failed"
                    );
                    Ok(ToolResult {
                        success: false,
                        output: String::new(),
                        error: Some(format!("Ingestion /v1/query request failed: {e}")),
                    })
                }
            }
        }
    }

    async fn handle_query_ingestion_chunks(
        &self,
        args: &serde_json::Value,
    ) -> anyhow::Result<ToolResult> {
        let config = &*self.config;
        let base = config
            .memory
            .project
            .ingestion_http_url
            .trim_end_matches('/');
        let api_key = std::env::var("INGEST_API_KEY").unwrap_or_default();
        if api_key.is_empty() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(
                    "INGEST_API_KEY is not set (required for X-API-Key on Ingestion Service)"
                        .into(),
                ),
            });
        }

        let namespace = args
            .get("namespace")
            .and_then(|v| v.as_str())
            .unwrap_or("default");

        let mut chunk_ids: Vec<String> = args
            .get("chunk_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(std::string::ToString::to_string))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        if chunk_ids.is_empty() {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(
                    "'chunk_ids' is required for query_ingestion_chunks (non-empty array of strings)"
                        .into(),
                ),
            });
        }

        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let max_ids = env_u64("ZEROCLAW_PROJECT_QUERY_MAX_CHUNK_IDS", 40) as usize;
        if chunk_ids.len() > max_ids {
            chunk_ids.truncate(max_ids);
        }

        let max_out = env_u64("ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS", 200_000) as usize;

        let request_id = std::env::var("ZEROCLAW_FORCE_REQUEST_ID")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        #[cfg(feature = "graph-grpc")]
        {
            let grpc_base = config
                .memory
                .project
                .ingestion_grpc_url
                .trim_end_matches('/');
            tracing::info!(
                target: "zeroclaw.tools.project_knowledge",
                request_id = %request_id,
                namespace = %namespace,
                chunk_count = chunk_ids.len(),
                endpoint = %grpc_base,
                "ingestion GetChunks gRPC"
            );

            match crate::ingest::IngestionClient::connect_with_config(
                crate::ingest::IngestionConfig {
                    endpoint: grpc_base.to_string(),
                    http_base_url: base.to_string(),
                    api_key: Some(api_key.clone()),
                    ..Default::default()
                },
            )
            .await
            {
                Ok(mut client) => match client.get_chunks_json(&chunk_ids, namespace).await {
                    Ok(result) => {
                        let pretty = serde_json::to_string_pretty(&result)?;
                        Ok(ToolResult {
                            success: true,
                            output: maybe_truncate_output(pretty, max_out),
                            error: None,
                        })
                    }
                    Err(e) => {
                        tracing::warn!(
                            target: "zeroclaw.tools.project_knowledge",
                            request_id = %request_id,
                            error = %e,
                            "ingestion GetChunks gRPC failed; falling back to HTTP POST /v1/chunks"
                        );
                        match Self::ingestion_chunks_http_post(
                            base,
                            &api_key,
                            &request_id,
                            &chunk_ids,
                            namespace,
                        )
                        .await
                        {
                            Ok(result) => {
                                let pretty = serde_json::to_string_pretty(&result)?;
                                Ok(ToolResult {
                                    success: true,
                                    output: maybe_truncate_output(pretty, max_out),
                                    error: None,
                                })
                            }
                            Err(e2) => Ok(ToolResult {
                                success: false,
                                output: String::new(),
                                error: Some(format!(
                                    "Ingestion GetChunks gRPC failed ({e}); HTTP fallback failed ({e2})"
                                )),
                            }),
                        }
                    }
                },
                Err(connect_err) => {
                    tracing::warn!(
                        target: "zeroclaw.tools.project_knowledge",
                        request_id = %request_id,
                        error = %connect_err,
                        "ingestion gRPC connect failed; falling back to HTTP POST /v1/chunks"
                    );
                    match Self::ingestion_chunks_http_post(
                        base,
                        &api_key,
                        &request_id,
                        &chunk_ids,
                        namespace,
                    )
                    .await
                    {
                        Ok(result) => {
                            let pretty = serde_json::to_string_pretty(&result)?;
                            Ok(ToolResult {
                                success: true,
                                output: maybe_truncate_output(pretty, max_out),
                                error: None,
                            })
                        }
                        Err(e2) => Ok(ToolResult {
                            success: false,
                            output: String::new(),
                            error: Some(format!(
                                "Ingestion gRPC connect failed ({connect_err}); HTTP fallback failed ({e2})"
                            )),
                        }),
                    }
                }
            }
        }

        #[cfg(not(feature = "graph-grpc"))]
        {
            tracing::info!(
                target: "zeroclaw.tools.project_knowledge",
                request_id = %request_id,
                namespace = %namespace,
                chunk_count = chunk_ids.len(),
                "ingestion POST /v1/chunks"
            );

            match Self::ingestion_chunks_http_post(
                base,
                &api_key,
                &request_id,
                &chunk_ids,
                namespace,
            )
            .await
            {
                Ok(result) => {
                    let pretty = serde_json::to_string_pretty(&result)?;
                    Ok(ToolResult {
                        success: true,
                        output: maybe_truncate_output(pretty, max_out),
                        error: None,
                    })
                }
                Err(e) => Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Ingestion /v1/chunks request failed: {e}")),
                }),
            }
        }
    }

    async fn handle_query_qdrant(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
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
        let config = &*self.config;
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

        let config = &*self.config;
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

        let config = &*self.config;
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

        let config = &*self.config;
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
