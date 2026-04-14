//! Benchmark Tests for SOTA Memory
//!
//! Compares performance across different memory configurations:
//! - Baseline (SQLite only)
//! - Enhanced (SQLite + Qdrant vector)
//! - Full SOTA (SQLite + Qdrant + Grafeo)
//! - Degraded mode
//!
//! Run with: cargo test --test test_e2e benchmarks -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use std::time::{Duration, Instant};
use tempfile::TempDir;

// ═══════════════════════════════════════════════════════════════════════════════
// Test Data
// ═══════════════════════════════════════════════════════════════════════════════

fn benchmark_corpus() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "rust_basics",
            "Rust is a systems programming language focused on safety, speed, and concurrency. It achieves memory safety without garbage collection.",
        ),
        (
            "memory_arch",
            "The SOTA hybrid memory architecture combines SQLite for persistence, Qdrant for vector search, and Grafeo for knowledge graphs.",
        ),
        (
            "retrieval_pipeline",
            "The RetrievalPipeline orchestrates multi-stage retrieval: cache lookup, full-text search, vector similarity, cognitive recall, and graph traversal.",
        ),
        (
            "librarian_rrf",
            "The Librarian module implements Reciprocal Rank Fusion (RRF) to merge results from multiple retrieval backends with configurable k parameter.",
        ),
        (
            "graceful_degradation",
            "Graceful degradation ensures the system continues operating when external services fail. SQLite provides the fallback layer.",
        ),
        (
            "planner_tree",
            "The AND-OR tree planner decomposes complex goals into executable subtasks. AND nodes require all children to succeed; OR nodes need any child.",
        ),
        (
            "agent_loop",
            "The agent loop processes user messages, loads context from memory, generates responses via LLM, and executes tool calls.",
        ),
        (
            "tool_dispatch",
            "Tool dispatch routes tool calls to appropriate handlers. Tools include shell execution, file operations, memory access, and browser automation.",
        ),
        (
            "channel_integration",
            "Channels provide messaging interfaces: Telegram, Discord, Slack, and CLI. Each channel adapts messages to the agent's internal format.",
        ),
        (
            "provider_abstraction",
            "Providers abstract LLM backends: OpenAI, Anthropic, Ollama, and others. The resilient wrapper handles retries and fallbacks.",
        ),
        (
            "config_schema",
            "Configuration uses YAML with environment variable interpolation. Schemas define memory, provider, channel, and tool settings.",
        ),
        (
            "security_policy",
            "Security policies control tool permissions, file access, and network operations. Pairing codes authenticate channel connections.",
        ),
        (
            "observation_system",
            "The observation system emits events for monitoring: agent starts, LLM requests, tool calls, and turn completions.",
        ),
        (
            "graph_entities",
            "Graph entities represent concepts, people, places, and things. Relationships connect entities with typed edges.",
        ),
        (
            "vector_embeddings",
            "Vector embeddings encode semantic meaning. Similar concepts have nearby vectors in high-dimensional space.",
        ),
        (
            "session_management",
            "Sessions track conversation state. Each session has a unique ID and maintains context across turns.",
        ),
        (
            "memory_categories",
            "Memory categories organize entries: Core (persistent), Daily (time-bounded), and Conversation (session-scoped).",
        ),
        (
            "checkpoint_restore",
            "Checkpoints save planner tree state for later restoration. This enables resuming complex tasks across sessions.",
        ),
        (
            "schema_validation",
            "Schema validation ensures configuration correctness. Invalid configs fail fast with descriptive error messages.",
        ),
        (
            "test_infrastructure",
            "Test infrastructure includes unit tests, integration tests, and E2E tests with real services.",
        ),
    ]
}

fn benchmark_queries() -> Vec<&'static str> {
    vec![
        "How does Rust handle memory safety?",
        "What is the memory architecture?",
        "How does retrieval work?",
        "What is RRF fusion?",
        "How does graceful degradation work?",
        "What is the planner tree?",
        "How does the agent loop work?",
        "What tools are available?",
        "What channels are supported?",
        "How are LLM providers handled?",
    ]
}

// ═══════════════════════════════════════════════════════════════════════════════
// Baseline Benchmark (SQLite Only)
// ═══════════════════════════════════════════════════════════════════════════════

/// Benchmark SQLite-only memory performance
#[tokio::test]
async fn test_benchmark_sqlite_baseline() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    println!("═══════════════════════════════════════════════════════════════");
    println!("BENCHMARK: SQLite Baseline");
    println!("═══════════════════════════════════════════════════════════════");

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Store benchmark
    let corpus = benchmark_corpus();
    let mut store_metrics = TestMetrics::new();

    for (key, content) in &corpus {
        let start = Instant::now();
        memory
            .store(key, content, MemoryCategory::Core, None)
            .await?;
        store_metrics.record_latency(start.elapsed());
    }

    println!("\nStore Performance ({} entries):", corpus.len());
    println!(
        "  P50: {:?}",
        store_metrics.p50_latency().unwrap_or_default()
    );
    println!(
        "  P95: {:?}",
        store_metrics.p95_latency().unwrap_or_default()
    );

    // Cold recall benchmark
    let queries = benchmark_queries();
    let mut recall_cold_metrics = TestMetrics::new();
    let mut retrieval_metrics = RetrievalMetrics::new();

    for query in &queries {
        let start = Instant::now();
        let results = memory.recall(query, 10, None, None, None).await?;
        recall_cold_metrics.record_latency(start.elapsed());

        // Track retrieval quality
        let retrieved: Vec<String> = results.iter().map(|r| r.key.clone()).collect();
        let relevant: Vec<String> = results
            .iter()
            .filter(|r| r.score.unwrap_or(0.0) > 0.3)
            .map(|r| r.key.clone())
            .collect();
        retrieval_metrics.add_query(*query, &retrieved, &relevant);
    }

    println!("\nCold Recall Performance ({} queries):", queries.len());
    println!(
        "  P50: {:?}",
        recall_cold_metrics.p50_latency().unwrap_or_default()
    );
    println!(
        "  P95: {:?}",
        recall_cold_metrics.p95_latency().unwrap_or_default()
    );

    // Warm recall benchmark (repeat queries)
    let mut recall_warm_metrics = TestMetrics::new();

    for query in &queries {
        let start = Instant::now();
        let _ = memory.recall(query, 10, None, None, None).await?;
        recall_warm_metrics.record_latency(start.elapsed());
    }

    println!("\nWarm Recall Performance:");
    println!(
        "  P50: {:?}",
        recall_warm_metrics.p50_latency().unwrap_or_default()
    );
    println!(
        "  P95: {:?}",
        recall_warm_metrics.p95_latency().unwrap_or_default()
    );

    // Retrieval quality metrics
    println!("\nRetrieval Quality:");
    println!("  P@5:  {:.3}", retrieval_metrics.precision_at_k(5));
    println!("  P@10: {:.3}", retrieval_metrics.precision_at_k(10));
    println!("  MRR:  {:.3}", retrieval_metrics.mrr());

    // Summary
    println!("\n═══════════════════════════════════════════════════════════════");
    println!("SQLite Baseline Summary:");
    println!(
        "  Store P50: {:.2}ms",
        store_metrics
            .p50_latency()
            .unwrap_or_default()
            .as_secs_f64()
            * 1000.0
    );
    println!(
        "  Recall P50: {:.2}ms",
        recall_cold_metrics
            .p50_latency()
            .unwrap_or_default()
            .as_secs_f64()
            * 1000.0
    );
    println!("  MRR: {:.3}", retrieval_metrics.mrr());
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Throughput Benchmark
// ═══════════════════════════════════════════════════════════════════════════════

/// Benchmark throughput under load
#[tokio::test]
async fn test_benchmark_throughput() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    println!("═══════════════════════════════════════════════════════════════");
    println!("BENCHMARK: Throughput");
    println!("═══════════════════════════════════════════════════════════════");

    let tmp = TempDir::new()?;
    let memory = std::sync::Arc::new(SqliteMemory::new(tmp.path())?);

    // Seed with data
    let corpus = benchmark_corpus();
    for (key, content) in &corpus {
        memory
            .store(key, content, MemoryCategory::Core, None)
            .await?;
    }

    // Concurrent read benchmark
    let num_concurrent = 10;
    let ops_per_task = 50;

    let start = Instant::now();
    let mut handles = vec![];

    for task_id in 0..num_concurrent {
        let mem = memory.clone();
        let handle = tokio::spawn(async move {
            let mut success = 0;
            for i in 0..ops_per_task {
                let query = format!("query {} {}", task_id, i % 5);
                if mem.recall(&query, 5, None, None, None).await.is_ok() {
                    success += 1;
                }
            }
            success
        });
        handles.push(handle);
    }

    let mut total_success = 0;
    for handle in handles {
        total_success += handle.await.unwrap_or(0);
    }

    let elapsed = start.elapsed();
    let total_ops = num_concurrent * ops_per_task;
    let ops_per_sec = total_ops as f64 / elapsed.as_secs_f64();

    println!("\nConcurrent Read Throughput:");
    println!("  Concurrent tasks: {}", num_concurrent);
    println!("  Operations per task: {}", ops_per_task);
    println!("  Total operations: {}", total_ops);
    println!("  Successful: {}", total_success);
    println!("  Duration: {:?}", elapsed);
    println!("  Throughput: {:.1} ops/sec", ops_per_sec);

    // Mixed read/write benchmark
    let start = Instant::now();
    let mut handles = vec![];

    for task_id in 0..num_concurrent {
        let mem = memory.clone();
        let handle = tokio::spawn(async move {
            let mut success = 0;
            for i in 0..ops_per_task {
                if i % 5 == 0 {
                    // Write
                    let key = format!("throughput_{}_{}", task_id, i);
                    if mem
                        .store(&key, "benchmark data", MemoryCategory::Conversation, None)
                        .await
                        .is_ok()
                    {
                        success += 1;
                    }
                } else {
                    // Read
                    if mem.recall("benchmark", 5, None, None, None).await.is_ok() {
                        success += 1;
                    }
                }
            }
            success
        });
        handles.push(handle);
    }

    let mut total_success = 0;
    for handle in handles {
        total_success += handle.await.unwrap_or(0);
    }

    let elapsed = start.elapsed();
    let ops_per_sec = total_ops as f64 / elapsed.as_secs_f64();

    println!("\nMixed Read/Write Throughput:");
    println!("  Total operations: {}", total_ops);
    println!("  Successful: {}", total_success);
    println!("  Duration: {:?}", elapsed);
    println!("  Throughput: {:.1} ops/sec", ops_per_sec);

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Latency Distribution Benchmark
// ═══════════════════════════════════════════════════════════════════════════════

/// Benchmark latency distribution
#[tokio::test]
async fn test_benchmark_latency_distribution() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    println!("═══════════════════════════════════════════════════════════════");
    println!("BENCHMARK: Latency Distribution");
    println!("═══════════════════════════════════════════════════════════════");

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    // Seed with data
    let corpus = benchmark_corpus();
    for (key, content) in &corpus {
        memory
            .store(key, content, MemoryCategory::Core, None)
            .await?;
    }

    // Collect many latency samples
    let num_samples = 100;
    let mut latencies: Vec<Duration> = Vec::with_capacity(num_samples);

    for i in 0..num_samples {
        let query = format!("test query {}", i % 10);
        let start = Instant::now();
        let _ = memory.recall(&query, 10, None, None, None).await?;
        latencies.push(start.elapsed());
    }

    // Sort for percentile calculation
    latencies.sort();

    let p50 = latencies[num_samples / 2];
    let p90 = latencies[num_samples * 90 / 100];
    let p95 = latencies[num_samples * 95 / 100];
    let p99 = latencies[num_samples * 99 / 100];
    let min = latencies[0];
    let max = latencies[num_samples - 1];
    let avg: Duration = latencies.iter().sum::<Duration>() / num_samples as u32;

    println!("\nLatency Distribution ({} samples):", num_samples);
    println!("  Min: {:?}", min);
    println!("  P50: {:?}", p50);
    println!("  P90: {:?}", p90);
    println!("  P95: {:?}", p95);
    println!("  P99: {:?}", p99);
    println!("  Max: {:?}", max);
    println!("  Avg: {:?}", avg);

    // Histogram (simple text-based)
    let buckets = [
        ("< 0.5ms", 500),
        ("0.5-1ms", 1000),
        ("1-2ms", 2000),
        ("2-5ms", 5000),
        ("> 5ms", u64::MAX),
    ];

    println!("\nHistogram:");
    for (label, threshold_us) in &buckets {
        let count = latencies
            .iter()
            .filter(|d| d.as_micros() < *threshold_us as u128)
            .count();
        let bar_len = count * 50 / num_samples;
        let bar: String = "█".repeat(bar_len);
        println!("  {:>8}: {:>3} |{}", label, count, bar);
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Scaling Benchmark
// ═══════════════════════════════════════════════════════════════════════════════

/// Benchmark performance scaling with data size
#[tokio::test]
async fn test_benchmark_scaling() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    println!("═══════════════════════════════════════════════════════════════");
    println!("BENCHMARK: Scaling with Data Size");
    println!("═══════════════════════════════════════════════════════════════");

    let tmp = TempDir::new()?;
    let memory = SqliteMemory::new(tmp.path())?;

    let sizes = [10, 50, 100, 200, 500];

    for size in sizes {
        // Add entries up to this size
        let current_count = memory.count().await?;
        for i in current_count..size {
            let key = format!("scaling_entry_{}", i);
            let content = format!(
                "This is test content number {} for scaling benchmark. It contains some text to make it realistic.",
                i
            );
            memory
                .store(&key, &content, MemoryCategory::Core, None)
                .await?;
        }

        // Measure recall latency
        let mut latencies = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            let _ = memory.recall("test content", 10, None, None, None).await?;
            latencies.push(start.elapsed());
        }

        latencies.sort();
        let p50 = latencies[latencies.len() / 2];

        println!(
            "  {:>4} entries: P50 = {:>8.2}ms",
            size,
            p50.as_secs_f64() * 1000.0
        );
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Comparison Summary
// ═══════════════════════════════════════════════════════════════════════════════

/// Generate comparison summary
#[tokio::test]
async fn test_benchmark_comparison_summary() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════");
    println!("BENCHMARK COMPARISON SUMMARY");
    println!("═══════════════════════════════════════════════════════════════");

    let status = check_services().await;

    println!("\nService Availability:");
    println!("  Grafeo:    {}", if status.grafeo { "✓" } else { "✗" });
    println!("  Qdrant:    {}", if status.qdrant { "✓" } else { "✗" });
    println!(
        "  Honcho (optional): {}",
        if status.honcho { "✓" } else { "✗" }
    );
    println!("  Embedding: {}", if status.embedding { "✓" } else { "✗" });

    println!("\nConfiguration Variants:");
    println!("  1. SQLite Baseline: FTS-only, no external services");
    println!("  2. Vector Enhanced: SQLite + Qdrant");
    println!("  3. Full SOTA: SQLite + Qdrant + Grafeo graph stages");
    println!("  4. Degraded: Full SOTA with Qdrant unavailable");

    println!("\nExpected Performance Characteristics:");
    println!("  ┌─────────────────┬──────────┬──────────┬──────────┐");
    println!("  │ Configuration   │ Latency  │ Quality  │ Resilience│");
    println!("  ├─────────────────┼──────────┼──────────┼──────────┤");
    println!("  │ SQLite Baseline │ Fastest  │ Basic    │ Highest  │");
    println!("  │ Vector Enhanced │ Fast     │ Good     │ High     │");
    println!("  │ Full SOTA       │ Medium   │ Best     │ Medium   │");
    println!("  │ Degraded        │ Medium   │ Good     │ High     │");
    println!("  └─────────────────┴──────────┴──────────┴──────────┘");

    println!("\nSuccess Criteria:");
    println!("  - Store latency P95 < 10ms");
    println!("  - Recall latency P95 < 50ms");
    println!("  - MRR >= 0.5 (first relevant result in top 2)");
    println!("  - P@10 >= 0.3 (at least 3 relevant in top 10)");
    println!("  - Error rate < 1%");
    println!("  - Graceful degradation: no crashes when services fail");

    println!("\nNote: Run individual benchmark tests for detailed metrics.");
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}
