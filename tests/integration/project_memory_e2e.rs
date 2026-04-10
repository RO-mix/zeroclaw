//! End-to-end tests for Project-Centric Memory subsystem.
//!
//! These tests validate the full lifecycle of project memory operations,
//! including project creation, document ingestion, graph operations,
//! and offline fallback behavior.

use anyhow::Result;
use std::path::PathBuf;
use tempfile::TempDir;

/// Test helper to create a temporary workspace directory.
fn create_temp_workspace() -> Result<TempDir> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join("projects"))?;
    Ok(dir)
}

/// Test: Project creation and activation lifecycle.
#[tokio::test]
async fn test_project_lifecycle() -> Result<()> {
    use zeroclaw::memory::project::{Project, ProjectManager};

    let temp_dir = create_temp_workspace()?;
    let storage_root = temp_dir.path().to_path_buf();

    let manager = ProjectManager::new(&storage_root, "default".into())?;

    // Create a new project
    let project = manager.create("user_123", "Test Project", "default").await?;
    assert!(!project.id.is_empty());
    assert_eq!(project.user_id, "user_123");
    assert_eq!(project.schema_id, "default");

    // Verify project was persisted
    let project_file = storage_root
        .join("user_123")
        .join(&project.id)
        .join("project.json");
    assert!(project_file.exists(), "Project file should be created");

    // Activate the project
    let activated = manager.activate("user_123", &project.id).await?;
    assert_eq!(activated.id, project.id);

    // List projects for user
    let projects = manager.list_by_user("user_123");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, project.id);

    // Delete the project
    manager.delete("user_123", &project.id).await?;
    let projects_after = manager.list_by_user("user_123");
    assert!(projects_after.is_empty());

    Ok(())
}

/// Test: Namespace generation for multi-tenancy isolation.
#[test]
fn test_namespace_isolation() {
    use zeroclaw::memory::project::NamespaceManager;

    let ns = NamespaceManager::new("zc");

    // Different users should get different namespaces
    let user1_coll = ns.qdrant_collection("user_1", "project_a", Some("knowledge"));
    let user2_coll = ns.qdrant_collection("user_2", "project_a", Some("knowledge"));
    assert_ne!(user1_coll, user2_coll, "Different users should have different collections");

    // Same user, different projects
    let proj_a = ns.qdrant_collection("user_1", "project_a", Some("knowledge"));
    let proj_b = ns.qdrant_collection("user_1", "project_b", Some("knowledge"));
    assert_ne!(proj_a, proj_b, "Different projects should have different collections");

    // Same user, same project, different subgraphs
    let sg_knowledge = ns.qdrant_collection("user_1", "project_a", Some("knowledge"));
    let sg_cognitive = ns.qdrant_collection("user_1", "project_a", Some("cognitive"));
    assert_ne!(sg_knowledge, sg_cognitive, "Different subgraphs should have different collections");

    // Grafeo namespace consistency
    let grafeo_ns = ns.grafeo_namespace("user_1", "project_a");
    assert!(grafeo_ns.starts_with("zc_"), "Grafeo namespace should have prefix");
    assert!(grafeo_ns.contains("project_a"), "Grafeo namespace should contain project id");
}

/// Test: Subgraph definitions and default set.
#[test]
fn test_subgraph_definitions() {
    use zeroclaw::memory::project::{Subgraph, SubgraphType};

    let defaults = Subgraph::default_set();
    assert!(!defaults.is_empty(), "Should have default subgraphs");

    // Verify expected subgraph types exist
    let ids: Vec<&str> = defaults.iter().map(|s| s.id.as_str()).collect();
    assert!(ids.contains(&"knowledge"), "Should have knowledge subgraph");
    assert!(ids.contains(&"cognitive"), "Should have cognitive subgraph");
    assert!(ids.contains(&"planner"), "Should have planner subgraph");
    assert!(ids.contains(&"documents"), "Should have documents subgraph");

    // Verify knowledge subgraph has vectors
    let knowledge = defaults.iter().find(|s| s.id == "knowledge").unwrap();
    assert!(knowledge.has_vectors, "Knowledge subgraph should have vectors");
}

/// Test: Offline queue operations for graceful degradation.
#[tokio::test]
async fn test_offline_queue_operations() -> Result<()> {
    use zeroclaw::memory::project::{OfflineOperation, OfflineQueue};

    let temp_dir = create_temp_workspace()?;
    let queue_path = temp_dir.path().join("offline_queue.jsonl");

    let queue = OfflineQueue::new(queue_path.clone());

    // Initially empty
    assert!(!queue.has_pending(), "Queue should be empty initially");

    // Enqueue some operations
    queue.enqueue(OfflineOperation::store_document(
        "doc_1",
        "Test document content",
        "documents",
    ))?;

    queue.enqueue(OfflineOperation::create_entity(
        "entity_1",
        "Person",
        "John Doe",
        serde_json::json!({"role": "test"}),
        "knowledge",
    ))?;

    // Verify pending operations
    assert!(queue.has_pending(), "Queue should have pending operations");

    // Read all operations
    let ops = queue.read_all()?;
    assert_eq!(ops.len(), 2, "Should have 2 queued operations");

    // Clear the queue
    queue.clear()?;
    assert!(!queue.has_pending(), "Queue should be empty after clear");

    Ok(())
}

/// Test: Domain schema loading from YAML.
#[test]
fn test_domain_schema_loading() -> Result<()> {
    use zeroclaw::graph::schemas::{DomainSchema, DomainSchemaWrapper, GraphSchema};

    let yaml = r#"
id: test_schema
name: Test Schema
version: "1.0.0"
entity_types:
  - name: Document
    description: A document entity
    required_properties:
      - name: title
        prop_type: string
    optional_properties:
      - name: author
        prop_type: string
relation_types:
  - name: REFERENCES
    source_types: [Document]
    target_types: [Document]
    description: Document references another document
extraction_hints: []
"#;

    let schema = DomainSchema::from_yaml(yaml).map_err(|e| anyhow::anyhow!("{}", e))?;
    assert_eq!(schema.id, "test_schema");
    assert_eq!(schema.entity_types.len(), 1);
    assert_eq!(schema.relation_types.len(), 1);

    // Wrap and validate
    let wrapper = DomainSchemaWrapper::new(schema);
    assert_eq!(wrapper.name(), "Test Schema");

    // Verify entity types
    let entity_types = wrapper.entity_types();
    assert!(entity_types.iter().any(|e| e.name == "Document"));

    // Verify relation types
    let relation_types = wrapper.relation_types();
    assert!(relation_types.iter().any(|r| r.name == "REFERENCES"));

    Ok(())
}

/// Test: Librarian multi-subgraph search configuration.
#[test]
fn test_librarian_config() {
    use zeroclaw::memory::librarian::LibrarianConfig;

    let mut config = LibrarianConfig::default();

    // Set subgraph weights
    config = config
        .with_subgraph_weight("knowledge", 1.5)
        .with_subgraph_weight("cognitive", 1.0)
        .with_subgraph_weight("documents", 0.8);

    assert_eq!(config.weight_for("knowledge"), 1.5);
    assert_eq!(config.weight_for("cognitive"), 1.0);
    assert_eq!(config.weight_for("documents"), 0.8);
    assert_eq!(config.weight_for("unknown"), 1.0); // Default weight

    // Set default subgraphs
    config = config.with_default_subgraphs(vec!["knowledge".into(), "documents".into()]);
    assert_eq!(config.default_subgraphs.len(), 2);
}

/// Test: RRF fusion algorithm.
#[test]
fn test_rrf_fusion() {
    use zeroclaw::memory::librarian::{fuse_weighted_lists, LibrarianConfig};

    let config = LibrarianConfig::default().with_top_n(10);

    // Create ranked lists from different sources
    let list1 = vec![
        ("doc_a".to_string(), 0.9),
        ("doc_b".to_string(), 0.7),
        ("doc_c".to_string(), 0.5),
    ];

    let list2 = vec![
        ("doc_b".to_string(), 0.95),
        ("doc_d".to_string(), 0.8),
        ("doc_a".to_string(), 0.6),
    ];

    let weighted_lists = vec![(list1, 1.0), (list2, 1.0)];

    let fused = fuse_weighted_lists(&weighted_lists, &config);

    // doc_b should rank high (appears in both lists with high scores)
    assert!(!fused.is_empty());
    let doc_ids: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
    assert!(doc_ids.contains(&"doc_a"));
    assert!(doc_ids.contains(&"doc_b"));
}

/// Test: Court schema loading from file.
#[test]
fn test_court_schema_loading() -> Result<()> {
    use zeroclaw::graph::schemas::SchemaManager;

    let mut manager = SchemaManager::new("open").map_err(|e| anyhow::anyhow!("{}", e))?;

    // Load court_v1 schema
    let schema_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas/court_v1.yaml");

    if schema_path.exists() {
        let schema_id = manager.register_yaml(&schema_path).map_err(|e| anyhow::anyhow!("{}", e))?;
        assert_eq!(schema_id, "court_v1");

        // Verify schema is registered
        let schema = manager.get("court_v1");
        assert!(schema.is_some(), "Court schema should be registered");

        let schema = schema.unwrap();
        assert_eq!(schema.name(), "Court Case Schema");

        // Verify entity types
        let entity_types = schema.entity_types();
        let entity_names: Vec<&str> = entity_types.iter().map(|e| e.name.as_str()).collect();
        assert!(entity_names.contains(&"Person"), "Should have Person entity");
        assert!(entity_names.contains(&"Document"), "Should have Document entity");
        assert!(entity_names.contains(&"CourtCase"), "Should have CourtCase entity");
    } else {
        println!("Skipping court schema test - schema file not found");
    }

    Ok(())
}

/// Integration test: Full project workflow (requires services).
#[tokio::test]
#[ignore = "Requires Grafeo and Qdrant services"]
async fn test_full_project_workflow() -> Result<()> {
    use zeroclaw::memory::project::{ProjectGraphClient, Project, ProjectManager, OfflineQueue};
    use std::sync::Arc;

    let temp_dir = create_temp_workspace()?;
    let storage_root = temp_dir.path().to_path_buf();

    // Create project manager
    let manager = ProjectManager::new(&storage_root, "default".into())?;

    // Create a test project
    let project = manager.create("test_user", "Workflow Test", "default").await?;

    // Create offline queue
    let offline_queue = Arc::new(OfflineQueue::new(
        storage_root.join("offline_queue.jsonl"),
    ));

    // Create graph client
    let client = ProjectGraphClient::new(
        "test_user",
        &project.id,
        &project,
        offline_queue.clone(),
    )
    .await?;

    // Store a document
    client
        .store_document("test_doc_1", "This is a test document about Rust programming.", "documents")
        .await?;

    // Retrieve the document (note: currently returns None as Grafeo integration is TODO)
    let _retrieved = client.get_document("test_doc_1").await?;

    // List documents
    let _docs = client.list_documents(10, 0).await?;

    // Delete the document
    client.delete_document("test_doc_1").await?;

    Ok(())
}

/// Integration test: Ingestion service connectivity via gRPC.
#[tokio::test]
#[ignore = "Requires ingestion service running with gRPC"]
#[cfg(feature = "graph-grpc")]
async fn test_ingestion_service_grpc() -> Result<()> {
    use zeroclaw::ingest::client::IngestionClient;

    let client = IngestionClient::connect("http://localhost:50052").await?;

    // Check health via gRPC
    let healthy = client.health_check().await?;
    assert!(healthy, "Ingestion service should be healthy");

    Ok(())
}

/// Integration test: Ingestion service via HTTP API.
#[tokio::test]
#[ignore = "Requires ingestion service running"]
async fn test_ingestion_service_http() -> Result<()> {
    // Test HTTP health endpoint
    let client = reqwest::Client::new();
    let resp = client
        .get("http://localhost:8001/v1/health")
        .send()
        .await?;

    assert!(resp.status().is_success(), "Health check should succeed");

    let body: serde_json::Value = resp.json().await?;
    assert_eq!(body["status"], "ok", "Status should be ok");

    Ok(())
}
