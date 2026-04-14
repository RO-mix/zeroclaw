# Phase 1 audit: `ProjectMemory` vs `sota_hybrid` vs docs (Grafeo roadmap)

**Purpose:** Close Grafeo plan phase 1 — таблица «док → модуль → статус», выбранная стратегия унификации, реестр рисков.  
**Related:** [ADR-005](adr-005-grafeo-layers-bridges-trust-ingest.md), [`.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md`](../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md) §3.8, [project-centric-memory.md](project-centric-memory.md).

**Date:** 2026-04-13

---

## 1. Executive summary

| Backend | Config | Role in product |
|---------|--------|-----------------|
| **`sota_hybrid`** | `memory.backend = hybrid` / `sota_hybrid` | Default multi-layer path: [`MultiplexMemory`](../../src/memory/sota_hybrid.rs) — SQLite + optional Qdrant + optional Grafeo + optional Honcho; single `memory.grafeo.namespace` per config. |
| **`project`** | `memory.backend = project` + `[memory.project] enabled` | Multi-tenant project subgraphs; [`ProjectMemory`](../../src/memory/project/mod.rs) → `ProjectGraphClient`, `NamespaceManager` (`zc_*` Grafeo / Qdrant naming). |

**Decision (aligns with plan §3.8):** Do **not** force a big-bang switch from `sota_hybrid` to `project`. **Near-term:** maintain both; document boundaries. **Medium-term (optional ADR):** introduce a **GraphFacade**-style adapter *if* product needs one API over both — only after concrete callers beyond docs.

---

## 2. Doc → module → status

| Doc / claim | Code location | Status | Notes |
|-------------|---------------|--------|--------|
| Project-centric subgraphs (`knowledge`, `cognitive`, `planner`, `documents`) | [`src/memory/project/subgraph.rs`](../../src/memory/project/subgraph.rs), `SubgraphType` | **Match** | Planner subgraph exists in project model; **not** automatically synced with global `PlannerTool` SQLite (different product path). |
| `ProjectMemory` implements `Memory` | [`src/memory/project/mod.rs`](../../src/memory/project/mod.rs) | **Match** | `recall` → `ProjectGraphClient::search`; not multiplex RRF with Honcho in same call (different design). |
| `backend = "project"` registration | [`src/memory/mod.rs`](../../src/memory/mod.rs) `MemoryBackendKind::Project` | **Match** | Exclusive with `SotaHybrid` — one backend per process. |
| `sota_hybrid` multiplex recall | [`src/memory/sota_hybrid.rs`](../../src/memory/sota_hybrid.rs) `MultiplexMemory::recall` | **Match** | Parallel SQLite / Qdrant / Grafeo / Honcho; no `KnowledgeGraph` in `recall` (see [agent-loop diagram](diagrams/agent-loop-sota-hybrid-dataflow.md)). |
| Namespace isolation `zc_{hash}_{project}` | [`src/memory/project/namespace.rs`](../../src/memory/project/namespace.rs) | **Match** | Differs from flat `memory.grafeo.namespace` in `GrafeoMemory`. |
| ADR-005 layers (semantic / planner projection / bridges) | Labels `layer` on projected nodes; bridges still policy/tests | **Partial** | Planner projection emits `layer = "planner"`; full bridge typing is later phases. |
| Planner SQLite canonical + Grafeo projection | SQLite: [`src/graph/planner/checkpoint.rs`](../../src/graph/planner/checkpoint.rs); projection: [`src/graph/planner/grafeo_projection.rs`](../../src/graph/planner/grafeo_projection.rs); tool: [`src/graph/tools/planner.rs`](../../src/graph/tools/planner.rs); config: `[graph.planner] grafeo_projection_enabled` | **Match** | SoT remains SQLite; Grafeo gets idempotent MERGE `:PlannerTask` / `[:PLAN_CHILD]` when enabled + Grafeo on. |

Rows marked **Partial** / **Gap** elsewhere in this doc are tracked in the main Grafeo plan; update this table when behavior changes.

---

## 3. Strategy options (A / B / C)

| Option | Meaning | Verdict |
|--------|---------|---------|
| **A** | Make `project` the only long-term backend | **Deferred** — high migration cost; conflicts with §3.8 “do not break hybrid”. |
| **B** | `GraphFacade` / adapter: unified API for graph recall + writes for tooling | **Preferred when needed** — only after phase 2–3 clarify which operations must be common. |
| **C** | Gradual convergence (document shared Cypher patterns, shared `GrafeoClient` usage) | **Active now** — prefer shared **client** patterns and docs; avoid duplicate HTTP stacks for same RPC (see [query-pipeline-agent-contract.md](query-pipeline-agent-contract.md)). |

**Recorded choice:** **C now + B optional later** (matches plan §3.8).

---

## 4. Risk register (top)

| ID | Risk | Owner | Mitigation |
|----|------|-------|------------|
| R1 | Two Grafeo integration styles (`GrafeoMemory` vs `ProjectGraphClient`) diverge in Cypher/namespace | TBD maintainer | Shared lint or thin wrapper over `GrafeoClient`; ADR-005 naming for operational layers |
| R2 | Users confuse `memory.backend` choice (project vs sota_hybrid) | Docs | Keep matrix in [agent-loop-sota-hybrid-dataflow.md](diagrams/agent-loop-sota-hybrid-dataflow.md) + this file |
| R3 | `project` subgraph `planner` vs global `PlannerTool` SQLite tree not linked | Ongoing | Global planner projection uses `[graph.planner]` Grafeo namespace; project subgraph `planner` remains a separate tenancy model — link only via explicit future bridge work |
| R4 | Test duplication e2e for both backends | CI | Run project e2e when `backend=project`; hybrid when `sota_hybrid` |

---

## 5. Next steps (plan phases 2–4 pointer)

- **Phase 2:** Planner → Grafeo projection shipped (optional via config); bridge types / trust metrics — see main Grafeo plan §5–6.
- **Phase 3:** `query_classification` hint → retrieval overrides — [`src/memory/retrieval_hints.rs`](../../src/memory/retrieval_hints.rs), [`load_memory_context_unified`](../../src/agent/memory_loader.rs).
- **Phase 4:** Ingest isolation / cross-refs — [`query-pipeline-agent-contract.md`](query-pipeline-agent-contract.md), [ADR-005 §2–3](adr-005-grafeo-layers-bridges-trust-ingest.md).

---

## 6. Planner ↔ Grafeo contract (phase 2 — implemented)

| Topic | Decision |
|-------|----------|
| **Source of truth** | SQLite planner checkpoint (`planner.db` under graph checkpoint dir), same as before projection existed. |
| **Grafeo role** | Eventual, idempotent projection for observability / graph-side queries; not required for correctness of planning. |
| **Enable** | `[graph] enabled`, `[memory.grafeo] enabled`, and `[graph.planner] grafeo_projection_enabled = true`. |
| **Cypher surface** | `MERGE (t:PlannerTask {id, tree_id})` with properties including `layer = "planner"`, `namespace`; parent/child via `[:PLAN_CHILD]`. |
| **Code** | [`grafeo_projection::project_planner_tree`](../../src/graph/planner/grafeo_projection.rs); invoked from [`PlannerTool::maybe_project_to_grafeo`](../../src/graph/tools/planner.rs) after tree mutations. |

---

## 7. Verification

- [x] Table “doc → module → status” complete for primary claims
- [x] ≥3 risks with mitigation
- [x] Strategy aligned with plan §3.8
