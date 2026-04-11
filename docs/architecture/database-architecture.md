# Database Architecture — ZeroClaw SOTA Memory

## Overview

ZeroClaw uses a multi-backend memory architecture with distinct databases for different purposes:

```
┌─────────────────────────────────────────────────────────────────────┐
│                         ZeroClaw Agent                              │
├─────────────────────────────────────────────────────────────────────┤
│                      Memory Subsystem                               │
│  ┌─────────────┬─────────────┬─────────────┬─────────────────────┐  │
│  │   SQLite    │   Qdrant    │   Grafeo    │      Honcho         │  │
│  │  (FTS/KV)   │  (Vectors)  │   (Graph)   │   (Cognitive)       │  │
│  └─────────────┴─────────────┴─────────────┴─────────────────────┘  │
└─────────────────────────────────────────────────────────────────────┘
```

## Databases

### 1. SQLite (Primary Persistence)

**Purpose**: Full-text search, key-value storage, session persistence

**Files**:
| File | Purpose | Location |
|------|---------|----------|
| `memory/brain.db` | Main memory storage (FTS5) | `{data_dir}/memory/` |
| `sessions.db` | Session persistence | `{data_dir}/` |
| `cron.db` | Cron job state | `{data_dir}/cron/` |
| `jobs.db` | Job queue | `{data_dir}/cron/` |
| `devices.db` | Device registry | `{data_dir}/` |

**Schema** (brain.db):
```sql
CREATE VIRTUAL TABLE memories USING fts5(
    key,
    content,
    category,
    namespace,
    session_id,
    created_at,
    updated_at
);
```

**Namespace Isolation**:
- `config.memory.default_namespace` = "default"
- `config.workspace.isolate_memory` = true
- Each workspace gets isolated memory via namespace

### 2. Qdrant (Vector Database)

**Purpose**: Semantic similarity search via embeddings

**Collections**:
| Collection | Purpose | Dimensions |
|------------|---------|------------|
| `zeroclaw_memories` | Main agent memory | 384 (MiniLM) |
| `project_{namespace}` | Project knowledge bases | 384 |

**Collection Creation**:
- Created lazily on first vector insert
- Configured via `config.memory.qdrant.collection`
- Project collections use prefix: `config.memory.project.qdrant_collection_prefix`

**Configuration** (config.toml):
```toml
[memory.qdrant]
url = "http://localhost:6444"  # or QDRANT_URL env
collection = "zeroclaw_memories"
api_key = ""  # optional, for Qdrant Cloud
```

### 3. Grafeo (Knowledge Graph)

**Purpose**: Entity relationships, knowledge graph queries

**Node Labels** (act as namespaces):
| Label | Purpose |
|-------|---------|
| `ZeroClaw` | Architecture entities |
| `Document` | Indexed documentation |
| `Entity` | Generic entities |
| `Node` | Graph traversal nodes |

**Relationship Types**:
| Type | Purpose |
|------|---------|
| `HAS_COMPONENT` | Component hierarchy |
| `USES` | Usage relationships |
| `USES_BACKEND` | Backend dependencies |
| `IMPLEMENTED_BY` | Implementation links |
| `MENTIONS` | Document references |
| `QUERIES` | Query relationships |

**Configuration** (config.toml):
```toml
[memory.grafeo]
enabled = true
url = "http://localhost:7474"  # REST API
namespace = "default"
```

**Namespace Convention**:
- Labels for type separation (ZeroClaw, Document, etc.)
- `namespace` property on nodes for isolation
- No explicit database separation — single graph

### 4. Honcho (Cognitive Memory)

**Purpose**: User understanding, conversation memory, cognitive features

**Configuration** (config.toml):
```toml
[memory.honcho]
enabled = true
url = "http://honcho-api-1:8000/v3"
workspace = "zeroclaw"
session = "zeroclaw_main"
global_master_id = "master"
agent_id = "zeroclaw"

[memory.honcho.master_aliases]
telegram = ["ramrambaba"]
discord = ["REPLACE_WITH_YOUR_ID"]
cli = ["user"]
```

**Identity Resolution**:
- Maps channel-specific user IDs to master identity
- Enables cross-channel memory consolidation

## Embedding Pipeline

### Providers

1. **HuggingFace Router** (default):
   ```toml
   [[embedding_routes]]
   hint = "hugembed"
   provider = "custom:https://router.huggingface.co/v1"
   model = "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2"
   dimensions = 384
   ```
   - Requires `HF_TOKEN` environment variable

2. **Local Embedding Service** (gRPC):
   ```toml
   [[embedding_routes]]
   hint = "lembed"
   provider = "custom:http://host.docker.internal:7777/api/rag/embed"
   model = "local"
   dimensions = 384
   ```
   - Port 7777 is gRPC Ingestion Service
   - Used for project document ingestion

3. **OpenAI**:
   ```toml
   [memory]
   embedding_provider = "openai"
   embedding_model = "text-embedding-3-small"
   embedding_dimensions = 1536
   ```

### Selection

```toml
[memory]
embedding_model = "hint:hugembed"  # Use HuggingFace route
# or
embedding_model = "hint:lembed"    # Use local route
```

## Data Flow

### Store Operation

```
User Message
    │
    ▼
┌─────────────────┐
│  Agent Loop     │
│  (store)        │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│ Memory Backend  │
│ (hybrid/sqlite) │
└────────┬────────┘
         │
    ┌────┴────┬────────────┬────────────┐
    ▼         ▼            ▼            ▼
┌───────┐ ┌───────┐  ┌──────────┐ ┌──────────┐
│SQLite │ │Qdrant │  │  Grafeo  │ │  Honcho  │
│(FTS)  │ │(vector)│ │ (graph)  │ │(cognitive)│
└───────┘ └───────┘  └──────────┘ └──────────┘
```

### Recall Operation

```
Query
    │
    ▼
┌─────────────────────────────────────────────┐
│           RetrievalPipeline                 │
│  ┌─────┬─────┬────────┬──────────┬───────┐  │
│  │cache│ FTS │ vector │cognitive │ graph │  │
│  └──┬──┴──┬──┴───┬────┴────┬─────┴───┬───┘  │
└─────┼─────┼──────┼─────────┼─────────┼──────┘
      │     │      │         │         │
      ▼     ▼      ▼         ▼         ▼
    SQLite SQLite Qdrant   Honcho   Grafeo
      │     │      │         │         │
      └─────┴──────┴─────────┴─────────┘
                    │
                    ▼
            ┌───────────────┐
            │   Librarian   │
            │  (RRF Fusion) │
            └───────────────┘
                    │
                    ▼
              Ranked Results
```

## Collection/Namespace Management

### When Collections Are Created

| Backend | Creation Trigger |
|---------|------------------|
| SQLite | On first store (lazy) |
| Qdrant | On first vector insert (lazy) |
| Grafeo | On first node creation |
| Honcho | Managed by Honcho service |

### Namespace Isolation Strategies

1. **SQLite**: `namespace` column in FTS table
2. **Qdrant**: Separate collections (`zeroclaw_memories`, `project_*`)
3. **Grafeo**: Labels + `namespace` property on nodes
4. **Honcho**: `workspace` + `session` configuration

### Recommendations

1. **Production**: Use explicit namespaces for multi-tenant deployments
2. **Development**: Default namespace is fine
3. **Projects**: Use `project_{name}` collection prefix in Qdrant
4. **Workspaces**: Enable `isolate_memory` for workspace separation

## Performance Benchmarks

| Operation | Backend | P50 | P95 |
|-----------|---------|-----|-----|
| Store | SQLite | 0.5ms | 3.7ms |
| Recall | SQLite | 0.9ms | 1.5ms |
| Health | Qdrant | 1.7ms | 4.0ms |
| Upsert (5 pts) | Qdrant | 16ms | - |
| Search | Qdrant | 44ms | - |
| Query | Grafeo | 3.7ms | 9.2ms |

## Troubleshooting

### Qdrant Collection Not Created

```bash
# Check collections
curl http://localhost:6444/collections

# Create manually
curl -X PUT http://localhost:6444/collections/zeroclaw_memories \
  -H "Content-Type: application/json" \
  -d '{"vectors": {"size": 384, "distance": "Cosine"}}'
```

### Grafeo Connection Issues

```bash
# Test Cypher query
curl -X POST http://localhost:7474/cypher \
  -H "Content-Type: application/json" \
  -d '{"query": "RETURN 1"}'
```

### Embedding API Errors

1. **401 Unauthorized**: Set `HF_TOKEN` environment variable
2. **404 Not Found**: Check embedding route URL
3. **Connection refused**: Verify service is running

## Related Documentation

- [SOTA Hybrid Memory](./sota-hybrid-memory.md)
- [SOTA Memory Changes](./sota-memory-changes.md)
- [Project Memory](./project-centric-memory.md)
