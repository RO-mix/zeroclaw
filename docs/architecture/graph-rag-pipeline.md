# Graph-RAG Pipeline: Dual-Graph with Native Algorithms

> **Status:** Design document. Branch: `feature/sota-memory`.
>
> **Depends on:** [SOTA Hybrid Memory](./sota-hybrid-memory.md), [Graph Subsystem](./graph-subsystem.md), [Database Architecture](./database-architecture.md).

## Goal

Build a universal Graph-RAG pipeline leveraging **existing ZeroClaw infrastructure** and **built-in algorithms** in Qdrant and Grafeo. Minimize new code; maximize reuse.

**Core principle:** Python does orchestration + entity extraction. Qdrant does retrieval + fusion. Grafeo does graph algorithms. Rust core does memory aggregation + pipeline stages. No reimplementation.

## What Already Exists (DO NOT DUPLICATE)

### Rust Core (ZeroClaw)

| Module | What It Does | Reuse How |
|--------|-------------|-----------|
| `retrieval.rs` -- `RetrievalPipeline` | 5-stage pipeline (cache, FTS, vector, cognitive, graph) with RRF, timeouts, hot_cache | Add `graph_rag` stage |
| `librarian.rs` -- `Librarian` | RRF-based knowledge broker, `SubgraphBackend` trait for multi-source fusion | Implement `SubgraphBackend` for Graph-RAG source |
| `vector.rs` | `reciprocal_rank_fusion()`, `hybrid_merge()` | Use directly for score fusion |
| `qdrant.rs` -- `QdrantMemory` | REST client, `build_prefetch_search()` with RRF, **`build_hybrid_search()`** (dead code, ready) | **Activate** sparse+dense hybrid |
| `grafeo.rs` -- `GrafeoMemory` | Cypher execution, entity ingestion, keyword recall | Add graph algorithm calls |
| `knowledge_graph.rs` -- `KnowledgeGraph` | SQLite-backed local graph with FTS5, subgraph traversal, relation types | **Wire into MultiplexMemory** as layer 5 |
| `sota_hybrid.rs` -- `MultiplexMemory` | 4-layer aggregator (SQLite, Qdrant, Grafeo, Honcho) | Extend to 5 layers + populate `graph_entities` |
| `consolidation.rs` | LLM-driven entity extraction -> Grafeo-compatible JSON | Reuse entity format for SchemaGraphBuilder output |
| `project_query_tool.rs` | `query_librarian`, `query_grafeo`, `query_qdrant` actions | Wire to new endpoints |
| Observability | `log_memory_op`, `log_retrieval`, `log_graph_op`, `log_llm_call` | Use everywhere |

### Qdrant Built-In (DO NOT REIMPLEMENT IN PYTHON)

| Feature | Qdrant API | Replaces |
|---------|-----------|----------|
| **BM25 sparse search** | `Document` + `model: "Qdrant/bm25"`, `SparseVectorParams(modifier=IDF)` | Python BM25 (rank_bm25), KeywordExtractor lemmatizer |
| **RRF fusion** | `prefetch` array + `query: { fusion: "rrf" }` | Python `rrf_merge()`, Rust `reciprocal_rank_fusion()` for Qdrant queries |
| **ColBERT reranking** | `colbert-ir/colbertv2.0` via FastEmbed, `MultiVectorConfig(comparator=MAX_SIM)`, HNSW disabled (`m=0`) for rerank-only | External reranker, Python reranking |
| **3-stage pipeline** | prefetch(dense+sparse) -> RRF -> rerank via ColBERT MaxSim -- all in ONE Qdrant query | Entire Python retrieval pipeline |
| **Dense+Sparse hybrid** | Two prefetches (dense + sparse) + RRF/DBSF fusion | Python `HybridRetriever` class |
| **MMR diversity** | `mmr: { diversity: 0.5, candidates_limit: 100 }` | Manual dedup |
| **Score boosting** | `formula` query with `$score` + payload match + `gauss_decay` | Manual reranking |
| **Filtered HNSW** | Pre/post/integrated filtering on payload fields | Python post-filtering |

### Reranking Strategy: BGE (PRIMARY) + ColBERT (EXPERIMENTAL)

**Primary reranker: BGE via Embedding Hub (already deployed, GPU)**

The `embedding_service` already provides:
- Model: `BAAI/bge-reranker-v2-m3` (cross-encoder, GPU with CPU fallback)
- API: gRPC `InferenceHub.Rerank` on port 50051
- Rust client: `src/ingest/client.rs` -- `rerank(query, documents, model, top_n)` already implemented
- Python client: gRPC stub available (tested in `tests/pilot/test_rerank_grpc.py`)

```
SOTA Query pipeline (2+1 stages):
  Stage 1 (Qdrant, single call):
    prefetch[0]: dense HNSW search (limit=60, using="dense")
    prefetch[1]: sparse BM25 search (limit=60, using="sparse")
    -> RRF fusion -> top-40 candidates with text payloads

  Stage 2 (Embedding Hub, gRPC):
    BGE reranker: rerank(query, top-40 texts) -> top-20 by relevance_score
    GPU: ~15ms for 40 docs, CPU fallback: ~80ms

  (Optional) Stage 3 (Qdrant, if ColBERT enabled):
    ColBERT MaxSim reranking on top-20 -> final top-10
```

**Why BGE first, ColBERT second:**
- BGE is a full cross-encoder (sees query+doc together) -- highest quality reranking
- BGE is already deployed on GPU -- no new infra needed
- ColBERT (late interaction) is lighter but lower quality than cross-encoder
- ColBERT multivector storage is ~100x larger per point (N token-vectors vs 1 dense vector)
- ColBERT adds value as **second-stage** reranker after BGE, or as **fallback** when Embedding Hub is down

**ColBERT as experimental addon:**
- Store ColBERT vectors only if `colbert_enabled: true` in config (default: false)
- When enabled: dense+sparse -> RRF -> ColBERT MaxSim -> BGE final rerank
- When disabled: dense+sparse -> RRF -> BGE rerank (2-stage, default)
- Benchmark compares: BGE-only vs ColBERT-only vs ColBERT+BGE vs RRF-only (ablation)

```
Default: 2 vectors per document
  1. "dense" -- sentence-transformers/all-MiniLM-L6-v2 (384-dim, HNSW indexed)
  2. "sparse" -- Qdrant/bm25 (IDF-modulated sparse, indexed)

Optional: 3 vectors (with ColBERT)
  3. "colbert" -- colbert-ir/colbertv2.0 (128-dim multivector, m=0, no index)
```

### Grafeo Built-In (DO NOT REIMPLEMENT IN PYTHON)

| Algorithm | Use In Pipeline |
|-----------|----------------|
| BFS | Evidence chain traversal (hop-limited) |
| PageRank | Entity importance ranking |
| Louvain | Topic clustering (community detection) |
| Connected Components | Gap detection for AgREE |
| Betweenness Centrality | Bridge entity detection |
| K-Core | Dense evidence subgraph |
| Bridges | Critical edges (provenance) |
| Topological Sort | Causal chain ordering |

## Architecture Overview

```mermaid
flowchart TB
  subgraph rust [Rust Core - EXISTING, EXTEND]
    RP["RetrievalPipeline (extend with graph_rag stage)"]
    MM["MultiplexMemory (wire KnowledgeGraph as layer 5)"]
    QM["QdrantMemory (hybrid search + entity_ids payload)"]
    GM["GrafeoMemory (ADD algorithm API calls)"]
    KG["KnowledgeGraph (WIRE into MultiplexMemory)"]
    Lib["Librarian (implement SubgraphBackend for Graph-RAG)"]
    PQT["ProjectQueryTool (wire to new endpoints)"]
    Con["consolidation.rs (reuse entity format)"]
  end

  subgraph qdrant [Qdrant - SOTA Retrieval]
    Dense["Dense HNSW (all-MiniLM-L6-v2, 384d)"]
    Sparse["Sparse BM25 (Qdrant/bm25, IDF)"]
    ColBERT["ColBERT MaxSim (colbertv2.0, 128d multi)"]
    RRF["RRF fusion (prefetch API)"]
    MMR_q["MMR diversity"]
    Boost["Score boosting (formula + entity_ids)"]
    Dense --> RRF
    Sparse --> RRF
    RRF -->|"fused candidates"| ColBERT
  end

  subgraph grafeo [Grafeo - BUILT-IN ALGORITHMS]
    StaticG["Static schema graph (persistent namespace)"]
    TempG["Dynamic local graph (temp namespace _query_uuid)"]
    BFS_g["BFS"]
    PR["PageRank"]
    Louv["Louvain"]
    CC["Connected Components"]
    BC["Betweenness Centrality"]
    KC["K-Core"]
  end

  subgraph python [Python Ingestion Service - NEW CODE]
    SGB["SchemaGraphBuilder (entity extraction)"]
    LGB["LocalGraphBuilder (passage -> temp graph)"]
    QD["QueryDecomposer (hybrid)"]
    AgR["AgREE loop"]
    EP_q["/v1/query endpoint"]
    EP_c["/v1/chunks endpoint"]
  end

  PQT -->|"query_librarian"| EP_q
  EP_q --> QD
  QD --> QM
  QM -->|"hybrid query"| Dense
  QM -->|"hybrid query"| Sparse
  ColBERT -->|"reranked top-K"| LGB
  ColBERT -->|"optional"| Boost
  Boost -->|"entity-boosted"| LGB
  LGB --> TempG
  TempG --> BFS_g
  TempG --> PR
  TempG --> Louv
  TempG --> CC
  AgR --> CC
  EP_q --> AgR
  StaticG -->|"entity seeds"| QM
```

## Graph-Vector Bidirectional Linking

### Current State

Python ingestion side **already implements** bidirectional linking:
- `qdrant_client.py`: `ChunkPayload.entity_ids: List[str]` + `get_chunks_by_entity(entity_id)` via scroll filter
- `grafeo_client.py`: `GrafeoEntity.source_chunk_ids: List[str]` + `get_entities_by_chunk(chunk_id)` via CONTAINS

Rust memory side has **NO linking** -- `MemoryPayload` has no `entity_ids`, `GrafeoMemory` has no `source_chunk_ids`, `HybridRecallResult.graph_entities` is always `Vec::new()`.

### Linking Architecture

```
INGESTION TIME (write both sides):
  chunk_text -> SchemaGraphBuilder -> entities[], relations[]
  
  Qdrant point payload:                     Grafeo node properties:
  +---------------------------+              +-------------------------------+
  | chunk_id: "ch_001"        |              | id: "multiplex_memory"        |
  | entity_ids: [             |  <-------->  | source_chunk_ids: [           |
  |   "multiplex_memory",     |              |   "ch_001", "ch_003"          |
  |   "qdrant_memory"         |              | ]                             |
  | ]                         |              | source_doc_ids: ["sota.md"]    |
  | text: "MultiplexMemory..."  |              +-------------------------------+
  +---------------------------+

QUERY TIME (resolve in both directions):

  Direction 1: Entity -> Chunks (Graph seeds vector retrieval)
    1. Query Grafeo: MATCH (n) WHERE n.name CONTAINS "Qdrant" RETURN n
    2. Get n.source_chunk_ids -> ["ch_005", "ch_012"]
    3. Fetch those specific chunks from Qdrant by chunk_id (not vector search)

  Direction 2: Chunks -> Entities (Vector results enrich with graph context)
    1. Qdrant hybrid search returns top-K chunks with entity_ids in payload
    2. For each chunk: entity_ids -> ["multiplex_memory", "qdrant_memory"]
    3. Query Grafeo: get relations between these entities
    4. Build evidence chains: entity A -[USES]-> entity B (from chunk ch_001)
    
  Direction 3: Entity -> Entity -> Chunks (Multi-hop graph traversal)
    1. Start entity: "MultiplexMemory"
    2. Grafeo BFS(1-2 hops): MultiplexMemory -[HAS_COMPONENT]-> QdrantMemory -[USES]-> Qdrant
    3. Collect source_chunk_ids from ALL nodes in path
    4. Fetch those chunks -> evidence for the full reasoning chain
```

### Rust Changes for Bidirectional Linking

**`src/memory/qdrant.rs` -- Extend `MemoryPayload`:**

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MemoryPayload {
    key: String,
    content: String,
    category: String,
    timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    entity_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chunk_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
}
```

All new fields are `Option` / `default` -- backward-compatible with existing points.

**New Rust methods:**

```rust
// qdrant.rs
pub async fn get_chunks_by_entity(&self, entity_id: &str) -> Result<Vec<MemoryEntry>>
pub fn extract_entity_ids(entries: &[MemoryEntry]) -> Vec<String>
pub async fn get_chunks_by_ids(&self, chunk_ids: &[String]) -> Result<Vec<MemoryEntry>>

// grafeo.rs
pub async fn find_entities_with_chunks(&self, keywords: &[String]) -> Result<Vec<(GraphEntity, Vec<String>)>>
pub async fn get_entity_relations(&self, entity_ids: &[String]) -> Result<Vec<GraphRelation>>
```

### Python-Rust Schema Alignment

| Field | Python `ChunkPayload` | Rust `MemoryPayload` | Status |
|-------|----------------------|---------------------|--------|
| `chunk_id` | yes | **ADD** | PLANNED |
| `doc_id` | yes | **ADD** | PLANNED |
| `entity_ids` | yes | **ADD** | PLANNED |
| `relation_ids` | yes | skip (derive from entity_ids) | N/A |
| `namespace` | yes | **ADD** | PLANNED |
| `section` | yes | **ADD** | PLANNED |
| `text` | yes (text) | yes (content) | ALIGNED |

## Unified Triplet Schema (SPO + Meta-Properties)

Every triplet is `(Subject, Predicate, Object)` with rich metadata on both nodes and edges:

```
Node (Entity) properties:
  CORE:
    id: str               # hash-stable: md5(f"{type}:{normalized_name}")[:12]
    name: str             # display name
    label: str            # node type (Cypher label)
    namespace: str        # project/workspace isolation
  PROVENANCE:
    source_chunk_ids: [str]    # which chunks mentioned this entity
    source_doc_ids: [str]      # which documents
    first_seen_at: timestamp   # first extraction time
    last_seen_at: timestamp    # last update time
    extraction_tier: str       # "rule_based" | "lightweight_llm" | "heavy_llm"
    confidence: float          # 0.0-1.0, extraction confidence
  SEMANTIC:
    aliases: [str]             # alternative names (merged across chunks)
    description: str           # short entity description
    embedding_ref: str         # optional: Qdrant point ID for entity embedding
  DOMAIN (via properties map):
    properties: {str: any}     # domain-specific: role, inn, amount, date, etc.
    
Edge (Relation) properties:
  CORE:
    id: str                    # f"{source_id}_{rel_type}_{target_id}"
    source_id: str
    target_id: str
    rel_type: str              # Cypher relationship type (uppercase)
  PROVENANCE:
    source_chunk_ids: [str]
    first_seen_at: timestamp
    last_seen_at: timestamp
    extraction_tier: str
    confidence: float          # 0.0-1.0
  SEMANTIC:
    weight: float              # 0.0-1.0, importance/strength
    evidence_text: str         # verbatim text span that supports this relation
    bidirectional: bool        # symmetric relations (RELATED_TO, CO_OCCURS)
  DOMAIN (via properties map):
    properties: {str: any}     # domain-specific: days, amount, strength, etc.
```

### Grafeo Cypher with Meta-Properties

```cypher
MERGE (n:Component {name: 'MultiplexMemory'})
ON CREATE SET
  n.id = 'abc123def456',
  n.namespace = 'sota_benchmark',
  n.aliases = ['MuxMemory', 'Multiplex'],
  n.description = '4-layer memory aggregator',
  n.source_chunk_ids = ['chunk_003', 'chunk_007'],
  n.source_doc_ids = ['sota-hybrid-memory.md'],
  n.extraction_tier = 'rule_based',
  n.confidence = 0.95,
  n.first_seen_at = timestamp(),
  n.last_seen_at = timestamp()
ON MATCH SET
  n.aliases = n.aliases + ['MuxMemory'],
  n.source_chunk_ids = n.source_chunk_ids + ['chunk_007'],
  n.last_seen_at = timestamp(),
  n.confidence = CASE WHEN 0.95 > n.confidence THEN 0.95 ELSE n.confidence END

MATCH (a {id: 'abc123'}), (b {id: 'def456'})
MERGE (a)-[r:USES]->(b)
ON CREATE SET
  r.id = 'abc123_USES_def456',
  r.weight = 0.8,
  r.confidence = 0.9,
  r.source_chunk_ids = ['chunk_003'],
  r.evidence_text = 'MultiplexMemory uses Qdrant for vector search',
  r.extraction_tier = 'lightweight_llm',
  r.first_seen_at = timestamp(),
  r.last_seen_at = timestamp()
ON MATCH SET
  r.source_chunk_ids = r.source_chunk_ids + ['chunk_003'],
  r.last_seen_at = timestamp(),
  r.weight = CASE WHEN 0.8 > r.weight THEN 0.8 ELSE r.weight END
```

## Qdrant Collection Schema

```
Collection: project_sota_benchmark

Named vectors (ALWAYS):
  "dense":   VectorParams(size=384, distance=Cosine)

Named vectors (OPTIONAL, if colbert_enabled):
  "colbert": VectorParams(size=128, distance=Cosine,
               multivector_config=MultiVectorConfig(comparator=MAX_SIM),
               hnsw_config=HnswConfigDiff(m=0))

Sparse vectors (ALWAYS):
  "sparse":  SparseVectorParams(modifier=IDF)

Point payload:
  doc_id: str
  chunk_idx: int
  section: str
  summary: str
  text: str
  char_len: int
  entity_ids: List[str]     # -> Grafeo entity IDs (bidirectional link)
  headings: List[str]

DEFAULT Query (Qdrant RRF + Embedding Hub BGE rerank):
  Step 1 - Qdrant:
    prefetch(dense=60, sparse=60) -> RRF fusion -> top-40
  Step 2 - Embedding Hub (gRPC):
    InferenceHub.Rerank(query, top-40, model="BAAI/bge-reranker-v2-m3", top_n=20)

Score boosting (entity match):
  formula: sum($score, mult(0.3, key("entity_ids", match(any([known_ids])))))
```

## Grafeo Namespace Conventions

| Namespace | Type | Lifetime | Content |
|-----------|------|----------|---------|
| `sota_benchmark` | Static schema graph | Permanent | Entities + relations from ingested docs |
| `zeroclaw_agent` | Agent memory graph | Permanent | Entities from conversation consolidation |
| `_query_{uuid}` | Dynamic local graph | Per-request | Entities from top-K passages, deleted after response |

## Query Pipeline

```
1. QueryDecomposer.decompose(question) -> sub-questions
2. For each sub-question: Qdrant hybrid search (dense + BM25 via prefetch + RRF)
3. BGE reranking via Embedding Hub gRPC -> top-K per sub-question
4. Static graph seed lookup (Grafeo entity match -> source_chunk_ids -> additional chunks)
5. Merge all passages (reranked + graph-seeded), dedup, top-20
6. LocalGraphBuilder.build(passages) -> Grafeo temp namespace
7. LocalGraphBuilder.analyze(namespace) -> BFS chains, PageRank, Louvain, CC
8. AgREE evaluate -> if gaps, refine sub-questions, re-retrieve (max 2 iterations)
9. Return evidence chains + chunk index + analysis metadata
10. Cleanup temp namespace
```

## Test Plan

### Layer 1: Unit Tests (Python, mocked backends)

- `test_schema_graph_builder.py`: extraction, IDs, meta-properties, dedup, register_type()
- `test_local_graph_builder.py`: passage -> entities, cross-passage bridges, Grafeo compat
- `test_query_decomposer.py`: single/conjunction/comparison/hybrid, intent reuse
- `test_agree_loop.py`: SUFFICIENT/GAPS_FOUND/max-iterations

### Layer 2: Rust Unit Tests (`cargo test`)

- `qdrant.rs`: MemoryPayload serde with new fields, backward compat
- `grafeo.rs`: ExtractedNode/Edge serde with meta-properties, Cypher generation
- `consolidation.rs`: enriched `build_graph_extraction_json()`
- `sota_hybrid.rs`: graph_entities populated from mock Qdrant+Grafeo

### Layer 3: Integration Tests (live Qdrant + Grafeo + Embedding Hub)

- **`test_graph_vector_linking.py`** (CRITICAL): ingest-time linking, Direction 1/2/3, consistency audit, idempotency
- `test_qdrant_hybrid.py`: 2-vector, BGE rerank, ColBERT optional, ablation
- `test_triplet_schema.py`: enriched meta-properties, provenance trace
- `test_grafeo_algorithms.py`: BFS, PageRank, Louvain, CC, K-Core, temp namespace lifecycle
- `test_query_endpoint.py`: /v1/query e2e, evidence chains, BGE reranking
- `test_ingest_pipeline.py`: full ingest, bidirectional links, idempotency

### Layer 4: Benchmark

8 queries across 4 difficulty levels:

| Level | Query Type | Expected Behavior |
|-------|-----------|-------------------|
| L1: Single-hop | "What is MultiplexMemory?" | Direct entity lookup |
| L1: Keyword | "List all memory backends" | BM25 sparse + graph seeds |
| L2: Multi-hop | "How does Qdrant connect to the agent loop?" | 2-hop graph traversal |
| L2: Comparison | "How does Grafeo differ from KnowledgeGraph?" | Decomposition into 2 sub-questions |
| L3: Reasoning | "What happens if Qdrant is unavailable?" | AgREE re-query for fallback info |
| L3: Aggregation | "Which components have the most dependencies?" | PageRank + entity-seeded chunks |
| L4: Synthesis | "Design a test plan for memory consolidation" | Full pipeline |
| L4: Adversarial | "Explain the quantum computing backend" | "no relevant information found" |

## Metrics

- **Qdrant hybrid effectiveness:** BM25 finds results that dense-only misses
- **BGE reranking lift:** NDCG@10 improvement vs RRF-only (target: +10-20%)
- **ColBERT vs BGE:** ablation comparison
- **Reranking latency:** BGE GPU <20ms, CPU <100ms for 40 docs
- **Static graph seed quality:** Grafeo entity seeds add chunks not in vector top-20
- **Evidence chain completeness:** chains cover all sub-questions
- **Cross-passage chains:** spanning 2+ passages (target: 60%+)
- **AgREE efficiency:** iterations needed (target: 1-2)
- **Phase 1 compression:** evidence chars / raw doc chars (target: <10%)
- **Phase 2 selectivity:** chunks requested / total (target: 7-14%)
- **Answer correctness:** 7/8 correct
- **Total latency:** Qdrant <100ms, BGE <50ms, Grafeo <200ms, pipeline <500ms
- **Triplet quality:** entity extraction precision (rule_based: >90%)
- **Provenance coverage:** entities with source_chunk_ids (100%), edges with evidence_text (>80%)
- **Graph-vector link integrity:** 0 orphan links
- **Direction 1 recall:** % of graph-seeded chunks in vector top-20
- **Direction 2 enrichment:** % of vector top-20 with resolvable entity_ids
- **Direction 3 evidence chains:** avg hops, avg chunks per chain

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| R1: Qdrant collection setup complexity | Test upsert/query with all vector types before pipeline |
| R1b: ColBERT model size (~450MB) | Optional, `colbert_enabled: false` by default |
| R1c: Embedding Hub availability | Fallback chain: BGE -> ColBERT -> RRF-only |
| R1d: Enriched triplet schema complexity | All meta-properties optional, graceful degradation |
| R2: Grafeo algorithm API differences | Verify each with small test graph, fallback |
| R3: Temp namespace Grafeo load | Small (20-50 nodes), async cleanup |
| R4: Rust MemoryPayload schema change | All new fields Optional/default, backward compat |
| R5: KnowledgeGraph wiring latency | SQLite-local <10ms, parallel via tokio::join! |
| R6: LLM decomposition latency | Deterministic by default, LLM only for complex |
| R7: NER-lite misses entities | Markdown heuristics + entity_ids from Qdrant payload |
| R8: court_model integration | `register_type()` -- no core code changes |
| R9: Graph-vector link consistency | Idempotent re-ingest, consistency audit test |
| R10: Rust MemoryPayload backward compat | `#[serde(default)]`, old points work as-is |

## Python -> Rust Migration Candidates

| Component | Current | Migrate If | Estimated Speedup | Complexity |
|-----------|---------|-----------|-------------------|------------|
| **QueryDecomposer** (deterministic) | Python regex | >10ms per query | 5-10x | Low |
| **SchemaGraphBuilder** (rule-based) | Python regex | >1s per chunk | 10-20x | Medium |
| **LocalGraphBuilder** (NER-lite) | Python co-occurrence | >50ms query-time | 5-10x | Medium |
| **Evidence chain builder** | Python formatting | >10ms | 3-5x | Low |
| **RRF / reranking** | Qdrant + Embedding Hub | N/A -- already native | N/A | N/A |

Strategy: Python first for rapid iteration -> profile with benchmark -> port hot paths (>50ms p95) to Rust.

## Files to Create/Modify

**Rust (modify existing):**
- `src/memory/qdrant.rs` -- Activate hybrid search, BGE rerank, extend payload
- `src/memory/grafeo.rs` -- Extend structs with meta-properties, enrich Cypher, add algorithm API calls
- `src/memory/consolidation.rs` -- Extend `build_graph_extraction_json()` with provenance
- `src/ingest/client.rs` -- Wire `rerank()` into retrieval pipeline
- `src/memory/sota_hybrid.rs` -- Wire KnowledgeGraph as layer 5, populate `graph_entities`
- `src/memory/retrieval.rs` -- Add `graph_rag` stage
- `src/memory/librarian.rs` -- Implement `SubgraphBackend` for Graph-RAG

**Python (new):**
- `services/ingestion_service/core/schema_graph_builder.py`
- `services/ingestion_service/core/local_graph_builder.py`
- `services/ingestion_service/core/query_decomposer.py`
- `services/ingestion_service/core/agree_loop.py`

**Python (modify):**
- `services/ingestion_service/app.py` -- Add `/v1/query`, `/v1/chunks`, `/v1/decompose`

**Tests:**
- `tests/unit/test_schema_graph_builder.py`
- `tests/unit/test_local_graph_builder.py`
- `tests/unit/test_query_decomposer.py`
- `tests/unit/test_agree_loop.py`
- `tests/integration/test_graph_vector_linking.py`
- `tests/integration/test_qdrant_hybrid.py`
- `tests/integration/test_triplet_schema.py`
- `tests/integration/test_grafeo_algorithms.py`
- `tests/integration/test_query_endpoint.py`
- `tests/integration/test_ingest_pipeline.py`
- `tests/pilot/ingest_benchmark_doc.py`
- `tests/pilot/benchmark_graphrag.py`

## Design Principles

1. **Rust-first.** Core retrieval, memory aggregation, and pipeline stages stay in Rust.
2. **Use built-in algorithms.** Qdrant does retrieval. Embedding Hub does reranking. Grafeo does graph algorithms. Python does orchestration.
3. **Don't duplicate.** No Python RRF, BM25, reranking, graph traversal, or vector search.
4. **Extend, don't replace.** New stages, new layers, activated dead code. No rewrites.
5. **Two graphs, one engine.** Static and dynamic graphs in Grafeo. Same algorithms for both.
6. **Deterministic by default.** Decomposition, extraction, AgREE all work without LLM.
7. **Evidence chains = context.** Agent sees compact chains with provenance, not raw passages.
8. **Budget-driven.** Per-phase char budgets. Agent controls Phase 2 spend.
9. **Universal.** court_model registers its types via `register_type()`. No domain-specific code in core.
10. **Rich provenance.** Every node and edge carries `source_chunk_ids`, `confidence`, `extraction_tier`, `evidence_text`. Any answer traces back to source text.
11. **Profile then optimize.** Start in Python, benchmark, port hot paths to Rust.
