# Agent loop + hybrid SOTA memory: реальный датафлоу (C4, DFD, Sequence/Event)

Этот документ фиксирует **наблюдаемое поведение кода** на момент последней правки (**2026-04-14**). При расхождении с другими страницами или с ADR **канон — код** (и тесты): документы и диаграммы обновляют под фактический путь исполнения; см. [`adr-005-grafeo-layers-bridges-trust-ingest.md`](../adr-005-grafeo-layers-bridges-trust-ingest.md) (подраздел _Documentation vs code_) и §3.10 в [плане реализации](../../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md). Сводный статус SOTA-memory и трёх контуров графа: [`../sota-memory-status-and-graph.md`](../sota-memory-status-and-graph.md).

## Док ↔ код: важные расхождения

Таблица ниже — не «док прав, код нет», а перечень мест, где **старые или маркетинговые формулировки** расходились с реализацией; **описание колонки «Код» считать верным** до следующей смены кода.

| Тема                          | Документация                                                                | Код                                                                                                                                                                                                                                                                                                                  |
| ----------------------------- | --------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| «5 слоёв в одном вызове»      | [`sota-hybrid-memory.md`](../sota-hybrid-memory.md) описывает мультиплексор | Инжект контекста в промпт идёт через `Memory::recall` → [`MultiplexMemory::recall`](../../../src/memory/sota_hybrid.rs): **SQLite + Qdrant + Grafeo + Honcho**, без локального `KnowledgeGraph`.                                                                                                                     |
| `hybrid_recall`               | Расширенный путь с KG                                                       | [`MultiplexMemory::hybrid_recall`](../../../src/memory/sota_hybrid.rs) **не вызывается** из agent loop / loader; только тесты ([`project_memory_e2e.rs`](../../../tests/integration/project_memory_e2e.rs)).                                                                                                         |
| Стадия `cognitive` в pipeline | Ожидание Honcho на стадии pipeline                                          | [`PipelinedMemoryLoader::from_memory_section`](../../../src/agent/memory_loader.rs) задаёт `cognitive_memory: None` — стадия `cognitive` **никогда не получает отдельный Honcho-backend**, пока это не проводят отдельным `Arc`. Honcho всё равно участвует через **`memory.recall()`** при `backend = sota_hybrid`. |

---

## Матрица: конфиг → исполняемый путь

| Условие                                            | Загрузчик контекста                                                                                                              | Вызов памяти                                                                                                                   | Граф / векторы                                                                                                                                                                                                                         |
| -------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `[memory] use_retrieval_pipeline = false` (дефолт) | [`DefaultMemoryLoader`](../../../src/agent/memory_loader.rs)                                                                     | Один [`MultiplexMemory::recall`](../../../src/memory/sota_hybrid.rs) (если `backend = hybrid` / `sota_hybrid`)                 | Параллельно: SQLite FTS/vector merge, опц. Qdrant, [`GrafeoMemory::recall`](../../../src/memory/grafeo.rs), опц. Honcho. **Локальный KG не используется.**                                                                             |
| `use_retrieval_pipeline = true`                    | [`PipelinedMemoryLoader`](../../../src/agent/memory_loader.rs) → [`RetrievalPipeline::recall`](../../../src/memory/retrieval.rs) | Стадии из `retrieval_stages`; `fts` и `vector` **каждая** вызывают `memory.recall` (полный multiplex), затем RRF при >1 списке | Дополнительно: стадии `graph` / `graph_rag` → **прямой** `POST {grafeo_url}/cypher` ([`query_graph_entities`](../../../src/memory/retrieval.rs), [`query_graph_rag`](../../../src/memory/retrieval.rs)), не через `GrafeoMemory` trait |
| Онлайн проектный Graph-RAG                         | Не через `Memory`                                                                                                                | Инструмент `project_knowledge` → [`project_query_tool.rs`](../../../src/tools/project_query_tool.rs)                           | `POST` на Ingestion `/v1/query` (Path B в [`sota-query-paths.md`](../sota-query-paths.md))                                                                                                                                             |

**Три стиля доступа к графу (не смешивать на диаграммах без подписи):**

1. **GrafeoMemory** — HTTP из реализации `Memory::recall` / `store` ([`grafeo.rs`](../../../src/memory/grafeo.rs)).
2. **RetrievalPipeline** — произвольный Cypher в `retrieval.rs` для стадий `graph` / `graph_rag`.
3. **Ingestion** — отдельный сервис, агент дергает по инструменту, не как этап `load_memory_context_unified`.

---

## ADR-005: целевое состояние — слои Grafeo, мосты, граница инджеста

Ниже — **целевая архитектура** (принятая в [`adr-005-grafeo-layers-bridges-trust-ingest.md`](../adr-005-grafeo-layers-bridges-trust-ingest.md)), а не обязательно текущая реализация каждого узла. Наблюдаемые пути загрузчика по-прежнему описаны в матрице выше и в sequence-диаграммах.

**Ключевые правила:**

- Один **кластер Grafeo** для оперативного графа; **слои** — соглашения об именовании (`namespace`, labels, свойство `layer` или тип узла).
- **Корпусный KG-RAG** — отдельный контур: по умолчанию отдельный **`namespace`**, зарезервированный под инджест; опционально второй **base URL** Grafeo для физической изоляции. Контекст промпта не читает корпус «напрямую» без контракта (инструмент / Path B).
- **Планировщик:** каноническое состояние в **SQLite**; в Grafeo — **eventual** проекция; при `[graph.planner] grafeo_projection_debounce_ms > 0` серия мутаций сливается в один MERGE после паузы (см. ADR-005). On-demand перед тяжёлым read-path — при появлении такого пути в рантайме.
- **Мосты** между сущностями/слоями — только с типом `bridge_type`, политикой **trust** и детерминированными правилами в hot path (подробности в ADR).

```mermaid
flowchart TB
  subgraph opGrafeo [Один Grafeo operational]
    subgraph layers [Логические слои]
      SEM[Semantic_dialog]
      PLN[Planner_projection]
      BRG[Typed_bridge_edges]
    end
  end
  subgraph ingestContour [Отдельный контур корпуса]
    CORP[Ingestion_graph_vectors]
  end
  AG[Agent_runtime]
  SQL[(Planner_SQLite_SoT)]
  AG --> opGrafeo
  AG --> SQL
  SQL -.->|eventual_projection| PLN
  AG -->|on_demand_tool| CORP
  SEM --- BRG
  PLN --- BRG
```

**Связность подграфов:** долговременные связи слоёв и корпуса — **персистентные** узлы/рёбра в Grafeo (и стабильные id для сквозных ссылок). Обходы **Louvain / PageRank / BFS** и см. [`graph-rag-pipeline.md`](../graph-rag-pipeline.md) — для retrieval и аналитики на подграфе; они **не заменяют** типизированные мосты (см. §3.9 в плане реализации).

---

## C4 — Level 1 (Context)

```mermaid
flowchart LR
  User["User or channel"]
  ZC["ZeroClaw agent runtime"]
  LLM["LLM provider"]
  SQL[(SQLite episodic)]
  QD[(Qdrant)]
  GF[(Grafeo)]
  HC[(Honcho)]
  ING["Ingestion service"]

  User -->|"messages"| ZC
  ZC -->|"chat completions"| LLM
  ZC -->|"recall / store"| SQL
  ZC -->|"optional"| QD
  ZC -->|"optional"| GF
  ZC -->|"optional"| HC
  ZC -->|"on-demand project KB"| ING
```

## C4 — Level 2 (Containers)

```mermaid
flowchart TB
  subgraph agentRuntime ["Agent runtime"]
    Loop["loop.rs process / interactive"]
    Tools["Tool registry"]
    TCL["run_tool_call_loop"]
  end

  subgraph memorySub ["Memory subsystem"]
    LMU["load_memory_context_unified"]
    DML["DefaultMemoryLoader"]
    PML["PipelinedMemoryLoader"]
    MUX["MultiplexMemory sota_hybrid"]
    RP["RetrievalPipeline"]
  end

  subgraph ext ["External HTTP"]
    GFHTTP["Grafeo"]
    QDHTTP["Qdrant"]
    HHHTTP["Honcho"]
    INGHTTP["Ingestion"]
  end

  Loop --> LMU
  LMU --> DML
  LMU --> PML
  DML --> MUX
  PML --> RP
  RP --> MUX
  MUX --> QDHTTP
  MUX --> GFHTTP
  MUX --> HHHTTP
  Tools --> INGHTTP
  Loop --> TCL
  TCL --> Tools
```

## C4 — Level 3 (Components, упрощённо)

```mermaid
flowchart TB
  PM["process_message_with_mem"]
  LMU["load_memory_context_unified"]
  subgraph loaders ["Loaders"]
    DEF["DefaultMemoryLoader load_context"]
    PIPE["PipelinedMemoryLoader load_context"]
  end
  subgraph backends ["Backends"]
    MUX["MultiplexMemory recall"]
    RP["RetrievalPipeline recall"]
    GF["GrafeoMemory"]
    LIB["fuse_ranked_lists RRF"]
  end

  PM --> LMU
  LMU --> DEF
  LMU --> PIPE
  DEF --> MUX
  PIPE --> RP
  RP --> MUX
  RP --> GF
  RP --> LIB
  subgraph tools ["On demand tools"]
    PQT["project_query_tool"]
  end
  PM --> PQT
```

---

## DFD — уровень 0 (один ход агента)

```mermaid
flowchart LR
  U["User message"] --> P1["Optional autosave"]
  P1 --> DS1[(SQLite)]
  P1 --> DS2[(Async writes Qdrant Grafeo Honcho)]

  U --> P2["Build memory context"]
  P2 --> DS3[(Stores recall)]
  P2 --> P3["Assemble enriched user text"]
  P3 --> P4["Build history system plus user"]
  P4 --> P5["Optional history prune"]
  P5 --> P6["run_tool_call_loop"]
  P6 --> P7["LLM"]
  P7 --> P8["Execute tools"]
  P8 --> DS4[(Side effects files shell tools memory)]
  P8 --> P7
```

**Поток данных контекста:** `query` → `Vec<MemoryEntry>` → строка `[Memory context]...[/Memory context]` → префикс к пользовательскому сообщению ([`memory_loader.rs`](../../../src/agent/memory_loader.rs)).

## DFD — режим `use_retrieval_pipeline = true` (деталь)

```mermaid
flowchart TB
  Q["Query string"] --> CACHE["Stage cache"]
  CACHE -->|"miss"| FTS["Stage fts"]
  FTS --> MUX1["memory recall full multiplex"]
  FTS -->|"early return high FTS"| OUT["Return or cache"]
  FTS --> VEC["Stage vector"]
  VEC --> MUX2["memory recall multiplex again"]
  G["Stage graph"] --> CY1["POST cypher graph entities"]
  GR["Stage graph_rag"] --> CY2["POST cypher BFS chunks"]
  MUX1 --> RRF["fuse_ranked_lists"]
  MUX2 --> RRF
  CY1 --> RRF
  CY2 --> RRF
  RRF --> OUT
```

**Замечание для архитектуры:** стадии `fts` и `vector` обе вызывают один и тот же [`memory.recall`](../../../src/memory/retrieval.rs) без различия режима поиска — это **два полных прохода** по multiplex (если нет FTS early return), затем слияние рангов.

---

## Sequence — типичный путь (hybrid backend, `use_retrieval_pipeline = false`)

```mermaid
sequenceDiagram
  participant Loop as AgentLoop
  participant LMU as load_memory_context_unified
  participant DML as DefaultMemoryLoader
  participant MUX as MultiplexMemory
  participant SQL as SqliteMemory
  participant QD as Qdrant optional
  participant GF as Grafeo optional
  participant HC as Honcho optional

  Loop->>LMU: user message and session id
  LMU->>DML: load_context
  DML->>MUX: recall
  par parallel recall
    MUX->>SQL: recall
    MUX->>QD: recall
    MUX->>GF: recall
    MUX->>HC: recall
  end
  MUX-->>DML: merged MemoryEntry list
  DML->>DML: decay and min score filter
  DML-->>Loop: memory context string
  Loop->>Loop: enrich user message and history
```

## Sequence — pipeline с Grafeo stages

```mermaid
sequenceDiagram
  participant PML as PipelinedMemoryLoader
  participant RP as RetrievalPipeline
  participant MUX as MultiplexMemory
  participant GC as Grafeo cypher HTTP

  PML->>RP: recall
  loop each stage in order
    RP->>MUX: recall on fts and vector stages
    RP->>GC: graph entities or graph_rag when configured
  end
  RP->>RP: fuse_ranked_lists RRF
  RP-->>PML: fused entries
```

## Sequence — on-demand Ingestion (Path B)

В **дефолтной** сборке включён feature **`graph-grpc`** (`Cargo.toml` `default`): сначала **gRPC** `GraphRagQuery` / `GetChunks` на `ingestion_grpc_url` с metadata, зеркалирующим `X-API-Key` и `X-Request-ID`; при ошибке — **HTTP** `POST /v1/query` или `/v1/chunks` с тем же телом. См. [`../sota-query-paths.md`](../sota-query-paths.md), [`../query-pipeline-agent-contract.md`](../query-pipeline-agent-contract.md).

```mermaid
sequenceDiagram
  participant LLM as LLM
  participant TCL as run_tool_call_loop
  participant Tool as project_knowledge
  participant GRPC as Ingestion gRPC
  participant HTTP as Ingestion HTTP

  LLM-->>TCL: tool call project_knowledge
  TCL->>Tool: execute
  alt graph-grpc OK
    Tool->>GRPC: GraphRagQuery or GetChunks
    GRPC-->>Tool: json_response
  else fallback or no grpc feature
    Tool->>HTTP: POST /v1/query or /v1/chunks
    HTTP-->>Tool: JSON body
  end
  Tool-->>TCL: truncated tool result
  TCL-->>LLM: tool result in history
```

---

## Sequence — запись в оперативный Grafeo после консолидации хода

После ответа ассистента `consolidate_turn` (если включена цепочка в `loop_.rs` / gateway) извлекает сущности; фаза 4 кладёт JSON графа в `Memory::store`. В `MultiplexMemory` это асинхронно доходит до `GrafeoMemory::store`, который парсит `GraphExtraction` и выполняет MERGE в namespace `[memory.grafeo]`.

```mermaid
sequenceDiagram
  participant Loop as Agent loop
  participant Con as consolidate_turn
  participant MUX as MultiplexMemory
  participant GF as GrafeoMemory

  Loop->>Con: user + assistant text
  Con->>Con: LLM JSON ConsolidationResult
  Con->>MUX: store facts, store graph_* JSON
  MUX->>GF: spawn store(graph payload)
  GF->>GF: ingest_graph_data MERGE Cypher
```

---

## Event-style — фазы одного «тика» пользователя (несколько мест в `loop_.rs`)

Упорядоченная лента для одного входящего сообщения (daemon / single-shot / интерактив — ветвления в одном файле):

| Фаза           | Что происходит (код)                                                                                                                                                          |
| -------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Thinking       | [`parse_thinking_directive`](../../../src/agent/thinking.rs) — опционально префикс system prompt                                                                              |
| Autosave       | `mem.store(..., Conversation)` если `memory.auto_save` и длина ≥ порога ([`loop_.rs`](../../../src/agent/loop_.rs))                                                           |
| Memory context | [`load_memory_context_unified`](../../../src/agent/memory_loader.rs)                                                                                                          |
| Hardware RAG   | `build_hardware_context` если настроено                                                                                                                                       |
| Enrich         | `[Memory context]…[/{now}] user text`                                                                                                                                         |
| History        | `ChatMessage::system` + user; опционально [`prune_history`](../../../src/agent/history_pruner.rs)                                                                             |
| Tool filter    | `compute_excluded_mcp_tools`                                                                                                                                                  |
| Agentic loop   | [`run_tool_call_loop`](../../../src/agent/loop_.rs): LLM → tools → снова LLM до ответа без tool calls или лимита итераций; внутри — preemptive trim, loop detection, approval |

```mermaid
flowchart LR
  T["Thinking parse"] --> A["Autosave"] --> M["load_memory_context"] --> E["Enrich and history"]
  E --> R["run_tool_call_loop"]
```

---

## Точки входа `load_memory_context_unified` в `loop_.rs`

- Интерактивный режим: после autosave, перед enriched user message (~строки 4273–4280).
- Одиночное сообщение с памятью: ~3973–3979 (autosave перед этим ~3956–3969).
- Daemon / `process_message_with_mem`: ~4843–4845.

Все пути сходятся к одной реализации [`load_memory_context_unified`](../../../src/agent/memory_loader.rs).

---

## Связанные документы

- [`../sota-memory-status-and-graph.md`](../sota-memory-status-and-graph.md) — сводный статус SOTA-memory, три контура графа, таблицы.
- [`../adr-005-grafeo-layers-bridges-trust-ingest.md`](../adr-005-grafeo-layers-bridges-trust-ingest.md) — слои, мосты, trust, граница инджеста (ADR).
- [`../sota-hybrid-memory.md`](../sota-hybrid-memory.md)
- [`../sota-query-paths.md`](../sota-query-paths.md)
- [`../graph-rag-pipeline.md`](../graph-rag-pipeline.md)
- [`../graph-subsystem.md`](../graph-subsystem.md)
- [`../database-architecture.md`](../database-architecture.md)

---

## Архитектурный backlog (из анализа)

1. Подключить **`hybrid_recall`** к loader или явно документировать, что локальный KG не входит в turn context.
2. Развести семантику стадий **`fts` vs `vector`** в `RetrievalPipeline`, либо документировать намеренный «двойной multiplex» (решения по замерам — roadmap [`grafeo-layers-bridges-ingest-sota.plan.md`](../../../.cursor/plans/grafeo-layers-bridges-ingest-sota.plan.md) §3.8).
3. При необходимости стадии **`cognitive`**: прокинуть `Arc<dyn Memory>` Honcho в `RetrievalConfig` из конфига вместо `None`.
4. Реализовать проекцию планировщика и типизированные мосты в соответствии с [`adr-005-grafeo-layers-bridges-trust-ingest.md`](../adr-005-grafeo-layers-bridges-trust-ingest.md) (пошагово в roadmap, фазы 1–4).
