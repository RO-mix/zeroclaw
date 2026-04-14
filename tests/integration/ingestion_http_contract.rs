//! P4c: Path B (`project_knowledge` → Ingestion HTTP) contract tests against a mock server.
//!
//! Verifies `X-API-Key`, `X-Request-ID`, JSON body shape, and that the tool `namespace` is the
//! corpus/ingest namespace — independent of `memory.grafeo.namespace` (operational graph).

use serde_json::json;
use std::sync::OnceLock;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use zeroclaw::config::Config;
use zeroclaw::tools::project_query_tool::ProjectQueryTool;
use zeroclaw::tools::traits::Tool;

/// Serializes tests that mutate `INGEST_API_KEY` / `ZEROCLAW_FORCE_REQUEST_ID` (process-global).
static INGEST_HTTP_TEST_LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();

fn lock_ingest_env() -> std::sync::MutexGuard<'static, ()> {
    INGEST_HTTP_TEST_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .expect("ingest http contract mutex poisoned")
}

struct IngEnv {
    prev_api: Option<String>,
    prev_rid: Option<String>,
}

impl IngEnv {
    fn set(api_key: &str, request_id: &str) -> Self {
        let prev_api = std::env::var("INGEST_API_KEY").ok();
        let prev_rid = std::env::var("ZEROCLAW_FORCE_REQUEST_ID").ok();
        // SAFETY: process environment is serialized by `lock_ingest_env()` for these tests.
        unsafe {
            std::env::set_var("INGEST_API_KEY", api_key);
            std::env::set_var("ZEROCLAW_FORCE_REQUEST_ID", request_id);
        }
        Self { prev_api, prev_rid }
    }
}

impl Drop for IngEnv {
    fn drop(&mut self) {
        restore_env("INGEST_API_KEY", &self.prev_api);
        restore_env("ZEROCLAW_FORCE_REQUEST_ID", &self.prev_rid);
    }
}

fn restore_env(name: &str, prev: &Option<String>) {
    // SAFETY: same as `IngEnv::set` — tests hold `INGEST_HTTP_TEST_LOCK`.
    unsafe {
        match prev {
            Some(v) => std::env::set_var(name, v),
            None => std::env::remove_var(name),
        }
    }
}

#[tokio::test]
async fn project_knowledge_graph_rag_posts_expected_contract() {
    let _lock = lock_ingest_env();
    let _env = IngEnv::set("test-ingest-key", "fixed-req-id-123");

    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/query"))
        .and(header("x-api-key", "test-ingest-key"))
        .and(header("x-request-id", "fixed-req-id-123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "answer": "mocked",
            "passages": []
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut config = Config::default();
    config.memory.project.ingestion_http_url = server.uri();
    // Operational Grafeo namespace must not be confused with ingest/corpus namespace in the tool body.
    config.memory.grafeo.namespace = "agent_operational_only".to_string();

    let tool = ProjectQueryTool::new(std::sync::Arc::new(config));

    let args = json!({
        "action": "query_ingestion_graph_rag",
        "query": "What is the contract?",
        "namespace": "corpus_kg_rag",
        "top_k": 7,
        "max_agree_iterations": 2,
        "include_analysis": false,
        "include_pipeline_debug": true,
    });

    let result = tool.execute(args).await.expect("tool execute");
    assert!(result.success, "expected success: {:?}", result.error);
    assert!(result.output.contains("mocked"));

    let requests = server
        .received_requests()
        .await
        .expect("wiremock should record requests");
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("valid JSON body");

    assert_eq!(body["query"], "What is the contract?");
    assert_eq!(body["namespace"], "corpus_kg_rag");
    assert_eq!(body["top_k"], 7);
    assert_eq!(body["max_agree_iterations"], 2);
    assert_eq!(body["include_analysis"].as_bool(), Some(false));
    assert_eq!(body["include_pipeline_debug"].as_bool(), Some(true));
}

#[tokio::test]
async fn project_knowledge_chunks_posts_expected_contract() {
    let _lock = lock_ingest_env();
    let _env = IngEnv::set("chunks-key-9", "chunks-req-xyz");

    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1/chunks"))
        .and(header("x-api-key", "chunks-key-9"))
        .and(header("x-request-id", "chunks-req-xyz"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "chunks": [{"id": "c1", "text": "hello"}]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut config = Config::default();
    config.memory.project.ingestion_http_url = server.uri();
    config.memory.grafeo.namespace = "different_from_ingest_ns".to_string();

    let tool = ProjectQueryTool::new(std::sync::Arc::new(config));

    let args = json!({
        "action": "query_ingestion_chunks",
        "namespace": "ingest_namespace_alpha",
        "chunk_ids": ["chunk-a", "chunk-b"],
    });

    let result = tool.execute(args).await.expect("tool execute");
    assert!(result.success, "expected success: {:?}", result.error);

    let requests = server
        .received_requests()
        .await
        .expect("wiremock should record requests");
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value =
        serde_json::from_slice(&requests[0].body).expect("valid JSON body");

    assert_eq!(body["namespace"], "ingest_namespace_alpha");
    let ids = body["chunk_ids"].as_array().expect("chunk_ids array");
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], "chunk-a");
    assert_eq!(ids[1], "chunk-b");
}
