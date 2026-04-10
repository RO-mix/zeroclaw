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
        }).to_string()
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
    ingestion_client: Option<super::proto::ingestion::ingestion_service_client::IngestionServiceClient<tonic::transport::Channel>>,
    #[cfg(feature = "graph-grpc")]
    inference_client: Option<super::proto::inference::inference_hub_client::InferenceHubClient<tonic::transport::Channel>>,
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
        use super::proto::ingestion::ingestion_service_client::IngestionServiceClient;
        use super::proto::inference::inference_hub_client::InferenceHubClient;

        let channel = tonic::transport::Channel::from_shared(endpoint.to_string())
            .context("Invalid endpoint URL")?
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .connect()
            .await
            .context("Failed to connect to ingestion service")?;

        Ok(Self {
            config: IngestionConfig {
                endpoint: endpoint.into(),
                ..Default::default()
            },
            ingestion_client: Some(IngestionServiceClient::new(channel.clone())),
            inference_client: Some(InferenceHubClient::new(channel)),
        })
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

        let job_id_out = v["job_id"]
            .as_str()
            .unwrap_or(job_id)
            .to_string();
        let title = v["title"].as_str().unwrap_or("").to_string();
        let markdown = v["markdown"].as_str().unwrap_or("").to_string();

        let chunks: Vec<DocumentChunk> = v["chunks"]
            .as_array()
            .map(|arr| {
                arr
                    .iter()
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

        let client = self.inference_client.as_mut()
            .context("Not connected")?;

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

        let client = self.ingestion_client.as_mut()
            .context("Not connected")?;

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
        let resp = self
            .apply_api_key(self.http.get(url))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "job status HTTP {}: {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        let v: serde_json::Value = resp.json().await?;
        let status = v["status"]
            .as_str()
            .unwrap_or("unknown")
            .to_string();
        let progress = v["progress"]
            .as_str()
            .map(String::from)
            .unwrap_or_default();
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

        let client = self.ingestion_client.as_mut()
            .context("Not connected")?;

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
            chunks: inner.chunks.into_iter().map(|c| DocumentChunk {
                text: c.text,
                level: c.level,
                chunk_type: c.r#type,
                page_number: c.page_no,
                embedding: if c.embedding.is_empty() { None } else { Some(c.embedding) },
            }).collect(),
            metadata: inner.metadata,
        })
    }

    /// Get the result of a completed ingestion job (stub for non-grpc builds).
    #[cfg(not(feature = "graph-grpc"))]
    pub async fn get_result(&mut self, job_id: &str) -> Result<DocumentResult> {
        let st = self.get_job_status(job_id).await?;
        if !st.is_ready {
            anyhow::bail!(
                "job {} not ready (status={})",
                job_id,
                st.status
            );
        }

        let url = format!("{}/v1/download/{}", self.http_base(), job_id);
        let resp = self
            .apply_api_key(self.http.get(url))
            .send()
            .await?;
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

        let client = self.ingestion_client.as_mut()
            .context("Not connected")?;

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
        let resp = self
            .apply_api_key(self.http.post(url))
            .send()
            .await?;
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
        anyhow::bail!("Document streaming not yet implemented for gRPC. Use get_result() with existing job_id.")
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
    pub async fn embed(&mut self, texts: Vec<String>, model: Option<&str>) -> Result<Vec<Vec<f32>>> {
        use super::proto::inference::EmbedRequest;

        let client = self.inference_client.as_mut()
            .context("Not connected")?;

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
    pub async fn embed(&mut self, _texts: Vec<String>, _model: Option<&str>) -> Result<Vec<Vec<f32>>> {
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

        let client = self.inference_client.as_mut()
            .context("Not connected")?;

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
        Ok(inner.results.into_iter().map(|r| {
            (r.index as usize, r.relevance_score, r.document_text)
        }).collect())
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
        assert_eq!(options.embedding_model, Some("text-embedding-3-small".into()));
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
