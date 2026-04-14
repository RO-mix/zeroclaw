//! gRPC client for the ingestion service.

#[cfg(feature = "graph-grpc")]
use anyhow::Context;
use anyhow::Result;
use std::path::Path;
use std::time::Duration;

/// Configuration for the ingestion client.
#[derive(Debug, Clone)]
pub struct IngestionConfig {
    /// gRPC endpoint URL (e.g., "http://localhost:50051").
    pub endpoint: String,
    /// HTTP JSON API base URL (e.g. `http://localhost:8001`) when `graph-grpc` is disabled.
    pub http_base_url: String,
    /// Optional `X-API-Key` for HTTP routes that require authentication.
    pub api_key: Option<String>,
    /// Connection timeout.
    pub connect_timeout: Duration,
    /// Request timeout.
    pub request_timeout: Duration,
}

impl Default for IngestionConfig {
    fn default() -> Self {
        Self {
            endpoint: "http://localhost:50051".into(),
            http_base_url: "http://localhost:8001".into(),
            api_key: None,
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(300),
        }
    }
}

/// Options for document ingestion.
#[derive(Debug, Clone, Default)]
pub struct IngestOptions {
    /// Chunking strategy ("semantic", "fixed", "paragraph").
    pub chunking_strategy: Option<String>,
    /// Maximum chunk size in tokens.
    pub max_chunk_size: Option<usize>,
    /// Chunk overlap in tokens.
    pub chunk_overlap: Option<usize>,
    /// Whether to generate embeddings.
    pub generate_embeddings: bool,
    /// Embedding model to use.
    pub embedding_model: Option<String>,
}

/// Options for project document ingestion via gRPC.
#[derive(Debug, Clone, Default)]
pub struct ProjectIngestOptions {
    /// Project namespace (maps to Qdrant collection `project_{namespace}`).
    pub namespace: String,
    /// Output directory for markdown files.
    pub output_dir: Option<String>,
    /// Whether to build knowledge graph from chunks.
    pub build_graph: bool,
    /// Whether to use LLM for entity extraction (vs rule-based).
    pub graph_use_llm: bool,
    /// Whether to store chunks to Qdrant.
    pub store_to_qdrant: bool,
    /// Whether to store graph to Grafeo.
    pub store_to_grafeo: bool,
    /// Whether to generate embeddings.
    pub vectorize: bool,
    /// Whether to skip unchanged documents (incremental mode).
    pub incremental: bool,
}

/// Response from project ingestion request.
#[derive(Debug, Clone)]
pub struct IngestResponse {
    /// Job identifier for async processing.
    pub job_id: String,
    /// Current status ("queued", "cached", etc.).
    pub status: String,
    /// Whether result was served from cache.
    pub cached: bool,
    /// Document identifier.
    pub doc_id: String,
}

/// Progress update during directory ingestion.
#[derive(Debug, Clone)]
pub struct IngestProgress {
    /// Job identifier.
    pub job_id: String,
    /// File being processed.
    pub file_name: String,
    /// Current status.
    pub status: String,
    /// Progress percentage (0.0 - 1.0).
    pub progress: f32,
    /// Status message.
    pub message: String,
}

/// Document information from the ingestion service.
#[derive(Debug, Clone)]
pub struct DocumentInfo {
    /// Document identifier.
    pub doc_id: String,
    /// Project namespace.
    pub namespace: String,
    /// Document title.
    pub title: String,
    /// Original source (file path or URL).
    pub source: String,
    /// Path to generated markdown file.
    pub md_path: Option<String>,
    /// Number of chunks.
    pub chunk_count: i32,
    /// Number of extracted entities.
    pub entity_count: i32,
    /// Content hash for deduplication.
    pub content_hash: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Namespace information.
#[derive(Debug, Clone)]
pub struct NamespaceInfo {
    /// Namespace name.
    pub namespace: String,
    /// Number of documents.
    pub document_count: i32,
    /// Total number of chunks.
    pub chunk_count: i32,
    /// Number of graph nodes.
    pub node_count: i32,
    /// Number of graph edges.
    pub edge_count: i32,
}

impl IngestOptions {
    /// Create options with embeddings enabled.
    pub fn with_embeddings(model: impl Into<String>) -> Self {
        Self {
            generate_embeddings: true,
            embedding_model: Some(model.into()),
            ..Default::default()
        }
    }

    /// Convert to JSON for gRPC options field.
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "chunking_strategy": self.chunking_strategy,
            "max_chunk_size": self.max_chunk_size,
            "chunk_overlap": self.chunk_overlap,
            "generate_embeddings": self.generate_embeddings,
            "embedding_model": self.embedding_model,
        })
        .to_string()
    }
}

/// Status of an ingestion job.
#[derive(Debug, Clone)]
pub struct JobStatus {
    /// Job identifier.
    pub job_id: String,
    /// Current status ("pending", "processing", "completed", "failed").
    pub status: String,
    /// Progress description.
    pub progress: String,
    /// Whether the job is ready for result retrieval.
    pub is_ready: bool,
}

/// A chunk of processed document.
#[derive(Debug, Clone)]
pub struct DocumentChunk {
    /// Chunk text content.
    pub text: String,
    /// Heading level (0 = body text, 1-6 = heading levels).
    pub level: i32,
    /// Chunk type ("paragraph", "heading", "list", etc.).
    pub chunk_type: String,
    /// Page number if available.
    pub page_number: Option<i32>,
    /// Embedding vector if generated.
    pub embedding: Option<Vec<f32>>,
}

/// Result of document processing.
#[derive(Debug, Clone)]
pub struct DocumentResult {
    /// Job identifier.
    pub job_id: String,
    /// Extracted document title.
    pub title: String,
    /// Full document as markdown.
    pub markdown: String,
    /// Document chunks with optional embeddings.
    pub chunks: Vec<DocumentChunk>,
    /// Document metadata.
    pub metadata: std::collections::HashMap<String, String>,
}

/// Client for the ingestion service.
///
/// Handles document upload, processing status, and result retrieval.
pub struct IngestionClient {
    config: IngestionConfig,
    #[cfg(feature = "graph-grpc")]
    ingestion_client: Option<
        super::proto::ingestion::ingestion_service_client::IngestionServiceClient<
            tonic::transport::Channel,
        >,
    >,
    #[cfg(feature = "graph-grpc")]
    inference_client: Option<
        super::proto::inference::inference_hub_client::InferenceHubClient<
            tonic::transport::Channel,
        >,
    >,
    #[cfg(feature = "graph-grpc")]
    query_decomposition_client: Option<
        super::proto::ingestion::query_decomposition_client::QueryDecompositionClient<
            tonic::transport::Channel,
        >,
    >,
    #[cfg(not(feature = "graph-grpc"))]
    http: reqwest::Client,
}

impl IngestionClient {
    /// Create a new client with default configuration.
    pub fn new() -> Self {
        Self::with_config(IngestionConfig::default())
    }

    /// Create a new client with custom configuration.
    pub fn with_config(config: IngestionConfig) -> Self {
        #[cfg(feature = "graph-grpc")]
        {
            Self {
                config,
                ingestion_client: None,
                inference_client: None,
                query_decomposition_client: None,
            }
        }
        #[cfg(not(feature = "graph-grpc"))]
        {
            let http = reqwest::Client::builder()
                .connect_timeout(config.connect_timeout)
                .timeout(config.request_timeout)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());
            Self { config, http }
        }
    }

    /// Connect to the ingestion service.
    #[cfg(feature = "graph-grpc")]
    pub async fn connect(endpoint: &str) -> Result<Self> {
        Self::connect_with_config(IngestionConfig {
            endpoint: endpoint.to_string(),
            ..Default::default()
        })
        .await
    }

    /// Connect with full client configuration (e.g. API key for gRPC metadata).
    #[cfg(feature = "graph-grpc")]
    pub async fn connect_with_config(config: IngestionConfig) -> Result<Self> {
        use super::proto::inference::inference_hub_client::InferenceHubClient;
        use super::proto::ingestion::ingestion_service_client::IngestionServiceClient;
        use super::proto::ingestion::query_decomposition_client::QueryDecompositionClient;

        let channel = tonic::transport::Channel::from_shared(config.endpoint.clone())
            .context("Invalid endpoint URL")?
            .connect_timeout(config.connect_timeout)
            .timeout(config.request_timeout)
            .connect()
            .await
            .context("Failed to connect to ingestion service")?;

        Ok(Self {
            config,
            ingestion_client: Some(IngestionServiceClient::new(channel.clone())),
            inference_client: Some(InferenceHubClient::new(channel.clone())),
            query_decomposition_client: Some(QueryDecompositionClient::new(channel)),
        })
    }

    #[cfg(feature = "graph-grpc")]
    fn tonic_request<T>(&self, msg: T) -> Result<tonic::Request<T>> {
        let mut req = tonic::Request::new(msg);
        if let Some(ref k) = self.config.api_key {
            req.metadata_mut().insert(
                "x-api-key",
                tonic::metadata::AsciiMetadataValue::try_from(k.as_str())
                    .context("Invalid INGEST_API_KEY for gRPC metadata")?,
            );
        }
        let rid = uuid::Uuid::new_v4().to_string();
        if let Ok(v) = tonic::metadata::AsciiMetadataValue::try_from(rid.as_str()) {
            req.metadata_mut().insert("x-request-id", v);
        }
        Ok(req)
    }

    /// Connect to the ingestion service (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn connect(endpoint: &str) -> Result<Self> {
        Ok(Self::with_config(IngestionConfig {
            endpoint: endpoint.into(),
            ..Default::default()
        }))
    }

    #[cfg(not(feature = "graph-grpc"))]
    fn http_base(&self) -> String {
        self.config.http_base_url.trim_end_matches('/').to_string()
    }

    #[cfg(not(feature = "graph-grpc"))]
    fn apply_api_key(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.config.api_key {
            Some(k) => req.header("X-API-Key", k),
            None => req,
        }
    }

    #[cfg(not(feature = "graph-grpc"))]
    fn job_status_ready(status: &str) -> bool {
        matches!(
            status.to_ascii_uppercase().as_str(),
            "SUCCESS" | "COMPLETED" | "COMPLETE" | "DONE" | "FINISHED"
        )
    }

    #[cfg(not(feature = "graph-grpc"))]
    fn job_status_failed(status: &str) -> bool {
        matches!(
            status.to_ascii_uppercase().as_str(),
            "FAILURE" | "FAILED" | "ERROR" | "REVOKED"
        )
    }

    #[cfg(not(feature = "graph-grpc"))]
    fn parse_http_document_result(job_id: &str, bytes: &[u8]) -> Result<DocumentResult> {
        let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
            anyhow::anyhow!(
                "download body is not JSON (binary/msgpack not supported in this build): {}",
                e
            )
        })?;

        let job_id_out = v["job_id"].as_str().unwrap_or(job_id).to_string();
        let title = v["title"].as_str().unwrap_or("").to_string();
        let markdown = v["markdown"].as_str().unwrap_or("").to_string();

        let chunks: Vec<DocumentChunk> = v["chunks"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| {
                        let text = c["text"].as_str()?.to_string();
                        let level = c["level"].as_i64().unwrap_or(0) as i32;
                        let chunk_type = c["type"]
                            .as_str()
                            .or_else(|| c["chunk_type"].as_str())
                            .unwrap_or("paragraph")
                            .to_string();
                        let page_number = c["page_number"]
                            .as_i64()
                            .or_else(|| c["page_no"].as_i64())
                            .map(|n| n as i32);
                        let embedding = c["embedding"].as_array().map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_f64().map(|d| d as f32))
                                .collect::<Vec<f32>>()
                        });
                        let embedding = embedding.filter(|e| !e.is_empty());
                        Some(DocumentChunk {
                            text,
                            level,
                            chunk_type,
                            page_number,
                            embedding,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let metadata: std::collections::HashMap<String, String> = v["metadata"]
            .as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();

        Ok(DocumentResult {
            job_id: job_id_out,
            title,
            markdown,
            chunks,
            metadata,
        })
    }

    /// Get the endpoint URL.
    pub fn endpoint(&self) -> &str {
        &self.config.endpoint
    }

    /// Check if the service is healthy.
    #[cfg(feature = "graph-grpc")]
    pub async fn health_check(&mut self) -> Result<bool> {
        use super::proto::inference::HealthRequest;

        let client = self.inference_client.as_mut().context("Not connected")?;

        let response = client
            .health(HealthRequest {})
            .await
            .context("Health check failed")?;

        Ok(response.into_inner().status == "ok")
    }

    /// Check if the service is healthy (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn health_check(&mut self) -> Result<bool> {
        let url = format!("{}/v1/health", self.http_base());
        let req = self.apply_api_key(self.http.get(url));
        let resp = match req.send().await {
            Ok(r) => r,
            Err(_) => return Ok(false),
        };
        if !resp.status().is_success() {
            return Ok(false);
        }
        let v: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };
        Ok(v["status"].as_str() == Some("ok"))
    }

    /// Get the status of an ingestion job.
    #[cfg(feature = "graph-grpc")]
    pub async fn get_job_status(&mut self, job_id: &str) -> Result<JobStatus> {
        use super::proto::ingestion::JobRequest;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .get_job_status(JobRequest {
                job_id: job_id.into(),
            })
            .await
            .context("Failed to get job status")?;

        let inner = response.into_inner();
        Ok(JobStatus {
            job_id: job_id.into(),
            status: inner.status,
            progress: inner.progress,
            is_ready: inner.is_ready,
        })
    }

    /// Get the status of an ingestion job (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn get_job_status(&mut self, job_id: &str) -> Result<JobStatus> {
        let url = format!("{}/v1/jobs/{}", self.http_base(), job_id);
        let resp = self.apply_api_key(self.http.get(url)).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "job status HTTP {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        let v: serde_json::Value = resp.json().await?;
        let status = v["status"].as_str().unwrap_or("unknown").to_string();
        let progress = v["progress"].as_str().map(String::from).unwrap_or_default();
        let is_ready = Self::job_status_ready(&status);
        Ok(JobStatus {
            job_id: job_id.to_string(),
            status,
            progress,
            is_ready,
        })
    }

    /// Get the result of a completed ingestion job.
    #[cfg(feature = "graph-grpc")]
    pub async fn get_result(&mut self, job_id: &str) -> Result<DocumentResult> {
        use super::proto::ingestion::JobRequest;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .get_result(JobRequest {
                job_id: job_id.into(),
            })
            .await
            .context("Failed to get result")?;

        let inner = response.into_inner();
        Ok(DocumentResult {
            job_id: inner.job_id,
            title: inner.title,
            markdown: inner.markdown,
            chunks: inner
                .chunks
                .into_iter()
                .map(|c| DocumentChunk {
                    text: c.text,
                    level: c.level,
                    chunk_type: c.r#type,
                    page_number: c.page_no,
                    embedding: if c.embedding.is_empty() {
                        None
                    } else {
                        Some(c.embedding)
                    },
                })
                .collect(),
            metadata: inner.metadata,
        })
    }

    /// Get the result of a completed ingestion job (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn get_result(&mut self, job_id: &str) -> Result<DocumentResult> {
        let st = self.get_job_status(job_id).await?;
        if !st.is_ready {
            anyhow::bail!("job {} not ready (status={})", job_id, st.status);
        }

        let url = format!("{}/v1/download/{}", self.http_base(), job_id);
        let resp = self.apply_api_key(self.http.get(url)).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "download HTTP {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        let bytes = resp.bytes().await?;
        Self::parse_http_document_result(job_id, &bytes)
    }

    /// Cancel an ingestion job.
    #[cfg(feature = "graph-grpc")]
    pub async fn cancel_job(&mut self, job_id: &str) -> Result<bool> {
        use super::proto::ingestion::JobRequest;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .cancel_job(JobRequest {
                job_id: job_id.into(),
            })
            .await
            .context("Failed to cancel job")?;

        Ok(response.into_inner().success)
    }

    /// Cancel an ingestion job (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn cancel_job(&mut self, job_id: &str) -> Result<bool> {
        let url = format!("{}/v1/jobs/{}/cancel", self.http_base(), job_id);
        let resp = self.apply_api_key(self.http.post(url)).send().await?;
        Ok(resp.status().is_success())
    }

    /// Process a document file.
    ///
    /// This is a convenience method that:
    /// 1. Uploads the document
    /// 2. Polls for completion
    /// 3. Returns the result
    #[cfg(feature = "graph-grpc")]
    pub async fn process_document(
        &mut self,
        file_path: &Path,
        options: IngestOptions,
    ) -> Result<DocumentResult> {
        let _ = (file_path, options);
        anyhow::bail!(
            "Document streaming not yet implemented for gRPC. Use get_result() with existing job_id."
        )
    }

    #[cfg(not(feature = "graph-grpc"))]
    pub async fn process_document(
        &mut self,
        file_path: &Path,
        options: IngestOptions,
    ) -> Result<DocumentResult> {
        use std::time::Instant;

        let url = format!("{}/v1/ingest", self.http_base());
        let bytes = tokio::fs::read(file_path).await?;
        let name = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("document")
            .to_string();
        let part = reqwest::multipart::Part::bytes(bytes).file_name(name);
        let form = reqwest::multipart::Form::new().part("file", part);

        let mut req = self.http.post(url).multipart(form);
        if options.generate_embeddings {
            req = req.query(&[("vectorize", "true")]);
        }
        req = self.apply_api_key(req);

        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "ingest HTTP {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        let v: serde_json::Value = resp.json().await?;
        let job_id = v["job_id"]
            .as_str()
            .or_else(|| v["task_id"].as_str())
            .map(String::from)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("ingest response missing job_id"))?;

        let poll_interval = Duration::from_millis(500);
        let deadline = Instant::now() + self.config.request_timeout;

        loop {
            let st = self.get_job_status(&job_id).await?;
            if st.is_ready {
                return self.get_result(&job_id).await;
            }
            if Self::job_status_failed(&st.status) {
                anyhow::bail!("ingestion job {} failed: {}", job_id, st.status);
            }
            if Instant::now() > deadline {
                anyhow::bail!("ingestion job {} timed out", job_id);
            }
            tokio::time::sleep(poll_interval).await;
        }
    }

    /// Generate embeddings for texts.
    #[cfg(feature = "graph-grpc")]
    pub async fn embed(
        &mut self,
        texts: Vec<String>,
        model: Option<&str>,
    ) -> Result<Vec<Vec<f32>>> {
        use super::proto::inference::EmbedRequest;

        let client = self.inference_client.as_mut().context("Not connected")?;

        let response = client
            .embed(EmbedRequest {
                texts,
                model: model.unwrap_or("default").into(),
                device: "auto".into(),
                normalize: Some(true),
            })
            .await
            .context("Failed to generate embeddings")?;

        let inner = response.into_inner();
        Ok(inner.embeddings.into_iter().map(|e| e.vector).collect())
    }

    /// Generate embeddings for texts (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn embed(
        &mut self,
        _texts: Vec<String>,
        _model: Option<&str>,
    ) -> Result<Vec<Vec<f32>>> {
        anyhow::bail!("gRPC not available. Enable 'grpc' feature or use HTTP API.")
    }

    /// Rerank documents by relevance to a query.
    #[cfg(feature = "graph-grpc")]
    pub async fn rerank(
        &mut self,
        query: &str,
        documents: Vec<String>,
        model: Option<&str>,
        top_n: Option<i32>,
    ) -> Result<Vec<(usize, f32, String)>> {
        use super::proto::inference::RerankRequest;

        let client = self.inference_client.as_mut().context("Not connected")?;

        let response = client
            .rerank(RerankRequest {
                query: query.into(),
                documents,
                model: model.unwrap_or("default").into(),
                device: "auto".into(),
                top_n,
            })
            .await
            .context("Failed to rerank")?;

        let inner = response.into_inner();
        Ok(inner
            .results
            .into_iter()
            .map(|r| (r.index as usize, r.relevance_score, r.document_text))
            .collect())
    }

    /// Rerank documents (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn rerank(
        &mut self,
        _query: &str,
        _documents: Vec<String>,
        _model: Option<&str>,
        _top_n: Option<i32>,
    ) -> Result<Vec<(usize, f32, String)>> {
        anyhow::bail!("gRPC not available. Enable 'grpc' feature or use HTTP API.")
    }

    // =========================================================================
    // Project Ingestion Methods (new)
    // =========================================================================

    /// Ingest a URL into the project knowledge base.
    #[cfg(feature = "graph-grpc")]
    pub async fn ingest_url(
        &mut self,
        url: &str,
        options: ProjectIngestOptions,
    ) -> Result<IngestResponse> {
        use super::proto::ingestion::{IngestOptions as ProtoOptions, IngestUrlRequest};

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let proto_options = ProtoOptions {
            namespace: options.namespace,
            output_dir: options.output_dir.unwrap_or_default(),
            build_graph: options.build_graph,
            graph_use_llm: options.graph_use_llm,
            store_to_qdrant: options.store_to_qdrant,
            store_to_grafeo: options.store_to_grafeo,
            vectorize: options.vectorize,
            incremental: options.incremental,
        };

        let response = client
            .ingest_url(IngestUrlRequest {
                url: url.into(),
                options: Some(proto_options),
            })
            .await
            .context("Failed to ingest URL")?;

        let inner = response.into_inner();
        Ok(IngestResponse {
            job_id: inner.job_id,
            status: inner.status,
            cached: inner.cached,
            doc_id: inner.doc_id,
        })
    }

    /// Ingest a URL (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn ingest_url(
        &mut self,
        url: &str,
        options: ProjectIngestOptions,
    ) -> Result<IngestResponse> {
        let api_url = format!("{}/v1/ingest", self.http_base());
        let mut req = self.http.post(&api_url).query(&[
            ("url", url),
            ("namespace", &options.namespace),
            ("build_graph", &options.build_graph.to_string()),
            ("store_to_qdrant", &options.store_to_qdrant.to_string()),
            ("store_to_grafeo", &options.store_to_grafeo.to_string()),
            ("vectorize", &options.vectorize.to_string()),
        ]);
        req = self.apply_api_key(req);

        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "ingest_url HTTP {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }

        let v: serde_json::Value = resp.json().await?;
        Ok(IngestResponse {
            job_id: v["job_id"].as_str().unwrap_or("").to_string(),
            status: v["status"].as_str().unwrap_or("queued").to_string(),
            cached: v["cached"].as_bool().unwrap_or(false),
            doc_id: v["doc_id"].as_str().unwrap_or("").to_string(),
        })
    }

    /// List documents in a namespace.
    #[cfg(feature = "graph-grpc")]
    pub async fn list_documents(
        &mut self,
        namespace: &str,
        limit: i32,
        offset: i32,
    ) -> Result<Vec<DocumentInfo>> {
        use super::proto::ingestion::ListDocumentsRequest;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .list_documents(ListDocumentsRequest {
                namespace: namespace.into(),
                limit,
                offset,
                filter: String::new(),
            })
            .await
            .context("Failed to list documents")?;

        let inner = response.into_inner();
        Ok(inner
            .documents
            .into_iter()
            .map(|d| DocumentInfo {
                doc_id: d.doc_id,
                namespace: d.namespace,
                title: d.title,
                source: d.source,
                md_path: if d.md_path.is_empty() {
                    None
                } else {
                    Some(d.md_path)
                },
                chunk_count: d.chunk_count,
                entity_count: d.entity_count,
                content_hash: d.content_hash,
                created_at: d.created_at,
                updated_at: d.updated_at,
            })
            .collect())
    }

    /// List documents (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn list_documents(
        &mut self,
        namespace: &str,
        limit: i32,
        offset: i32,
    ) -> Result<Vec<DocumentInfo>> {
        let url = format!(
            "{}/v1/documents?namespace={}&limit={}&offset={}",
            self.http_base(),
            namespace,
            limit,
            offset
        );
        let req = self.apply_api_key(self.http.get(&url));
        let resp = req.send().await?;

        if !resp.status().is_success() {
            anyhow::bail!("list_documents HTTP {}", resp.status());
        }

        let v: serde_json::Value = resp.json().await?;
        let docs = v["documents"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|d| {
                        Some(DocumentInfo {
                            doc_id: d["doc_id"].as_str()?.to_string(),
                            namespace: d["namespace"].as_str()?.to_string(),
                            title: d["title"].as_str().unwrap_or("").to_string(),
                            source: d["source"].as_str().unwrap_or("").to_string(),
                            md_path: d["md_path"].as_str().map(String::from),
                            chunk_count: d["chunk_count"].as_i64().unwrap_or(0) as i32,
                            entity_count: d["entity_count"].as_i64().unwrap_or(0) as i32,
                            content_hash: d["content_hash"].as_str().unwrap_or("").to_string(),
                            created_at: d["created_at"].as_str().unwrap_or("").to_string(),
                            updated_at: d["updated_at"].as_str().unwrap_or("").to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(docs)
    }

    /// Delete a document from the project knowledge base.
    #[cfg(feature = "graph-grpc")]
    pub async fn delete_document(&mut self, namespace: &str, doc_id: &str) -> Result<bool> {
        use super::proto::ingestion::DocumentRequest;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .delete_document(DocumentRequest {
                namespace: namespace.into(),
                doc_id: doc_id.into(),
            })
            .await
            .context("Failed to delete document")?;

        Ok(response.into_inner().success)
    }

    /// Delete a document (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn delete_document(&mut self, namespace: &str, doc_id: &str) -> Result<bool> {
        let url = format!("{}/v1/documents/{}/{}", self.http_base(), namespace, doc_id);
        let req = self.apply_api_key(self.http.delete(&url));
        let resp = req.send().await?;
        Ok(resp.status().is_success())
    }

    /// List all namespaces.
    #[cfg(feature = "graph-grpc")]
    pub async fn list_namespaces(&mut self) -> Result<Vec<NamespaceInfo>> {
        use super::proto::ingestion::Empty;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .list_namespaces(Empty {})
            .await
            .context("Failed to list namespaces")?;

        let inner = response.into_inner();
        Ok(inner
            .namespaces
            .into_iter()
            .map(|ns| NamespaceInfo {
                namespace: ns.namespace,
                document_count: ns.document_count,
                chunk_count: ns.chunk_count,
                node_count: ns.node_count,
                edge_count: ns.edge_count,
            })
            .collect())
    }

    /// List namespaces (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn list_namespaces(&mut self) -> Result<Vec<NamespaceInfo>> {
        let url = format!("{}/v1/namespaces", self.http_base());
        let req = self.apply_api_key(self.http.get(&url));
        let resp = req.send().await?;

        if !resp.status().is_success() {
            anyhow::bail!("list_namespaces HTTP {}", resp.status());
        }

        let v: serde_json::Value = resp.json().await?;
        let namespaces = v["namespaces"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|ns| {
                        Some(NamespaceInfo {
                            namespace: ns["namespace"].as_str()?.to_string(),
                            document_count: ns["document_count"].as_i64().unwrap_or(0) as i32,
                            chunk_count: ns["chunk_count"].as_i64().unwrap_or(0) as i32,
                            node_count: ns["node_count"].as_i64().unwrap_or(0) as i32,
                            edge_count: ns["edge_count"].as_i64().unwrap_or(0) as i32,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(namespaces)
    }

    /// Delete a namespace and all its documents.
    #[cfg(feature = "graph-grpc")]
    pub async fn delete_namespace(&mut self, namespace: &str) -> Result<bool> {
        use super::proto::ingestion::NamespaceRequest;

        let client = self.ingestion_client.as_mut().context("Not connected")?;

        let response = client
            .delete_namespace(NamespaceRequest {
                namespace: namespace.into(),
            })
            .await
            .context("Failed to delete namespace")?;

        Ok(response.into_inner().success)
    }

    /// Delete a namespace (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn delete_namespace(&mut self, namespace: &str) -> Result<bool> {
        let url = format!("{}/v1/namespaces/{}", self.http_base(), namespace);
        let req = self.apply_api_key(self.http.delete(&url));
        let resp = req.send().await?;
        Ok(resp.status().is_success())
    }

    /// Query decomposition (`QueryDecomposition.Decompose`); JSON matches HTTP `POST /v1/decompose`.
    #[cfg(feature = "graph-grpc")]
    pub async fn decompose_query_json(&mut self, query: &str) -> Result<serde_json::Value> {
        use super::proto::ingestion::DecomposeRequest;

        let inner = DecomposeRequest {
            query: query.into(),
        };
        let req = self.tonic_request(inner)?;
        let client = self
            .query_decomposition_client
            .as_mut()
            .context("Not connected")?;
        let resp = client
            .decompose(req)
            .await
            .context("QueryDecomposition.Decompose gRPC failed")?;
        let body = resp.into_inner().json_response;
        serde_json::from_str(&body).context("parse Decompose json_response")
    }

    /// Graph-RAG query (`GraphRagQuery`); JSON body matches HTTP `POST /v1/query`.
    #[cfg(feature = "graph-grpc")]
    pub async fn graph_rag_query(
        &mut self,
        query: &str,
        namespace: &str,
        top_k: i32,
        max_agree_iterations: i32,
        include_analysis: bool,
        include_pipeline_debug: bool,
    ) -> Result<serde_json::Value> {
        use super::proto::ingestion::GraphRagQueryRequest;

        let inner = GraphRagQueryRequest {
            query: query.into(),
            namespace: namespace.into(),
            top_k,
            max_agree_iterations,
            include_analysis,
            include_pipeline_debug,
        };
        let req = self.tonic_request(inner)?;
        let client = self.ingestion_client.as_mut().context("Not connected")?;
        let resp = client
            .graph_rag_query(req)
            .await
            .context("GraphRagQuery gRPC failed")?;
        let body = resp.into_inner().json_response;
        serde_json::from_str(&body).context("parse GraphRagQuery json_response")
    }

    /// Fetch chunks by id (`GetChunks`); JSON body matches HTTP `POST /v1/chunks`.
    #[cfg(feature = "graph-grpc")]
    pub async fn get_chunks_json(
        &mut self,
        chunk_ids: &[String],
        namespace: &str,
    ) -> Result<serde_json::Value> {
        use super::proto::ingestion::GetChunksRequest;

        let inner = GetChunksRequest {
            chunk_ids: chunk_ids.to_vec(),
            namespace: namespace.into(),
        };
        let req = self.tonic_request(inner)?;
        let client = self.ingestion_client.as_mut().context("Not connected")?;
        let resp = client
            .get_chunks(req)
            .await
            .context("GetChunks gRPC failed")?;
        let body = resp.into_inner().json_response;
        serde_json::from_str(&body).context("parse GetChunks json_response")
    }

    /// Wait for a job to complete with polling.
    pub async fn wait_for_job(
        &mut self,
        job_id: &str,
        timeout: Duration,
    ) -> Result<DocumentResult> {
        use std::time::Instant;

        let poll_interval = Duration::from_millis(500);
        let deadline = Instant::now() + timeout;

        loop {
            let status = self.get_job_status(job_id).await?;

            if status.is_ready {
                return self.get_result(job_id).await;
            }

            #[cfg(not(feature = "graph-grpc"))]
            if Self::job_status_failed(&status.status) {
                anyhow::bail!("Job {} failed: {}", job_id, status.status);
            }

            if Instant::now() > deadline {
                anyhow::bail!("Job {} timed out after {:?}", job_id, timeout);
            }

            tokio::time::sleep(poll_interval).await;
        }
    }
}

impl Default for IngestionClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults() {
        let config = IngestionConfig::default();
        assert_eq!(config.endpoint, "http://localhost:50051");
        assert_eq!(config.http_base_url, "http://localhost:8001");
        assert_eq!(config.connect_timeout, Duration::from_secs(10));
    }

    #[test]
    fn ingest_options_to_json() {
        let options = IngestOptions {
            chunking_strategy: Some("semantic".into()),
            max_chunk_size: Some(512),
            generate_embeddings: true,
            embedding_model: Some("bge-m3".into()),
            ..Default::default()
        };

        let json = options.to_json();
        assert!(json.contains("semantic"));
        assert!(json.contains("512"));
        assert!(json.contains("bge-m3"));
    }

    #[test]
    fn ingest_options_with_embeddings() {
        let options = IngestOptions::with_embeddings("text-embedding-3-small");
        assert!(options.generate_embeddings);
        assert_eq!(
            options.embedding_model,
            Some("text-embedding-3-small".into())
        );
    }

    #[test]
    fn client_creation() {
        let client = IngestionClient::new();
        assert_eq!(client.endpoint(), "http://localhost:50051");
    }

    #[test]
    fn client_with_config() {
        let config = IngestionConfig {
            endpoint: "http://custom:9000".into(),
            ..Default::default()
        };
        let client = IngestionClient::with_config(config);
        assert_eq!(client.endpoint(), "http://custom:9000");
    }

    #[test]
    fn document_chunk_struct() {
        let chunk = DocumentChunk {
            text: "Test content".into(),
            level: 1,
            chunk_type: "heading".into(),
            page_number: Some(1),
            embedding: Some(vec![0.1, 0.2, 0.3]),
        };

        assert_eq!(chunk.level, 1);
        assert!(chunk.embedding.is_some());
    }

    #[test]
    fn job_status_struct() {
        let status = JobStatus {
            job_id: "job-123".into(),
            status: "completed".into(),
            progress: "100%".into(),
            is_ready: true,
        };

        assert!(status.is_ready);
        assert_eq!(status.status, "completed");
    }
}
