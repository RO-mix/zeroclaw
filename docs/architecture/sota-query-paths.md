# SOTA query paths: Gateway vs Ingestion

**Agent / migration contract:** For invariants while Graph-RAG and decomposition move to Rust and gRPC, see [query-pipeline-agent-contract.md](query-pipeline-agent-contract.md) (living doc — update with code changes).

## Path A — Direct Ingestion HTTP

Clients call **`POST {ingestion_base}/v1/query`** (typical local stack: port **8888**). The handler runs the full **6-stage pipeline** in `services/ingestion_service/app.py`, including optional **AgREE** self-reflection (`core/agree_loop.py`) controlled by `max_agree_iterations` and pipeline config. Secondary AgREE iterations are **not** separate HTTP endpoints: they are **internal phases** of the same `/v1/query` request; metrics and structured logs are attributed to that request’s **`request_id`**.

## Path B — Agent via ZeroClaw gateway

Clients connect to **`WS {ZEROCLAW_BASE_URL}/ws/chat`** (default gateway port **42617**). The daemon runs the agent loop; when the model invokes **`project_knowledge`** with action **`query_ingestion_graph_rag`**, the Rust tool (`src/tools/project_query_tool.rs`) uses **gRPC** by default (**`graph-grpc`** is in **`Cargo.toml` `default`** and production Docker build args): **`GraphRagQuery`** / **`GetChunks`** on **`ingestion_grpc_url`** (metadata mirrors **`X-API-Key`** / **`X-Request-ID`**). If the gRPC call fails, it falls back to HTTP **`POST /v1/query`** with the same JSON body. Custom builds **without** the `graph-grpc` feature use HTTP only for Path B. Thus Path B eventually hits the **same** Ingestion pipeline as Path A, with extra agent context and tool-output handling (including optional **truncation** via `ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS`).

### Query decomposition (stage 1 of `/v1/query`)

Deterministic decomposition is implemented in Rust (`zeroclaw::query`) for parity with `services/ingestion_service/core/query_decomposer.py`. Optional LLM refine must use the agent **`Provider`** and **`[[model_routes]]`** (e.g. `hint:decompose` via **`[memory.project.query_decompose]`** in config). **`QueryDecomposition.Decompose`** (gRPC) returns the same JSON as **`POST /v1/decompose`**. For operations-only setups, run the sidecar **`zeroclaw-query-decomposition`** and point ingestion at it with **`ZEROCLAW_QUERY_DECOMPOSITION_GRPC`** if you want Python to delegate that stage to Rust.

## Context assembly (mental model)

| Stage | Path A | Path B |
|-------|--------|--------|
| User input | HTTP JSON body | WebSocket messages → agent |
| Retrieval / graph | Inside Ingestion | Same Ingestion call when tool runs |
| AgREE | Inside `/v1/query` | Same |
| Log correlation | `X-Request-ID` from client or server | Tool sends `X-Request-ID`; see `docs/ops/INGESTION_LOG_CORRELATION.md` |

## Response payload: what is “heavy” today

A single **`POST /v1/query`** already keeps several fields **compact** on the wire:

- **`passages`** — only `chunk_id`, `doc_id`, and `score` (no chunk text in this list).
- **`evidence_chains`** — graph-native chains: entity metadata plus **`chunk_ids`** references, not full documents (see `services/ingestion_service/core/local_graph_builder.py`).

Optional fields increase size and are meant for analysis or tuning, not for every agent turn:

| JSON field | Request flag | Purpose |
|------------|----------------|---------|
| `analysis` | `include_analysis` (default **true** in API; tool may default via env) | Node/edge counts, PageRank top, bridges, communities — **set false** on Path B when the model only needs verdict + ids. |
| `pipeline_debug` | `include_pipeline_debug` | Per-sub-question vector stats, Grafeo seed breakdown, full AgREE gaps and score components — **diagnostics / algorithm work**; see `docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md` §E.5. |

**Tool output size** on Path B is still bounded by **`ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS`** (`src/tools/project_query_tool.rs`): prefer turning off `include_analysis` / `include_pipeline_debug` before raising the cap.

## Two-step agent protocol (recommended for Path B)

This aligns with **`docs/architecture/sota-hybrid-memory.md` §2.B** — *external project knowledge on-demand* without dumping everything into the always-on memory context.

**Intent:** let the model (or policy) decide **whether** to pull more text from the corpus **after** seeing graph/AgREE signals, instead of maximizing `top_k` on the first call.

| Step | Call | Suggested request shape | Agent uses |
|------|------|-------------------------|------------|
| **1 — Assess** | Same `POST /v1/query` | `include_analysis: false` unless needed; `include_pipeline_debug: true` only while tuning; moderate `top_k` | `agree` (`verdict`, `gaps`, `refined_sub_questions`, `coverage_score`), `sub_questions`, `keywords`, `evidence_chains` (**chunk_ids**), optional `pipeline_debug` |
| **2 — Fetch (optional)** | Narrow retrieval | Prefer **small** second request: repeat `/v1/query` with **one** refined line from AgREE / user task as `query`, **lower** `top_k`, or **`project_knowledge`** action **`query_ingestion_chunks`** → **`POST /v1/chunks`** with explicit `chunk_ids` from step 1 (`src/tools/project_query_tool.rs`) | Full text only for ids the agent actually needs |

**Correlation:** emit a **new** `X-Request-ID` per HTTP call, or propagate a parent id in your own runbook; ingestion logs remain per-request (`docs/ops/INGESTION_LOG_CORRELATION.md`).

**Not in scope of this doc:** the agent’s **planner** AND/OR graph (`docs/architecture/project-centric-memory.md`, subgraph `planner`) — that is task decomposition for *execution*, not the same as the ephemeral query-time graph inside Ingestion.

### Implementation note (evolution)

A dedicated **`response_profile`** (e.g. `full` vs `signals`) on `/v1/query` would make step 1 even cheaper than “full JSON minus flags”; until that exists, the table above is the **supported** way to stay lean on Path B. Step 2 text fetch is **implemented** via **`query_ingestion_chunks`** (cap: **`ZEROCLAW_PROJECT_QUERY_MAX_CHUNK_IDS`**, default **40**).

## Related docs

- `docs/architecture/sota-hybrid-memory.md` §2 — core vs on-demand tools (context hygiene)
- `docs/architecture/graph-rag-pipeline.md` — orchestration, AgREE, `ProjectQueryTool` extension points
- `docs/benchmarks/BENCHMARKS.md` — orchestrator phases, Path_B env flags
- `docs/ops/INGESTION_LOG_CORRELATION.md` — cross-service log correlation
- `docs/benchmarks/SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md` — endpoint matrix; Phase **S7** (lean `/v1/query`), **S9** (`/v1/chunks`), optional **S8** (golden); pilot: `tests/pilot/smoke_tests.py`
- `docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md` — UX + graph diagnostics (`pipeline_debug`, Path B)
