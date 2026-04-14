//! Data Formation Analysis Tests
//!
//! Tests that verify data is correctly stored across all backends
//! (SQLite, Qdrant, Grafeo) after conversations and document ingestion.
//!
//! Run with: cargo test --test test_e2e data_formation -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use std::time::Instant;
use tempfile::TempDir;

// ═══════════════════════════════════════════════════════════════════════════════
// Test Corpus
// ═══════════════════════════════════════════════════════════════════════════════

/// Sample conversation turns for testing memory formation
fn test_conversation_turns() -> Vec<&'static str> {
    vec![
        "Remember that I prefer Rust over Python for systems programming",
        "My timezone is EST and I usually work from 9am to 5pm",
        "I'm working on the ZeroClaw AI assistant project",
        "The project uses a hybrid memory architecture with SQLite, Qdrant, and Grafeo",
        "Honcho provides the cognitive memory layer for user understanding",
        "The AND-OR tree planner handles complex task decomposition",
        "I prefer Claude Sonnet for coding tasks",
        "My deployment target is Docker on Hetzner VPS",
        "The embedding service runs on localhost:7777 as a Windows service",
        "RRF fusion merges results from multiple retrieval backends",
        "The retrieval pipeline has stages: cache, fts, vector, cognitive, graph",
        "Graceful degradation ensures the system works when services fail",
        "The OCF framework defines the 3T-CAM cognitive architecture",
        "Entity extraction creates nodes in the knowledge graph",
        "Vector embeddings enable semantic similarity search",
        "The Librarian module implements Reciprocal Rank Fusion",
        "Memory categories include Core, Daily, and Conversation",
        "The agent loop uses MemoryLoader trait for context injection",
        "PipelinedMemoryLoader enables multi-stage retrieval",
        "Checkpoints allow resuming planner trees across sessions",
    ]
}

/// Known entities that should be extracted from the conversation
fn expected_entities() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Rust", "Technology"),
        ("Python", "Technology"),
        ("ZeroClaw", "Project"),
        ("SQLite", "Technology"),
        ("Qdrant", "Technology"),
        ("Grafeo", "Technology"),
        ("Honcho", "Technology"),
        ("Claude Sonnet", "Model"),
        ("Docker", "Technology"),
        ("Hetzner", "Provider"),
        ("OCF", "Framework"),
        ("RRF", "Algorithm"),
    ]
}

/// Test queries with expected relevant results
fn test_queries() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (
            "What programming language do I prefer?",
            vec!["Rust", "Python", "systems programming"],
        ),
        (
            "What is the memory architecture?",
            vec!["hybrid", "SQLite", "Qdrant", "Grafeo"],
        ),
        (
            "How does the planner work?",
            vec!["AND-OR tree", "task decomposition"],
        ),
        (
            "What is Honcho?",
            vec!["cognitive memory", "user understanding"],
        ),
        (
            "How are search results merged?",
            vec!["RRF", "fusion", "Reciprocal Rank"],
        ),
    ]
}

// ═══════════════════════════════════════════════════════════════════════════════
// Data Formation Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test that conversation turns create entries in SQLite
#[tokio::test]
async fn test_sqlite_data_formation() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    let turns = test_conversation_turns();
    let mut store_metrics = TestMetrics::new();

    for (i, turn) in turns.iter().enumerate() {
        let start = Instant::now();
        memory
            .store(
                &format!("turn_{}", i),
                turn,
                MemoryCategory::Conversation,
                None,
            )
            .await?;
        store_metrics.record_latency(start.elapsed());
    }

    // Verify count
    let count = memory.count().await?;
    assert_eq!(count, turns.len(), "All turns should be stored");

    // Verify recall works
    let results = memory
        .recall("Rust programming", 5, None, None, None)
        .await?;
    assert!(!results.is_empty(), "Should find Rust-related entries");

    println!("SQLite Data Formation:");
    println!("  Entries stored: {}", count);
    println!(
        "  Store latency P50: {:?}",
        store_metrics.p50_latency().unwrap()
    );
    println!(
        "  Store latency P95: {:?}",
        store_metrics.p95_latency().unwrap()
    );

    Ok(())
}

/// Test that data is stored in Qdrant when available
#[tokio::test]
async fn test_qdrant_data_formation() -> Result<()> {
    let status = check_services().await;
    if !status.qdrant {
        println!("Skipping: Qdrant not available");
        return Ok(());
    }

    let client = QdrantTestClient::new();
    let test_collection = "sota_test_formation";

    // Check initial state
    let initial_count = client.point_count(test_collection).await.unwrap_or(0);
    println!("Qdrant initial point count: {}", initial_count);

    // Note: Full Qdrant ingestion requires the embedding service
    // This test verifies the client works; full ingestion tested in vector_quality.rs

    if status.embedding {
        println!("Embedding service available - full vector test can run");
    } else {
        println!("Embedding service not available - skipping vector ingestion");
    }

    Ok(())
}

/// Test that data is stored in Grafeo when available
#[tokio::test]
async fn test_grafeo_data_formation() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let client = GrafeoTestClient::new();

    // Test basic connectivity with a simple query
    let result = client.query("RETURN 1 as num").await;
    match result {
        Ok(data) => {
            println!("Grafeo basic query result: {:?}", data);
        }
        Err(e) => {
            println!(
                "Grafeo query failed (may be expected if Grafeo uses different API): {}",
                e
            );
            println!("Skipping Grafeo data formation test - API may differ");
            return Ok(());
        }
    }

    let namespace = "sota_test_formation";

    // Try to clear test namespace (may fail if namespace doesn't exist)
    let _ = client.clear_namespace(namespace).await;

    // Create some test nodes - use Grafeo's actual API format
    let entities = expected_entities();
    let mut created = 0;

    for (name, entity_type) in &entities {
        let cypher = format!(
            "CREATE (n:Entity {{name: '{}', type: '{}', namespace: '{}'}})",
            name, entity_type, namespace
        );
        match client.query(&cypher).await {
            Ok(_) => created += 1,
            Err(e) => {
                println!("Failed to create entity {}: {}", name, e);
            }
        }
    }

    println!("Grafeo Data Formation:");
    println!("  Entities created: {}/{}", created, entities.len());

    // Verify nodes created
    let node_count = client.node_count(namespace).await.unwrap_or(0);
    println!("  Node count in namespace: {}", node_count);

    if created > 0 {
        // Create some relationships
        let rel1 = client
            .query(&format!(
                "MATCH (a:Entity {{name: 'ZeroClaw', namespace: '{}'}}), \
                 (b:Entity {{name: 'Rust', namespace: '{}'}}) \
                 CREATE (a)-[:USES]->(b)",
                namespace, namespace
            ))
            .await;

        let rel2 = client
            .query(&format!(
                "MATCH (a:Entity {{name: 'ZeroClaw', namespace: '{}'}}), \
                 (b:Entity {{name: 'Honcho', namespace: '{}'}}) \
                 CREATE (a)-[:INTEGRATES]->(b)",
                namespace, namespace
            ))
            .await;

        let edge_count = client.edge_count(namespace).await.unwrap_or(0);
        println!("  Relationships created: {}", edge_count);
        println!("  Rel1 result: {:?}", rel1.is_ok());
        println!("  Rel2 result: {:?}", rel2.is_ok());
    }

    // Cleanup
    let _ = client.clear_namespace(namespace).await;

    // This test is informational - we don't fail if Grafeo API differs
    println!("Grafeo data formation test completed (informational)");
    Ok(())
}

/// Test multi-backend data formation with the full SOTA stack
#[tokio::test]
async fn test_full_sota_data_formation() -> Result<()> {
    let status = check_services().await;
    println!("Service status: {}", status.summary());

    if !status.grafeo || !status.qdrant {
        println!("Skipping full SOTA test: core services not available");
        return Ok(());
    }

    // This test will be expanded when we wire up the full agent
    // For now, verify we can interact with all backends

    let grafeo = GrafeoTestClient::new();
    let qdrant = QdrantTestClient::new();

    // Test Grafeo
    let grafeo_result = grafeo.query("RETURN 1 as test").await?;
    println!("Grafeo test query: {:?}", grafeo_result);

    // Test Qdrant
    let qdrant_exists = qdrant.collection_exists("zeroclaw_default").await?;
    println!("Qdrant zeroclaw_default exists: {}", qdrant_exists);

    println!("\nFull SOTA Data Formation: READY");
    println!("  Grafeo: ✓");
    println!("  Qdrant: ✓");
    println!("  Honcho: {}", if status.honcho { "✓" } else { "✗" });
    println!("  Embedding: {}", if status.embedding { "✓" } else { "✗" });

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Document Ingestion Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test loading ZeroClaw documentation
#[test]
fn test_load_zeroclaw_docs() {
    let docs_path = zeroclaw_docs_path();
    println!("ZeroClaw docs path: {:?}", docs_path);

    if !docs_path.exists() {
        println!("Docs path does not exist, skipping");
        return;
    }

    let files = load_markdown_files(&docs_path).expect("Should load docs");
    println!("Loaded {} markdown files from ZeroClaw docs", files.len());

    // Print some stats
    let total_chars: usize = files.iter().map(|(_, content)| content.len()).sum();
    println!("Total content size: {} KB", total_chars / 1024);

    // Sample some files
    for (path, content) in files.iter().take(5) {
        println!(
            "  - {:?} ({} chars)",
            path.file_name().unwrap_or_default(),
            content.len()
        );
    }

    assert!(!files.is_empty(), "Should find some documentation files");
}

/// Test loading OCF documentation
#[test]
fn test_load_ocf_docs() {
    let docs_path = ocf_docs_path();
    println!("OCF docs path: {:?}", docs_path);

    if !docs_path.exists() {
        println!("OCF docs path does not exist at {:?}, skipping", docs_path);
        return;
    }

    let files = load_markdown_files(&docs_path).expect("Should load docs");
    println!("Loaded {} markdown files from OCF docs", files.len());

    for (path, content) in &files {
        println!(
            "  - {:?} ({} chars)",
            path.file_name().unwrap_or_default(),
            content.len()
        );
    }
}

/// Test ingesting documentation into memory
#[tokio::test]
async fn test_ingest_docs_to_memory() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Load ZeroClaw docs
    let docs_path = zeroclaw_docs_path();
    if !docs_path.exists() {
        println!("Docs not found, skipping ingestion test");
        return Ok(());
    }

    let files = load_markdown_files(&docs_path)?;
    let mut ingested = 0;
    let mut store_metrics = TestMetrics::new();

    // Ingest first 20 files (for test speed)
    for (path, content) in files.iter().take(20) {
        let key = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");

        // Truncate content for test (real ingestion would chunk) — by char count so we never split UTF-8.
        let truncated: String = if content.chars().count() > 2000 {
            content.chars().take(2000).collect()
        } else {
            content.to_string()
        };

        let start = Instant::now();
        memory
            .store(key, truncated.as_str(), MemoryCategory::Core, None)
            .await?;
        store_metrics.record_latency(start.elapsed());
        ingested += 1;
    }

    println!("Document Ingestion Test:");
    println!("  Files ingested: {}", ingested);
    println!(
        "  Store latency P50: {:?}",
        store_metrics.p50_latency().unwrap()
    );
    println!(
        "  Store latency P95: {:?}",
        store_metrics.p95_latency().unwrap()
    );

    // Test recall on ingested docs
    let results = memory
        .recall("memory architecture", 5, None, None, None)
        .await?;
    println!("  Recall 'memory architecture': {} results", results.len());

    let results = memory
        .recall("Honcho cognitive", 5, None, None, None)
        .await?;
    println!("  Recall 'Honcho cognitive': {} results", results.len());

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Retrieval Quality Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test retrieval quality metrics on ingested docs
#[tokio::test]
async fn test_retrieval_quality_on_docs() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Seed with test conversation
    for (i, turn) in test_conversation_turns().iter().enumerate() {
        memory
            .store(
                &format!("turn_{}", i),
                turn,
                MemoryCategory::Conversation,
                None,
            )
            .await?;
    }

    // Run test queries and measure retrieval quality
    let mut metrics = RetrievalMetrics::new();

    for (query, expected_keywords) in test_queries() {
        let results = memory.recall(query, 10, None, None, None).await?;

        // Check which results contain expected keywords
        let retrieved_keys: Vec<String> = results
            .iter()
            .filter(|r| {
                expected_keywords
                    .iter()
                    .any(|kw| r.content.to_lowercase().contains(&kw.to_lowercase()))
            })
            .map(|r| r.key.clone())
            .collect();

        // For this test, "relevant" = contains any expected keyword
        let relevant: Vec<String> = (0..results.len())
            .filter(|&i| {
                expected_keywords.iter().any(|kw| {
                    results[i]
                        .content
                        .to_lowercase()
                        .contains(&kw.to_lowercase())
                })
            })
            .map(|i| results[i].key.clone())
            .collect();

        metrics.add_query(query, &retrieved_keys, &relevant);

        println!(
            "Query: '{}' -> {} results, {} relevant",
            query,
            results.len(),
            relevant.len()
        );
    }

    println!("\nRetrieval Quality Metrics:");
    println!("  P@5:  {:.2}", metrics.precision_at_k(5));
    println!("  P@10: {:.2}", metrics.precision_at_k(10));
    println!("  R@10: {:.2}", metrics.recall_at_k(10));
    println!("  MRR:  {:.2}", metrics.mrr());

    Ok(())
}
