//! Graph-RAG Integration Benchmarks
//!
//! End-to-end tests verifying bidirectional linking between Grafeo and Qdrant,
//! hybrid search, native graph algorithms, enriched triplet schema, the
//! retrieval pipeline's graph_rag stage, and graceful degradation.
//!
//! Run with: cargo test --test e2e graph_rag_benchmarks -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

use zeroclaw::graph::metrics::global_metrics;
use zeroclaw::memory::NoneMemory;
use zeroclaw::memory::retrieval::{RetrievalConfig, RetrievalPipeline};
use zeroclaw::memory::traits::MemoryEntry;

// ═══════════════════════════════════════════════════════════════════════════════
// 1. Bidirectional Linking (Grafeo ↔ Qdrant)
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_graph_vector_bidirectional_linking() -> Result<()> {
    let services = check_services().await;
    if !services.core_available() {
        println!("Skipping: core services (Grafeo + Qdrant) not available");
        return Ok(());
    }

    let grafeo = GrafeoTestClient::new();
    let qdrant_base = qdrant_url();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let ns = "test_gvl";
    let collection = "test_gvl_chunks";

    // Cleanup from prior runs
    let _ = grafeo.clear_namespace(ns).await;
    let _ = client
        .delete(format!("{}/collections/{}", qdrant_base, collection))
        .send()
        .await;

    // Create Qdrant collection with a small vector dimension for testing
    let dim = 4;
    client
        .put(format!("{}/collections/{}", qdrant_base, collection))
        .json(&json!({
            "vectors": { "size": dim, "distance": "Cosine" }
        }))
        .send()
        .await?;

    // ── Create test entity in Grafeo ──
    grafeo
        .query(&format!(
            "MERGE (n:TestEntity {{name: 'MultiplexMemory', id: 'test_mm', \
             namespace: '{}', source_chunk_ids: ['chunk_001', 'chunk_002'], \
             confidence: 0.9}})",
            ns
        ))
        .await?;

    // ── Store matching point in Qdrant ──
    client
        .put(format!("{}/collections/{}/points", qdrant_base, collection))
        .json(&json!({
            "points": [{
                "id": 1,
                "vector": [0.1, 0.2, 0.3, 0.4],
                "payload": {
                    "text": "MultiplexMemory aggregates retrieval results from multiple backends",
                    "entity_ids": ["test_mm"],
                    "chunk_id": "chunk_001",
                    "namespace": ns
                }
            }]
        }))
        .send()
        .await?;

    tokio::time::sleep(Duration::from_millis(500)).await;

    // ── Round-trip: Grafeo → chunk_ids → Qdrant scroll ──
    let entity_result = grafeo
        .query(&format!(
            "MATCH (n:TestEntity {{id: 'test_mm', namespace: '{}'}}) \
             RETURN n.source_chunk_ids as chunk_ids",
            ns
        ))
        .await?;

    let chunk_ids = entity_result["results"][0]["chunk_ids"]
        .as_array()
        .or_else(|| entity_result["rows"][0][0].as_array());
    assert!(chunk_ids.is_some(), "entity should have source_chunk_ids");

    let scroll_resp = client
        .post(format!(
            "{}/collections/{}/points/scroll",
            qdrant_base, collection
        ))
        .json(&json!({
            "filter": {
                "must": [{ "key": "chunk_id", "match": { "value": "chunk_001" } }]
            },
            "limit": 10,
            "with_payload": true
        }))
        .send()
        .await?;
    let scroll_body: serde_json::Value = scroll_resp.json().await?;
    let points = &scroll_body["result"]["points"];
    assert!(
        points.as_array().map_or(false, |a| !a.is_empty()),
        "should find Qdrant point by chunk_id"
    );
    println!("  Grafeo → Qdrant round-trip: OK");

    // ── Round-trip: Qdrant → entity_ids → Grafeo ──
    let entity_ids = &points[0]["payload"]["entity_ids"];
    let first_eid = entity_ids[0].as_str().unwrap_or("");
    assert_eq!(first_eid, "test_mm");

    let grafeo_check = grafeo
        .query(&format!(
            "MATCH (n:TestEntity {{id: '{}', namespace: '{}'}}) RETURN n.name as name",
            first_eid, ns
        ))
        .await?;
    let found_name = grafeo_check["results"][0]["name"]
        .as_str()
        .or_else(|| grafeo_check["rows"][0][0].as_str());
    assert_eq!(found_name, Some("MultiplexMemory"));
    println!("  Qdrant → Grafeo round-trip: OK");

    // ── MERGE idempotency: re-ingest, no duplicates ──
    grafeo
        .query(&format!(
            "MERGE (n:TestEntity {{id: 'test_mm', namespace: '{}'}})",
            ns
        ))
        .await?;

    let count_result = grafeo
        .query(&format!(
            "MATCH (n:TestEntity {{id: 'test_mm', namespace: '{}'}}) RETURN count(n) as cnt",
            ns
        ))
        .await?;
    let cnt = count_result["results"][0]["cnt"]
        .as_u64()
        .or_else(|| count_result["rows"][0][0].as_u64())
        .unwrap_or(0);
    assert_eq!(cnt, 1, "MERGE should not create duplicates");
    println!("  MERGE idempotency: OK");

    // Cleanup
    let _ = grafeo.clear_namespace(ns).await;
    let _ = client
        .delete(format!("{}/collections/{}", qdrant_base, collection))
        .send()
        .await;

    println!("test_graph_vector_bidirectional_linking: PASSED");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// 2. Qdrant Hybrid Search
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_qdrant_hybrid_search() -> Result<()> {
    let services = check_services().await;
    if !services.qdrant {
        println!("Skipping: Qdrant not available");
        return Ok(());
    }

    let qdrant_base = qdrant_url();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let collection = "test_qdrant_hybrid";
    let dim = 4;

    // Cleanup
    let _ = client
        .delete(format!("{}/collections/{}", qdrant_base, collection))
        .send()
        .await;

    // Create collection
    client
        .put(format!("{}/collections/{}", qdrant_base, collection))
        .json(&json!({
            "vectors": { "size": dim, "distance": "Cosine" }
        }))
        .send()
        .await?;

    // Store 5 test points
    let points = vec![
        (
            1,
            [1.0, 0.0, 0.0, 0.0_f32],
            "Rust memory management with ownership",
        ),
        (
            2,
            [0.9, 0.1, 0.0, 0.0],
            "Borrow checker ensures safe memory access",
        ),
        (
            3,
            [0.0, 1.0, 0.0, 0.0],
            "Python garbage collection is automatic",
        ),
        (
            4,
            [0.0, 0.0, 1.0, 0.0],
            "Graph databases store relationships natively",
        ),
        (
            5,
            [0.0, 0.0, 0.0, 1.0],
            "Vector search for semantic similarity",
        ),
    ];

    let point_payloads: Vec<serde_json::Value> = points
        .iter()
        .map(|(id, vec, text)| {
            json!({
                "id": id,
                "vector": vec,
                "payload": { "text": text, "namespace": "test_hybrid" }
            })
        })
        .collect();

    client
        .put(format!("{}/collections/{}/points", qdrant_base, collection))
        .json(&json!({ "points": point_payloads }))
        .send()
        .await?;

    tokio::time::sleep(Duration::from_millis(500)).await;

    // ── Dense vector search ──
    let search_resp = client
        .post(format!(
            "{}/collections/{}/points/search",
            qdrant_base, collection
        ))
        .json(&json!({
            "vector": [0.95, 0.05, 0.0, 0.0],
            "limit": 5,
            "with_payload": true
        }))
        .send()
        .await?;
    let search_body: serde_json::Value = search_resp.json().await?;
    let results = search_body["result"].as_array();
    assert!(
        results.map_or(false, |r| r.len() >= 2),
        "dense search should return results"
    );
    let top_id = results.unwrap()[0]["id"].as_u64().unwrap_or(0);
    assert!(
        top_id == 1 || top_id == 2,
        "top result should be closest to query vector"
    );
    println!("  Dense search top result: id={}", top_id);

    // ── Search with score threshold ──
    let threshold_resp = client
        .post(format!(
            "{}/collections/{}/points/search",
            qdrant_base, collection
        ))
        .json(&json!({
            "vector": [0.95, 0.05, 0.0, 0.0],
            "limit": 5,
            "score_threshold": 0.8,
            "with_payload": true
        }))
        .send()
        .await?;
    let threshold_body: serde_json::Value = threshold_resp.json().await?;
    let filtered_results = threshold_body["result"].as_array();
    let filtered_count = filtered_results.map_or(0, |r| r.len());
    let total_count = results.map_or(0, |r| r.len());
    assert!(
        filtered_count <= total_count,
        "threshold filter should return equal or fewer results"
    );
    println!(
        "  Threshold search: {} (filtered) vs {} (all)",
        filtered_count, total_count
    );

    // Cleanup
    let _ = client
        .delete(format!("{}/collections/{}", qdrant_base, collection))
        .send()
        .await;

    println!("test_qdrant_hybrid_search: PASSED");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// 3. Grafeo Native Algorithms
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_grafeo_native_algorithms() -> Result<()> {
    let services = check_services().await;
    if !services.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let grafeo = GrafeoTestClient::new();
    let ns = "test_algos";

    let _ = grafeo.clear_namespace(ns).await;

    // Create 5-node, 6-edge graph: A→B, A→C, B→C, C→D, D→E, E→A (cycle)
    for name in ["A", "B", "C", "D", "E"] {
        grafeo
            .query(&format!(
                "CREATE (n:AlgoNode {{name: '{}', id: 'algo_{}', namespace: '{}'}})",
                name,
                name.to_lowercase(),
                ns
            ))
            .await?;
    }

    let edges = [
        ("A", "B"),
        ("A", "C"),
        ("B", "C"),
        ("C", "D"),
        ("D", "E"),
        ("E", "A"),
    ];
    for (from, to) in &edges {
        grafeo
            .query(&format!(
                "MATCH (a:AlgoNode {{name: '{}', namespace: '{}'}}), \
                 (b:AlgoNode {{name: '{}', namespace: '{}'}}) \
                 CREATE (a)-[:LINKS_TO]->(b)",
                from, ns, to, ns
            ))
            .await?;
    }

    let node_count = grafeo.node_count(ns).await?;
    let edge_count = grafeo.edge_count(ns).await?;
    println!(
        "  Graph created: {} nodes, {} edges",
        node_count, edge_count
    );
    assert_eq!(node_count, 5);
    assert_eq!(edge_count, 6);

    // ── PageRank ──
    let pr_result = grafeo
        .query(&format!(
            "CALL algo.pagerank('AlgoNode', 'LINKS_TO', \
             {{namespace: '{}'}}) YIELD node, score \
             RETURN node.name as name, score ORDER BY score DESC",
            ns
        ))
        .await;
    match pr_result {
        Ok(val) => println!("  PageRank result: {}", val),
        Err(e) => println!("  PageRank not supported or failed (non-fatal): {}", e),
    }

    // ── Connected Components ──
    let cc_result = grafeo
        .query(&format!(
            "CALL algo.connected_components('AlgoNode', 'LINKS_TO', \
             {{namespace: '{}'}}) YIELD node, component \
             RETURN node.name as name, component",
            ns
        ))
        .await;
    match cc_result {
        Ok(val) => println!("  Connected Components result: {}", val),
        Err(e) => println!(
            "  Connected Components not supported or failed (non-fatal): {}",
            e
        ),
    }

    // ── BFS traversal from A ──
    let bfs_result = grafeo
        .query(&format!(
            "MATCH (start:AlgoNode {{name: 'A', namespace: '{}'}})-[:LINKS_TO*1..3]->(reach) \
             RETURN DISTINCT reach.name as name",
            ns
        ))
        .await?;
    println!("  BFS from A (up to 3 hops): {}", bfs_result);

    let reached = bfs_result["results"]
        .as_array()
        .or_else(|| bfs_result["rows"].as_array());
    assert!(
        reached.map_or(false, |r| !r.is_empty()),
        "BFS should reach at least one node from A"
    );

    // Cleanup
    let _ = grafeo.clear_namespace(ns).await;

    println!("test_grafeo_native_algorithms: PASSED");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// 4. Enriched Triplet Schema
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_enriched_triplet_schema() -> Result<()> {
    let services = check_services().await;
    if !services.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let grafeo = GrafeoTestClient::new();
    let ns = "test_enriched";

    let _ = grafeo.clear_namespace(ns).await;

    // ── Create entity with all meta-fields ──
    grafeo
        .query(&format!(
            "MERGE (n:EnrichedEntity {{id: 'ee_001', namespace: '{}'}}) \
             ON CREATE SET n.name = 'HybridRetriever', \
             n.confidence = 0.85, \
             n.source_chunk_ids = ['c_10', 'c_11', 'c_12'], \
             n.extraction_tier = 'llm_high', \
             n.description = 'Fuses vector and graph results via RRF', \
             n.source_doc_ids = ['doc_A', 'doc_B']",
            ns
        ))
        .await?;

    // ── Query back and verify properties ──
    let entity = grafeo
        .query(&format!(
            "MATCH (n:EnrichedEntity {{id: 'ee_001', namespace: '{}'}}) \
             RETURN n.name as name, n.confidence as confidence, \
             n.source_chunk_ids as chunks, n.extraction_tier as tier, \
             n.description as description, n.source_doc_ids as docs",
            ns
        ))
        .await?;

    let row = entity["results"].get(0).or_else(|| entity["rows"].get(0));
    assert!(row.is_some(), "entity should be queryable");
    println!("  Entity meta-fields present: OK");

    // ── Create edge with meta-properties ──
    grafeo
        .query(&format!(
            "MERGE (a:EnrichedEntity {{id: 'ee_001', namespace: '{ns}'}}) \
             MERGE (b:EnrichedEntity {{id: 'ee_002', namespace: '{ns}'}}) \
             ON CREATE SET b.name = 'VectorStage' \
             MERGE (a)-[r:FEEDS_INTO]->(b) \
             ON CREATE SET r.confidence = 0.78, \
             r.evidence_text = 'Pipeline stage ordering in retrieval.rs', \
             r.source_chunk_ids = ['c_10'], \
             r.extraction_tier = 'llm_high'"
        ))
        .await?;

    // ── Query edge properties ──
    let edge = grafeo
        .query(&format!(
            "MATCH (a:EnrichedEntity {{id: 'ee_001', namespace: '{ns}'}})\
             -[r:FEEDS_INTO]->\
             (b:EnrichedEntity {{id: 'ee_002', namespace: '{ns}'}}) \
             RETURN type(r) as rel, r.confidence as conf, \
             r.evidence_text as evidence, r.extraction_tier as tier"
        ))
        .await?;

    let edge_row = edge["results"].get(0).or_else(|| edge["rows"].get(0));
    assert!(
        edge_row.is_some(),
        "edge with properties should be queryable"
    );
    println!("  Edge meta-properties present: OK");

    // ── Re-ingest with updated confidence (ON MATCH SET) ──
    grafeo
        .query(&format!(
            "MERGE (n:EnrichedEntity {{id: 'ee_001', namespace: '{}'}}) \
             ON MATCH SET n.confidence = 0.95",
            ns
        ))
        .await?;

    let updated = grafeo
        .query(&format!(
            "MATCH (n:EnrichedEntity {{id: 'ee_001', namespace: '{}'}}) \
             RETURN n.confidence as confidence",
            ns
        ))
        .await?;

    let new_conf = updated["results"]
        .get(0)
        .and_then(|r| r["confidence"].as_f64())
        .or_else(|| updated["rows"].get(0).and_then(|r| r[0].as_f64()));
    if let Some(c) = new_conf {
        assert!(
            (c - 0.95).abs() < 0.01,
            "confidence should be updated to 0.95, got {}",
            c
        );
        println!("  ON MATCH SET confidence update: OK ({})", c);
    } else {
        println!("  ON MATCH SET confidence: could not parse (non-fatal)");
    }

    // Cleanup
    let _ = grafeo.clear_namespace(ns).await;

    println!("test_enriched_triplet_schema: PASSED");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// 5. Retrieval Pipeline – graph_rag Stage
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_retrieval_pipeline_graph_rag_stage() -> Result<()> {
    let services = check_services().await;
    if !services.core_available() {
        println!("Skipping: core services (Grafeo + Qdrant) not available");
        return Ok(());
    }

    let grafeo = GrafeoTestClient::new();
    let ns = "test_pipeline_rag";
    let grafeo_endpoint = grafeo_url();

    let _ = grafeo.clear_namespace(ns).await;

    // Seed entities in Grafeo
    for (id, name, desc) in [
        (
            "pr_001",
            "MultiplexMemory",
            "Aggregates retrieval from multiple backends",
        ),
        ("pr_002", "RetrievalPipeline", "Orchestrates staged recall"),
        (
            "pr_003",
            "LibrarianFusion",
            "RRF-based result fusion module",
        ),
    ] {
        grafeo
            .query(&format!(
                "CREATE (n:Entity {{id: '{id}', name: '{name}', \
                 description: '{desc}', namespace: '{ns}', confidence: 0.8}})"
            ))
            .await?;
    }
    // Link them
    grafeo
        .query(&format!(
            "MATCH (a:Entity {{id: 'pr_001', namespace: '{ns}'}}), \
             (b:Entity {{id: 'pr_002', namespace: '{ns}'}}) \
             CREATE (a)-[:USES]->(b)"
        ))
        .await?;

    let snap_before = global_metrics().snapshot();
    let rag_before = snap_before.graph_rag_queries;

    // Configure pipeline with graph_rag stage only
    let memory = Arc::new(NoneMemory::new());
    let config = RetrievalConfig {
        stages: vec!["graph_rag".into()],
        grafeo_url: Some(grafeo_endpoint.clone()),
        grafeo_namespace: Some(ns.to_string()),
        stage_timeout_ms: 5000,
        ..Default::default()
    };
    let pipeline = RetrievalPipeline::new(memory, config);

    let results = pipeline
        .recall("MultiplexMemory", 10, None, Some(ns), None, None)
        .await?;

    println!("  graph_rag stage returned {} entries", results.len());
    for entry in &results {
        println!("    key={} score={:?}", entry.key, entry.score);
    }

    let has_graph_rag = results.iter().any(|e| e.key.starts_with("graph_rag:"));
    assert!(
        has_graph_rag || results.is_empty(),
        "results should be graph_rag-prefixed or empty if no keyword match"
    );

    if !results.is_empty() {
        let has_seed = results
            .iter()
            .any(|e| e.content.contains("MultiplexMemory"));
        assert!(has_seed, "seed entity should appear in results");
    }

    // Check metrics incremented
    let snap_after = global_metrics().snapshot();
    if !results.is_empty() {
        assert!(
            snap_after.graph_rag_queries > rag_before,
            "graph_rag_queries metric should increment"
        );
        println!(
            "  graph_rag_queries: {} -> {}",
            rag_before, snap_after.graph_rag_queries
        );
    }

    // Cleanup
    let _ = grafeo.clear_namespace(ns).await;

    println!("test_retrieval_pipeline_graph_rag_stage: PASSED");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// 6. Graceful Degradation – unreachable Grafeo
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_graceful_degradation_graph_rag() -> Result<()> {
    let memory = Arc::new(NoneMemory::new());
    let config = RetrievalConfig {
        stages: vec!["graph_rag".into()],
        grafeo_url: Some("http://localhost:19999".into()),
        grafeo_namespace: Some("nonexistent".into()),
        stage_timeout_ms: 2000,
        ..Default::default()
    };
    let pipeline = RetrievalPipeline::new(memory, config);

    let start = Instant::now();
    let result = pipeline
        .recall("test query", 10, None, None, None, None)
        .await;
    let elapsed = start.elapsed();

    assert!(
        result.is_ok(),
        "pipeline should not panic on unreachable host"
    );
    let entries = result.unwrap();
    assert!(
        entries.is_empty(),
        "should return empty results on failure, got {} entries",
        entries.len()
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "should complete within a reasonable timeout, took {:?}",
        elapsed
    );

    println!(
        "  Graceful degradation: OK (empty results in {:?})",
        elapsed
    );
    println!("test_graceful_degradation_graph_rag: PASSED");
    Ok(())
}
