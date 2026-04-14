//! E2E test runner for SOTA Memory
//!
//! Run with: cargo test --test test_e2e -- --nocapture
//!
//! Gateway + Grafeo (opt-in, нужен стенд):  
//! `cargo test --test test_e2e gateway_grafeo_dialogue -- --nocapture`

mod e2e;

use e2e::*;

// ═══════════════════════════════════════════════════════════════════════════════
// Service Availability Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_check_services() {
    let status = check_services().await;
    println!("Service status: {}", status.summary());

    // This test always passes - it's informational
    // Individual tests will skip if services unavailable
}

// ═══════════════════════════════════════════════════════════════════════════════
// Harness Self-Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_config_variants() {
    let full = SotaTestConfig::full();
    assert!(full.use_retrieval_pipeline);
    assert_eq!(full.retrieval_stages.len(), 5);

    let baseline = SotaTestConfig::sqlite_only();
    assert!(!baseline.use_retrieval_pipeline);
    assert!(!baseline.honcho_enabled);
}

#[test]
fn test_metrics_collection() {
    let mut metrics = TestMetrics::new();
    metrics.record_latency(std::time::Duration::from_millis(10));
    metrics.record_latency(std::time::Duration::from_millis(20));
    metrics.record_latency(std::time::Duration::from_millis(30));

    assert!(metrics.p50_latency().is_some());
    assert_eq!(metrics.error_rate(), 0.0);
}

#[test]
fn test_retrieval_metrics() {
    let mut rm = RetrievalMetrics::new();
    rm.add_query("test", &["a", "b", "c"], &["a", "c"]);

    let p3 = rm.precision_at_k(3);
    assert!(p3 > 0.6); // 2/3 relevant

    let mrr = rm.mrr();
    assert!((mrr - 1.0).abs() < 0.01); // First result is relevant
}

#[test]
fn test_load_docs_path() {
    let zc_path = zeroclaw_docs_path();
    assert!(zc_path.exists(), "ZeroClaw docs path should exist");

    // OCF path may not exist on all systems
    let ocf_path = ocf_docs_path();
    println!(
        "OCF docs path: {:?} (exists: {})",
        ocf_path,
        ocf_path.exists()
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// Integration Tests (require services)
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_grafeo_client() -> anyhow::Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let client = GrafeoTestClient::new();

    // Test basic query
    let result = client.query("RETURN 1 as num").await?;
    println!("Grafeo query result: {:?}", result);

    Ok(())
}

#[tokio::test]
async fn test_qdrant_client() -> anyhow::Result<()> {
    let status = check_services().await;
    if !status.qdrant {
        println!("Skipping: Qdrant not available");
        return Ok(());
    }

    let client = QdrantTestClient::new();

    // Test collection check (may or may not exist)
    let exists = client.collection_exists("zeroclaw_default").await?;
    println!("zeroclaw_default collection exists: {}", exists);

    Ok(())
}
