# SOTA Hybrid Memory Architecture

## 1. Overview
The SOTA Hybrid Memory in ZeroClaw is a "Tri-Brain Multiplexer" that unifies three distinct memory layers into a single continuous engine that runs automatically on every agent turn.

This replaces old plugin-based memory scripts with a native, robust Rust implementation.

## 2. Architecture: Core vs. Extraction Tooling
The architecture enforces a strict separation of concerns to keep the agent's immediate context window clean and intelligent:

### A. The Core Continuous Engine (Always-On)
1. **Episodic Vault (SqliteMemory):** Base layer for `[memory] backend = "hybrid"` — fast BM25 keyword matching and dense local vector search (`store` / `recall` on the hybrid path).
2. **Cognitive Layer (Honcho):** User/assistant turns are ingested and prompts enriched via **`HonchoPlugin`** hooks (`src/integrations/honcho.rs`) when `[hooks]` and `[memory.honcho]` are enabled. Optional **`HonchoMemory`** (`src/memory/honcho.rs`) and tools `honcho_retrieve` / `honcho_workspaces_list` call the same Honcho v3 API (`/context`, `/messages`). This is the long-term *traits* / *conclusions* path described in Honcho docs.
3. **Semantic Graph (GrafeoMemory):** Tracks relationships and multi-hop meaning between concepts, APIs, and [SUCCESS_PATTERNS] via Cypher queries to a Grafeo graph database.

*Note:* `create_memory_with_builders` for `hybrid` currently wires **Sqlite** as the `Memory` trait implementation; full automatic multiplexing of Grafeo/Honcho into a single `Memory` backend is still evolving. Honcho cognitive behavior is delivered through hooks + optional `HonchoMemory` tooling.

### B. The External Knowledge Tools (On-Demand)
Qdrant and Grafeo are also exposed as active **Tools** that the agent can invoke specifically when asked to index massive external documents (e.g., Obsidian notes, YouTube transcripts, internet articles). This prevents the core memory from being diluted by massive external raw text dumps.

## 3. Git Workflow & The "Minimal Core Touch" Principle
To ensure that local modifications survive when pulling updates from the upstream ZeroClaw repository, all agents working on this system **MUST** follow these rules:

1. **Development Branch Only:** Never commit directly to `main`. All memory development happens on `feature/sota-memory`. Updates from upstream are pulled into `main` and then **rebased** onto `feature/sota-memory`.
2. **Absolute Code Isolation:** The heavy lifting is placed in new, custom modules that upstream will never touch:
   - `src/memory/honcho.rs`
   - `src/memory/grafeo.rs`
   - `src/memory/sota_hybrid.rs`
3. **Minimal Wiring:** Only touch core files (like `src/memory/mod.rs`, `src/config/schema.rs`, `src/memory/backend.rs`) to add the bare minimum wiring (e.g., a single match arm or config struct). This ensures Git auto-merges seamlessly during a rebase.

## 4. Honcho Native Tools (Implemented)

All Honcho tools are implemented in `src/tools/honcho_tools.rs` and registered when `[memory.honcho] enabled = true`.

### Available Tools

| Tool | Endpoint | Purpose |
|------|----------|---------|
| `honcho_retrieve` | GET `/context` | Get session context (summary, peer card, conclusions) |
| `honcho_workspaces_list` | POST `/workspaces/list` | List all workspaces |
| `honcho_chat` | POST `/peers/{id}/chat` | Dialectic reasoning about user |
| `honcho_conclusions` | POST `/conclusions/query` | Semantic search over derived facts |
| `honcho_search` | POST `/search` | Search all messages in workspace |
| `honcho_peer_card` | GET `/peers/{id}/card` | Get structured user traits |
| `honcho_dream` | POST `/schedule_dream` | Trigger memory consolidation |

### Scheduled Dream (Cron Integration)

The `honcho_dream` tool can be scheduled via ZeroClaw's cron system:

```toml
[[cron.jobs]]
id = "honcho-dream-nightly"
name = "Honcho Memory Consolidation"
expression = "0 3 * * *"
job_type = "agent"
prompt = "Run memory consolidation: honcho_dream with dream_type='both'"
allowed_tools = ["honcho_dream"]
```

This runs inside the Docker container (Linux) using the standard cron scheduler.

## 5. Universal AI Stack Components (Phase 4 Complete)

The Universal AI Stack extends the SOTA Hybrid Memory with cognitive capabilities inspired by Honcho and OCF patterns.

### 5.1 Cognitive Memory System

#### Observations (`src/memory/observations.rs`)
Structured facts extracted from conversations at four levels:
- **Explicit**: Direct facts from messages ("User said X")
- **Deductive**: Logical necessities ("If X then Y")
- **Inductive**: Patterns across observations ("User tends to...")
- **Contradiction**: Conflicting statements detected

#### Peer Cards (`src/memory/peer_card.rs`)
Compact profile facts (max 40) for quick context injection into LLM prompts.

#### Deriver Agent (`src/agent/deriver.rs`)
Extracts observations from messages asynchronously, updating peer cards.

### 5.2 Dreaming System (`src/dreaming/`)

Background consolidation cycle that runs during idle time:

1. **Surprisal Sampling** (`surprisal.rs`): Uses k-NN over embeddings to find anomalous observations
2. **Deduction Specialist** (`specialists.rs`): Derives logical necessities from explicit facts
3. **Induction Specialist** (`specialists.rs`): Finds patterns across all observations
4. **Orchestrator** (`orchestrator.rs`): Coordinates the full cycle

### 5.3 Knowledge Broker (`src/memory/librarian.rs`)

Unified interface for Graph + Vector + Lexical backends with:
- RRF (Reciprocal Rank Fusion) merge
- Graceful degradation when backends fail
- Intent-based routing

### 5.4 Intent Router (`src/agent/router.rs`)

Classifies queries into 6 types:
- **DirectAnswer**: Simple dialog, no retrieval
- **Factual**: Semantic search (Qdrant)
- **Reasoning**: Graph analytics (k-hop)
- **GlobalReasoning**: Community summaries (Louvain)
- **WorkflowExecution**: Multi-step planner + tools
- **MemoryRecall**: Peer Card + Observations

### 5.5 Self-Improvement

#### Repair Manager (`src/agent/repair.rs`)
Queries Librarian for similar past errors and generates alternative approaches.

#### Entity Resolution (`src/graph/knowledge/resolution.rs`)
- Similarity-based entity matching
- Batch deduplication with merge strategies
- Relation transfer during merge

### 5.6 CLI Commands

```bash
# Graph operations
zeroclaw graph stats                    # Show node/relation counts
zeroclaw graph dedupe --type Person     # Deduplicate Person entities
zeroclaw graph dedupe --all --dry-run   # Preview all duplicates
zeroclaw graph dream --iterations 3     # Run dreaming cycle
zeroclaw graph explain <entity-id>      # Explain entity relationships

# Memory operations
zeroclaw memory observations --peer-id user-1
```

### 5.7 Observability

#### Structured JSON Logging (`src/observability/json_log.rs`)
Machine-parseable log events for agent self-debugging:
```rust
log_retrieval(query, results_count, duration_ms);
log_tool_call(tool_name, success, duration_ms);
log_llm_call(model, input_tokens, output_tokens, duration_ms);
log_dreaming(phase, observations_created, duration_ms);
```

#### VCR Pattern (`src/observability/vcr.rs`)
Record LLM responses to fixtures for deterministic offline testing.

## 6. Future Roadmap

### Streaming Support for honcho_chat
**Status:** Not implemented  
**Priority:** Low  
**Description:** Add SSE streaming support for `honcho_chat` when `reasoning_level` is high/max.

### Automatic Dream Scheduling
**Status:** Partially implemented (via cron)  
**Priority:** Low  
**Description:** Consider adding a dedicated `[memory.honcho] dream_schedule` config option for simpler setup.

### LLM-as-Judge Benchmarks
**Status:** Not implemented  
**Priority:** Medium  
**Description:** Add Faithfulness, Relevance, Precision metrics for regression detection in CI.