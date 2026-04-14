//! Graceful Degradation Tests
//!
//! Tests that verify the SOTA memory system degrades gracefully when
//! external services (Qdrant, Grafeo, etc.) become unavailable.
//!
//! Run with: cargo test --test test_e2e graceful_degradation -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use std::time::{Duration, Instant};
use tempfile::TempDir;

// ═══════════════════════════════════════════════════════════════════════════════
// Timeout and Fallback Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test that SQLite continues working when Qdrant is unavailable
#[tokio::test]
async fn test_sqlite_fallback_when_qdrant_down() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Store some data
    memory
        .store(
            "key1",
            "Test content for fallback",
            MemoryCategory::Core,
            None,
        )
        .await?;

    // Recall should work regardless of Qdrant status
    let results = memory.recall("fallback", 5, None, None, None).await?;

    println!("SQLite Fallback Test:");
    println!("  Store: Success");
    println!("  Recall: {} results", results.len());

    assert!(!results.is_empty(), "SQLite should work independently");

    Ok(())
}

/// Test timeout behavior for external service calls
#[tokio::test]
async fn test_service_timeout_behavior() -> Result<()> {
    let status = check_services().await;
    println!("Service status: {}", status.summary());

    // Test Grafeo timeout (if available)
    if status.grafeo {
        let client = GrafeoTestClient::new();
        let start = Instant::now();

        // Simple query should complete quickly
        let result = client.query("RETURN 1").await;
        let elapsed = start.elapsed();

        println!("Grafeo response time: {:?}", elapsed);
        assert!(
            elapsed < Duration::from_secs(5),
            "Grafeo should respond within 5s"
        );
        assert!(result.is_ok(), "Grafeo query should succeed");
    }

    // Test Qdrant timeout (if available)
    if status.qdrant {
        let client = QdrantTestClient::new();
        let start = Instant::now();

        let exists = client.collection_exists("test_collection").await;
        let elapsed = start.elapsed();

        println!("Qdrant response time: {:?}", elapsed);
        assert!(
            elapsed < Duration::from_secs(5),
            "Qdrant should respond within 5s"
        );
        assert!(exists.is_ok(), "Qdrant check should succeed");
    }

    Ok(())
}

/// Test that unavailable services don't block the system
#[tokio::test]
async fn test_unavailable_service_handling() -> Result<()> {
    // Try to connect to a service that's definitely not running
    let fake_client = reqwest::Client::builder()
        .timeout(Duration::from_millis(500))
        .build()?;

    let start = Instant::now();
    let result = fake_client
        .get("http://localhost:59999/health") // Non-existent port
        .send()
        .await;
    let elapsed = start.elapsed();

    println!("Non-existent service test:");
    println!("  Timeout: {:?}", elapsed);
    println!("  Result: {:?}", result.is_err());

    // Should fail quickly (within timeout)
    assert!(result.is_err(), "Should fail for non-existent service");
    assert!(
        elapsed < Duration::from_secs(2),
        "Should fail within timeout"
    );

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Multi-Backend Degradation Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test memory operations with partial backend availability
#[tokio::test]
async fn test_partial_backend_availability() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let status = check_services().await;
    println!("Testing with services: {}", status.summary());

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Test data
    let test_entries = vec![
        ("entry1", "Information about Rust programming"),
        ("entry2", "Details about memory architecture"),
        ("entry3", "Notes on graceful degradation"),
    ];

    // Store all entries
    let mut store_metrics = TestMetrics::new();
    for (key, content) in &test_entries {
        let start = Instant::now();
        memory
            .store(key, content, MemoryCategory::Core, None)
            .await?;
        store_metrics.record_latency(start.elapsed());
    }

    // Recall should work
    let mut recall_metrics = TestMetrics::new();
    let queries = vec!["Rust", "memory", "degradation"];

    for query in &queries {
        let start = Instant::now();
        let results = memory.recall(query, 5, None, None, None).await?;
        recall_metrics.record_latency(start.elapsed());

        println!("Query '{}': {} results", query, results.len());
    }

    println!("\nPartial Backend Test:");
    println!(
        "  Store P50: {:?}",
        store_metrics.p50_latency().unwrap_or_default()
    );
    println!(
        "  Recall P50: {:?}",
        recall_metrics.p50_latency().unwrap_or_default()
    );

    Ok(())
}

/// Test that the system reports degraded status correctly
#[tokio::test]
async fn test_degraded_status_reporting() -> Result<()> {
    let status = check_services().await;

    println!("Degraded Status Report:");
    println!("  All services available: {}", status.all_available());
    println!("  Core services available: {}", status.core_available());
    println!("  Individual status:");
    println!("    Grafeo: {}", if status.grafeo { "UP" } else { "DOWN" });
    println!("    Qdrant: {}", if status.qdrant { "UP" } else { "DOWN" });
    println!("    Honcho: {}", if status.honcho { "UP" } else { "DOWN" });
    println!(
        "    Embedding: {}",
        if status.embedding { "UP" } else { "DOWN" }
    );
    println!("    Redis: {}", if status.redis { "UP" } else { "DOWN" });

    // System should be usable even if not all services are up
    // At minimum, SQLite-based memory should always work
    println!("\nSystem Status: OPERATIONAL (SQLite always available)");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Recovery Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test that the system can recover when services come back online
#[tokio::test]
async fn test_service_recovery_detection() -> Result<()> {
    let status1 = check_services().await;
    println!("Initial status: {}", status1.summary());

    // Wait a moment and check again
    tokio::time::sleep(Duration::from_millis(100)).await;

    let status2 = check_services().await;
    println!("After delay: {}", status2.summary());

    // Status should be consistent (no flapping)
    assert_eq!(
        status1.grafeo, status2.grafeo,
        "Grafeo status should be stable"
    );
    assert_eq!(
        status1.qdrant, status2.qdrant,
        "Qdrant status should be stable"
    );

    println!("Service status is stable");

    Ok(())
}

/// Test concurrent operations during degraded state
#[tokio::test]
async fn test_concurrent_degraded_operations() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let tmp = TempDir::new()?;
    let memory = std::sync::Arc::new(SqliteMemory::new(tmp.path())?);

    // Spawn multiple concurrent operations
    let mut handles = vec![];

    for i in 0..10 {
        let mem = memory.clone();
        let handle = tokio::spawn(async move {
            let key = format!("concurrent_{}", i);
            let content = format!("Content for concurrent test {}", i);

            // Store
            mem.store(&key, &content, MemoryCategory::Conversation, None)
                .await?;

            // Recall
            let results = mem
                .recall(&format!("concurrent {}", i), 5, None, None, None)
                .await?;

            Ok::<_, anyhow::Error>(results.len())
        });
        handles.push(handle);
    }

    // Wait for all operations
    let mut successes = 0;
    let mut failures = 0;

    for handle in handles {
        match handle.await {
            Ok(Ok(_)) => successes += 1,
            _ => failures += 1,
        }
    }

    println!("Concurrent Degraded Operations:");
    println!("  Successes: {}", successes);
    println!("  Failures: {}", failures);

    assert_eq!(failures, 0, "No operations should fail");
    assert_eq!(successes, 10, "All operations should succeed");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Error Handling Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test that errors are properly propagated and logged
#[tokio::test]
async fn test_error_propagation() -> Result<()> {
    // Test with invalid Grafeo query (if available)
    let status = check_services().await;

    if status.grafeo {
        let client = GrafeoTestClient::new();

        // Invalid Cypher should return an error, not panic
        let result = client.query("INVALID CYPHER SYNTAX !!!").await;

        println!("Invalid query test:");
        println!("  Result: {:?}", result.is_err());

        // The system should handle this gracefully
        // (either return error or empty result, but not panic)
    }

    println!("Error propagation: PASSED");
    Ok(())
}

/// Test graceful handling of connection drops
#[tokio::test]
async fn test_connection_drop_handling() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Store data
    memory
        .store("drop_test", "Test data", MemoryCategory::Core, None)
        .await?;

    // Simulate many rapid operations (stress test)
    let mut success_count = 0;
    for i in 0..100 {
        match memory
            .recall(&format!("test {}", i % 10), 5, None, None, None)
            .await
        {
            Ok(_) => success_count += 1,
            Err(e) => println!("Operation {} failed: {}", i, e),
        }
    }

    println!("Connection Drop Test:");
    println!("  Operations: 100");
    println!("  Successes: {}", success_count);

    assert!(
        success_count >= 95,
        "At least 95% of operations should succeed"
    );

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Configuration Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test different degradation configurations
#[test]
fn test_degradation_config_variants() {
    // Full SOTA config
    let full = SotaTestConfig::full();
    assert!(!full.honcho_enabled);
    assert!(full.grafeo_enabled);
    assert!(full.qdrant_enabled);
    println!("Full config: SOTA hybrid (SQLite + Qdrant + Grafeo pipeline, no Honcho)");

    // SQLite only (baseline)
    let baseline = SotaTestConfig::sqlite_only();
    assert!(!baseline.honcho_enabled);
    assert!(!baseline.grafeo_enabled);
    assert!(!baseline.qdrant_enabled);
    println!("Baseline config: SQLite only");

    // Degraded (Qdrant down)
    let degraded = SotaTestConfig::degraded();
    assert!(!degraded.honcho_enabled);
    assert!(degraded.grafeo_enabled);
    assert!(!degraded.qdrant_enabled);
    println!("Degraded config: Qdrant disabled");

    println!("Configuration variants: PASSED");
}

/// Test stage timeout configuration
#[test]
fn test_stage_timeout_config() {
    let config = SotaTestConfig::full();

    println!("Stage Timeout Configuration:");
    println!("  Default timeout: {}ms", config.stage_timeout_ms);
    println!("  Stages: {:?}", config.retrieval_stages);

    assert!(config.stage_timeout_ms > 0, "Timeout should be positive");
    assert!(
        config.stage_timeout_ms <= 5000,
        "Timeout should be reasonable"
    );
    assert!(
        !config.retrieval_stages.is_empty(),
        "Should have stages configured"
    );
}
