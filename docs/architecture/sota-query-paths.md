# SOTA query paths: Gateway vs Ingestion

## Path A — Direct Ingestion HTTP

Clients call **`POST {ingestion_base}/v1/query`** (typical local stack: port **8888**). The handler runs the full **6-stage pipeline** in `services/ingestion_service/app.py`, including optional **AgREE** self-reflection (`core/agree_loop.py`) controlled by `max_agree_iterations` and pipeline config. Secondary AgREE iterations are **not** separate HTTP endpoints: they are **internal phases** of the same `/v1/query` request; metrics and structured logs are attributed to that request’s **`request_id`**.

## Path B — Agent via ZeroClaw gateway

Clients connect to **`WS {ZEROCLAW_BASE_URL}/ws/chat`** (default gateway port **42617**). The daemon runs the agent loop; when the model invokes **`project_knowledge`** with action **`query_ingestion_graph_rag`**, the Rust tool (`src/tools/project_query_tool.rs`) issues **`POST /v1/query`** to the Ingestion Service with headers **`X-API-Key`** and **`X-Request-ID`**. Thus Path B eventually hits the **same** Ingestion pipeline as Path A, with extra agent context and tool-output handling (including optional **truncation** via `ZEROCLAW_PROJECT_QUERY_MAX_OUTPUT_CHARS`).

## Context assembly (mental model)

| Stage | Path A | Path B |
|-------|--------|--------|
| User input | HTTP JSON body | WebSocket messages → agent |
| Retrieval / graph | Inside Ingestion | Same Ingestion call when tool runs |
| AgREE | Inside `/v1/query` | Same |
| Log correlation | `X-Request-ID` from client or server | Tool sends `X-Request-ID`; see `docs/ops/INGESTION_LOG_CORRELATION.md` |

## Related docs

- `docs/benchmarks/BENCHMARKS.md` — orchestrator phases, Path_B env flags
- `docs/ops/INGESTION_LOG_CORRELATION.md` — cross-service log correlation
- `docs/benchmarks/SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md` — endpoint matrix
