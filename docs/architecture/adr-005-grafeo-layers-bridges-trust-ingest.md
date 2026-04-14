# ADR-005: Grafeo Operational Layers, Typed Bridges, Trust Policy, and Ingest Boundary

**Status:** Accepted

**Date:** 2026-04-13

**Supersedes / relates to:** Implementation roadmap in [`.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md`](../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md) (phases 0–4); runtime behavior and code paths in [`diagrams/agent-loop-sota-hybrid-dataflow.md`](diagrams/agent-loop-sota-hybrid-dataflow.md).

## Context

ZeroClaw combines episodic stores, vectors, a Grafeo-backed semantic graph, optional cognitive memory (Honcho), and an optional **external ingestion** pipeline for corpus-scale Graph-RAG. Without explicit rules, the same deployment can:

- Mix **live agent graph** updates with **bulk corpus** graph data.
- Duplicate planner state between SQLite and Grafeo or treat them as competing sources of truth.
- Create **untyped** cross-links that are hard to filter by policy, debug, or observe.

Prior docs already describe multiplex recall and three distinct graph access styles ([`agent-loop-sota-hybrid-dataflow.md`](diagrams/agent-loop-sota-hybrid-dataflow.md)). This ADR fixes **product-level decisions** for a **single Grafeo cluster** used as the operational knowledge graph: how we name and isolate data, how layers connect, how trust is expressed, and where ingestion stops.

**Terminology:** Data isolation and addressing use the **Grafeo service** and the configured **`namespace`** (and node labels / properties), not “which Neo4j database” — Grafeo exposes a Cypher-compatible API; deployment details stay behind the client ([`src/memory/grafeo.rs`](../../src/memory/grafeo.rs), [`src/graph/client.rs`](../../src/graph/client.rs)).

## Decision

### 1. One Grafeo cluster; logical layers inside it

We standardize on **one** Grafeo cluster (one configured base URL for the agent’s operational graph) unless operations explicitly require a second instance for SLO or compliance.

**Logical layers** (semantic grouping, not separate products) are expressed by **namespace conventions**, **node labels**, and/or a **`layer`** (or equivalent) property:

| Layer (conceptual) | Role |
|--------------------|------|
| **Semantic / dialog** | Entities and relations derived from conversation, tools, and ongoing agent memory — primary substrate for recall and graph stages. |
| **Planner / execution** | Projection of planning structures (goals, tasks, actions) when mirrored into Grafeo for analytics and cross-linking. |
| **Bridge** | **Typed** edges (and optional bridge nodes) that connect semantic entities to planner nodes, corpus references, or other layers with explicit metadata. |

**Forbidden:** Edges that skip layers or bridge types defined in schema without an allowlisted `bridge_type` (enforced in application policy and, where possible, tests — not only by ad hoc Cypher).

### 2. Ingest (corpus KG-RAG) boundary

- **Default:** Corpus graph and vectors live in a **separate logical contour**: reserved **`namespace`** (and/or collection prefix) for ingestion only; agent `load_memory_context` paths **do not** read full corpus text from that store without going through the **ingestion tool / contract** (see [`sota-query-paths.md`](sota-query-paths.md), Path B).
- **Optional:** A **second Grafeo base URL** for the corpus when ops requires physical isolation or different scaling — same contract: cross-references use stable IDs (`chunk_id`, `doc_id`, entity ids) plus trust metadata on bridges, not duplicated prose.

### 3. Planner source of truth and projection to Grafeo

- **Canonical runtime state** of the AND/OR planner remains in **SQLite** (checkpoints, recovery) as today.
- **Grafeo** receives an **eventual** projection (batched/debounced or timer-driven), plus optional **on-demand** refresh before heavy read paths if needed.
- **No requirement** for synchronous dual-write to Grafeo on every planner mutation in the initial rollout; idempotent MERGE-style upserts are preferred when projecting.

**As implemented (phase 2):** Projection runs from [`PlannerTool`](../../src/graph/tools/planner.rs) after in-memory tree mutations when `[graph.planner] grafeo_projection_enabled` is true and `GrafeoClient` can be constructed (`[memory.grafeo]` enabled with a non-empty URL). **`[graph.planner] grafeo_projection_debounce_ms`:** when `0` (default), each mutation triggers an immediate `MERGE`; when positive, rapid mutations are coalesced into a single projection after the delay (aborting the previous scheduled task). Cypher MERGE uses labels `:PlannerTask` and relationship type `PLAN_CHILD` ([`grafeo_projection.rs`](../../src/graph/planner/grafeo_projection.rs)); nodes carry `layer = "planner"` and `namespace` from Grafeo config. Contract table: [grafeo-phase1-project-sota-audit.md §6](grafeo-phase1-project-sota-audit.md).

### 4. Typed bridges and trust

- Bridge relations declare **`bridge_type`**, **`trust_tier`** (or equivalent enum), and **`confidence`** where applicable.
- **Online (hot path):** Only **deterministic** acceptance rules — thresholds, allowlists for `bridge_type`, hop/edge limits, rate limits. Emit structured metrics/logs: `edges_in`, `edges_out`, `edges_dropped`, with **sampled** reasons for drops (avoid treating high drop rates as blind alerts; configurable thresholds).
- **Offline:** Quality evaluation (e.g. `graphrag-quality`, golden sets, optional LLM-judge) runs on schema or model changes — not per-edge in the request path.

### 5. Entity resolution and graph algorithms (Grafeo-native)

- **Entity resolution / dedupe** ([`src/graph/knowledge/resolution.rs`](../../src/graph/knowledge/resolution.rs)) stays the mechanism for canonical entities; bridge and projection code must not multiply duplicate nodes for the same referent when resolution is enabled.
- **Louvain, PageRank, BFS, etc.** ([`graph-rag-pipeline.md`](graph-rag-pipeline.md)) are **orthogonal** to typed inter-layer bridges: they support retrieval, ranking, and community structure; they do not replace explicit bridge policy.

### 6. Observability (minimum metadata contract)

For graph-related agent paths, structured logs and/or spans SHOULD include when applicable:

| Field | Purpose |
|-------|---------|
| `layer` | semantic / planner / bridge |
| `bridge_type` | Typed bridge label |
| `trust_tier` | Policy bucket |
| `edges_in` / `edges_out` / `edges_dropped` | Volume and filtering |
| `retrieval_profile` | Named profile when profiles exist |
| `hint` | From query classification when wired |
| `grafeo_namespace` | Isolation key |

Exact field names may align with existing `json_log` / tracing conventions; new fields should be additive.

**`graph_rag` online policy (Rust):** `[memory] graph_rag_rel_type_allowlist`, `graph_rag_min_expansion_confidence`, and optional `graph_rag_sample_first_drop_reason` feed [`RetrievalConfig`](../../src/memory/retrieval.rs) and filter BFS expansion rows before they become prompt context (`graph_bridge_policy`).

## Consequences

- **Positive:** Clear boundaries for implementers (Rust memory, graph tools, ingestion); testable invariants (namespace isolation, bridge allowlists); observability that matches the mental model.
- **Negative:** Requires discipline in reviews — new Cypher and graph writes must cite this ADR or extend it.
- **Future work (not blocking):** optional **materialize-bridge** jobs from corpus references into operational graph edges; optional **second Grafeo base URL** for corpus-only deployments — operators document the choice alongside reserved `namespace` (ingest boundary above).
- **Follow-up:** Phases 1–4 of the implementation roadmap refine **concrete** label sets, Cypher patterns, and config keys; update [`agent-loop-sota-hybrid-dataflow.md`](diagrams/agent-loop-sota-hybrid-dataflow.md) when observable paths change.
- **Phase 4 (ingest isolation):** Separate corpus contour (namespace and/or second Grafeo base URL), stable cross-IDs (`chunk_id`, `doc_id`), and ingestion ↔ agent contract updates live in [`query-pipeline-agent-contract.md`](query-pipeline-agent-contract.md) (checklist section) and in the ingestion proto; agent operational graph must not silently ingest full corpus text without the tool/contract path (ADR §2).

### Documentation vs code (source of truth)

**Runtime behavior is defined by the codebase and tests**, not by this ADR or by narrative docs alone. If a diagram or markdown file disagrees with merged code:

1. Treat the **code** as the accurate description of current behavior (unless the code is an acknowledged bug — then fix the code and tests first).
2. **Update the documentation** to match; do not change working code merely to match stale prose.
3. When **intentionally** changing policy (including ADR-level decisions), order is: agree the change → implement in code → update ADR/diagrams so they match the new behavior.

This aligns with §3.10 in the [SOTA implementation plan](../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md).

## References

- [`diagrams/agent-loop-sota-hybrid-dataflow.md`](diagrams/agent-loop-sota-hybrid-dataflow.md) — observed loader and graph access paths.
- [`graph-subsystem.md`](graph-subsystem.md) — GraphRuntime, entity resolution, Louvain maintenance.
- [`graph-rag-pipeline.md`](graph-rag-pipeline.md) — Grafeo built-in algorithms; do not reimplement in Python.
- [`database-architecture.md`](database-architecture.md) — multi-backend overview.
- [`query-pipeline-agent-contract.md`](query-pipeline-agent-contract.md) — ingestion transport, proto/gRPC, Path B; plan §3.11 aligns ADR ingest boundary with this contract.
- [`grafeo-phase1-project-sota-audit.md`](grafeo-phase1-project-sota-audit.md) — phase 1: `ProjectMemory` vs `sota_hybrid`, doc↔code table, convergence strategy.
- [`adr-004-tool-shared-state-ownership.md`](adr-004-tool-shared-state-ownership.md) — unrelated but established ADR format.
