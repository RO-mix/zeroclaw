# Project-Centric Memory Usage Guide

This guide explains how to configure and use the Project-Centric Memory backend in ZeroClaw.

## Quick Start

### 1. Enable Project Memory Backend

In your `zeroclaw.toml`:

```toml
[memory]
backend = "project"

[memory.project]
enabled = true
user_id = "your_user_id"
active_project = "my-first-project"
default_schema = "open"
offline_fallback = true
```

### 2. Create a Project

Projects are created automatically when activated, or you can use the API:

```rust
use zeroclaw::memory::project::{ProjectManager, Project};

let manager = ProjectManager::new(&storage_path, "open".into())?;
let project = manager.create("user_id", "My Project", "open").await?;
```

### 3. Store and Retrieve Data

```rust
use zeroclaw::memory::traits::Memory;

// Store a document
memory.store("doc_key", "Document content here", MemoryCategory::Document, None).await?;

// Recall similar documents
let results = memory.recall("search query", 10, None, None, None).await?;

// Get specific document
let doc = memory.get("doc_key").await?;
```

## Configuration Options

### `[memory.project]` Section

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `enabled` | bool | false | Enable project memory backend |
| `user_id` | string | None | User ID for namespace isolation |
| `active_project` | string | None | Project to activate on startup |
| `default_schema` | string | "open" | Default schema for new projects |
| `offline_fallback` | bool | true | Queue operations when Grafeo unavailable |
| `storage_path` | path | `{workspace}/projects` | Local storage directory |

## Working with Subgraphs

Each project has four default subgraphs:

### Knowledge Subgraph
For domain entities and their relationships.

```rust
client.create_entity(
    "person_1",
    "Person",
    "John Doe",
    json!({"role": "plaintiff"}),
    "knowledge"
).await?;
```

### Cognitive Subgraph
For agent reasoning traces and observations.

```rust
client.store_document(
    "observation_1",
    "User prefers detailed explanations",
    "cognitive"
).await?;
```

### Planner Subgraph
For AND/OR planning trees (no vector embeddings).

### Documents Subgraph
For ingested document chunks with embeddings.

```rust
client.store_document(
    "chunk_1",
    "First paragraph of the document...",
    "documents"
).await?;
```

## Custom Domain Schemas

### Creating a Schema

Create a YAML file in `schemas/`:

```yaml
# schemas/my_domain.yaml
id: my_domain_v1
name: My Domain Schema
version: "1.0.0"

entity_types:
  - name: Customer
    description: A customer entity
    required_properties:
      - name: name
        prop_type: string
      - name: email
        prop_type: string
    optional_properties:
      - name: phone
        prop_type: string

relation_types:
  - name: PURCHASED
    source_types: [Customer]
    target_types: [Product]
    description: Customer purchased a product

extraction_hints:
  - entity_type: Customer
    keywords: ["customer", "client", "buyer"]
    patterns: ["\\b[A-Z][a-z]+ [A-Z][a-z]+\\b"]
```

### Registering the Schema

```rust
use zeroclaw::graph::schemas::SchemaManager;

let mut manager = SchemaManager::new("open")?;
manager.register_yaml(Path::new("schemas/my_domain.yaml"))?;
```

### Creating a Project with Custom Schema

```rust
let project = manager.create("user_id", "My Project", "my_domain_v1").await?;
```

## Offline Mode

When Grafeo is unavailable, operations are queued locally:

```rust
// Operations automatically queue when Grafeo is down
client.store_document("key", "content", "documents").await?;

// Check if there are pending operations
if offline_queue.has_pending() {
    println!("Operations queued for sync");
}

// Manually trigger sync (normally handled by GrafeoSyncManager)
sync_manager.try_sync().await?;
```

## Multi-Subgraph Search

The Librarian coordinates searches across subgraphs:

```rust
use zeroclaw::memory::librarian::{Librarian, LibrarianConfig};

let config = LibrarianConfig::default()
    .with_subgraph_weight("knowledge", 1.5)
    .with_subgraph_weight("documents", 1.0)
    .with_default_subgraphs(vec!["knowledge".into(), "documents".into()]);

let librarian = Librarian::new(config);
librarian.add_backend(Arc::new(my_backend));

let results = librarian.search("query", 10).await?;
```

## Ingestion Service Integration

### Starting the Service

```bash
cd d:\prog\ingestion_service
docker-compose up -d
```

### Checking Health

```bash
curl http://localhost:8001/v1/health
# {"status":"ok","redis_connected":true,"version":"1.8.0"}
```

### Processing Documents

```rust
use zeroclaw::ingest::client::{IngestionClient, IngestOptions};

let client = IngestionClient::connect("http://localhost:50052").await?;

let options = IngestOptions::with_embeddings("text-embedding-3-small");
let job_id = client.process_document(&file_path, options).await?;

// Poll for completion
loop {
    let status = client.get_job_status(&job_id).await?;
    if status.is_ready {
        break;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
}

// Get results
let result = client.get_result(&job_id).await?;
for chunk in result.chunks {
    println!("Chunk: {}", chunk.text);
}
```

## Best Practices

### 1. Use Meaningful Project Names
Projects are identified by sanitized names. Use descriptive names:
- Good: "court-case-2024-001", "research-paper-analysis"
- Bad: "test", "project1"

### 2. Choose Appropriate Schemas
- Use `open` for general-purpose knowledge graphs
- Use `planner` for task planning trees
- Create custom schemas for domain-specific entities

### 3. Configure Subgraph Weights
Tune search weights based on your use case:
```rust
// Prioritize knowledge over documents
.with_subgraph_weight("knowledge", 2.0)
.with_subgraph_weight("documents", 1.0)
```

### 4. Handle Offline Mode Gracefully
Always enable `offline_fallback = true` in production to prevent data loss during Grafeo outages.

### 5. Monitor Queue Size
If the offline queue grows large, investigate Grafeo connectivity:
```rust
let pending = offline_queue.pending_count();
if pending > 1000 {
    warn!("Large offline queue: {} operations pending", pending);
}
```

## Troubleshooting

### "No active project" Error
Ensure you've activated a project before operations:
```rust
memory.activate_project("user_id", "project_id").await?;
```

### "Unknown subgraph" Error
Check that the subgraph exists in the project:
```rust
if project.has_subgraph("my_subgraph") {
    // proceed
}
```

### Ingestion Service Not Responding
1. Check Docker containers: `docker ps`
2. Check logs: `docker-compose logs ingestion-api`
3. Verify Redis is running: `docker-compose logs redis`

### Schema Validation Failures
Ensure your entities have all required properties:
```rust
// Check schema requirements
let schema = manager.get("my_schema")?;
for entity_type in schema.entity_types() {
    println!("Required: {:?}", entity_type.required_properties);
}
```
