# Query pipeline: agent contract (living)

**Purpose:** Short, **git-tracked** rules for anyone (human or agent) changing **Graph-RAG**, **query decomposition**, **ingestion ↔ agent** integration, or related **gRPC/proto** on branch `feature/sota-memory`. Update this file **in the same PR** when behavior, endpoints, or contracts change.

**Status:** Migration in progress — current runtime may still match [sota-query-paths.md](sota-query-paths.md) (HTTP Path A/B) while code moves toward gRPC-first; the **target invariants** below stay valid unless this doc is revised.

**Last updated:** 2026-04-14

**Detailed roadmap:** `.cursor/plans/Rust query decomposition-53fa7d95.plan.md` (phases 0–10, risks, merge strategy).

---

## Target invariants (do not violate without explicit ADR/PR discussion)

1. **Branch:** Memory / query-pipeline work ships from **`feature/sota-memory`** (not `main`). Read [sota-hybrid-memory.md](sota-hybrid-memory.md) before changing memory subgraphs; keep **minimal core touch** per [AGENTS.md](../../AGENTS.md).

2. **Decomposition LLM:** Any LLM used for **decompose / refine** must go through ZeroClaw’s **`dyn Provider`** and **`[[model_routes]]`** (e.g. `hint:decompose`). **No** standalone Python LLM client dedicated only to decomposition in the steady state (temporary bridges must be flagged and removed on schedule).

3. **Transport (target):** **gRPC** is the **primary** inter-process API for ingestion query operations that today are split across HTTP and gRPC. Extend **`ingestion_grpc_url`** and the existing Rust client in `src/ingest/client.rs` / generated protos — **do not** add a second client (e.g. HTTP) for the **same** logical operation once it exists on gRPC.

4. **Protobuf source of truth:** There must be **one** canonical `ingestion.proto` consumed by Rust (`build.rs` → `proto/ingestion.proto`) and by the Python service (`services/ingestion_service/protos/`). **Drift** between these trees is a **bug**. New RPCs (e.g. `Decompose`, `GraphRagQuery`, `GetChunks`) are added there and documented below in **Implemented contracts**.

5. **Auth and tracing:** Mirror **`X-API-Key`** and **`X-Request-ID`** semantics using **gRPC metadata** for new RPCs; do not invent parallel secret headers without a security review.

6. **Gateway:** Prefer new logic under **`src/query/…`** with **tonic** servicers; keep edits to `src/gateway/api.rs` **minimal**. A **sidecar** binary is acceptable until the public API stabilizes.

7. **Acceptance:** Preserve **golden JSON parity** with Python where applicable; document intentional deltas in PRs and in **Drift / exceptions** below.

---

## Implemented contracts (maintainers: keep in sync with code)

| Item | As of last update | Notes |
|------|-------------------|--------|
| Path B agent tool | `project_knowledge` → `query_ingestion_graph_rag` | `src/tools/project_query_tool.rs` — **Shipping / default features:** `graph-grpc` is **on** (see `Cargo.toml` `default`, `docker-compose.prod.yml` / `Dockerfile.prod` build args). **gRPC** `GraphRagQuery` first; on failure, **HTTP fallback** `POST /v1/query` with the same JSON body. **Custom builds** with `--no-default-features` and without `graph-grpc`: HTTP only for Path B. Same pattern for `query_ingestion_chunks` / `GetChunks`. |
| Path A | `POST {ingestion}/v1/query` | `services/ingestion_service/app.py` |
| Graph-RAG / chunks gRPC | `GraphRagQuery`, `GetChunks` on `IngestionService` | `proto/ingestion.proto`; JSON body in `json_response` matches HTTP 200 payloads. |
| Query decomposition gRPC | `QueryDecomposition.Decompose` | `proto/ingestion.proto`; `json_response` matches HTTP `POST /v1/decompose`. Optional Rust sidecar binary: `zeroclaw-query-decomposition`. **Auth:** if `INGEST_API_KEY` or `ZEROCLAW_INGEST_API_KEY` is set in the sidecar process, clients must send the same value in metadata as `x-api-key` (same as ingestion HTTP `X-API-Key`); if no key is configured, the sidecar accepts calls without metadata (local dev only). Optional `x-request-id` for tracing. |
| Ingestion gRPC (existing) | Port from `INGEST_GRPC_PORT` / config | `ingestion_grpc_server.py`; Rust client compiled with **`graph-grpc`** (enabled in **default** features). |
| Canonical proto (Rust build) | `proto/ingestion.proto` | **Must match** `services/ingestion_service/protos/ingestion.proto` (CI: `dev/check-ingestion-proto.sh`). |
| Config keys | `ingestion_http_url`, `ingestion_grpc_url`, `[memory.project.query_decompose]`, … | `src/config/schema.rs` — `ProjectConfig` / `ProjectMemoryConfig` |
| Planner → operational Grafeo | MERGE `:PlannerTask` / `[:PLAN_CHILD]` | `src/graph/planner/grafeo_projection.rs`; SQLite `TreeCheckpoint` stays source of truth (ADR-005); optional `[graph.planner] grafeo_projection_enabled`. Structured logs: target `graph.planner_projection`, fields `layer`, `bridge_type`, `grafeo_namespace`, `projection_duration_ms`. |

_Add rows here when you add RPCs, env vars, or config keys._

---

## Drift / exceptions (temporary)

_List known temporary bridges (e.g. HTTP + gRPC both active) with owner and removal target._

| Exception | Since | Remove by / condition |
|-----------|--------|------------------------|
| Path B HTTP fallback after gRPC failure | (current) | **Resilience** when gRPC is down or misconfigured — not the primary path when `graph-grpc` is enabled. Remove or narrow when operators rely solely on gRPC and monitoring covers failures. |
| Builds without default features (`--no-default-features` or minimal feature set) | (current) | Path B uses HTTP for Graph-RAG/chunks unless `graph-grpc` is enabled explicitly — document in ops runbooks. |
| Python ingestion may delegate decomposition to Rust | (optional) | Set `ZEROCLAW_QUERY_DECOMPOSITION_GRPC=host:port` in the ingestion environment (or `[memory.project.query_decompose].delegate_decompose_grpc` consumed by tooling). Python `QueryDecomposer` no longer performs LLM refine; steady path uses Rust delegate or deterministic Python. |
| Rust in-process Graph-RAG shell vs ingestion | (current) | Stages 7–9 in-tree: [`graph_rag_query_rust_native`](../../src/query/pipeline.rs) + [`PassageAdjacencyGraphBuilder`](../../src/query/local_graph.rs) + [`GraphHeuristicAgreeEngine`](../../src/query/agree.rs); config wiring via [`query::stack`](../../src/query/stack.rs). **Production** Path A/B for full Grafeo/orchestration parity with Python still goes through **`IngestionClient::graph_rag_query`** (gRPC) until operators switch; stage 10 is “Python off hot path,” not yet the default for Path A. |

---

## PR checklist (touching this area)

- [ ] Updated **Implemented contracts** or **Drift** in this file if behavior or endpoints changed.
- [ ] If proto changed: Rust + Python stubs regenerated; **no** unsynced duplicate `.proto`.
- [ ] Linked relevant benchmark or golden test path in PR description.
- [ ] If gateway touched: confirm diff is limited to agreed mount pattern (see plan).

---

## Phase 4 alignment (ingest isolation — Grafeo roadmap)

Cross-links [ADR-005 §2–3](adr-005-grafeo-layers-bridges-trust-ingest.md) (ingest boundary, optional second Grafeo URL) and the [Grafeo implementation plan](../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md) phase 4.

**Checklist (maintainers — update this section when shipping phase 4 work):**

- [x] Corpus / bulk Graph-RAG data uses a **reserved namespace** and/or **separate Grafeo base URL** from the live agent operational graph (see ADR-005). *Policy + e2e:* [`ingest_graph_isolation_e2e.rs`](../../tests/integration/ingest_graph_isolation_e2e.rs); separate base URL remains a deployment choice documented in ADR-005.
- [x] Stable **cross-references** between agent and ingestion use shared IDs (`chunk_id`, `doc_id`, entity ids) in proto and HTTP payloads; no duplicated long prose in the agent graph without the ingestion/tool path. *See* `GetChunks` / `GraphRagQuery` in `proto/ingestion.proto` and Path B tool.
- [x] **Path B** migration: gRPC-first with HTTP fallback for `GraphRagQuery` / `GetChunks` is documented in **Implemented contracts** and **Drift**; tighten Drift when HTTP is removed.
- [x] **PR checklist** below still passes for any touched endpoint or proto.

**Automated coverage (HTTP Path B, mock Ingestion):** integration tests in [`tests/integration/ingestion_http_contract.rs`](../../tests/integration/ingestion_http_contract.rs) assert `POST /v1/query` and `POST /v1/chunks` headers (`X-API-Key`, `X-Request-ID`), JSON bodies, and that the tool `namespace` is independent of `memory.grafeo.namespace`. Does **not** replace Grafeo/write isolation tests (separate DB/namespace) when those run against a real graph.

**E2e (Grafeo vs corpus namespace):** [`tests/integration/ingest_graph_isolation_e2e.rs`](../../tests/integration/ingest_graph_isolation_e2e.rs) — creates an `:Entity` only in the corpus `namespace`, asserts it does not match an operational `namespace` query, then deletes. Skips when `GRAFEO_URL` is unreachable (same pattern as `graph_e2e`). May use literal Cypher where convenient; parameterized paths use tagged params via [`grafeo_params`](../../src/graph/grafeo_params.rs).

---

## Next: Rust query decomposition (separate PRs)

Work is tracked in [`.cursor/plans/Rust query decomposition-53fa7d95.plan.md`](../../.cursor/plans/Rust%20query%20decomposition-53fa7d95.plan.md): golden JSON baseline, deterministic Rust decompose, Provider-only LLM refine, then gateway/worker wiring. **Do not** block ingestion/gRPC contract work on this stream; keep protos stable first.

---

## Related docs

- [sota-query-paths.md](sota-query-paths.md) — Path A/B, two-step chunk fetch, payload shape.
- [sota-hybrid-memory.md](sota-hybrid-memory.md) — hybrid memory architecture.
- [graph-rag-pipeline.md](graph-rag-pipeline.md) — pipeline overview (if present).
- [adr-005-grafeo-layers-bridges-trust-ingest.md](adr-005-grafeo-layers-bridges-trust-ingest.md) — operational Grafeo layers, typed bridges, ingest boundary (complements this contract on the **agent graph** side).
- [Grafeo layers / bridges / ingest roadmap](../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md) — phased plan; **§3.11** cross-links target invariants here.
- [AGENTS.md](../../AGENTS.md) — repo-wide agent rules and risk tiers.
