# Graph Subsystem Architecture

This document describes the architecture of ZeroClaw's Graph subsystem, which provides GraphRAG (knowledge graph + vector retrieval) and AND/OR Planner capabilities.

## Overview

The Graph subsystem integrates semantic knowledge graphs with the agent's memory and planning systems. It consists of:

1. **Knowledge Graph** - Entity and relation storage via Grafeo (Neo4j-compatible)
2. **AND/OR Planner** - Hierarchical task decomposition using indextree
3. **Retrieval Funnel** - Multi-stage retrieval combining vector and graph search
4. **Entity Resolution** - Deduplication and merging of similar entities

## Architecture Diagram

```
┌─────────────────────────────────────────────────────────────────┐
│                      Graph Subsystem                             │
├─────────────────────────────────────────────────────────────────┤
│  ┌──────────────┐    ┌──────────────┐    ┌──────────────┐       │
│  │ GraphRagTool │    │ PlannerTool  │    │  GraphHook   │       │
│  └──────┬───────┘    └──────┬───────┘    └──────┬───────┘       │
│         │                   │                   │               │
│         └───────────────────┼───────────────────┘               │
│                             │                                   │
│                    ┌────────▼────────┐                          │
│                    │  GraphRuntime   │                          │
│                    └────────┬────────┘                          │
│         ┌───────────────────┼───────────────────┐               │
│         │                   │                   │               │
│  ┌──────▼──────┐    ┌───────▼───────┐   ┌───────▼───────┐       │
│  │GrafeoClient │    │ SchemaManager │   │ PlannerEngine │       │
│  │   (HTTP)    │    │               │   │  (indextree)  │       │
│  └──────┬──────┘    └───────────────┘   └───────┬───────┘       │
│         │                                       │               │
│         ▼                                       ▼               │
│  ┌─────────────┐                        ┌─────────────┐         │
│  │   Grafeo    │                        │   SQLite    │         │
│  │   Server    │                        │ (checkpoint)│         │
│  └─────────────┘                        └─────────────┘         │
└─────────────────────────────────────────────────────────────────┘
```

## Components

### GraphRuntime

The central coordinator for all graph operations. Manages:
- Grafeo client connection
- Schema validation
- Embedding provider integration
- State management

```rust
let runtime = GraphRuntime::new(
    &graph_config,
    &grafeo_config,
    Some(embedding_provider),
    &workspace_dir,
).await?;
```

### GrafeoClient

HTTP client for Grafeo server communication. Supports:
- Cypher query execution
- Entity/relation CRUD operations
- Hybrid search (text + vector)
- Graph algorithms (Louvain clustering)

#### Grafeo HTTP `/cypher` parameters

The request body is `{"query": "<cypher>", "params": { ... }}`. Grafeo expects **`params` values** in a **Bolt-style tagged JSON** form (e.g. `{"String": "x"}` for a string), not plain JSON scalars. ZeroClaw applies this encoding centrally in [`grafeo_params`](../../src/graph/grafeo_params.rs) inside [`GrafeoClient::execute_cypher`](../../src/graph/client.rs). Queries with **no** parameters may send `"params": {}` unchanged.

### SchemaManager

Manages domain-specific ontologies:
- `OpenSchema` - General-purpose entities (Person, Organization, Concept, etc.)
- `PlannerSchema` - Task planning entities (Goal, Task, Action)
- Custom schemas can be loaded from YAML files

### PlannerTree

AND/OR tree implementation using `indextree` Arena:
- **Goal nodes** - Top-level objectives
- **AND nodes** - All children must succeed
- **OR nodes** - Any child can succeed
- **Action nodes** - Leaf nodes that execute tools

### TreeCheckpoint

SQLite-based persistence for planner trees:
- Automatic checkpointing on state changes
- Recovery after crashes
- Cleanup of old checkpoints

## Configuration

### Graph Configuration

```toml
[graph]
enabled = true

[graph.knowledge]
enabled = true
schema = "open"

[graph.knowledge.retrieval]
vector_top_k = 10
graph_hops = 2
rerank_top_k = 5

[graph.knowledge.entity_resolution]
enabled = true
similarity_threshold = 0.85

[graph.planner]
enabled = true
max_depth = 10
max_retries = 3

[graph.planner.auto_trigger]
enabled = true
complexity_threshold = 3
```

### Grafeo Configuration

```toml
[memory.grafeo]
enabled = true
url = "http://localhost:7687"
database = "zeroclaw"
```

## Usage

### Knowledge Graph Operations

```rust
// Store an entity
let entity = GraphEntity {
    id: uuid::Uuid::new_v4().to_string(),
    name: "Alice".to_string(),
    entity_type: "Person".to_string(),
    properties: serde_json::json!({"role": "engineer"}),
    source_chunk_ids: vec![],
};
client.store_entity(&entity).await?;

// Search entities
let results = client.hybrid_search("Alice engineer", 10).await?;

// Run community detection
let communities = client.run_louvain().await?;
```

### Planner Operations

```rust
// Create a plan
let mut tree = PlannerTree::new("Complete project", 10, 3);
let root = tree.set_root(TaskNode::new_goal("Complete project"));
let phase1 = tree.add_child(root, TaskNode::new_and("Phase 1"))?;
tree.add_child(phase1, TaskNode::new_action("Setup", "shell"))?;

// Execute next action
if let Some(action_id) = tree.next_action() {
    let node = tree.get_node(action_id).unwrap();
    // Execute tool...
    tree.set_status(action_id, TaskStatus::Success);
}

// Rollup status
let overall = tree.rollup_status();
```

## Graceful Degradation

The subsystem includes health monitoring and offline queuing:

```rust
let health = Arc::new(HealthMonitor::default());
let queue = Arc::new(OfflineQueue::default());
let degradation = GracefulDegradation::new(health, queue, true);

// Operations are queued when Grafeo is unavailable
degradation.execute(
    OperationType::StoreEntity,
    payload,
    async { client.store_entity(&entity).await }
).await?;
```

## Metrics

Prometheus-compatible metrics are available:

```
zeroclaw_graph_entities_created_total
zeroclaw_graph_queries_total{status="success|failed"}
zeroclaw_graph_query_latency_ms
zeroclaw_graph_plans_total
zeroclaw_graph_actions_total{status="success|failed"}
```

Access via:
```rust
let metrics = global_metrics();
let snapshot = metrics.snapshot();
let prometheus = metrics.to_prometheus();
```

## Maintenance Tasks

Background maintenance is available via cron:

| Task | Schedule | Description |
|------|----------|-------------|
| Community Detection | Daily 3 AM | Run Louvain clustering |
| Memory Distillation | Daily 4 AM | Consolidate recent memories |
| Stale Data Cleanup | Weekly Sun 5 AM | Remove expired data |
| Index Optimization | Weekly Sun 2 AM | Ensure indexes exist |
| Planner Checkpoint | Every 15 min | Checkpoint active plans |

## Integration Points

### Agent Integration

The Graph subsystem integrates with the agent via:
- `GraphHook` - Lifecycle hooks for distillation, checkpointing
- `GraphRagTool` - Tool for knowledge graph queries
- `PlannerTool` - Tool for plan creation and execution
- `PlanExecutor` - Plan-driven execution in agent loop

### Memory Integration

Works alongside existing memory backends:
- SQLite (episodic memory)
- Honcho (cognitive memory)
- Grafeo (semantic graph)

## Best Practices

1. **Schema Selection** - Use `OpenSchema` for general knowledge, create custom schemas for domain-specific needs
2. **Entity Resolution** - Enable deduplication to prevent graph bloat
3. **Retrieval Tuning** - Adjust `vector_top_k` and `graph_hops` based on your data
4. **Checkpointing** - Enable for long-running plans to survive crashes
5. **Health Monitoring** - Use graceful degradation in production

## Troubleshooting

### Grafeo Connection Issues

```bash
# Check Grafeo is running
curl http://localhost:7687/health

# Verify configuration
zeroclaw config get memory.grafeo
```

### Plan Execution Stuck

```bash
# List checkpointed plans
zeroclaw graph plan list

# Resume a plan
zeroclaw graph plan resume <plan_id>
```

### High Memory Usage

- Reduce `vector_top_k` and `graph_hops`
- Enable stale data cleanup
- Increase checkpoint cleanup frequency
