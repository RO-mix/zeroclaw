# Live session: System A + hint:rag (2026-04-12)

Session notes aligned with `.cursor/plans/Live agent System A testing-763a29d7.plan.md`.

## Preconditions (checklist)

| Item | Status |
|------|--------|
| Docker stack: Qdrant, Grafeo, Redis, ingestion-api (`docker-compose.prod.yml`) | Not verified in this session |
| Corpus phase 2: `py -3 tests/pilot/sota_benchmark_full.py --phases 2`, namespace `sota_benchmark` | Not verified |
| `INGEST_API_KEY` matches `services/ingestion_service/config.yaml` (`textnet-secret-key` in repo) | Set in shell before `zeroclaw agent` |
| `memory.project.ingestion_http_url` | Default is `http://localhost:8888`; explicit `[memory.project]` block added in workspace config |
| `[[model_routes]]` with `hint = "rag"` | Added (`openrouter` + `deepseek/deepseek-v3.2`) |
| Agent tool for ingestion `/v1/query` | **Fixed:** `ProjectQueryTool` is registered; LLM-facing name is **`project_knowledge`** (action `query_ingestion_graph_rag`). The plan text says “project_query”; use the tool name the model sees. |

## Matrix (fill after runs)

Use: `$env:RUST_LOG='info'` then `zeroclaw agent -m "..."` (add `--model hint:rag` where noted).

| ID | Prompt (short) | `--model` | Relevance 1–5 | Factual | Log note |
|----|------------------|-----------|---------------|---------|----------|
| L1 | L1_01 from `tests/pilot/benchmark_graphrag.py` via `project_knowledge` | default | | | |
| L2 | L2_01 | default | | | |
| L3 | L3_01 | default | | | |
| L4 | L4_01 | default | | | |
| R1 | Short general question, no tool mention | default | | | |
| R2 | Same as L1 | `hint:rag` | | | |
| M1 | Fact from agent memory only (no corpus tool) | default | | | `retrieval_stages` in logs |

## What to tune next (after first pass)

- Correlate ingestion JSON `pipeline_log` with `RUST_LOG` retrieval lines when both paths run in one session.
- One change per iteration (model route vs corpus vs ingestion errors vs `memory.grafeo.url` host vs Docker service names).
