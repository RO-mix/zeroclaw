# SOTA-memory: статус реализации и графовые контуры

**Назначение:** единая точка входа для понимания **гибридной памяти** (`sota_hybrid` / `hybrid`), **трёх способов работы с графом** и **корпусного Graph-RAG** (ingestion). Канон поведения — **код и тесты**; при расхождении с маркетинговыми формулировками в других документах править документы.

**Связанные артефакты:**

- [sota-hybrid-memory.md](./sota-hybrid-memory.md) — обзор слоёв и roadmap
- [sota-query-paths.md](./sota-query-paths.md) — Path A (HTTP) vs Path B (агент через инструмент)
- [query-pipeline-agent-contract.md](./query-pipeline-agent-contract.md) — контракт gRPC/HTTP, proto
- [diagrams/agent-loop-sota-hybrid-dataflow.md](./diagrams/agent-loop-sota-hybrid-dataflow.md) — C4, DFD, sequence (обновляется вместе с кодом)
- [graph-subsystem.md](./graph-subsystem.md) — планировщик, `GraphRuntime`, клиент Grafeo в подсистеме `src/graph/`

---

## 1. Краткий статус (2026-04-14)

| Область | Статус | Комментарий |
|--------|--------|-------------|
| Backend `hybrid` / `sota_hybrid` | **Реализовано** | `MultiplexMemory`: SQLite (обязательно) + опционально Qdrant, Grafeo (`GrafeoMemory`), Honcho (`HonchoMemory`), опционально локальный `KnowledgeGraph` через `with_knowledge_graph` |
| Контекст хода (`load_memory_context_unified`) | **Реализовано** | По умолчанию `DefaultMemoryLoader` → один `Memory::recall` = параллельный multiplex без локального KG в типичной конфигурации |
| `use_retrieval_pipeline = true` | **Реализовано** | `PipelinedMemoryLoader` → `RetrievalPipeline` (RRF), стадии `graph` / `graph_rag` бьют **прямой Cypher** в Grafeo, не через `GrafeoMemory` |
| Консолидация хода + сущности в граф | **Реализовано** | `consolidate_turn` → факты в Core, JSON графа в `store` → `GrafeoMemory` парсит JSON и выполняет MERGE |
| `hybrid_recall` (5 слоёв + `graph_entities`) | **Реализовано, но не в hot path** | Вызывается из тестов; **не** подключён к `DefaultMemoryLoader` / agent loop |
| Path B: `project_knowledge` → Graph-RAG | **Реализовано** | В сборке по умолчанию **gRPC** (`graph-grpc` в `Cargo.toml` `default`), затем fallback на `POST /v1/query` |
| Корпусный ingestion (Python) | **Реализовано как сервис** | Полный pipeline в ingestion; известное ограничение в [sota-hybrid-memory.md §7](./sota-hybrid-memory.md) — «full graph building integration» в основной задаче ingestion исторически отставал |
| ADR-005 (слои, мосты, проекция планировщика) | **Частично / целевое** | Описано в ADR и планах; оперативная изоляция namespace / тесты — см. контракт query-pipeline |

---

## 2. Два класса системы (не смешивать на одной диаграмме без подписи)

```mermaid
flowchart LR
  subgraph A [Система A — память агента в рантайме]
    MUX[MultiplexMemory]
    SQL[(SQLite)]
    QD[(Qdrant опц.)]
    GF1[(Grafeo оперативный namespace)]
    HC[(Honcho опц.)]
    MUX --> SQL
    MUX --> QD
    MUX --> GF1
    MUX --> HC
  end

  subgraph B [Система B — проектный корпус Graph-RAG]
    ING[Ingestion Python]
    QDp[(Qdrant project_*)]
    GF2[(Grafeo corpus namespace)]
    ING --> QDp
    ING --> GF2
  end

  AG[Agent zeroclaw]
  AG --> MUX
  AG -->|инструмент project_knowledge| ING
```

- **A** — низкая задержка, каждый ход: recall/store, консолидация.
- **B** — тяжёлый batch/async; агент тянет знание **по запросу** через инструмент, не как обязательный префикс к каждому сообщению.

---

## 3. Три способа доступа к графу (обязательно различать)

| # | Механизм | Код | Когда используется |
|---|----------|-----|-------------------|
| 1 | **GrafeoMemory** (`Memory` trait) | `src/memory/grafeo.rs` | `MultiplexMemory::recall` / `store`; recall — по ключевым словам Cypher neighborhood; store — парсинг JSON узлов/рёбер (в т.ч. из консолидации) |
| 2 | **RetrievalPipeline** прямой Cypher | `src/memory/retrieval.rs` | Только если `use_retrieval_pipeline` и стадии `graph` / `graph_rag` |
| 3 | **Ingestion Graph-RAG** | `src/tools/project_query_tool.rs` + клиент ingestion | Запросы к **корпусу** (Path B): gRPC `GraphRagQuery` или HTTP `/v1/query` |

Пункты 1–2 ходят в **оперативный** Grafeo (`[memory.grafeo]`). Пункт 3 — в **ingestion URL** (`memory.project.ingestion_*`), часто другой namespace и другой контур данных.

---

## 4. Поток данных одного хода (дефолт: без retrieval pipeline)

```mermaid
sequenceDiagram
  participant Loop as Agent loop
  participant LMU as load_memory_context_unified
  participant DML as DefaultMemoryLoader
  participant MUX as MultiplexMemory
  participant SQL as SqliteMemory
  participant QD as Qdrant
  participant GF as GrafeoMemory
  participant HC as HonchoMemory

  Loop->>LMU: user text, session
  LMU->>DML: load_context
  DML->>MUX: recall(query)
  par multiplex
    MUX->>SQL: recall
    MUX->>QD: recall
    MUX->>GF: recall
    MUX->>HC: recall
  end
  MUX-->>DML: merged entries
  DML-->>Loop: строка Memory context

  Note over Loop: После ответа LLM — опционально consolidate_turn
  Loop->>Loop: consolidate_turn (LLM JSON)
  Loop->>MUX: store facts + graph JSON
  MUX-->>GF: async store graph payload
```

**Консолидация** (`src/memory/consolidation.rs`): извлекает `facts`, `entities`; пишет граф как `MemoryCategory::Custom("graph")`; `GrafeoMemory::store` принимает сырой JSON `GraphExtraction` и выполняет `ingest_graph_data`.

---

## 5. Path B: корпусный запрос (инструмент, не memory recall)

```mermaid
sequenceDiagram
  participant LLM as LLM
  participant TCL as run_tool_call_loop
  participant T as project_knowledge
  participant G as gRPC Ingestion
  participant H as HTTP Ingestion

  LLM->>TCL: tool project_knowledge
  TCL->>T: execute
  alt feature graph-grpc (default)
    T->>G: GraphRagQuery metadata X-API-Key, X-Request-ID
    G-->>T: json_response
  else ошибка сети / отключён gRPC
    T->>H: POST /v1/query
    H-->>T: JSON
  end
  T-->>TCL: truncate по лимиту env
  TCL-->>LLM: результат в истории
```

Двухшаговый протокол (сначала «сигналы», потом `query_ingestion_chunks`) описан в [sota-query-paths.md](./sota-query-paths.md).

---

## 6. Что намеренно не в hot path

- **`hybrid_recall`** — объединяет в том числе локальный `KnowledgeGraph` и заполняет `graph_entities`; для включения в промпт агента нужна отдельная интеграция (сейчас — тесты и потенциальный API).
- **Стадия `cognitive` в `RetrievalPipeline`** — в `RetrievalConfig` поле `cognitive_memory` по умолчанию `None`; Honcho уже участвует в multiplex recall при включённом `[memory.honcho]`, отдельная стадия pipeline не обязательна.
- **Двойной вызов multiplex** на стадиях `fts` и `vector` — оба вызывают полный `memory.recall`; это компромисс/наблюдаемое поведение, см. backlog в [agent-loop-sota-hybrid-dataflow.md](./diagrams/agent-loop-sota-hybrid-dataflow.md).

---

## 7. Конфигурация: минимум для «полного» SOTA стека

- `[memory] backend = "hybrid"` или `"sota_hybrid"` (эквиваленты в `classify_memory_backend`).
- `[memory.qdrant]` при необходимости векторного слоя multiplex.
- `[memory.grafeo] enabled = true`, корректный `url` с точки зрения **того процесса**, где крутится бинарник (хост vs Docker; см. [sota-hybrid-memory.md §6.2](./sota-hybrid-memory.md)).
- `[memory.honcho]` для когнитивного слоя и инструментов Honcho.
- Для Path B: `memory.project.ingestion_http_url`, `ingestion_grpc_url`, ключи API — см. `ProjectQueryTool` и контракт.

---

## 8. Выводы для планирования

1. **Оперативный граф** (диалог, сущности из консолидации) и **корпусный граф** (документы проекта) — разные контуры; связь — политика namespace / ADR-005 и инструменты, а не один неявный «общий граф».
2. Диаграммы в [agent-loop-sota-hybrid-dataflow.md](./diagrams/agent-loop-sota-hybrid-dataflow.md) поддерживаются как **наблюдаемые пути**; при смене loader или multiplex — обновлять оба документа.
3. Миграция gRPC/proto и декомпозиция запросов отслеживаются в [query-pipeline-agent-contract.md](./query-pipeline-agent-contract.md) и `.cursor/plans/Rust query decomposition-53fa7d95.plan.md`.
