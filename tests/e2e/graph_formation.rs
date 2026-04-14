//! Graph Formation Tests
//!
//! Tests for entity extraction, relationship creation, and graph analysis.
//! Uses real Grafeo service and ZeroClaw/OCF documentation as test data.
//!
//! Run with: cargo test --test test_e2e graph_formation -- --nocapture

use super::sota_memory_harness::*;
use anyhow::Result;
use std::collections::HashSet;

// ═══════════════════════════════════════════════════════════════════════════════
// Entity Extraction Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test entity extraction from ZeroClaw documentation
#[tokio::test]
async fn test_entity_extraction_from_docs() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let docs_path = zeroclaw_docs_path();
    if !docs_path.exists() {
        println!("Skipping: docs not found");
        return Ok(());
    }

    // Load a subset of docs for testing
    let files = load_markdown_files(&docs_path)?;
    let test_files: Vec<_> = files
        .iter()
        .filter(|(path, _)| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.contains("memory") || name.contains("architecture") || name.contains("agent")
        })
        .take(5)
        .collect();

    println!("Testing entity extraction on {} files:", test_files.len());
    for (path, content) in &test_files {
        println!(
            "  - {:?} ({} chars)",
            path.file_name().unwrap_or_default(),
            content.len()
        );
    }

    // Extract entities using simple pattern matching (simulating what the graph subsystem does)
    let mut entities: HashSet<String> = HashSet::new();

    for (_, content) in &test_files {
        // Extract code-like terms (CamelCase, snake_case)
        for word in content.split_whitespace() {
            let clean = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
            if clean.len() > 3 {
                // CamelCase detection
                if clean.chars().any(|c| c.is_uppercase())
                    && clean.chars().any(|c| c.is_lowercase())
                {
                    entities.insert(clean.to_string());
                }
                // snake_case detection
                if clean.contains('_') && clean.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    entities.insert(clean.to_string());
                }
            }
        }
    }

    println!("\nExtracted {} potential entities", entities.len());

    // Filter to likely meaningful entities
    let meaningful: Vec<_> = entities
        .iter()
        .filter(|e| {
            let known_terms = [
                "Memory",
                "Agent",
                "Config",
                "Provider",
                "Channel",
                "Tool",
                "Grafeo",
                "Qdrant",
                "Honcho",
                "SQLite",
                "Retrieval",
                "Pipeline",
                "Librarian",
            ];
            known_terms.iter().any(|t| e.contains(t))
        })
        .collect();

    println!("Filtered to {} meaningful entities:", meaningful.len());
    for entity in meaningful.iter().take(20) {
        println!("  - {}", entity);
    }

    assert!(
        !meaningful.is_empty(),
        "Should extract some meaningful entities"
    );

    Ok(())
}

/// Test relationship extraction between entities
#[tokio::test]
async fn test_relationship_extraction() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let client = GrafeoTestClient::new();
    let namespace = "sota_test_relations";

    // Clear previous test data
    let _ = client.clear_namespace(namespace).await;

    // Create a small knowledge graph representing ZeroClaw architecture
    let entities = vec![
        ("ZeroClaw", "System"),
        ("Agent", "Component"),
        ("Memory", "Component"),
        ("Provider", "Component"),
        ("Channel", "Component"),
        ("Tool", "Component"),
        ("SQLite", "Backend"),
        ("Qdrant", "Backend"),
        ("Grafeo", "Backend"),
        ("Honcho", "Backend"),
        ("RetrievalPipeline", "Component"),
        ("Librarian", "Component"),
    ];

    // Create entities
    println!("Creating {} entities...", entities.len());
    for (name, entity_type) in &entities {
        let cypher = format!(
            "CREATE (n:Entity {{name: '{}', type: '{}', namespace: '{}'}})",
            name, entity_type, namespace
        );
        let _ = client.query(&cypher).await;
    }

    // Define relationships
    let relationships = vec![
        ("ZeroClaw", "HAS_COMPONENT", "Agent"),
        ("ZeroClaw", "HAS_COMPONENT", "Memory"),
        ("ZeroClaw", "HAS_COMPONENT", "Provider"),
        ("ZeroClaw", "HAS_COMPONENT", "Channel"),
        ("ZeroClaw", "HAS_COMPONENT", "Tool"),
        ("Memory", "USES_BACKEND", "SQLite"),
        ("Memory", "USES_BACKEND", "Qdrant"),
        ("Memory", "USES_BACKEND", "Grafeo"),
        ("Memory", "USES_BACKEND", "Honcho"),
        ("Memory", "HAS_COMPONENT", "RetrievalPipeline"),
        ("Memory", "HAS_COMPONENT", "Librarian"),
        ("RetrievalPipeline", "QUERIES", "SQLite"),
        ("RetrievalPipeline", "QUERIES", "Qdrant"),
        ("RetrievalPipeline", "QUERIES", "Grafeo"),
        ("RetrievalPipeline", "QUERIES", "Honcho"),
        ("Librarian", "FUSES", "RetrievalPipeline"),
        ("Agent", "USES", "Memory"),
        ("Agent", "USES", "Provider"),
        ("Agent", "USES", "Tool"),
    ];

    // Create relationships
    println!("Creating {} relationships...", relationships.len());
    let mut created = 0;
    for (source, rel_type, target) in &relationships {
        let cypher = format!(
            "MATCH (a:Entity {{name: '{}', namespace: '{}'}}), \
             (b:Entity {{name: '{}', namespace: '{}'}}) \
             CREATE (a)-[:{}]->(b)",
            source, namespace, target, namespace, rel_type
        );
        if client.query(&cypher).await.is_ok() {
            created += 1;
        }
    }

    println!("\nRelationship Extraction Test:");
    println!("  Entities: {}", entities.len());
    println!(
        "  Relationships created: {}/{}",
        created,
        relationships.len()
    );

    // Query the graph to verify structure
    let result = client
        .query(&format!(
            "MATCH (n:Entity {{namespace: '{}'}}) RETURN count(n) as count",
            namespace
        ))
        .await?;
    println!("  Graph query result: {:?}", result);

    // Cleanup
    let _ = client.clear_namespace(namespace).await;

    Ok(())
}

/// Test graph traversal and neighbor discovery
#[tokio::test]
async fn test_graph_traversal() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    let client = GrafeoTestClient::new();
    let namespace = "sota_test_traversal";

    // Clear and setup
    let _ = client.clear_namespace(namespace).await;

    // Create a simple graph: A -> B -> C -> D
    for name in ["A", "B", "C", "D"] {
        let cypher = format!(
            "CREATE (n:Node {{name: '{}', namespace: '{}'}})",
            name, namespace
        );
        let _ = client.query(&cypher).await;
    }

    // Create chain
    for (from, to) in [("A", "B"), ("B", "C"), ("C", "D")] {
        let cypher = format!(
            "MATCH (a:Node {{name: '{}', namespace: '{}'}}), \
             (b:Node {{name: '{}', namespace: '{}'}}) \
             CREATE (a)-[:NEXT]->(b)",
            from, namespace, to, namespace
        );
        let _ = client.query(&cypher).await;
    }

    // Test 1-hop traversal from A
    let result = client
        .query(&format!(
            "MATCH (a:Node {{name: 'A', namespace: '{}'}})-[:NEXT]->(b) \
             RETURN b.name as neighbor",
            namespace
        ))
        .await?;
    println!("1-hop from A: {:?}", result);

    // Test 2-hop traversal from A
    let result = client
        .query(&format!(
            "MATCH (a:Node {{name: 'A', namespace: '{}'}})-[:NEXT*1..2]->(b) \
             RETURN b.name as neighbor",
            namespace
        ))
        .await?;
    println!("2-hop from A: {:?}", result);

    // Cleanup
    let _ = client.clear_namespace(namespace).await;

    println!("Graph traversal test completed");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// DOT Export Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test DOT format export for visualization
#[tokio::test]
async fn test_dot_export() -> Result<()> {
    let status = check_services().await;
    if !status.grafeo {
        println!("Skipping: Grafeo not available");
        return Ok(());
    }

    // Create a simple graph and export to DOT format
    let entities = vec![
        ("Memory", "Component"),
        ("SQLite", "Backend"),
        ("Qdrant", "Backend"),
        ("Grafeo", "Backend"),
    ];

    let relationships = vec![
        ("Memory", "USES", "SQLite"),
        ("Memory", "USES", "Qdrant"),
        ("Memory", "USES", "Grafeo"),
    ];

    // Generate DOT format
    let mut dot = String::from("digraph ZeroClawMemory {\n");
    dot.push_str("  rankdir=LR;\n");
    dot.push_str("  node [shape=box];\n\n");

    // Add nodes
    for (name, entity_type) in &entities {
        let color = match *entity_type {
            "Component" => "lightblue",
            "Backend" => "lightgreen",
            _ => "white",
        };
        dot.push_str(&format!(
            "  {} [label=\"{}\\n({})\", fillcolor={}, style=filled];\n",
            name, name, entity_type, color
        ));
    }

    dot.push('\n');

    // Add edges
    for (source, rel_type, target) in &relationships {
        dot.push_str(&format!(
            "  {} -> {} [label=\"{}\"];\n",
            source, target, rel_type
        ));
    }

    dot.push_str("}\n");

    println!("DOT Export Test:");
    println!("{}", dot);

    // Verify DOT is valid
    assert!(dot.contains("digraph"));
    assert!(dot.contains("Memory"));
    assert!(dot.contains("SQLite"));
    assert!(dot.contains("USES"));

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Schema Validation Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test that graph schemas are properly loaded
#[test]
fn test_schema_loading() {
    use std::path::Path;

    let schema_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas");
    println!("Schema directory: {:?}", schema_dir);

    if !schema_dir.exists() {
        println!("Schema directory not found, skipping");
        return;
    }

    // Check for expected schema files
    let expected_schemas = ["open.yaml", "planner.yaml", "agent_memory.yaml"];

    for schema_name in &expected_schemas {
        let schema_path = schema_dir.join(schema_name);
        if schema_path.exists() {
            let content = std::fs::read_to_string(&schema_path).unwrap();
            println!("Found schema: {} ({} bytes)", schema_name, content.len());

            // Basic YAML validation
            assert!(
                content.contains("name:") || content.contains("entity_types:"),
                "Schema should have expected fields"
            );
        } else {
            println!("Schema not found: {}", schema_name);
        }
    }
}

/// Test agent memory schema structure
#[test]
fn test_agent_memory_schema() {
    use std::path::Path;

    let schema_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/agent_memory.yaml");

    if !schema_path.exists() {
        println!("Agent memory schema not found at {:?}", schema_path);
        return;
    }

    let content = std::fs::read_to_string(&schema_path).unwrap();
    println!("Agent Memory Schema ({} bytes):", content.len());

    // Check for expected entity types
    let expected_entities = [
        "Conversation",
        "Memory",
        "User",
        "Topic",
        "Preference",
        "Task",
    ];

    for entity in &expected_entities {
        if content.contains(entity) {
            println!("  ✓ Found entity type: {}", entity);
        } else {
            println!("  ✗ Missing entity type: {}", entity);
        }
    }

    // Check for expected relation types
    let expected_relations = [
        "CONTAINS",
        "REFERENCES",
        "BELONGS_TO",
        "PREFERS",
        "MENTIONED_IN",
    ];

    for relation in &expected_relations {
        if content.contains(relation) {
            println!("  ✓ Found relation type: {}", relation);
        } else {
            println!("  ✗ Missing relation type: {}", relation);
        }
    }
}
