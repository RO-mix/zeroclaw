# System Architecture

**Продуктовые требования:** [PRD.md](PRD.md). Дополнительные архитектурные документы: [architecture/server_multi_tenant.md](architecture/server_multi_tenant.md) (многопользовательский режим), [architecture/conversations_chats_spec.md](architecture/conversations_chats_spec.md) (чаты Ask по делам), [architecture/hearing_opencode_mas.md](architecture/hearing_opencode_mas.md) (план OpenCode для симуляции заседания), [architecture/mas_agents_data_flow.md](architecture/mas_agents_data_flow.md) (MAS: агенты, потоки данных, инструменты и скиллы ролей), [architecture/intelligent_context_engine_concept.md](architecture/intelligent_context_engine_concept.md) (концепция интеллектуальной выборки контекста и вторичного LLM для слоя C / каталога документов).

This project is a **universal court engine and portable skill/tool package** for multi-agent environments (e.g. Agent0, Cursor). The core is IDE-independent; hosts connect via thin adapters over the same CLI/API contract.

## Four-Layer Model

1. **Universal engine** — IDE-independent core: CLI entrypoints (`ask_orchestrator.py`, `run_task_mode.py`, `run_hearing_integrated.py`, `generate_rebuttal.py`) and Python API (`court_model.py`, `skills.court_graph_rag.api.query_case`). This is the canonical product surface.
2. **Retrieval layer** — Librarian, `GraphQueryEngine`, SmartContextBuilder. Graph data is loaded via **`get_graph_store()`** ([court_db/graph_store.py](../court_db/graph_store.py)) with `COURT_GRAPH_BACKEND` (default `auto`: PuppyGraph if configured and non-empty, else JSON file, else PostgreSQL graph tables). Raw payloads are normalized with **`backend_to_engine_graph()`** before the engine. Details: [adr/001-graph-read-backends.md](adr/001-graph-read-backends.md). Memgraph/FAISS remain optional adapters for future work.
3. **Case package** — Per-case data: `data/{case_id}/md/`, `outputs/{case_id}/graph/`, `config/cases/{case_id}.json`. Source of truth for any case is MD + graph + config. Under `graph/`, besides `graph_{case_id}.json`, the engine may write **G2** `case_procedural_state.json`, **TOC** `case_outline.json`, optional **G4a** `graph_link_proposals.json` and **G4b** `case_argument_layer.json` (see [USAGE.md](USAGE.md) and [architecture/mas_agents_data_flow.md](architecture/mas_agents_data_flow.md)).
4. **Host adapters** — Cursor (`.cursor/rules/`), Agent0 (`.a0proj/project.json`, `.a0proj/instructions/`). They only route user intent to engine commands and display results; they do not define core logic.

## Design Philosophy

This system implements **centralized RAG with distributed reasoning**.
All agents access evidence through a single Librarian (see [LIBRARIAN.md](LIBRARIAN.md) for full contract and env reference), ensuring:
- ✅ Consistent evidence base across all agents
- ✅ Neutral fact-finding (Librarian retrieves; agents reason)
- ✅ Reduced hallucination risk — retrieval is grounded in case documents and graph; agents are instructed to cite sources and avoid inventing facts. This significantly lowers but does not eliminate the risk of LLM misinterpretation.

## Orchestrator Agent and Two Modes

The **Orchestrator Agent** (Python) is the main coordinator: it manages flow, routes requests, and **forms all final documents** (hearing protocol, reports, task-mode output). It sits above the three role agents and the Librarian.

**Two modes of operation:**

| Mode | Description | Who leads | Output |
|------|-------------|-----------|--------|
| **Task** | User asks a one-off task (e.g. «Опровергни позицию ответчика и заключение экспертизы»). One agent (by role) runs the task, may call others as subagents; Orchestrator assembles the final document. | Chosen role or Orchestrator delegating to role | Single document (rebuttal, reply, etc.) |
| **Hearing** | Judge, Plaintiff, Defendant take turns speaking and querying documents. Orchestrator runs the fixed/dynamic sequence and produces protocol + transcript + report. | Orchestrator | Protocol (MD), transcript (JSON), citation report |

User can also **ask the Orchestrator** questions (e.g. «Что думает истец о заключении экспертизы?»). The Orchestrator infers the role, calls the corresponding subagent via `call_subordinate(profile, task)`, and returns a report with that role's answer.

## Component Diagram

```
┌─────────────────────────────────────────────────────────────┐
│              ORCHESTRATOR AGENT (Python)                     │
│    Flow control, routing, final documents (protocol/report) │
└───────────────────────────┬─────────────────────────────────┘
                            │
┌───────────────────────────┼─────────────────────────────────┐
│                     LAYER 3: ROLE AGENTS                    │
│  ┌─────────┐  ┌─────────┐  ┌─────────┐  ┌─────────┐        │
│  │Plaintiff│  │Defendant│  │  Judge  │  │Librarian│        │
│  │ Agent   │  │ Agent   │  │ Agent   │  │ (RAG)   │        │
│  └────┬────┘  └────┬────┘  └────┬────┘  └────┬────┘        │
│       │            │            │            │              │
│       └────────────┴────────────┴────────────┘              │
│                     │                                       │
├─────────────────────┼───────────────────────────────────────┤
│   LAYER 2: RAG      │  (Knowledge Broker)                    │
│                     ▼                                        │
│         ┌─────────────────┐                                  │
│         │   Librarian     │ ← query(text), Document Query API │
│         └────────┬────────┘                                  │
│                  │                                            │
├──────────────────┼────────────────────────────────────────────┤
│   LAYER 1: DATA  ▼                                             │
│         ┌─────────────────────────────────┐                  │
│         │ Case files (MD), Graph (JSON)    │                  │
│         └─────────────────────────────────┘                  │
└──────────────────────────────────────────────────────────────┘
```

## Retrieval (hybrid, token economy)

> Full Librarian contract, env reference, and pipeline details: **[LIBRARIAN.md](LIBRARIAN.md)**.

- **Librarian** is the single entry point: `Librarian.query(text, strategy="hybrid", top_k=...)`. Strategy **hybrid** returns a **graph block** plus **RRF-merged vector + BM25 chunks** (two ranked lists fused; graph is not inside RRF). Default combined size is bounded by **`COURT_LIBRARIAN_HYBRID_CHAR_BUDGET`** (default 16000 chars), split via **`COURT_LIBRARIAN_GRAPH_CHAR_MAX`**. Response may include **`backends_used`** (graph / vector / lexical).
- **Task documents** (rebuttal, proof): `Librarian.gather_context_for_document_task(intent)` builds **layer A** (structured graph), **layer B** (several hybrid queries), **layer C** (curated MD from `rebuttal_sources` / `proof_sources`). Orchestrator and simulation do not read case MD outside Librarian for these flows.
- Optional **`COURT_GRAPH_SCOPED_HYBRID`**: restrict chunk retrieval to documents linked from the graph + curated list.
- **Baseline:** JSON graph + optional Qdrant + optional md_dir for BM25. Memgraph/FAISS are optional backend adapters; not required for the engine to run.

## Agent Communication Flow

```
Round 1: Librarian (Setup)
  └─ Reads all documents → Creates Knowledge Map

Round 2: Plaintiff (Opening)
  ├─ Queries Librarian: "give me contract terms"
  ├─ Queries Librarian: "find precedent against force majeure"
  └─ Delivers Opening Statement (with citations)

Round 3: Defendant (Response)
  ├─ Queries Librarian: "show my evidence"
  ├─ Queries Librarian: "find penalty reduction precedent"
  └─ Delivers Counter-Argument (with citations)

Round 4: Judge (Decision)
  ├─ Reads all prior statements (via §§include)
  ├─ Applies statutes and precedents
  └─ Renders binding decision with calculations
```

## Data Flow (high-level)

```mermaid
flowchart LR
  subgraph input [Input]
    PDF[PDF / MD]
    Config[Config case]
  end
  subgraph pipeline [Pipeline]
    Convert[convert_case]
    BuildGraph[build_graph]
    Index[index_case]
  end
  subgraph storage [Storage]
    MD[MD + conversion_log]
    Graph[JSON graph]
    Qdrant[Qdrant]
  end
  subgraph query [Query]
    AgentAPI[Agent / API]
    Librarian[Librarian]
    Hybrid[graph + vector + lexical]
  end
  subgraph hearing [Hearing]
    Orch[Orchestrator]
    Agents[Role agents]
    Protocol[protocol / transcript]
  end
  PDF --> Convert
  Config --> BuildGraph
  Convert --> MD
  MD --> BuildGraph
  BuildGraph --> Graph
  MD --> Index
  Index --> Qdrant
  AgentAPI --> Librarian
  Librarian --> Hybrid
  Hybrid --> Graph
  Hybrid --> Qdrant
  Orch --> Agents
  Agents --> Librarian
  Orch --> Protocol
```

1. **Input:** Case documents (PDF/MD), config. **Convert** (convert_case) → MD + conversion_log.
2. **Build graph** (build_graph) → JSON graph in `outputs/{case_id}/graph/`.
3. **Index** (index_case) → Qdrant vectors for hybrid retrieval.
4. **Query:** Agent or API calls Librarian; Librarian uses **hybrid** (graph + vector + lexical/BM25), returns token-bounded context.
5. **Hearing:** Orchestrator runs role agents; each agent queries Librarian; Orchestrator writes protocol/transcript under `outputs/{case_id}/`. Outputs are never used as input evidence.

## Key Innovations

| Innovation | Benefit |
|------------|---------|
| **Librarian Pattern** | Single source of truth prevents contradictions |
| **§§include** | Responses reference directly, no rewriting |
| **Sequential Pipeline** | Respects judicial procedure |
| **Precedent Grounding** | Decisions follow established law |

## Task registry, prompt blocks, committee LLM

- **`config/task_registry.yaml`** — intent_id (`ask.*`, `hearing.<role>.<stage>`) → `block_ids`, `allowed_tools`, `tags` (`critical` — опциональный комитет моделей). Загрузка: `skills.court_simulation.task_registry`.
- **`config/prompt_blocks.yaml`** — именованные фрагменты системного промпта с условием `if_profile` по `case_profile` (например `has_expert_opinions`). Загрузка: `skills.court_simulation.prompt_blocks`.
- **`case_profile`** в `get_hearing_context`: флаги графа (`has_expert_opinions`, `has_money_transfers`, `has_products`, `has_claims`) + при наличии конфига дела — `case_subject` (краткое описание предмета).
- **Комитет моделей** (опционально): `COURT_LLM_COMMITTEE=1` и `COURT_LLM_COMMITTEE_MODELS=model1,model2` — для intent с тегом `critical` (решение суда, опровержение, доказательства истца) вызывается `try_call_llm_committee` (стратегия vote). Иначе — одиночный `try_call_llm`.
- **Экспорт таблицы intent → tools:** `python scripts/export_task_registry_md.py`

## HTTP API и десктоп (Electrobun)

- **Выбор провайдера Ask (``COURT_ASK_PROVIDER``):** переменная окружения ``COURT_ASK_PROVIDER`` (или алиас ``COURT_LLM_PROVIDER``) переключает маршрут ``POST /ask`` на серверной стороне:
  - `openrouter` (по умолчанию) — прямой LLM через `ask_orchestrator` → `try_call_llm` (OpenRouter API).
  - `opencode` — мультиагентная оркестрация через CLI `vendor/opencode/opencode run --agent court-orchestrator`, subprocess с парсингом JSONL. Логика вынесена в модуль `skills/court_opencode/runner.py`, который используют и API, и тесты. Бинарник ищется в `vendor/opencode/opencode[.exe]`.

  Опционально в теле `POST /ask` поле `ask_provider` (`openrouter` \| `opencode`) переопределяет env, если сервер это разрешает (см. `COURT_DENY_CLIENT_ASK_PROVIDER` в [USAGE.md](USAGE.md)).
  
  Формат ответа (`AskResponse`) одинаков для обоих путей; веб-клиенту переключение прозрачно. В настройках Court Desktop поле `llmProvider` пишется в `.court-desktop-settings.json` (`openrouter` \| `agent` \| `zeroclaw` \| `opencode`). При `opencode` на сервере Desktop тоже может всегда звать `fetchAsk` вместо локального subprocess.

  `GET /health` возвращает `ask_provider` (текущее значение) и `opencode_binary_found: bool`.

- **Интеграционные тесты релевантности Ask (рубрики):** `tests/test_ask_relevance_real.py` и `tests/test_api_e2e_relevance.py` (маркер `real_llm`) по умолчанию идут через **прямой OpenRouter** (`COURT_REAL_ASK_BACKEND=openrouter`, тот же путь, что типичный `POST /ask` без OpenCode). **OpenCode MAS** (`run_opencode_ask` → `court-orchestrator`) включается явно: `COURT_REAL_ASK_BACKEND=opencode`. Поля `request_type` / `role` / `target_party` для проверки рубрик берутся из `compute_ask_routing()` — того же правила, что и в `ask_orchestrator` до вызова LLM. Запуск: `python scripts/run_real_llm_tests.py`; см. [tests/README.md](../tests/README.md).

Минимальный FastAPI-сервер в [`api/server.py`](../api/server.py): `POST /ask`, `POST /hearing/run` (с полем `transcript` в ответе), `POST /hearing/run/stream` (NDJSON), `GET /cases`, `GET /cases/{id}/paths`, `GET /cases/{id}/highlights` (заглушка), `GET /health`. Десктопный процесс Bun (`desktop/court-desktop`) проксирует эти вызовы из webview через RPC; список дел предпочтительно с `GET /cases`, при недоступности API — чтение `config/cases` с диска. Подробности эндпоинтов — см. [USAGE.md](USAGE.md) и OpenAPI по адресу `/docs` при запущенном сервере.
