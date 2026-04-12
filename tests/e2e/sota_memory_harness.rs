//! SOTA Memory E2E Test Harness
//!
//! Provides infrastructure for testing the SOTA Hybrid Memory system
//! with real services (Grafeo, Qdrant, Embedding; Honcho optional / not required).
//!
//! Run with: cargo test --test e2e sota_memory -- --nocapture
//!
//! `ServiceStatus::all_available()` requires Grafeo, Qdrant, and Embedding (gRPC port).
//! Honcho is still reported in `ServiceStatus::honcho` but does not gate readiness.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

// ═══════════════════════════════════════════════════════════════════════════════
// Service Status
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default)]
pub struct ServiceStatus {
    pub grafeo: bool,
    pub qdrant: bool,
    pub honcho: bool,
    pub embedding: bool,
    pub redis: bool,
}

impl ServiceStatus {
    /// SOTA hybrid stack ready (no Honcho required).
    #[allow(dead_code)]
    pub fn all_available(&self) -> bool {
        self.grafeo && self.qdrant && self.embedding
    }

    /// Check if core services (Grafeo, Qdrant) are available
    #[allow(dead_code)]
    pub fn core_available(&self) -> bool {
        self.grafeo && self.qdrant
    }

    pub fn summary(&self) -> String {
        format!(
            "Grafeo: {}, Qdrant: {}, Honcho: {}, Embedding: {}, Redis: {}",
            if self.grafeo { "✓" } else { "✗" },
            if self.qdrant { "✓" } else { "✗" },
            if self.honcho { "✓" } else { "✗" },
            if self.embedding { "✓" } else { "✗" },
            if self.redis { "✓" } else { "✗" },
        )
    }
}

/// Check availability of all required services
pub async fn check_services() -> ServiceStatus {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    let (grafeo, qdrant, honcho, redis) = tokio::join!(
        check_grafeo(&client),
        check_qdrant(&client),
        check_honcho(&client),
        check_redis(),
    );

    let embedding = check_embedding_grpc().await;

    ServiceStatus {
        grafeo,
        qdrant,
        honcho,
        embedding,
        redis,
    }
}

async fn check_grafeo(client: &reqwest::Client) -> bool {
    let url = grafeo_url();
    client
        .get(format!("{}/health", url))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

async fn check_qdrant(client: &reqwest::Client) -> bool {
    let url = qdrant_url();
    client
        .get(format!("{}/", url))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

async fn check_honcho(client: &reqwest::Client) -> bool {
    let url = honcho_url();
    client
        .get(format!("{}/health", url))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

async fn check_redis() -> bool {
    // Simple TCP connect check
    tokio::net::TcpStream::connect("127.0.0.1:6379")
        .await
        .is_ok()
}

async fn check_embedding_grpc() -> bool {
    // Check gRPC embedding service on port 7777
    tokio::net::TcpStream::connect("127.0.0.1:7777")
        .await
        .is_ok()
}

// ═══════════════════════════════════════════════════════════════════════════════
// Service URLs
// ═══════════════════════════════════════════════════════════════════════════════

pub fn grafeo_url() -> String {
    std::env::var("GRAFEO_URL").unwrap_or_else(|_| "http://localhost:7474".to_string())
}

pub fn qdrant_url() -> String {
    std::env::var("QDRANT_URL").unwrap_or_else(|_| "http://localhost:6444".to_string())
}

pub fn honcho_url() -> String {
    std::env::var("HONCHO_URL").unwrap_or_else(|_| "http://localhost:8000".to_string())
}

/// Embedding service URL (gRPC)
#[allow(dead_code)]
pub fn embedding_url() -> String {
    std::env::var("EMBEDDING_URL").unwrap_or_else(|_| "http://localhost:7777".to_string())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test Configuration
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SotaTestConfig {
    pub use_retrieval_pipeline: bool,
    pub retrieval_stages: Vec<String>,
    pub stage_timeout_ms: u64,
    pub honcho_enabled: bool,
    pub grafeo_enabled: bool,
    pub qdrant_enabled: bool,
    pub session_id: Option<String>,
    pub namespace: String,
}

impl Default for SotaTestConfig {
    fn default() -> Self {
        Self {
            use_retrieval_pipeline: true,
            retrieval_stages: vec![
                "cache".into(),
                "fts".into(),
                "vector".into(),
                "cognitive".into(),
                "graph".into(),
            ],
            stage_timeout_ms: 500,
            honcho_enabled: false,
            grafeo_enabled: true,
            qdrant_enabled: true,
            session_id: None,
            namespace: "sota_test".into(),
        }
    }
}

impl SotaTestConfig {
    /// Full SOTA configuration with all backends
    pub fn full() -> Self {
        Self::default()
    }

    /// SQLite only (baseline)
    pub fn sqlite_only() -> Self {
        Self {
            use_retrieval_pipeline: false,
            retrieval_stages: vec!["cache".into(), "fts".into()],
            honcho_enabled: false,
            grafeo_enabled: false,
            qdrant_enabled: false,
            ..Default::default()
        }
    }

    /// Honcho + SQLite (enhanced) — opt-in cognitive layer
    pub fn honcho_sqlite() -> Self {
        Self {
            retrieval_stages: vec!["cache".into(), "fts".into(), "cognitive".into()],
            grafeo_enabled: false,
            qdrant_enabled: false,
            honcho_enabled: true,
            ..Default::default()
        }
    }

    /// Honcho only (for comparison) — opt-in
    pub fn honcho_only() -> Self {
        Self {
            retrieval_stages: vec!["cognitive".into()],
            grafeo_enabled: false,
            qdrant_enabled: false,
            honcho_enabled: true,
            ..Default::default()
        }
    }

    /// Degraded mode (Qdrant down)
    pub fn degraded() -> Self {
        Self {
            retrieval_stages: vec![
                "cache".into(),
                "fts".into(),
                "cognitive".into(),
                "graph".into(),
            ],
            qdrant_enabled: false,
            ..Default::default()
        }
    }

    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test Metrics
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestMetrics {
    pub latencies: Vec<Duration>,
    pub errors: Vec<String>,
    pub memory_samples: Vec<usize>,
}

impl TestMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_latency(&mut self, latency: Duration) {
        self.latencies.push(latency);
    }

    pub fn record_error(&mut self, error: impl Into<String>) {
        self.errors.push(error.into());
    }

    pub fn record_memory(&mut self, bytes: usize) {
        self.memory_samples.push(bytes);
    }

    pub fn p50_latency(&self) -> Option<Duration> {
        percentile(&self.latencies, 50)
    }

    pub fn p95_latency(&self) -> Option<Duration> {
        percentile(&self.latencies, 95)
    }

    pub fn p99_latency(&self) -> Option<Duration> {
        percentile(&self.latencies, 99)
    }

    pub fn error_rate(&self) -> f64 {
        if self.latencies.is_empty() {
            0.0
        } else {
            self.errors.len() as f64 / (self.latencies.len() + self.errors.len()) as f64
        }
    }

    pub fn avg_memory(&self) -> usize {
        if self.memory_samples.is_empty() {
            0
        } else {
            self.memory_samples.iter().sum::<usize>() / self.memory_samples.len()
        }
    }
}

fn percentile(values: &[Duration], p: usize) -> Option<Duration> {
    if values.is_empty() {
        return None;
    }
    let mut sorted: Vec<_> = values.iter().copied().collect();
    sorted.sort();
    let idx = (sorted.len() * p / 100).min(sorted.len() - 1);
    Some(sorted[idx])
}

// ═══════════════════════════════════════════════════════════════════════════════
// Retrieval Metrics (P@K, R@K, MRR)
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default)]
pub struct RetrievalMetrics {
    queries: Vec<QueryResult>,
}

#[derive(Debug, Clone)]
struct QueryResult {
    query: String,
    retrieved: Vec<String>,
    relevant: Vec<String>,
}

impl RetrievalMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_query(
        &mut self,
        query: impl Into<String>,
        retrieved: &[impl AsRef<str>],
        relevant: &[impl AsRef<str>],
    ) {
        self.queries.push(QueryResult {
            query: query.into(),
            retrieved: retrieved.iter().map(|s| s.as_ref().to_string()).collect(),
            relevant: relevant.iter().map(|s| s.as_ref().to_string()).collect(),
        });
    }

    /// Precision at K: fraction of retrieved docs that are relevant
    pub fn precision_at_k(&self, k: usize) -> f64 {
        if self.queries.is_empty() {
            return 0.0;
        }

        let sum: f64 = self
            .queries
            .iter()
            .map(|q| {
                let retrieved_k: Vec<_> = q.retrieved.iter().take(k).collect();
                let relevant_count = retrieved_k
                    .iter()
                    .filter(|r| q.relevant.contains(r))
                    .count();
                relevant_count as f64 / k.min(q.retrieved.len()).max(1) as f64
            })
            .sum();

        sum / self.queries.len() as f64
    }

    /// Recall at K: fraction of relevant docs that were retrieved
    pub fn recall_at_k(&self, k: usize) -> f64 {
        if self.queries.is_empty() {
            return 0.0;
        }

        let sum: f64 = self
            .queries
            .iter()
            .map(|q| {
                if q.relevant.is_empty() {
                    return 1.0; // No relevant docs = perfect recall
                }
                let retrieved_k: Vec<_> = q.retrieved.iter().take(k).collect();
                let relevant_count = retrieved_k
                    .iter()
                    .filter(|r| q.relevant.contains(r))
                    .count();
                relevant_count as f64 / q.relevant.len() as f64
            })
            .sum();

        sum / self.queries.len() as f64
    }

    /// Mean Reciprocal Rank: average of 1/rank of first relevant result
    pub fn mrr(&self) -> f64 {
        if self.queries.is_empty() {
            return 0.0;
        }

        let sum: f64 = self
            .queries
            .iter()
            .map(|q| {
                for (i, retrieved) in q.retrieved.iter().enumerate() {
                    if q.relevant.contains(retrieved) {
                        return 1.0 / (i + 1) as f64;
                    }
                }
                0.0 // No relevant doc found
            })
            .sum();

        sum / self.queries.len() as f64
    }

    /// Alias for precision_at_k
    pub fn p_at_k(&self, k: usize) -> f64 {
        self.precision_at_k(k)
    }

    /// Alias for recall_at_k
    pub fn r_at_k(&self, k: usize) -> f64 {
        self.recall_at_k(k)
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Benchmark Results
// ═══════════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkResult {
    pub scenario: String,
    pub timestamp: String,
    pub store_latency_p50_ms: f64,
    pub store_latency_p95_ms: f64,
    pub recall_cold_p50_ms: f64,
    pub recall_cold_p95_ms: f64,
    pub recall_warm_p50_ms: f64,
    pub recall_warm_p95_ms: f64,
    pub precision_at_10: f64,
    pub mrr: f64,
    pub error_rate: f64,
    pub avg_memory_mb: f64,
}

impl BenchmarkResult {
    pub fn from_metrics(
        scenario: impl Into<String>,
        store_metrics: &TestMetrics,
        recall_cold_metrics: &TestMetrics,
        recall_warm_metrics: &TestMetrics,
        retrieval_metrics: &RetrievalMetrics,
    ) -> Self {
        Self {
            scenario: scenario.into(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            store_latency_p50_ms: store_metrics
                .p50_latency()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            store_latency_p95_ms: store_metrics
                .p95_latency()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            recall_cold_p50_ms: recall_cold_metrics
                .p50_latency()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            recall_cold_p95_ms: recall_cold_metrics
                .p95_latency()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            recall_warm_p50_ms: recall_warm_metrics
                .p50_latency()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            recall_warm_p95_ms: recall_warm_metrics
                .p95_latency()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
            precision_at_10: retrieval_metrics.precision_at_k(10),
            mrr: retrieval_metrics.mrr(),
            error_rate: recall_cold_metrics.error_rate(),
            avg_memory_mb: recall_cold_metrics.avg_memory() as f64 / 1024.0 / 1024.0,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test Data Sources
// ═══════════════════════════════════════════════════════════════════════════════

/// Get paths to ZeroClaw documentation files
pub fn zeroclaw_docs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs")
}

/// Get paths to OCF documentation files
pub fn ocf_docs_path() -> PathBuf {
    PathBuf::from("D:\\prog\\ocf\\doc")
}

/// Load all markdown files from a directory
pub fn load_markdown_files(dir: &std::path::Path) -> Result<Vec<(PathBuf, String)>> {
    let mut files = Vec::new();

    if !dir.exists() {
        return Ok(files);
    }

    fn visit_dir(dir: &std::path::Path, files: &mut Vec<(PathBuf, String)>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_dir() {
                visit_dir(&path, files)?;
            } else if path.extension().map(|e| e == "md").unwrap_or(false) {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    files.push((path, content));
                }
            }
        }
        Ok(())
    }

    visit_dir(dir, &mut files)?;
    Ok(files)
}

// ═══════════════════════════════════════════════════════════════════════════════
// Grafeo Client Helper
// ═══════════════════════════════════════════════════════════════════════════════

pub struct GrafeoTestClient {
    client: reqwest::Client,
    base_url: String,
}

impl GrafeoTestClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: grafeo_url(),
        }
    }

    pub async fn query(&self, cypher: &str) -> Result<serde_json::Value> {
        let response = self
            .client
            .post(format!("{}/cypher", self.base_url))
            .json(&serde_json::json!({ "query": cypher }))
            .send()
            .await?;

        if !response.status().is_success() {
            anyhow::bail!("Grafeo query failed: {}", response.status());
        }

        Ok(response.json().await?)
    }

    pub async fn node_count(&self, namespace: &str) -> Result<usize> {
        let result = self
            .query(&format!(
                "MATCH (n) WHERE n.namespace = '{}' RETURN count(n) as count",
                namespace
            ))
            .await?;

        Ok(result["results"][0]["count"]
            .as_u64()
            .unwrap_or(0) as usize)
    }

    pub async fn edge_count(&self, namespace: &str) -> Result<usize> {
        let result = self
            .query(&format!(
                "MATCH (a)-[r]->(b) WHERE a.namespace = '{}' RETURN count(r) as count",
                namespace
            ))
            .await?;

        Ok(result["results"][0]["count"]
            .as_u64()
            .unwrap_or(0) as usize)
    }

    pub async fn clear_namespace(&self, namespace: &str) -> Result<()> {
        self.query(&format!(
            "MATCH (n) WHERE n.namespace = '{}' DETACH DELETE n",
            namespace
        ))
        .await?;
        Ok(())
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Qdrant Client Helper
// ═══════════════════════════════════════════════════════════════════════════════

pub struct QdrantTestClient {
    client: reqwest::Client,
    base_url: String,
}

impl QdrantTestClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: qdrant_url(),
        }
    }

    pub async fn collection_exists(&self, name: &str) -> Result<bool> {
        let response = self
            .client
            .get(format!("{}/collections/{}", self.base_url, name))
            .send()
            .await?;

        Ok(response.status().is_success())
    }

    pub async fn point_count(&self, collection: &str) -> Result<usize> {
        let response = self
            .client
            .get(format!("{}/collections/{}", self.base_url, collection))
            .send()
            .await?;

        if !response.status().is_success() {
            return Ok(0);
        }

        let data: serde_json::Value = response.json().await?;
        Ok(data["result"]["points_count"].as_u64().unwrap_or(0) as usize)
    }

    pub async fn delete_collection(&self, name: &str) -> Result<()> {
        self.client
            .delete(format!("{}/collections/{}", self.base_url, name))
            .send()
            .await?;
        Ok(())
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test Assertions
// ═══════════════════════════════════════════════════════════════════════════════

#[macro_export]
macro_rules! assert_services_available {
    ($status:expr) => {
        if !$status.all_available() {
            eprintln!("Services status: {}", $status.summary());
            panic!("Required services not available. Start Docker stack first.");
        }
    };
}

#[macro_export]
macro_rules! skip_if_services_unavailable {
    ($status:expr) => {
        if !$status.all_available() {
            eprintln!(
                "Skipping test: services not available. Status: {}",
                $status.summary()
            );
            return Ok(());
        }
    };
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tests for the harness itself
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retrieval_metrics_precision() {
        let mut metrics = RetrievalMetrics::new();

        // Query 1: 2 out of 3 retrieved are relevant
        metrics.add_query(
            "test query 1",
            &["doc1", "doc2", "doc3"],
            &["doc1", "doc3", "doc5"],
        );

        // P@3 = 2/3 = 0.666...
        let p3 = metrics.precision_at_k(3);
        assert!((p3 - 0.666).abs() < 0.01);
    }

    #[test]
    fn test_retrieval_metrics_mrr() {
        let mut metrics = RetrievalMetrics::new();

        // First relevant at position 2 (0-indexed: 1)
        metrics.add_query("q1", &["a", "b", "c"], &["b"]);

        // MRR = 1/2 = 0.5
        let mrr = metrics.mrr();
        assert!((mrr - 0.5).abs() < 0.01);
    }

    #[test]
    fn test_percentile() {
        let values = vec![
            Duration::from_millis(10),
            Duration::from_millis(20),
            Duration::from_millis(30),
            Duration::from_millis(40),
            Duration::from_millis(50),
        ];

        assert_eq!(percentile(&values, 50), Some(Duration::from_millis(30)));
    }

    #[test]
    fn test_sota_config_variants() {
        let full = SotaTestConfig::full();
        assert!(full.use_retrieval_pipeline);
        assert!(!full.honcho_enabled);
        assert!(full.grafeo_enabled);

        let baseline = SotaTestConfig::sqlite_only();
        assert!(!baseline.use_retrieval_pipeline);
        assert!(!baseline.honcho_enabled);

        let degraded = SotaTestConfig::degraded();
        assert!(!degraded.qdrant_enabled);
        assert!(!degraded.honcho_enabled);

        let honcho_enh = SotaTestConfig::honcho_sqlite();
        assert!(honcho_enh.honcho_enabled);
    }
}
