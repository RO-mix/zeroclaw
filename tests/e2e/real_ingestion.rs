//! Real Data Ingestion Tests
//!
//! These tests write REAL data to production databases (Grafeo, Qdrant).
//! Unlike other E2E tests, these do NOT use TempDir or cleanup.
//!
//! Run with: cargo test --test test_e2e real_ingestion -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use std::time::Instant;

// ═══════════════════════════════════════════════════════════════════════════════
// Real Grafeo Ingestion
// ═══════════════════════════════════════════════════════════════════════════════

/// Ingest ZeroClaw architecture entities into REAL Grafeo database
#[tokio::test]
async fn test_real_grafeo_ingestion() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("SKIP: Grafeo not available");
        return Ok(());
    }

    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL GRAFEO INGESTION");
    println!("═══════════════════════════════════════════════════════════════");

    let client = GrafeoTestClient::new();

    // ZeroClaw architecture entities
    let entities = vec![
        // Core components
        ("ZeroClaw", "System", "Autonomous agent runtime"),
        (
            "Agent",
            "Component",
            "Orchestration loop for message processing",
        ),
        ("Memory", "Component", "Multi-backend memory subsystem"),
        ("Provider", "Component", "LLM provider abstraction"),
        (
            "Channel",
            "Component",
            "Messaging interface (Telegram, Discord, etc)",
        ),
        (
            "Tool",
            "Component",
            "Executable actions (shell, file, browser)",
        ),
        // Memory backends
        ("SQLite", "Backend", "Local persistent storage with FTS"),
        ("Qdrant", "Backend", "Vector database for semantic search"),
        ("Grafeo", "Backend", "Knowledge graph database"),
        ("Honcho", "Backend", "Cognitive memory service"),
        // Memory components
        (
            "RetrievalPipeline",
            "Component",
            "Multi-stage retrieval orchestrator",
        ),
        ("Librarian", "Component", "RRF fusion for result merging"),
        (
            "MemoryLoader",
            "Component",
            "Context injection into agent loop",
        ),
        // Planner
        (
            "PlannerTree",
            "Component",
            "AND-OR tree for task decomposition",
        ),
        (
            "TaskNode",
            "Component",
            "Node in planner tree (Goal/AND/OR/Action)",
        ),
        // Providers
        ("OpenAI", "Provider", "GPT models"),
        ("Anthropic", "Provider", "Claude models"),
        ("Ollama", "Provider", "Local models"),
        // Channels
        ("Telegram", "Channel", "Telegram bot integration"),
        ("Discord", "Channel", "Discord bot integration"),
        ("CLI", "Channel", "Command-line interface"),
        // Tools
        ("ShellTool", "Tool", "Execute shell commands"),
        ("FileTool", "Tool", "File operations"),
        ("BrowserTool", "Tool", "Web automation"),
        ("MemoryTool", "Tool", "Memory store/recall"),
    ];

    println!("\nCreating {} entities...", entities.len());
    let mut created = 0;

    for (name, entity_type, description) in &entities {
        let cypher = format!(
            "MERGE (n:ZeroClaw:{} {{name: '{}'}}) \
             SET n.description = '{}', n.created_at = datetime() \
             RETURN n.name",
            entity_type, name, description
        );

        match client.query(&cypher).await {
            Ok(result) => {
                created += 1;
                println!("  ✓ {} ({})", name, entity_type);
            }
            Err(e) => {
                println!("  ✗ {} - {}", name, e);
            }
        }
    }

    // Create relationships
    let relationships = vec![
        // ZeroClaw has components
        ("ZeroClaw", "HAS_COMPONENT", "Agent"),
        ("ZeroClaw", "HAS_COMPONENT", "Memory"),
        ("ZeroClaw", "HAS_COMPONENT", "Provider"),
        ("ZeroClaw", "HAS_COMPONENT", "Channel"),
        ("ZeroClaw", "HAS_COMPONENT", "Tool"),
        // Memory uses backends
        ("Memory", "USES_BACKEND", "SQLite"),
        ("Memory", "USES_BACKEND", "Qdrant"),
        ("Memory", "USES_BACKEND", "Grafeo"),
        ("Memory", "USES_BACKEND", "Honcho"),
        // Memory has components
        ("Memory", "HAS_COMPONENT", "RetrievalPipeline"),
        ("Memory", "HAS_COMPONENT", "Librarian"),
        ("Memory", "HAS_COMPONENT", "MemoryLoader"),
        // RetrievalPipeline queries backends
        ("RetrievalPipeline", "QUERIES", "SQLite"),
        ("RetrievalPipeline", "QUERIES", "Qdrant"),
        ("RetrievalPipeline", "QUERIES", "Grafeo"),
        ("RetrievalPipeline", "QUERIES", "Honcho"),
        // Librarian fuses results
        ("Librarian", "FUSES_RESULTS_FROM", "RetrievalPipeline"),
        // Agent uses components
        ("Agent", "USES", "Memory"),
        ("Agent", "USES", "Provider"),
        ("Agent", "USES", "Tool"),
        ("Agent", "USES", "PlannerTree"),
        // PlannerTree contains nodes
        ("PlannerTree", "CONTAINS", "TaskNode"),
        // Provider implementations
        ("Provider", "IMPLEMENTED_BY", "OpenAI"),
        ("Provider", "IMPLEMENTED_BY", "Anthropic"),
        ("Provider", "IMPLEMENTED_BY", "Ollama"),
        // Channel implementations
        ("Channel", "IMPLEMENTED_BY", "Telegram"),
        ("Channel", "IMPLEMENTED_BY", "Discord"),
        ("Channel", "IMPLEMENTED_BY", "CLI"),
        // Tool implementations
        ("Tool", "IMPLEMENTED_BY", "ShellTool"),
        ("Tool", "IMPLEMENTED_BY", "FileTool"),
        ("Tool", "IMPLEMENTED_BY", "BrowserTool"),
        ("Tool", "IMPLEMENTED_BY", "MemoryTool"),
    ];

    println!("\nCreating {} relationships...", relationships.len());
    let mut rel_created = 0;

    for (source, rel_type, target) in &relationships {
        let cypher = format!(
            "MATCH (a:ZeroClaw {{name: '{}'}}), (b:ZeroClaw {{name: '{}'}}) \
             MERGE (a)-[r:{}]->(b) \
             RETURN type(r)",
            source, target, rel_type
        );

        match client.query(&cypher).await {
            Ok(_) => {
                rel_created += 1;
            }
            Err(e) => {
                println!("  ✗ {}-[{}]->{} - {}", source, rel_type, target, e);
            }
        }
    }

    // Verify data was written
    let count_result = client
        .query("MATCH (n:ZeroClaw) RETURN count(n) as total")
        .await?;
    println!("\n═══════════════════════════════════════════════════════════════");
    println!("GRAFEO INGESTION COMPLETE");
    println!("  Entities created: {}/{}", created, entities.len());
    println!(
        "  Relationships created: {}/{}",
        rel_created,
        relationships.len()
    );
    println!("  Total nodes in DB: {:?}", count_result);
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}

/// Ingest ZeroClaw documentation into REAL Grafeo as knowledge graph
#[tokio::test]
async fn test_real_grafeo_docs_ingestion() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("SKIP: Grafeo not available");
        return Ok(());
    }

    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL GRAFEO DOCS INGESTION");
    println!("═══════════════════════════════════════════════════════════════");

    let client = GrafeoTestClient::new();

    // Load ZeroClaw docs
    let docs_path = zeroclaw_docs_path();
    if !docs_path.exists() {
        println!("SKIP: docs not found");
        return Ok(());
    }

    let files = load_markdown_files(&docs_path)?;
    println!("Found {} documentation files", files.len());

    // Create Document nodes for each file
    let mut doc_created = 0;
    for (path, content) in files.iter().take(50) {
        // Limit to 50 for speed
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");
        let title = filename.trim_end_matches(".md");

        // Extract first 500 chars as summary
        let summary = content
            .chars()
            .take(500)
            .collect::<String>()
            .replace('\'', "\\'")
            .replace('\n', " ");

        let cypher = format!(
            "MERGE (d:Document {{filename: '{}'}}) \
             SET d.title = '{}', d.summary = '{}', d.size = {}, d.indexed_at = datetime() \
             RETURN d.filename",
            filename,
            title,
            summary,
            content.len()
        );

        match client.query(&cypher).await {
            Ok(_) => {
                doc_created += 1;
                if doc_created % 10 == 0 {
                    println!("  Created {} documents...", doc_created);
                }
            }
            Err(e) => {
                println!("  ✗ {} - {}", filename, e);
            }
        }
    }

    // Create relationships between docs and components they mention
    let components = [
        "Memory",
        "Agent",
        "Provider",
        "Channel",
        "Tool",
        "Grafeo",
        "Qdrant",
        "Honcho",
        "SQLite",
        "Planner",
        "Retrieval",
        "Librarian",
    ];

    println!("\nLinking documents to components...");
    let mut links_created = 0;

    for (path, content) in files.iter().take(50) {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");

        for component in &components {
            if content.to_lowercase().contains(&component.to_lowercase()) {
                let cypher = format!(
                    "MATCH (d:Document {{filename: '{}'}}), (c:ZeroClaw {{name: '{}'}}) \
                     MERGE (d)-[r:MENTIONS]->(c) \
                     RETURN type(r)",
                    filename, component
                );

                if client.query(&cypher).await.is_ok() {
                    links_created += 1;
                }
            }
        }
    }

    // Verify
    let doc_count = client
        .query("MATCH (d:Document) RETURN count(d) as total")
        .await?;

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("GRAFEO DOCS INGESTION COMPLETE");
    println!("  Documents created: {}", doc_created);
    println!("  Component links created: {}", links_created);
    println!("  Total documents in DB: {:?}", doc_count);
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Real SQLite Ingestion (to actual zeroclaw data directory)
// ═══════════════════════════════════════════════════════════════════════════════

/// Ingest test data into the REAL ZeroClaw SQLite database
#[tokio::test]
async fn test_real_sqlite_ingestion() -> Result<()> {
    use zeroclaw::memory::{Memory, MemoryCategory, SqliteMemory};

    println!("═══════════════════════════════════════════════════════════════");
    println!("REAL SQLITE INGESTION");
    println!("═══════════════════════════════════════════════════════════════");

    // Use actual ZeroClaw data directory
    let data_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("zeroclaw_data");
    std::fs::create_dir_all(&data_dir)?;

    println!("Data directory: {:?}", data_dir);

    let memory = SqliteMemory::new(&data_dir)?;

    // Test conversation data
    let conversations = vec![
        (
            "sota_test_1",
            "The SOTA Hybrid Memory architecture combines SQLite, Qdrant, Grafeo, and Honcho for comprehensive memory management.",
        ),
        (
            "sota_test_2",
            "RetrievalPipeline orchestrates multi-stage retrieval: cache, FTS, vector, cognitive, and graph stages.",
        ),
        (
            "sota_test_3",
            "Librarian implements Reciprocal Rank Fusion (RRF) to merge results from multiple backends.",
        ),
        (
            "sota_test_4",
            "Graceful degradation ensures the system continues operating when external services fail.",
        ),
        (
            "sota_test_5",
            "The AND-OR tree planner decomposes complex goals into executable subtasks.",
        ),
        (
            "sota_test_6",
            "PipelinedMemoryLoader enables multi-stage retrieval with configurable timeouts.",
        ),
        (
            "sota_test_7",
            "Graph entities represent concepts, people, and things with typed relationships.",
        ),
        (
            "sota_test_8",
            "Vector embeddings encode semantic meaning for similarity search.",
        ),
        (
            "sota_test_9",
            "Session management tracks conversation state across turns.",
        ),
        (
            "sota_test_10",
            "Memory categories: Core (persistent), Daily (time-bounded), Conversation (session-scoped).",
        ),
    ];

    println!("\nStoring {} conversation entries...", conversations.len());
    let start = Instant::now();

    for (key, content) in &conversations {
        memory
            .store(key, content, MemoryCategory::Core, None)
            .await?;
        println!("  ✓ {}", key);
    }

    let store_time = start.elapsed();

    // Verify data
    let count = memory.count().await?;
    let recall_results = memory.recall("SOTA memory", 5, None, None, None).await?;

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("SQLITE INGESTION COMPLETE");
    println!("  Entries stored: {}", conversations.len());
    println!("  Total entries in DB: {}", count);
    println!("  Store time: {:?}", store_time);
    println!(
        "  Recall test: {} results for 'SOTA memory'",
        recall_results.len()
    );
    for r in &recall_results {
        println!("    - {} (score: {:?})", r.key, r.score);
    }
    println!("═══════════════════════════════════════════════════════════════");

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Verify All Data
// ═══════════════════════════════════════════════════════════════════════════════

/// Verify all ingested data across databases
#[tokio::test]
async fn test_verify_all_ingested_data() -> Result<()> {
    println!("═══════════════════════════════════════════════════════════════");
    println!("VERIFYING ALL INGESTED DATA");
    println!("═══════════════════════════════════════════════════════════════");

    let status = check_services().await;
    println!("\nService Status: {}", status.summary());

    // Check Grafeo
    if status.grafeo {
        let client = GrafeoTestClient::new();

        let zeroclaw_nodes = client
            .query("MATCH (n:ZeroClaw) RETURN count(n) as total")
            .await?;
        let doc_nodes = client
            .query("MATCH (n:Document) RETURN count(n) as total")
            .await?;
        let all_rels = client
            .query("MATCH ()-[r]->() RETURN count(r) as total")
            .await?;

        println!("\nGrafeo:");
        println!("  ZeroClaw nodes: {:?}", zeroclaw_nodes);
        println!("  Document nodes: {:?}", doc_nodes);
        println!("  Total relationships: {:?}", all_rels);
    }

    // Check Qdrant
    if status.qdrant {
        let client = QdrantTestClient::new();
        let point_count = client.point_count("zeroclaw_default").await.unwrap_or(0);
        let test_count = client.point_count("project_test_e2e").await.unwrap_or(0);

        println!("\nQdrant:");
        println!("  zeroclaw_default points: {}", point_count);
        println!("  project_test_e2e points: {}", test_count);
    }

    // Check SQLite
    let data_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("zeroclaw_data");
    if data_dir.exists() {
        use zeroclaw::memory::{Memory, SqliteMemory};
        if let Ok(memory) = SqliteMemory::new(&data_dir) {
            let count = memory.count().await.unwrap_or(0);
            println!("\nSQLite (zeroclaw_data):");
            println!("  Total entries: {}", count);
        }
    }

    println!("\n═══════════════════════════════════════════════════════════════");

    Ok(())
}
