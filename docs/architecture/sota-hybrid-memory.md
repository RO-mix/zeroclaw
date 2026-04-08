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

## 5. Future Roadmap

### Streaming Support for honcho_chat
**Status:** Not implemented  
**Priority:** Low  
**Description:** Add SSE streaming support for `honcho_chat` when `reasoning_level` is high/max.

### Automatic Dream Scheduling
**Status:** Partially implemented (via cron)  
**Priority:** Low  
**Description:** Consider adding a dedicated `[memory.honcho] dream_schedule` config option for simpler setup.