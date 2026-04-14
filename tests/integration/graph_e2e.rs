//! End-to-end tests for Graph subsystem.
//!
//! These tests require running Grafeo and Qdrant services:
//! - Grafeo: http://localhost:7474 (or http://grafeo:7474 in Docker)
//! - Qdrant: http://localhost:6444 (or http://qdrant_zero:6444 in Docker)
//!
//! Run with: cargo test --features graph-e2e --test integration graph_e2e -- --nocapture
//!
//! To run in Docker environment:
//! ```bash
//! docker-compose -f docker-compose.prod.yml up -d grafeo qdrant_zero
//! cargo test --features graph-e2e graph_e2e -- --test-threads=1
//! ```

use tempfile::TempDir;

use zeroclaw::config::{GrafeoConfig, GraphConfig};
use zeroclaw::graph::client::GrafeoClient;
use zeroclaw::graph::knowledge::{EntityExtractor, IngestTracker};
use zeroclaw::graph::planner::{PlannerTree, TaskNode, TreeCheckpoint, TriggerRecommendation};
use zeroclaw::graph::runtime::GraphRuntime;
use zeroclaw::graph::schemas::SchemaManager;

// ═══════════════════════════════════════════════════════════════════════════════
// Test Configuration
// ═══════════════════════════════════════════════════════════════════════════════

fn grafeo_url() -> String {
    std::env::var("GRAFEO_URL").unwrap_or_else(|_| "http://localhost:7474".to_string())
}

fn test_grafeo_config() -> GrafeoConfig {
    GrafeoConfig {
        enabled: true,
        url: grafeo_url(),
        namespace: "zeroclaw_test".to_string(),
        ..Default::default()
    }
}

fn test_graph_config() -> GraphConfig {
    let mut g = GraphConfig::default();
    g.enabled = true;
    g.knowledge = zeroclaw::config::GraphKnowledgeConfig {
        enabled: true,
        schema: "open".to_string(),
        retrieval: zeroclaw::config::GraphRetrievalConfig {
            vector_top_k: 50,
            score_cutoff: 0.3,
            graph_hops: 2,
            final_top_k: 10,
            topology_boost: 0.1,
        },
        resolution: zeroclaw::config::EntityResolutionConfig {
            enabled: true,
            similarity_threshold: 0.85,
            strategy: zeroclaw::config::MergeStrategy::Update,
        },
    };
    g.planner = zeroclaw::config::GraphPlannerConfig {
        enabled: true,
        max_depth: 10,
        max_retries: 3,
        checkpoint_enabled: true,
        ..Default::default()
    };
    g.tasks = zeroclaw::config::GraphTasksConfig {
        clustering_enabled: true,
        distillation_enabled: true,
        ..Default::default()
    };
    g
}

// ═══════════════════════════════════════════════════════════════════════════════
// Helper: Check if Grafeo is available
// ═══════════════════════════════════════════════════════════════════════════════

async fn grafeo_available() -> bool {
    let client = reqwest::Client::new();
    let url = format!("{}/", grafeo_url());
    match client
        .get(&url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success() || resp.status().as_u16() == 404,
        Err(_) => false,
    }
}

macro_rules! skip_if_grafeo_unavailable {
    () => {
        if !grafeo_available().await {
            eprintln!("SKIPPED: Grafeo not available at {}", grafeo_url());
            return;
        }
    };
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 1: Grafeo Health Check
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_grafeo_health_check() {
    skip_if_grafeo_unavailable!();

    let config = test_grafeo_config();
    let client = GrafeoClient::new(&config).expect("Failed to create GrafeoClient");

    let health = client.health_check().await;
    println!("Grafeo health check: {:?}", health);

    assert!(
        health.is_ok(),
        "Grafeo health check failed: {:?}",
        health.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 2: GrafeoClient Basic Operations
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_grafeo_client_operations() {
    skip_if_grafeo_unavailable!();

    let config = test_grafeo_config();
    let client = GrafeoClient::new(&config).expect("Failed to create GrafeoClient");

    // Create a test entity
    let entity = zeroclaw::graph::client::GraphEntity {
        id: format!("test_entity_{}", uuid::Uuid::new_v4()),
        name: "Test Entity".to_string(),
        entity_type: "TestType".to_string(),
        properties: serde_json::json!({"test_key": "test_value"}),
        source_chunk_ids: vec!["chunk_1".to_string()],
    };

    let create_result = client.create_entity(&entity).await;
    println!("Create entity result: {:?}", create_result);

    // Get stats
    let stats = client.get_stats().await;
    println!("Graph stats: {:?}", stats);

    // Clean up - delete the test entity
    if create_result.is_ok() {
        let delete_result = client.delete_entity(&entity.id).await;
        println!("Delete entity result: {:?}", delete_result);
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 3: Schema Manager Initialization
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_schema_manager_initialization() {
    let manager =
        SchemaManager::new("open").expect("Failed to create SchemaManager with 'open' schema");

    let entity_types = manager.all_entity_types();
    println!("Entity types: {:?}", entity_types);
    assert!(!entity_types.is_empty(), "Schema should have entity types");

    let relation_types = manager.all_relation_types();
    println!("Relation types: {:?}", relation_types);
    assert!(
        !relation_types.is_empty(),
        "Schema should have relation types"
    );

    // Test planner schema
    let planner_manager = SchemaManager::new("planner")
        .expect("Failed to create SchemaManager with 'planner' schema");
    let planner_types = planner_manager.all_entity_types();
    assert!(
        planner_types.iter().any(|t| t.name == "Task"),
        "Planner schema should have Task type"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 4: Planner Tree Operations
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_planner_tree_create_and_expand() {
    let mut tree = PlannerTree::new("Build a web application", 10, 3);

    // Set root goal
    let _root = tree.set_root(TaskNode::new_goal("Build a web application"));

    // Add child tasks
    let frontend = TaskNode::new_and("Implement frontend");
    let backend = TaskNode::new_and("Implement backend");
    let deploy = TaskNode::new_and("Deploy application");

    let root_id = tree.root().expect("Should have root");
    tree.add_child(root_id, frontend)
        .expect("Should add frontend");
    tree.add_child(root_id, backend)
        .expect("Should add backend");
    tree.add_child(root_id, deploy).expect("Should add deploy");

    // Check tree stats
    let stats = tree.stats();
    println!("Tree stats: {:?}", stats);
    assert_eq!(
        stats.total_nodes, 4,
        "Should have 4 nodes (root + 3 children)"
    );

    // Export to JSON
    let json = tree.to_json().expect("Should export to JSON");
    println!(
        "Tree JSON: {}",
        serde_json::to_string_pretty(&json).unwrap()
    );
    assert!(json.get("id").is_some(), "JSON should have id");
    assert!(json.get("name").is_some(), "JSON should have name");
    assert_eq!(
        json.get("node_type").and_then(|v| v.as_str()),
        Some("goal"),
        "Root should be goal type"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 5: Planner Checkpoint Persistence
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_planner_checkpoint_persistence() {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let db_path = temp_dir.path().join("planner_test.db");

    // Create and save a tree
    let mut tree = PlannerTree::new("Test persistence", 10, 3);
    tree.set_root(TaskNode::new_goal("Test persistence"));
    let tree_id = tree.id.clone();

    {
        let checkpoint = TreeCheckpoint::new(&db_path).expect("Failed to create checkpoint");
        checkpoint.save(&tree).expect("Failed to save tree");

        let trees = checkpoint.list_trees().expect("Failed to list trees");
        println!("Saved trees: {:?}", trees);
        assert!(
            trees.iter().any(|info| info.tree_id == tree_id),
            "Should find saved tree"
        );
    }

    // Load the tree in a new checkpoint instance
    {
        let checkpoint = TreeCheckpoint::new(&db_path).expect("Failed to reopen checkpoint");
        let loaded = checkpoint.load(&tree_id).expect("Failed to load tree");
        assert!(loaded.is_some(), "Should load saved tree");

        let loaded_json = loaded.unwrap();
        // The loaded JSON is the root node, not the tree metadata
        assert!(
            loaded_json.get("id").is_some(),
            "Loaded tree should have node ID"
        );
        assert_eq!(
            loaded_json.get("name").and_then(|v| v.as_str()),
            Some("Test persistence"),
            "Loaded tree should have same name"
        );
        assert_eq!(
            loaded_json.get("node_type").and_then(|v| v.as_str()),
            Some("goal"),
            "Root should be goal type"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 6: Incremental Indexing Tracker
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_incremental_indexing_tracker() {
    let mut tracker = IngestTracker::new();

    let content1 = "This is the first document about Rust programming.";
    let content2 = "This is the second document about Python.";
    let content1_modified = "This is the MODIFIED first document about Rust programming.";

    // Compute hashes
    let hash1 = IngestTracker::compute_hash(content1);
    let hash2 = IngestTracker::compute_hash(content2);

    // First indexing - should need reindex
    assert!(
        tracker.needs_reindex("doc1", content1),
        "New document should need indexing"
    );
    assert!(
        tracker.needs_reindex("doc2", content2),
        "New document should need indexing"
    );

    // Record indexed (pass hash, not content)
    tracker.record_indexed(
        "doc1",
        &hash1,
        vec!["chunk1".to_string()],
        vec!["entity1".to_string()],
    );
    tracker.record_indexed(
        "doc2",
        &hash2,
        vec!["chunk2".to_string()],
        vec!["entity2".to_string()],
    );

    // Same content - should NOT need reindex
    assert!(
        !tracker.needs_reindex("doc1", content1),
        "Unchanged document should not need reindexing"
    );
    assert!(
        !tracker.needs_reindex("doc2", content2),
        "Unchanged document should not need reindexing"
    );

    // Modified content - SHOULD need reindex
    assert!(
        tracker.needs_reindex("doc1", content1_modified),
        "Modified document should need reindexing"
    );

    // Check document count
    assert_eq!(
        tracker.document_count(),
        2,
        "Should have 2 tracked documents"
    );

    // Get IDs to delete for modified document
    let (chunk_ids, entity_ids) = tracker.get_ids_to_delete("doc1");
    println!(
        "IDs to delete - chunks: {:?}, entities: {:?}",
        chunk_ids, entity_ids
    );
    assert!(
        !chunk_ids.is_empty() || !entity_ids.is_empty(),
        "Should have IDs to delete for existing document"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 7: Entity Extractor (Mock)
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "EntityExtractor::extract requires a dyn Provider; wire a stub provider to assert JSON extraction"]
async fn test_entity_extractor_basic() {
    let _extractor = EntityExtractor::new(zeroclaw::graph::knowledge::ExtractorConfig::default());
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 8: GraphRuntime Initialization (requires Grafeo)
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_graph_runtime_initialization() {
    skip_if_grafeo_unavailable!();

    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let graph_config = test_graph_config();
    let grafeo_config = test_grafeo_config();

    let runtime = GraphRuntime::new(
        &graph_config,
        &grafeo_config,
        None, // No embedding provider for this test
        &temp_dir.path().to_path_buf(),
    )
    .await;

    println!(
        "GraphRuntime initialization: {:?}",
        runtime.as_ref().map(|_| "OK")
    );

    assert!(
        runtime.is_ok(),
        "GraphRuntime should initialize: {:?}",
        runtime.err()
    );

    let runtime = runtime.unwrap();

    // Check health
    let healthy = runtime.is_healthy().await;
    println!("Runtime healthy: {:?}", healthy);

    // Get stats
    let stats = runtime.stats().await;
    println!("Runtime stats: {:?}", stats);
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 9: Full GraphRAG Cycle (requires Grafeo)
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_graphrag_full_cycle() {
    skip_if_grafeo_unavailable!();

    let config = test_grafeo_config();
    let client = GrafeoClient::new(&config).expect("Failed to create GrafeoClient");

    // Create test entities
    let entity1 = zeroclaw::graph::client::GraphEntity {
        id: format!("e2e_person_{}", uuid::Uuid::new_v4()),
        name: "Alice Johnson".to_string(),
        entity_type: "Person".to_string(),
        properties: serde_json::json!({"role": "Engineer", "department": "R&D"}),
        source_chunk_ids: vec!["e2e_chunk_1".to_string()],
    };

    let entity2 = zeroclaw::graph::client::GraphEntity {
        id: format!("e2e_org_{}", uuid::Uuid::new_v4()),
        name: "TechCorp".to_string(),
        entity_type: "Organization".to_string(),
        properties: serde_json::json!({"industry": "Technology", "size": "Large"}),
        source_chunk_ids: vec!["e2e_chunk_1".to_string()],
    };

    // Create entities
    let r1 = client.create_entity(&entity1).await;
    let r2 = client.create_entity(&entity2).await;
    println!("Created entities: {:?}, {:?}", r1, r2);
    r1.expect("create_entity entity1 must succeed (Grafeo Cypher params wire format)");
    r2.expect("create_entity entity2 must succeed");

    // Create relationship
    let relation = zeroclaw::graph::client::GraphRelation {
        id: format!("e2e_rel_{}", uuid::Uuid::new_v4()),
        source_id: entity1.id.clone(),
        target_id: entity2.id.clone(),
        relation_type: "WORKS_FOR".to_string(),
        properties: serde_json::json!({"since": "2020"}),
    };

    let r3 = client.create_relation(&relation).await;
    println!("Created relation: {:?}", r3);
    r3.expect("create_relation must succeed");

    // Query - hybrid search
    let search_results = client.hybrid_search("Alice Engineer", None, 5).await;
    println!("Search results: {:?}", search_results);
    let hits = search_results.expect("hybrid_search must succeed");
    assert!(
        !hits.is_empty(),
        "hybrid_search should return at least one hit for seeded entities"
    );

    // Get neighbors
    let neighbors = client.k_hop_neighbors(&entity1.id, 1).await;
    println!("Neighbors of Alice: {:?}", neighbors);
    neighbors.expect("k_hop_neighbors must succeed");

    // Cleanup
    client
        .delete_entity(&entity1.id)
        .await
        .expect("delete_entity entity1");
    client
        .delete_entity(&entity2.id)
        .await
        .expect("delete_entity entity2");
    println!("Cleanup completed");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test 10: Planner Auto-Trigger Analysis
// ═══════════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_planner_auto_trigger() {
    use zeroclaw::graph::config_traits::AutoTriggerConfigView;
    use zeroclaw::graph::planner::PlannerAutoTrigger;

    let view = AutoTriggerConfigView {
        enabled: true,
        suggested_threshold: 0.3,
        required_threshold: 0.6,
        confirm_suggested: true,
        auto_invoke_required: true,
    };

    let trigger = PlannerAutoTrigger::from_view(&view);

    // Simple task - should NOT trigger
    let simple = trigger
        .analyze("Send an email to John")
        .expect("Analysis should succeed");
    println!("Simple task analysis: {:?}", simple);
    assert_eq!(
        simple.recommendation,
        TriggerRecommendation::NotNeeded,
        "Simple task should not need planner"
    );

    // Complex task with keywords - SHOULD trigger
    let complex = trigger.analyze("Plan and decompose the following: Build a complete e-commerce platform with user authentication, product catalog, shopping cart, and payment integration").expect("Analysis should succeed");
    println!("Complex task analysis: {:?}", complex);
    assert!(
        complex.recommendation != TriggerRecommendation::NotNeeded,
        "Complex task should trigger planner"
    );

    // Multi-step task - SHOULD suggest
    let multi_step = trigger.analyze("First, create the database schema. Then, implement the API endpoints. After that, build the frontend. Finally, deploy to production.").expect("Analysis should succeed");
    println!("Multi-step task analysis: {:?}", multi_step);
    assert!(multi_step.complexity.step_count > 0, "Should detect steps");
}
