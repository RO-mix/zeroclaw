//! Real Pipeline E2E Tests
//!
//! These tests use the REAL ZeroClaw configuration and services.
//! They test the actual data flow through the entire memory pipeline.
//!
//! Run with: cargo test --test test_e2e real_pipeline -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use std::time::Instant;

// ═══════════════════════════════════════════════════════════════════════════════
// Architecture Analysis
// ═══════════════════════════════════════════════════════════════════════════════

/// Document the current database/collection architecture
#[tokio::test]
async fn test_analyze_database_architecture() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════");
    println!("DATABASE ARCHITECTURE ANALYSIS");
    println!("═══════════════════════════════════════════════════════════════");

    let status = check_services().await;
    println!("\nService Status: {}", status.summary());

    // ── Qdrant Collections ──────────────────────────────────────────────────
    println!("\n┌─────────────────────────────────────────────────────────────┐");
    println!("│ QDRANT COLLECTIONS                                          │");
    println!("└─────────────────────────────────────────────────────────────┘");

    if status.qdrant {
        let client = reqwest::Client::new();
        let resp = client
            .get(format!("{}/collections", qdrant_url()))
            .send()
            .await?;

        if resp.status().is_success() {
            let data: serde_json::Value = resp.json().await?;
            if let Some(collections) = data["result"]["collections"].as_array() {
                println!("\nExisting collections:");
                for coll in collections {
                    let name = coll["name"].as_str().unwrap_or("?");

                    // Get collection info
                    let info_resp = client
                        .get(format!("{}/collections/{}", qdrant_url(), name))
                        .send()
                        .await?;

                    if info_resp.status().is_success() {
                        let info: serde_json::Value = info_resp.json().await?;
                        let points = info["result"]["points_count"].as_u64().unwrap_or(0);
                        let vectors = info["result"]["indexed_vectors_count"]
                            .as_u64()
                            .unwrap_or(0);
                        let dims = info["result"]["config"]["params"]["vectors"]["size"]
                            .as_u64()
                            .unwrap_or(0);

                        println!(
                            "  • {} (dims={}, points={}, indexed={})",
                            name, dims, points, vectors
                        );
                    }
                }

                if collections.is_empty() {
                    println!("  (no collections)");
                }
            }
        }

        println!("\nCollection naming convention:");
        println!("  • zeroclaw_memories    - Main agent memory (from config.toml)");
        println!("  • project_<namespace>  - Project-specific knowledge bases");
        println!("  • <custom>             - User-defined collections");
    } else {
        println!("  Qdrant not available");
    }

    // ── Grafeo Namespaces ───────────────────────────────────────────────────
    println!("\n┌─────────────────────────────────────────────────────────────┐");
    println!("│ GRAFEO GRAPH DATABASE                                       │");
    println!("└─────────────────────────────────────────────────────────────┘");

    if status.grafeo {
        let client = GrafeoTestClient::new();

        // Get all node labels
        let labels_result = client
            .query("CALL db.labels() YIELD label RETURN label")
            .await;

        match labels_result {
            Ok(data) => {
                println!("\nNode labels (namespaces/types):");
                if let Some(rows) = data["rows"].as_array() {
                    for row in rows {
                        if let Some(label) = row[0].as_str() {
                            // Count nodes with this label
                            let count_result = client
                                .query(&format!("MATCH (n:{}) RETURN count(n) as count", label))
                                .await;
                            let count = count_result
                                .ok()
                                .and_then(|r| r["rows"][0][0].as_u64())
                                .unwrap_or(0);
                            println!("  • {} ({} nodes)", label, count);
                        }
                    }
                }
            }
            Err(_) => {
                // Fallback: query known labels
                let known_labels = ["ZeroClaw", "Document", "Entity", "Node"];
                println!("\nNode counts by known labels:");
                for label in known_labels {
                    let result = client
                        .query(&format!("MATCH (n:{}) RETURN count(n) as count", label))
                        .await;
                    let count = result
                        .ok()
                        .and_then(|r| r["rows"][0][0].as_u64())
                        .unwrap_or(0);
                    if count > 0 {
                        println!("  • {} ({} nodes)", label, count);
                    }
                }
            }
        }

        // Get relationship types
        let rels_result = client
            .query("MATCH ()-[r]->() RETURN type(r) as type, count(r) as count ORDER BY count DESC LIMIT 20")
            .await;

        if let Ok(data) = rels_result {
            println!("\nRelationship types:");
            if let Some(rows) = data["rows"].as_array() {
                for row in rows {
                    let rel_type = row[0].as_str().unwrap_or("?");
                    let count = row[1].as_u64().unwrap_or(0);
                    println!("  • {} ({} edges)", rel_type, count);
                }
            }
        }

        println!("\nGrafeo namespace convention:");
        println!("  • config.memory.grafeo.namespace = 'default'");
        println!("  • Nodes use labels for type separation (ZeroClaw, Document, etc)");
        println!("  • No explicit database separation - single graph with labels");
    } else {
        println!("  Grafeo not available");
    }

    // ── SQLite Databases ────────────────────────────────────────────────────
    println!("\n┌─────────────────────────────────────────────────────────────┐");
    println!("│ SQLITE DATABASES                                            │");
    println!("└─────────────────────────────────────────────────────────────┘");

    let data_dirs = vec![
        ("zeroclaw_data", "Test data directory"),
        (".zeroclaw", "Default ZeroClaw data"),
        ("state", "State directory"),
    ];

    for (dir, desc) in data_dirs {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dir);
        if path.exists() {
            println!("\n{}/ ({}):", dir, desc);

            // Find all .db files
            fn find_db_files(dir: &std::path::Path, prefix: &str) {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.is_dir() {
                            find_db_files(&path, &format!("{}  ", prefix));
                        } else if path.extension().map(|e| e == "db").unwrap_or(false) {
                            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                            println!(
                                "{}• {} ({} KB)",
                                prefix,
                                path.file_name().unwrap_or_default().to_string_lossy(),
                                size / 1024
                            );
                        }
                    }
                }
            }

            find_db_files(&path, "  ");
        }
    }

    println!("\nSQLite database convention:");
    println!("  • memory/brain.db       - Main memory storage (FTS5)");
    println!("  • sessions.db           - Session persistence");
    println!("  • knowledge.db          - Knowledge graph (if enabled)");
    println!("  • cron.db               - Cron job state");

    // ── Summary ─────────────────────────────────────────────────────────────
    println!("\n═══════════════════════════════════════════════════════════════");
    println!("ARCHITECTURE SUMMARY");
    println!("═══════════════════════════════════════════════════════════════");
    println!("\nData Flow:");
    println!("  User Message → Agent Loop → Memory Store");
    println!("                              ├── SQLite (FTS, persistence)");
    println!("                              ├── Qdrant (vector search)");
    println!("                              ├── Grafeo (knowledge graph)");
    println!("                              └── Honcho (cognitive memory)");
    println!("\nNamespace Isolation:");
    println!("  • config.memory.default_namespace = 'default'");
    println!("  • config.workspace.isolate_memory = true");
    println!("  • Qdrant: collection per purpose (zeroclaw_memories, project_*)");
    println!("  • Grafeo: labels for type separation, namespace property for isolation");
    println!("  • SQLite: separate .db files per purpose");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Real Embedding Pipeline Test
// ═══════════════════════════════════════════════════════════════════════════════

/// Test real embedding generation via configured provider
#[tokio::test]
async fn test_real_embedding_pipeline() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL EMBEDDING PIPELINE TEST");
    println!("═══════════════════════════════════════════════════════════════");

    // Test HuggingFace embedding route (from config.toml)
    let hf_url = "https://router.huggingface.co/v1/embeddings";
    let model = "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2";

    let client = reqwest::Client::new();

    let test_texts = vec![
        "The SOTA Hybrid Memory architecture combines multiple backends.",
        "Rust is a systems programming language focused on safety.",
        "Knowledge graphs store entities and relationships.",
    ];

    println!("\nTesting HuggingFace embedding route:");
    println!("  URL: {}", hf_url);
    println!("  Model: {}", model);
    println!("  Texts: {} samples", test_texts.len());

    let start = Instant::now();

    let body = serde_json::json!({
        "model": model,
        "input": test_texts,
    });

    // Note: HF router may require API key
    let hf_api_key = std::env::var("HF_TOKEN").or_else(|_| std::env::var("HUGGINGFACE_TOKEN"));

    let mut req = client.post(hf_url).json(&body);

    if let Ok(key) = &hf_api_key {
        req = req.header("Authorization", format!("Bearer {}", key));
    }

    let resp = req.send().await;

    match resp {
        Ok(r) if r.status().is_success() => {
            let elapsed = start.elapsed();
            let data: serde_json::Value = r.json().await?;

            if let Some(embeddings) = data["data"].as_array() {
                let dims = embeddings
                    .first()
                    .and_then(|e| e["embedding"].as_array())
                    .map(|v| v.len())
                    .unwrap_or(0);

                println!("\n✓ HuggingFace embeddings generated:");
                println!("  Dimensions: {}", dims);
                println!("  Latency: {:?}", elapsed);
                println!("  Embeddings: {}", embeddings.len());
            }
        }
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            println!("\n✗ HuggingFace API error: {} - {}", status, text);
            println!("  Note: May require HF_TOKEN environment variable");
        }
        Err(e) => {
            println!("\n✗ HuggingFace request failed: {}", e);
        }
    }

    // Test local embedding service (port 7777)
    println!("\nTesting local embedding service (port 7777):");

    let status = check_services().await;
    if status.embedding {
        // The local service uses a different API format
        // Try OpenAI-compatible endpoint
        let local_url = "http://localhost:7777/api/rag/embed";

        let body = serde_json::json!({
            "model": "local",
            "input": test_texts,
        });

        let start = Instant::now();
        let resp = client.post(local_url).json(&body).send().await;

        match resp {
            Ok(r) if r.status().is_success() => {
                let elapsed = start.elapsed();
                let data: serde_json::Value = r.json().await?;

                println!("✓ Local embeddings generated:");
                println!("  Latency: {:?}", elapsed);
                println!("  Response: {:?}", data);
            }
            Ok(r) => {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                println!(
                    "✗ Local API error: {} - {}",
                    status,
                    &text[..text.len().min(200)]
                );
            }
            Err(e) => {
                println!("✗ Local request failed: {}", e);
            }
        }
    } else {
        println!("  Local embedding service not available on port 7777");
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Real Qdrant Pipeline Test
// ═══════════════════════════════════════════════════════════════════════════════

/// Test real Qdrant vector storage with embeddings
#[tokio::test]
async fn test_real_qdrant_pipeline() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL QDRANT PIPELINE TEST");
    println!("═══════════════════════════════════════════════════════════════");

    let status = check_services().await;
    if !status.qdrant {
        println!("SKIP: Qdrant not available");
        return Ok(());
    }

    let client = reqwest::Client::new();
    let collection = "sota_e2e_test";

    // 1. Create collection with correct dimensions (384 for MiniLM)
    println!("\n1. Creating collection '{}'...", collection);

    let create_body = serde_json::json!({
        "vectors": {
            "size": 384,
            "distance": "Cosine"
        }
    });

    let resp = client
        .put(format!("{}/collections/{}", qdrant_url(), collection))
        .json(&create_body)
        .send()
        .await?;

    if resp.status().is_success() || resp.status().as_u16() == 409 {
        println!("  ✓ Collection ready");
    } else {
        println!("  ✗ Failed: {}", resp.text().await?);
        return Ok(());
    }

    // 2. Generate test embeddings (mock 384-dim vectors for now)
    println!("\n2. Generating test vectors...");

    let test_data = vec![
        (
            "sota_1",
            "SOTA Hybrid Memory combines SQLite, Qdrant, Grafeo, and Honcho.",
        ),
        (
            "sota_2",
            "RetrievalPipeline orchestrates multi-stage retrieval.",
        ),
        (
            "sota_3",
            "Librarian implements RRF fusion for result merging.",
        ),
        ("sota_4", "Graceful degradation ensures system resilience."),
        ("sota_5", "AND-OR tree planner decomposes complex goals."),
    ];

    // Generate deterministic mock embeddings (in real use, call embedding service)
    fn mock_embedding(text: &str) -> Vec<f32> {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let seed = hasher.finish();

        (0..384)
            .map(|i| {
                let x = ((seed.wrapping_add(i as u64)) % 1000) as f32 / 1000.0 - 0.5;
                x
            })
            .collect()
    }

    // 3. Upsert points
    println!("\n3. Upserting {} points...", test_data.len());
    let start = Instant::now();

    let points: Vec<serde_json::Value> = test_data
        .iter()
        .enumerate()
        .map(|(i, (key, content))| {
            serde_json::json!({
                "id": i + 1,
                "vector": mock_embedding(content),
                "payload": {
                    "key": key,
                    "content": content,
                    "timestamp": chrono::Utc::now().to_rfc3339(),
                }
            })
        })
        .collect();

    let upsert_body = serde_json::json!({
        "points": points
    });

    let resp = client
        .put(format!(
            "{}/collections/{}/points",
            qdrant_url(),
            collection
        ))
        .json(&upsert_body)
        .send()
        .await?;

    let upsert_time = start.elapsed();

    if resp.status().is_success() {
        println!(
            "  ✓ Upserted {} points in {:?}",
            test_data.len(),
            upsert_time
        );
    } else {
        println!("  ✗ Upsert failed: {}", resp.text().await?);
        return Ok(());
    }

    // 4. Search
    println!("\n4. Testing vector search...");

    let query_text = "memory architecture and retrieval";
    let query_vector = mock_embedding(query_text);

    let search_body = serde_json::json!({
        "vector": query_vector,
        "limit": 3,
        "with_payload": true
    });

    let start = Instant::now();
    let resp = client
        .post(format!(
            "{}/collections/{}/points/search",
            qdrant_url(),
            collection
        ))
        .json(&search_body)
        .send()
        .await?;

    let search_time = start.elapsed();

    if resp.status().is_success() {
        let data: serde_json::Value = resp.json().await?;
        println!("  ✓ Search completed in {:?}", search_time);

        if let Some(results) = data["result"].as_array() {
            println!("\n  Results for '{}':", query_text);
            for (i, result) in results.iter().enumerate() {
                let score = result["score"].as_f64().unwrap_or(0.0);
                let key = result["payload"]["key"].as_str().unwrap_or("?");
                println!("    {}. {} (score: {:.4})", i + 1, key, score);
            }
        }
    } else {
        println!("  ✗ Search failed: {}", resp.text().await?);
    }

    // 5. Verify collection state
    println!("\n5. Collection state:");
    let resp = client
        .get(format!("{}/collections/{}", qdrant_url(), collection))
        .send()
        .await?;

    if resp.status().is_success() {
        let data: serde_json::Value = resp.json().await?;
        let points = data["result"]["points_count"].as_u64().unwrap_or(0);
        let indexed = data["result"]["indexed_vectors_count"]
            .as_u64()
            .unwrap_or(0);
        println!("  Points: {}", points);
        println!("  Indexed: {}", indexed);
    }

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("QDRANT PIPELINE SUMMARY");
    println!("  Collection: {}", collection);
    println!("  Upsert latency: {:?}", upsert_time);
    println!("  Search latency: {:?}", search_time);
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Real Memory Backend Test
// ═══════════════════════════════════════════════════════════════════════════════

/// Test the real ZeroClaw memory backend with hybrid search
#[tokio::test]
async fn test_real_memory_backend() -> Result<()> {
    use zeroclaw::config::MemoryConfig;
    use zeroclaw::memory::{Memory, MemoryCategory, create_memory};

    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL MEMORY BACKEND TEST");
    println!("═══════════════════════════════════════════════════════════════");

    // Use default memory config (SQLite backend)
    let config = MemoryConfig::default();

    println!("\nMemory configuration:");
    println!("  Backend: {}", config.backend);
    println!("  Search mode: {:?}", config.search_mode);
    println!("  Embedding provider: {}", config.embedding_provider);

    // Create memory backend
    println!("\nCreating memory backend...");
    let data_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("zeroclaw_data");
    std::fs::create_dir_all(&data_dir)?;

    let memory = create_memory(&config, &data_dir, None)?;

    // Test store
    println!("\nTesting store...");
    let test_entries = vec![
        (
            "real_test_1",
            "The RetrievalPipeline uses multi-stage retrieval with cache, FTS, vector, and cognitive stages.",
        ),
        (
            "real_test_2",
            "Librarian implements Reciprocal Rank Fusion (RRF) with configurable k parameter.",
        ),
        (
            "real_test_3",
            "Graceful degradation ensures the system continues when external services fail.",
        ),
    ];

    let mut store_times = Vec::new();
    for (key, content) in &test_entries {
        let start = Instant::now();
        memory
            .store(key, content, MemoryCategory::Core, None)
            .await?;
        store_times.push(start.elapsed());
        println!("  ✓ Stored '{}' in {:?}", key, store_times.last().unwrap());
    }

    // Test recall
    println!("\nTesting recall...");
    let queries = vec![
        "retrieval pipeline stages",
        "RRF fusion",
        "graceful degradation",
    ];

    let mut recall_times = Vec::new();
    for query in &queries {
        let start = Instant::now();
        let results = memory.recall(query, 5, None, None, None).await?;
        let elapsed = start.elapsed();
        recall_times.push(elapsed);

        println!("\n  Query: '{}'", query);
        println!("  Latency: {:?}", elapsed);
        println!("  Results: {}", results.len());
        for r in results.iter().take(3) {
            println!("    - {} (score: {:.4})", r.key, r.score.unwrap_or(0.0));
        }
    }

    // Summary
    let avg_store: std::time::Duration =
        store_times.iter().sum::<std::time::Duration>() / store_times.len() as u32;
    let avg_recall: std::time::Duration =
        recall_times.iter().sum::<std::time::Duration>() / recall_times.len() as u32;

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("MEMORY BACKEND SUMMARY");
    println!("  Backend: {}", config.backend);
    println!("  Avg store latency: {:?}", avg_store);
    println!("  Avg recall latency: {:?}", avg_recall);
    println!("  Total entries: {}", memory.count().await?);
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Timing Benchmarks
// ═══════════════════════════════════════════════════════════════════════════════

/// Comprehensive timing benchmarks for real pipeline
#[tokio::test]
async fn test_real_pipeline_benchmarks() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL PIPELINE BENCHMARKS");
    println!("═══════════════════════════════════════════════════════════════");

    let status = check_services().await;
    println!("\nServices: {}", status.summary());

    // Grafeo latency
    if status.grafeo {
        let client = GrafeoTestClient::new();
        let mut latencies = Vec::new();

        for _ in 0..10 {
            let start = Instant::now();
            let _ = client.query("RETURN 1").await;
            latencies.push(start.elapsed());
        }

        latencies.sort();
        println!("\nGrafeo query latency (10 samples):");
        println!("  Min: {:?}", latencies.first().unwrap());
        println!("  P50: {:?}", latencies[5]);
        println!("  P90: {:?}", latencies[9]);
        println!("  Max: {:?}", latencies.last().unwrap());
    }

    // Qdrant latency
    if status.qdrant {
        let client = reqwest::Client::new();
        let mut latencies = Vec::new();

        for _ in 0..10 {
            let start = Instant::now();
            let _ = client.get(format!("{}/", qdrant_url())).send().await;
            latencies.push(start.elapsed());
        }

        latencies.sort();
        println!("\nQdrant health latency (10 samples):");
        println!("  Min: {:?}", latencies.first().unwrap());
        println!("  P50: {:?}", latencies[5]);
        println!("  P90: {:?}", latencies[9]);
        println!("  Max: {:?}", latencies.last().unwrap());
    }

    // SQLite latency
    {
        use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

        let tmp = tempfile::TempDir::new()?;
        let memory = SqliteMemory::new(tmp.path())?;

        // Seed
        for i in 0..100 {
            memory
                .store(
                    &format!("bench_{}", i),
                    &format!("Benchmark content {}", i),
                    MemoryCategory::Core,
                    None,
                )
                .await?;
        }

        let mut latencies = Vec::new();
        for i in 0..50 {
            let start = Instant::now();
            let _ = memory
                .recall(&format!("content {}", i % 10), 5, None, None, None)
                .await;
            latencies.push(start.elapsed());
        }

        latencies.sort();
        println!("\nSQLite recall latency (50 samples, 100 entries):");
        println!("  Min: {:?}", latencies.first().unwrap());
        println!("  P50: {:?}", latencies[25]);
        println!("  P90: {:?}", latencies[45]);
        println!("  P99: {:?}", latencies[49]);
        println!("  Max: {:?}", latencies.last().unwrap());
    }

    println!("\n═══════════════════════════════════════════════════════════════");

    Ok(())
}
