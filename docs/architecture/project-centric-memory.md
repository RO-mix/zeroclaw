# Project-Centric Memory Architecture

This document describes the architecture of the Project-Centric Memory subsystem, a pluggable memory backend for ZeroClaw that provides multi-tenant data isolation with subgraph partitioning.

## Overview

The Project-Centric Memory backend (`backend = "project"`) enables:

- **Multi-tenant isolation**: Each user/project combination has isolated data storage
- **Subgraph partitioning**: Knowledge is organized into logical subgraphs (knowledge, cognitive, planner, documents)
- **Domain schemas**: Custom entity/relation types loaded from YAML files
- **Graceful degradation**: Offline JSON graph fallback when Grafeo is unavailable
- **External ingestion**: Integration with document processing services

## Architecture Diagram

```
┌─────────────────────────────────────────────────────────────────────┐
│                         ProjectMemory                                │
│                    (implements Memory trait)                         │
├─────────────────────────────────────────────────────────────────────┤
│                                                                      │
│  ┌──────────────────┐    ┌──────────────────┐    ┌───────────────┐ │
│  │  ProjectManager  │    │ ProjectGraphClient│    │  OfflineQueue │ │
│  │                  │    │                  │    │               │ │
│  │ - create()       │    │ - store_document │    │ - enqueue()   │ │
│  │ - activate()     │    │ - search()       │    │ - read_all()  │ │
│  │ - list_by_user() │    │ - get_document() │    │ - clear()     │ │
│  │ - delete()       │    │ - create_entity()│    │               │ │
│  └────────┬─────────┘    └────────┬─────────┘    └───────┬───────┘ │
│           │                       │                       │         │
│           ▼                       ▼                       ▼         │
│  ┌──────────────────┐    ┌──────────────────┐    ┌───────────────┐ │
│  │ NamespaceManager │    │   GrafeoClient   │    │GrafeoSyncMgr  │ │
│  │                  │    │   QdrantMemory   │    │               │ │
│  │ - qdrant_coll()  │    │                  │    │ - spawn()     │ │
│  │ - grafeo_ns()    │    │                  │    │ - try_sync()  │ │
│  │ - hash_user_id() │    │                  │    │               │ │
│  └──────────────────┘    └──────────────────┘    └───────────────┘ │
│                                                                      │
└─────────────────────────────────────────────────────────────────────┘
```

## Components

### ProjectMemory

The main entry point implementing the `Memory` trait. Registered as `backend = "project"`.

```rust
pub struct ProjectMemory {
    manager: Arc<ProjectManager>,
    active_project: RwLock<Option<Project>>,
    graph_client: RwLock<Option<Arc<ProjectGraphClient>>>,
    offline_queue: Arc<OfflineQueue>,
}
```

### ProjectManager

Manages project lifecycle and metadata persistence.

- Creates projects with default subgraphs
- Persists project configuration to disk as JSON
- Caches active projects in memory
- Lists projects by user

### NamespaceManager

Generates unique, isolated names for external storage systems.

**Qdrant Collections**: `zc_{user_hash}_{project}_{subgraph}`
**Grafeo Namespaces**: `zc_{user_hash}_{project}`
**Subgraph Labels**: `sg_{subgraph}`

### Subgraphs

Logical partitions within a project's knowledge graph:

| Subgraph | Purpose | Has Vectors |
|----------|---------|-------------|
| `knowledge` | Domain entities and relations | Yes |
| `cognitive` | Agent reasoning traces | Yes |
| `planner` | AND/OR planning trees | No |
| `documents` | Ingested document chunks | Yes |

### OfflineQueue

Stores graph operations locally when Grafeo is unavailable.

```rust
pub enum OfflineOperation {
    CreateEntity { ... },
    CreateRelation { ... },
    DeleteEntity { ... },
    StoreDocument { ... },
}
```

Operations are persisted to a JSONL file and replayed by `GrafeoSyncManager` when connectivity is restored.

### Domain Schemas

Custom schemas loaded from YAML files define entity types, relation types, and extraction hints.

Example (`schemas/court_v1.yaml`):

```yaml
id: court_v1
name: Court Case Schema
version: "1.0.0"

entity_types:
  - name: Person
    required_properties:
      - name: name
        prop_type: string
    optional_properties:
      - name: role
        prop_type: string

relation_types:
  - name: REPRESENTS
    source_types: [Person]
    target_types: [Person, Organization]

extraction_hints:
  - entity_type: Person
    keywords: ["истец", "ответчик", "судья"]
```

## Configuration

```toml
[memory]
backend = "project"

[memory.project]
enabled = true
user_id = "alice"
active_project = "court-case-001"
default_schema = "court_v1"
offline_fallback = true
storage_path = "/path/to/projects"
```

## Data Flow

### Document Ingestion

```
1. User uploads document
2. IngestionClient sends to external ingestion_service
3. Service processes, chunks, and embeds document
4. Chunks returned via gRPC/HTTP
5. ProjectGraphClient stores in "documents" subgraph
6. Vectors indexed in Qdrant collection
```

### Knowledge Retrieval

```
1. Query arrives at ProjectMemory.recall()
2. Librarian coordinates multi-subgraph search
3. Each subgraph backend returns ranked results
4. RRF fusion combines results with configurable weights
5. Final ranked list returned to agent
```

### Offline Fallback

```
1. Operation attempted on Grafeo
2. If unavailable, operation queued to OfflineQueue
3. GrafeoSyncManager periodically checks connectivity
4. When restored, replays queued operations in order
5. Queue cleared on successful sync
```

## External Services

### Ingestion Service

Located at `d:\prog\ingestion_service`, provides:

- Document parsing (PDF, DOCX, HTML)
- Semantic chunking
- Embedding generation
- OCR for scanned documents

**Endpoints**:
- HTTP API: `http://localhost:8001`
- gRPC: `localhost:50052`

### Embedding Service

Located at `d:\prog\embedding_service`, runs as Windows service.

Provides vector embeddings for text chunks.

## Testing

Unit tests cover all components:

```bash
cargo test --lib memory::project
cargo test --lib graph::schemas
cargo test --lib memory::librarian
```

Integration tests (require services):

```bash
cargo test --test integration project_memory_e2e
```

## Related (Grafeo roadmap)

- Phase 1 audit (Project vs `sota_hybrid`, strategy C / optional GraphFacade): [`grafeo-phase1-project-sota-audit.md`](grafeo-phase1-project-sota-audit.md).

## Future Work

- [ ] Full Grafeo integration with Cypher queries
- [ ] Qdrant vector storage implementation
- [ ] Entity extraction pipeline with LLM
- [ ] Cross-project knowledge sharing
- [ ] Schema migration tooling
