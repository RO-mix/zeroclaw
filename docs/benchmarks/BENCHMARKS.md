# ZeroClaw SOTA Memory Benchmarks

Переиспользуемая спецификация бенчмарков для измерения производительности и качества SOTA Hybrid Memory.

## Формат результатов

Все бенчмарки сохраняются в `zeroclaw_data/benchmarks/` в формате JSON:

```json
{
  "benchmark_id": "sota-memory-v1.0",
  "timestamp": "2024-01-15T10:30:00Z",
  "environment": {
    "os": "Windows 10",
    "cpu": "AMD Ryzen 9 5900X",
    "ram_gb": 32,
    "gpu": "NVIDIA RTX 3080",
    "zeroclaw_version": "0.5.0",
    "inference_hub_version": "1.9.0"
  },
  "results": { ... }
}
```

---

## B1: Inference Hub Latency Benchmark

**ID:** `inference-hub-latency`  
**Периодичность:** При каждом релизе, после изменений в embedding/rerank

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `embed_cold_ms` | Время первого вызова (загрузка модели) | < 2000 |
| `embed_warm_ms` | Время последующих вызовов | < 100 |
| `embed_batch_ms` | Время batch из 10 текстов | < 500 |
| `rerank_cold_ms` | Время первого вызова rerank | < 3000 |
| `rerank_warm_ms` | Время последующих вызовов | < 100 |
| `rerank_batch_ms` | Время rerank 20 документов | < 300 |

### Тестовые данные

```yaml
embed_texts:
  - "ZeroClaw is an autonomous agent runtime"
  - "Memory subsystem uses SQLite and Qdrant"
  - "Grafeo provides knowledge graph capabilities"
rerank_query: "What is ZeroClaw?"
rerank_docs:
  - "ZeroClaw is an autonomous agent runtime written in Rust"
  - "Python is a programming language"
  - "ZeroClaw uses trait-based architecture"
  - "The weather is nice today"
  - "Memory is a key component of ZeroClaw"
```

### Команда запуска

```bash
zeroclaw benchmark inference-hub --output benchmarks/inference-hub-$(date +%Y%m%d).json
```

---

## B2: RetrievalPipeline Latency Benchmark

**ID:** `retrieval-pipeline-latency`  
**Периодичность:** При изменениях в `src/memory/retrieval.rs`

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `cache_hit_ms` | Время при cache hit | < 5 |
| `cache_miss_ms` | Время при cache miss | < 10 |
| `fts_ms` | Время FTS5 поиска | < 50 |
| `vector_ms` | Время vector search (Qdrant) | < 100 |
| `cognitive_ms` | Время Honcho recall | < 300 |
| `graph_ms` | Время Grafeo traversal | < 200 |
| `merge_rrf_ms` | Время RRF fusion | < 20 |
| `rerank_ms` | Время Cross-Encoder rerank | < 100 |
| `total_e2e_ms` | Общее время от query до результата | < 500 |

### Базовая линия (стабилизация графа / Path B)

После стабилизации параметров Grafeo и перевода Path B на gRPC фиксируйте на эталонном корпусе значения `graph_ms`, wall time стадии `graph_rag`, а также трассировки `retrieval.stage=graph_rag` и `grafeo.cypher_chars` для регрессионного сравнения.

### Тестовые запросы

```yaml
test_queries:
  - query: "Как работает память ZeroClaw?"
    expected_stages: ["cache", "fts", "vector", "cognitive", "graph"]
  - query: "SELECT * FROM users"
    expected_stages: ["cache", "fts"]
```

### Команда запуска

```bash
zeroclaw benchmark retrieval-pipeline --stages all --output benchmarks/pipeline-$(date +%Y%m%d).json
```

---

## B3: Memory Store/Recall Throughput

**ID:** `memory-throughput`  
**Периодичность:** При изменениях в `src/memory/`

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `store_ops_per_sec` | Операций store в секунду | > 100 |
| `recall_ops_per_sec` | Операций recall в секунду | > 50 |
| `concurrent_store_ops` | Store при 10 параллельных запросах | > 50 |
| `concurrent_recall_ops` | Recall при 10 параллельных запросах | > 30 |

### Параметры теста

```yaml
store_entries: 1000
recall_queries: 100
concurrency_level: 10
```

### Команда запуска

```bash
zeroclaw benchmark memory-throughput --entries 1000 --queries 100 --concurrency 10
```

---

## B4: Planner Performance Benchmark

**ID:** `planner-performance`  
**Периодичность:** При изменениях в `src/graph/planner/`

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `tree_creation_ms` | Время создания дерева | < 100 |
| `checkpoint_save_ms` | Время сохранения checkpoint | < 50 |
| `checkpoint_load_ms` | Время загрузки checkpoint | < 50 |
| `node_execution_avg_ms` | Среднее время выполнения узла | < 200 |
| `backtrack_ms` | Время backtracking при ошибке | < 100 |
| `max_tree_depth` | Максимальная глубина без деградации | >= 10 |

### Тестовые сценарии

```yaml
scenarios:
  - name: "Simple linear plan"
    nodes: 5
    depth: 5
    or_branches: 0
  - name: "Complex AND/OR tree"
    nodes: 20
    depth: 5
    or_branches: 3
  - name: "Deep tree"
    nodes: 15
    depth: 10
    or_branches: 2
```

### Команда запуска

```bash
zeroclaw benchmark planner --scenarios all --output benchmarks/planner-$(date +%Y%m%d).json
```

### Grafeo projection (SQLite → operational graph)

При включённой проекции планировщика (`[graph.planner] grafeo_projection_enabled`) смотрите регрессию по полям **`projection_duration_ms`**, **`nodes_merged`**, **`edges_merged`** в логах с target **`graph.planner_projection`** (JSON-логи / `tracing`). Для общей регрессии пайплайна сохраняйте эталон и сравнивайте через **`zeroclaw benchmark compare`** (см. раздел *Regression / baseline* ниже) вместе с **`retrieval-pipeline`** после изменений в `src/memory/retrieval.rs` или проекции.

---

## B5: GraphRAG Quality Benchmark

**ID:** `graphrag-quality`  
**Периодичность:** При изменениях в `src/graph/` или Grafeo schema

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `precision_at_5` | Точность top-5 результатов | > 0.8 |
| `recall_at_10` | Полнота top-10 результатов | > 0.7 |
| `mrr` | Mean Reciprocal Rank | > 0.6 |
| `ndcg_at_10` | Normalized DCG | > 0.7 |
| `multi_hop_accuracy` | Точность 2+ hop queries | > 0.8 |

### Ground Truth Dataset

```yaml
queries:
  - query: "Какие бэкенды использует Memory?"
    relevant: ["SQLite", "Qdrant", "Grafeo", "Honcho"]
    hops: 1
  - query: "Какие возможности поиска есть в ZeroClaw?"
    relevant: ["FTS5", "vector search", "graph traversal", "cognitive recall"]
    hops: 2
  - query: "Как Planner сохраняет состояние?"
    relevant: ["SQLite checkpoint", "tree_json", "TreeCheckpoint"]
    hops: 2
```

### Команда запуска

```bash
zeroclaw benchmark graphrag-quality --dataset docs/benchmarks/graphrag-golden.json
```

---

## B6: Honcho Integration Benchmark

**ID:** `honcho-integration`  
**Периодичность:** При изменениях в `src/memory/honcho.rs`

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `store_latency_ms` | Время store в Honcho | < 200 |
| `recall_latency_ms` | Время recall из Honcho | < 300 |
| `dream_trigger_ms` | Время запуска dream cycle | < 500 |
| `conclusions_query_ms` | Время query conclusions | < 200 |
| `peer_card_accuracy` | Точность Peer Card (LLM judge) | > 0.8 |

### Тестовые сценарии

```yaml
scenarios:
  - name: "Basic store/recall"
    messages: 10
  - name: "Multi-session"
    sessions: 3
    messages_per_session: 5
  - name: "Dream cycle"
    trigger_after_messages: 20
```

### Команда запуска

```bash
zeroclaw benchmark honcho --scenarios all --output benchmarks/honcho-$(date +%Y%m%d).json
```

---

## B7: LLM-as-a-Judge Quality Benchmark

**ID:** `llm-judge-quality`  
**Периодичность:** После каждого pilot test run

### Метрики

| Метрика | Описание | Target | Weight |
|---------|----------|--------|--------|
| `relevance_score` | Релевантность ответа запросу | > 0.8 | 0.3 |
| `completeness_score` | Полнота ответа | > 0.7 | 0.2 |
| `precision_score` | Отсутствие лишней информации | > 0.8 | 0.2 |
| `hallucination_free` | Отсутствие выдуманных фактов | > 0.95 | 0.3 |
| `overall_score` | Взвешенное среднее | > 0.8 | - |

### Judge Prompt

```
Оцени ответ системы по следующим критериям:

Query: {query}
Context: {context}
Response: {response}
Ground Truth: {ground_truth}

Критерии:
1. Relevance (0-1): Насколько ответ релевантен запросу?
2. Completeness (0-1): Насколько полно ответ покрывает вопрос?
3. Precision (0-1): Нет ли лишней информации?
4. Hallucination-free (0-1): Все ли факты подтверждены контекстом?

Верни JSON: {"relevance": X, "completeness": X, "precision": X, "hallucination_free": X}
```

### Команда запуска

```bash
zeroclaw benchmark llm-judge --input pilot-results.json --output benchmarks/quality-$(date +%Y%m%d).json
```

---

## B8: End-to-End Scenario Benchmark

**ID:** `e2e-scenarios`  
**Периодичность:** Перед каждым релизом

### Метрики

| Метрика | Описание | Target |
|---------|----------|--------|
| `scenario_pass_rate` | Процент успешных сценариев | > 0.9 |
| `avg_scenario_time_sec` | Среднее время сценария | < 60 |
| `total_time_min` | Общее время прогона | < 30 |
| `failures` | Список провалившихся сценариев | - |

### Сценарии

| ID | Название | FR |
|----|----------|-----|
| S1 | Knowledge Updates | - |
| S2 | Temporal Reasoning | - |
| S3 | Pattern Recognition | - |
| S4 | AND/OR Planner | FR-3.1 |
| S5 | Session Recovery | FR-3.1 |
| S6 | Error Learning | - |
| S7 | Multi-hop GraphRAG | FR-4.1 |
| S8 | Dialectic API | - |
| S9 | Query Router | FR-2.1 |
| S10 | Node Repair | FR-3.2 |
| S11 | Structured Memory CRUD | FR-3.3 |
| S12 | Dual-Channel + Rerank | FR-4.1, FR-4.2 |
| S13 | Session Distillation | FR-5.1 |
| S14 | Leiden Clustering | FR-5.2 |
| S15 | Inference Hub Smoke | - |
| S16 | PKB Sync | FR-5.3 |

### Команда запуска

```bash
zeroclaw benchmark e2e --scenarios all --output benchmarks/e2e-$(date +%Y%m%d).json
```

---

## Сравнение с Baseline

Все бенчмарки сравниваются с baseline (первый успешный прогон):

```bash
zeroclaw benchmark compare --baseline benchmarks/baseline.json --current benchmarks/latest.json
```

**Соглашение в репозитории:** эталон для ручного сравнения можно хранить как [`zeroclaw_data/benchmarks/baseline.json`](../../zeroclaw_data/benchmarks/baseline.example.json) (копируйте из `baseline.example.json` и обновляйте после стабильного прогона на Linux; Windows-прогоны могут отличаться). CI job для `compare` остаётся **опциональной** — включайте, когда стенд Grafeo/Qdrant доступен в пайплайне.

### Формат отчёта

```
┌─────────────────────────┬──────────┬──────────┬──────────┬────────┐
│ Metric                  │ Baseline │ Current  │ Delta    │ Status │
├─────────────────────────┼──────────┼──────────┼──────────┼────────┤
│ embed_warm_ms           │ 85       │ 72       │ -15%     │ ✅     │
│ total_e2e_ms            │ 420      │ 380      │ -10%     │ ✅     │
│ precision_at_5          │ 0.82     │ 0.78     │ -5%      │ ⚠️     │
│ scenario_pass_rate      │ 0.94     │ 0.88     │ -6%      │ ❌     │
└─────────────────────────┴──────────┴──────────┴──────────┴────────┘

Legend: ✅ improved, ⚠️ within 5% tolerance, ❌ regression
```

---

## Evidence-driven pipeline follow-ups (Grafeo / SOTA memory)

Следующие темы **не** блокируют релиз; решения принимаются после замеров (p50/p95, спаны `retrieval.stage`, дубли `memory.recall`):

1. **Слияние стадий `fts` и `vector`** в один multiplex-вызов, если бенчи подтвердят избыточную стоимость двух полных recall (см. [agent-loop-sota-hybrid-dataflow.md](../architecture/diagrams/agent-loop-sota-hybrid-dataflow.md)).
2. **Отдельная стадия `cognitive` с Honcho** — только если нужен путь отдельно от multiplex recall; иначе Honcho остаётся в составе `sota_hybrid` recall.

---

## CI/CD Integration

Добавить в `.github/workflows/benchmarks.yml`:

```yaml
name: Benchmarks
on:
  push:
    branches: [master, feature/sota-memory]
  pull_request:
    branches: [master]

jobs:
  benchmark:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      
      - name: Start services
        run: make up
        
      - name: Run benchmarks
        run: |
          zeroclaw benchmark inference-hub
          zeroclaw benchmark retrieval-pipeline
          zeroclaw benchmark memory-throughput
          
      - name: Compare with baseline
        run: zeroclaw benchmark compare --baseline benchmarks/baseline.json --fail-on-regression
        
      - name: Upload results
        uses: actions/upload-artifact@v4
        with:
          name: benchmark-results
          path: benchmarks/*.json
```

---

## Локальный запуск

```bash
# Полный прогон (~30 минут)
zeroclaw benchmark all --output benchmarks/full-$(date +%Y%m%d).json

# Быстрый прогон (только latency, ~5 минут)
zeroclaw benchmark quick --output benchmarks/quick-$(date +%Y%m%d).json

# Только качественные метрики (требует LLM, ~15 минут)
zeroclaw benchmark quality --output benchmarks/quality-$(date +%Y%m%d).json
```

---

## Ручное тестирование (Smoke Tests)

### Inference Hub Health

```bash
# HTTP Health
curl http://localhost:7777/health

# Embedding (OpenAI-compatible)
curl -X POST http://localhost:7777/v1/embeddings \
  -H "Authorization: Bearer textnet-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"input": ["test"], "model": "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2"}'
```

### gRPC Rerank (Python)

```python
import grpc
from protos import inference_pb2, inference_pb2_grpc

channel = grpc.insecure_channel('localhost:50051')
stub = inference_pb2_grpc.InferenceHubStub(channel)

response = stub.Rerank(inference_pb2.RerankRequest(
    query="What is ZeroClaw?",
    documents=[
        "ZeroClaw is an autonomous agent runtime",
        "Python is a programming language",
        "ZeroClaw uses Rust for performance"
    ],
    model="BAAI/bge-reranker-v2-m3"
))

for r in response.results:
    print(f"[{r.index}] score={r.relevance_score:.4f}")
```

### Honcho API

```bash
# List workspaces
curl -X POST http://localhost:8000/v3/workspaces \
  -H "Content-Type: application/json" \
  -d '{"name": "test"}'

# Query conclusions
curl -X POST http://localhost:8000/v3/workspaces/zeroclaw/conclusions/query \
  -H "Content-Type: application/json" \
  -d '{"query": "user preferences", "top_k": 10}'
```

### Grafeo (Cypher)

```bash
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "MATCH (n) RETURN count(n) as total"}'
```

---

## B9: SOTA Graph-RAG Integration Benchmark

**ID:** `sota-graphrag-integration`
**Периодичность:** При изменениях в `src/memory/retrieval.rs`, `services/ingestion_service/core/`, или Graph-RAG pipeline
**Branch:** `feature/sota-memory`

### Обзор

Бенчмарк на **10 фаз по умолчанию** (опционально **фаза 11** — Path_B через WebSocket gateway), тестирующий полный Graph-RAG pipeline: от ingestion документа до multi-turn диалогов с LLM-as-a-Judge оценкой. Объединяет unit-тесты, integration-тесты, micro-бенчмарки алгоритмов и Prometheus-метрики.

| Тег | Что измеряем | Типичный endpoint |
|-----|----------------|-------------------|
| **Path_A_ingestion** | Прямой HTTP к Ingestion Service | `POST http://localhost:8888/v1/query` |
| **Path_B_gateway_ws** | Агент через gateway WebSocket | `ws://localhost:42617/ws/chat` (+ `project_knowledge` при сотрудничестве LLM) |

**ZeroClaw (daemon) — метрики и gateway:** Prometheus для ZeroClaw снимается с **`http://localhost:42617/metrics`** по умолчанию — это **тот же** HTTP listener, что REST/WebSocket API (`GET /health` на том же базовом URL). Порт задаётся **`ZEROCLAW_GATEWAY_PORT`** / секция **`[gateway]`** в конфиге; значения вроде **8080** или **3000** относятся только к явно переопределённому порту или к другому сервису. Метрики Ingestion остаются отдельно: **`http://localhost:8888/v1/metrics`**.

### Компоненты

| Файл | Назначение |
|------|-----------|
| `tests/pilot/sota_benchmark_full.py` | Master orchestrator (фазы 1–10; **11** = Path_B WS, `pip install websockets`) |
| `tests/pilot/gateway_ws_benchmark.py` | Path_B: два хода по `/ws/chat`, эвристики tool/memory |
| `tests/pilot/benchmark_graphrag.py` | 12 Graph-RAG запросов L1–L5 (`tests/pilot/ingestion_benchmark_http.py` — URL/ключи) |
| `tests/pilot/ingestion_benchmark_http.py` | Общие HTTP-хелперы и `configure_bench_logging` для раннеров |
| `tests/pilot/multi_turn_judge.py` | 5 multi-turn диалогов + LLM-as-a-Judge |
| `tests/pilot/prometheus_collector.py` | Prometheus scrape + delta |
| `tests/pilot/ingest_benchmark_doc.py` | Ingestion документа в Qdrant + Grafeo |
| `tests/pilot/test_integration_graphrag.py` | 6 Python integration тестов (real services) |
| `tests/e2e/graph_rag_benchmarks.rs` | 6 Rust E2E тестов |

### Фазы (1–10 по умолчанию, 11 опционально)

| Фаза | Название | Что делает |
|------|---------|-----------|
| 1 | Service Health | Проверка 6 backend-сервисов (Qdrant, Grafeo, Embedding, Ingestion, Gateway, Redis); Honcho только при `SOTA_CHECK_HONCHO=1` (не входит в типичный compose) |
| 2 | Ingest | Ingestion `sota-hybrid-memory.md`: chunking, entity extraction, embedding, upsert в Qdrant + Grafeo |
| 3 | Prometheus Baseline | Scrape `/metrics` до бенчмарка |
| 4 | Graph-RAG Queries | 12 запросов (L1–L5) через `/v1/query` (**Path_A**); в отчёте JSON — `pipeline_steps`, `decompose_tier` |
| 5 | Multi-Turn Judge | 5 сценариев multi-turn диалогов с scoring |
| 6 | Ablation | Сравнение full pipeline vs vector-only |
| 7 | Prometheus Post | Scrape `/metrics` после бенчмарка, вычисление дельт |
| 8 | Ingestion Metrics | Сбор `/v1/metrics` из Ingestion Service |
| 9 | Algo Micro-Benchmarks | Декомпозер: **20× `POST /v1/decompose`** (или in-process при `SOTA_DECOMPOSE_INPROC=1`); Grafeo Cypher, AgREE in-process, Qdrant modes |
| 10 | Report | Unified JSON + console отчёт |
| 11 | Gateway WS (Path_B) | Два сообщения по WebSocket `/ws/chat`; отчёт `gateway_ws_results.path_tag` = `Path_B_gateway_ws` |

**Фаза 11 — Path_B, метрики и CI:** перед и после WebSocket-сессии снимаются **ZeroClaw** `GET …/metrics` (Prometheus text) и **Ingestion** `GET …/v1/metrics` (JSON) через `tests/pilot/prometheus_collector.py`; в `details` фазы попадают `gateway_health`, `gateway_metrics`, блок `metrics` с `baseline` и `after_session` (дельты счётчиков). Переменные окружения: `ZEROCLAW_PATH_B_SCRAPE_METRICS` (по умолчанию вкл.), `ZEROCLAW_PATH_B_METRICS_TIMEOUT`, `INGESTION_METRICS_URL` или `INGESTION_BASE_URL`; строгий CI: `ZEROCLAW_PATH_B_FAIL_WITHOUT_HEALTH=1`, `ZEROCLAW_PATH_B_FAIL_WITHOUT_INGESTION_METRICS=1`. Отдельный запуск с JSON: `python tests/pilot/gateway_ws_benchmark.py --json-out path_b_report.json`.

### Метрики

#### Pipeline Latency (фаза 4)

| Метрика | Описание | Target |
|---------|----------|--------|
| `decompose_ms` | QueryDecomposer latency | < 10 |
| `vector_search_ms` | Qdrant search per sub-question | < 200 |
| `graph_seeds_ms` | Grafeo keyword seed lookup | < 100 |
| `local_graph_ms` | LocalGraphBuilder build+analyze | < 500 |
| `agree_ms` | AgREE evaluation loop | < 100 |
| `total_query_ms` | Full `/v1/query` pipeline | < 2000 |

#### IR Quality (фаза 4)

| Метрика | Описание | Target |
|---------|----------|--------|
| `entity_hit_rate` | Queries with non-zero entity matches | > 0.6 |
| `agree_sufficient_rate` | Queries reaching SUFFICIENT verdict | > 0.5 |
| `avg_passages` | Average passages per query | > 3 |
| `avg_sub_questions` | Average sub-questions per query | > 1.5 |

#### LLM-as-a-Judge (фаза 5)

| Метрика | Описание | Target | Weight |
|---------|----------|--------|--------|
| `relevance` | Релевантность ответа запросу | > 0.7 | 0.25 |
| `completeness` | Полнота ответа | > 0.6 | 0.20 |
| `precision` | Точность/фокусированность | > 0.7 | 0.15 |
| `hallucination_free` | Отсутствие галлюцинаций | > 0.9 | 0.15 |
| `evidence_grounded` | Цитирование источников | > 0.5 | 0.15 |
| `context_used` | Использование памяти vs параметрического знания | > 0.4 | 0.10 |

#### Algorithm Micro-Benchmarks (фаза 9)

| Алгоритм | Категория | Target |
|----------|-----------|--------|
| QueryDecomposer.decompose | decomposer | < 5ms avg |
| Grafeo PageRank | grafeo | < 100ms |
| Grafeo Louvain | grafeo | < 100ms |
| Grafeo ConnectedComponents | grafeo | < 50ms |
| Grafeo BFS | grafeo | < 50ms |
| AgREE.evaluate | agree | < 2ms avg |
| Qdrant dense search | qdrant | < 100ms |

#### Prometheus Counters (дельты, фаза 7)

| Counter | Описание |
|---------|----------|
| `zeroclaw_graph_rag_queries_total` | Количество graph-RAG запросов |
| `zeroclaw_graph_rag_seed_entities_total` | Seed-сущности найденные |
| `zeroclaw_graph_rag_stage_duration_seconds` | Histogram длительности graph_rag stage |
| `zeroclaw_tool_calls_total{tool="project_knowledge"}` | Вызовы project_knowledge tool |
| `zeroclaw_llm_requests_total` | LLM вызовы по модели |
| `zeroclaw_cache_hits_total` | Cache hits |

### 5 Multi-Turn сценариев

| ID | Название | Turns | Тестирует |
|----|---------|-------|-----------|
| `knowledge_accumulation` | Knowledge Accumulation | 3 | Store → recall → cross-reference |
| `graph_rag_activation` | Graph-RAG Activation | 4 | RAG hint → deep query → comparison |
| `context_evolution` | Context Window Evolution | 5 | Progressive follow-ups → synthesis → summary |
| `contradiction_handling` | Contradiction Handling | 3 | Store → correct → recall latest |
| `degradation_awareness` | Degradation Awareness | 3 | Baseline → RAG → graceful degradation |

### Rust E2E тесты

| Тест | Что проверяет |
|------|--------------|
| `test_graph_vector_bidirectional_linking` | Grafeo entity → Qdrant chunks → round-trip, MERGE idempotency |
| `test_qdrant_hybrid_search` | Dense vector search, score threshold, result ordering |
| `test_grafeo_native_algorithms` | PageRank, Connected Components, BFS traversal |
| `test_enriched_triplet_schema` | Meta-properties survive ingestion, ON MATCH SET updates |
| `test_retrieval_pipeline_graph_rag_stage` | Full RetrievalPipeline с graph_rag stage |
| `test_graceful_degradation_graph_rag` | Grafeo down → fallback, no panic |

### Pipeline Instrumentation

Timer/counter instrumentation добавлена в:

**Python (Ingestion Service):**
- `query_decomposer.py`: `decompose_deterministic`, `decompose_llm_refine`, `extract_keywords`, `decompose_total`, `decompose_complex`
- `local_graph_builder.py`: `local_graph_build`, `local_graph_analyze`, `local_graph_cleanup`, `grafeo_pagerank`, `grafeo_louvain`, `grafeo_connected_components`, `grafeo_betweenness`
- `agree_loop.py`: `agree_evaluate`, `agree_sufficient`, `agree_gaps_found`, `agree_max_iterations`
- `schema_graph_builder.py`: `schema_extract_markdown`, `schema_extract_custom`, `schema_extract_full`
- `app.py /v1/query`: per-step `record_latency` → MetricsCollector

**Rust (ZeroClaw):**
- `src/observability/prometheus.rs`: `zeroclaw_graph_rag_queries_total`, `zeroclaw_graph_rag_seed_entities_total`, `zeroclaw_graph_rag_stage_duration_seconds`
- `src/graph/metrics.rs`: `graph_rag_queries`, `graph_rag_seed_hits`, `graph_rag_bfs_hits`, `graph_rag_latency_sum_us`
- `src/memory/retrieval.rs`: timing + `GraphMetrics.record_graph_rag_query()` в `query_graph_rag()`

### Команды запуска

```bash
# Full benchmark (все 10 фаз)
python tests/pilot/sota_benchmark_full.py --output benchmarks/sota-full.json

# С предварительным smoke (B10) и пост-диагностикой
python tests/pilot/sota_benchmark_full.py --smoke --diagnostic-output benchmarks/diagnostic.json --output benchmarks/sota-full.json

# Только определённые фазы
python tests/pilot/sota_benchmark_full.py --phases 1,4,9,11 --output benchmarks/sota-quick.json

# С LLM-as-a-Judge scoring (требует Gateway)
python tests/pilot/sota_benchmark_full.py --llm-judge --output benchmarks/sota-judge.json

# Только Graph-RAG запросы
python tests/pilot/benchmark_graphrag.py

# Только multi-turn диалоги
python tests/pilot/multi_turn_judge.py --scenario graph_rag_activation

# Prometheus delta
python tests/pilot/prometheus_collector.py --wait 30 --output metrics_delta.json

# Rust E2E тесты (требует Docker stack)
cargo test --test test_e2e graph_rag_benchmarks -- --nocapture

# Python integration тесты (требует Docker stack)
python -m pytest tests/pilot/test_integration_graphrag.py -v

# Unit тесты (без Docker)
python -m pytest tests/pilot/ -m "not integration" -q
```

### Переменные окружения и логи (ingestion, sota-hybrid)

| Переменная / флаг | Назначение |
|-------------------|------------|
| `INGESTION_URL` | Базовый URL ingestion (по умолчанию `http://localhost:8888`). |
| `INGEST_API_KEY` | Ключ `X-API-Key` (как в `config.yaml` / `.env`). |
| `SOTA_DECOMPOSE_INPROC=1` | Phase 9: микробенчмарк декомпозитора без HTTP — in-process `QueryDecomposer`. |
| `SOTA_BENCH_LOG_LEVEL` | `DEBUG` / `INFO` / `WARNING` / `ERROR` — уровень логов раннеров. |
| `--quiet` / `--verbose` / `--log-file` | У `sota_benchmark_full.py`, `benchmark_graphrag.py`, `diagnostic_bench.py`: меньше шума `httpx` или вывод в файл. |
| `benchmark_graphrag.py --cross-check-decompose` | После каждого `/v1/query` — сверка tier и числа sub-questions с отдельным `POST /v1/decompose`. |

Логи контейнера ingestion (поиск по корпусу / пайплайну): `docker compose … logs -f` и фильтр по подстрокам `sota_benchmark`, `pipeline`, `ingestion_api`. Для осмысленных ответов Graph-RAG по архитектуре нужен **ingest** `docs/architecture/sota-hybrid-memory.md` (Phase 2) — иначе пустые passages не следует путать с «тихими» логами.

### Формат отчёта

```
══════════════════════════════════════════════════════════════════════
  SOTA Integration Benchmark Report
  2026-04-12T10:00:00
  Total Duration: 45230ms
══════════════════════════════════════════════════════════════════════

  Service Health:
    [OK] qdrant: http://localhost:6444 (12ms)
    [OK] grafeo: http://localhost:7474 (8ms)
    [OK] honcho: http://localhost:8000 (15ms)
    [OK] embedding: localhost:7777
    [OK] ingestion: http://localhost:8888 (5ms)

  Phase Summary:
    [OK] Phase 1: Service Health Check (45ms)
    [OK] Phase 2: Ingest Benchmark Document (3200ms)
    [OK] Phase 3: Prometheus Baseline (120ms)
    [OK] Phase 4: Graph-RAG Queries (8500ms)
    [OK] Phase 5: Multi-Turn Judge (25000ms)
    [OK] Phase 6: Ablation Study (4100ms)
    [OK] Phase 7: Prometheus Post-Benchmark (80ms)
    [OK] Phase 8: Ingestion Metrics (50ms)
    [OK] Phase 9: Algorithm Micro-Benchmarks (2800ms)
    [OK] Phase 10: Report Generation (10ms)

  Algorithm Micro-Benchmarks:
    decomposer: 20/20 passed, avg=1.2ms, p50=0.8ms, max=5.1ms
    grafeo: 4/4 passed, avg=45ms, p50=38ms, max=92ms
    agree: 8/10 passed, avg=0.3ms, p50=0.2ms, max=1.1ms

  Overall Summary:
    phases_passed: 10
    overall_status: PASSED
══════════════════════════════════════════════════════════════════════
```

---

## B10: Smoke + Algorithm Diagnostic (System A)

**ID:** `sota-smoke-diagnostic`  
**Периодичность:** Перед каждым PR/деплоем; после изменений в `query_intent`, `query_decomposer`, `agree_loop`, `/v1/query`  
**Полный план:** [`docs/benchmarks/SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md`](./SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md) (реестр алгоритмов System A/B, сценарии I/P/J, известные баги)

### Phase S — Smoke (~30 s)

| Тест | Проверка |
|------|----------|
| S1 | Qdrant, Grafeo, Ingestion, Redis (6380), Embedding Hub (7777), **ZeroClaw Gateway** `GET /health` (база **`http://localhost:42617`** по умолчанию, см. `ZEROCLAW_BASE_URL` / `ZEROCLAW_GATEWAY_PORT`) |
| S2 | `POST /v1/query` с `X-API-Key`, поля `sub_questions`, `agree`, `total_ms` |
| S3 | `POST /v1/decompose`, tier, keywords (запрос с токенами ≥3 символов) |
| S4 | Grafeo: MERGE → READ → DELETE |
| S5 | `GET /collections` (Qdrant) |
| S6 | `GET /v1/metrics` (latencies / counters) |
| S7 | `POST /v1/query` lean (`include_analysis` / `include_pipeline_debug` false; `passages` без `text`) — Path_B_two_step step 1 |
| S8 | (опционально, `RUN_GOLDEN_SMOKE=1`) `POST /v1/query` на `sota_benchmark`, ≥1 passage |
| S9 | `POST /v1/chunks` контракт (step 2 / `query_ingestion_chunks`) |

### Phase D — Per-algorithm diagnostics

| Фаза | Что меряем |
|------|------------|
| D1 | `QueryIntentClassifier`: 20 кейсов, допустимые альтернативы для эвристики; фиксация BUG#13 (EXPLORATORY confidence=1.0) |
| D2 | `QueryDecomposer` in-process: tier, subs, `is_complex`, sweep длины vs `COMPLEXITY_THRESHOLD` |
| D2_API | Те же ожидания, что в API-тестах: **`POST /v1/decompose`** по `DECOMPOSE_CASES` (нужен запущенный ingestion) |
| D4 | Grafeo: BFS 1–3 hop, MatchAll, CountEdges, KeywordFilter (без `CALL algo.*`) |
| D5 | `AgREELoop`: 12 сценариев + autopass при `<min_nodes_for_eval`, substring FP, permissive coverage |
| D6 | E2E `POST /v1/query`: расширенный набор L1–L5, проверка порядка `pipeline_log`, seeds, entity recall |

### Команды

### Реальные прогоны по HTTP/WS (не smoke)

Быстрые проверки сервисов — `smoke_tests.py`. **Реальные** вызовы живого Ingestion и опционально gateway:

| Скрипт | Что делает |
|--------|------------|
| **`tests/pilot/real_api_run.py`** | **Path A:** `GET /v1/health`, `POST /v1/decompose`, два `POST /v1/query` (lean + full), `POST /v1/chunks` по id из ответа. Режим **`--mode full`** — жёсткий `diagnostic_bench.py --phases D2_API,D6`. Режим **`--mode judge`** — та же матрица D6 через `ingestion_llm_judge_run.py` (оценка через `POST /webhook`, без assert по pipeline); **`--collect-only`** = только query+chunks. **`--path-b`** — `gateway_ws_benchmark.py` (нужен LLM). Требует **`INGEST_API_KEY`**. Для judge: поднятый ZeroClaw gateway + провайдер, при pairing — **`ZEROCLAW_GATEWAY_TOKEN`**. Namespace: **`REAL_API_NAMESPACE`**. |
| `diagnostic_bench.py` | Только алгоритмические фазы (в т.ч. D6 = матрица L1–L5 на `/v1/query`). |
| `gateway_ws_benchmark.py` | Path B: WS + вызов `project_knowledge` / `query_ingestion_graph_rag`. |

```powershell
cd tests/pilot
$env:INGEST_API_KEY = "textnet-secret-key"
py -3 real_api_run.py
py -3 real_api_run.py --mode full --output ..\..\zeroclaw_data\benchmarks\real_api_full.json
py -3 real_api_run.py --mode judge --output ..\..\zeroclaw_data\benchmarks\ingestion_judge.json
python smoke_tests.py
python diagnostic_bench.py --output ../../zeroclaw_data/benchmarks/diagnostic-full.json
python diagnostic_bench.py --phases D1,D2,D4,D5 --output ../../zeroclaw_data/benchmarks/diagnostic-fast.json
python diagnostic_bench.py --phases D6 --output ../../zeroclaw_data/benchmarks/diagnostic-e2e.json
python diagnostic_bench.py --phases D2_API --quiet --output ../../zeroclaw_data/benchmarks/diagnostic-decompose-api.json
```

Оркестратор B9 может вызывать smoke перед фазами 1–10: `python sota_benchmark_full.py --smoke` (см. help скрипта).

---

## Версионирование

| Версия | Дата | Изменения |
|--------|------|-----------|
| 1.0.0 | 2024-01-15 | Initial benchmark specification |
| 1.1.0 | TBD | Add reranker benchmarks |
| 1.2.0 | TBD | Add cognitive/graph stage benchmarks |
| 2.0.0 | 2026-04-12 | B9: SOTA Graph-RAG Integration Benchmark (10-phase orchestrator, multi-turn judge, Prometheus metrics, algorithm micro-benchmarks) |
| 2.1.0 | 2026-04-12 | B10: Smoke tests + Phase D algorithm diagnostics; `SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md` |
| 2.1.1 | 2026-04-12 | B9/B10: явный дефолт порта ZeroClaw **42617** для `/health` и `/metrics`; синхронизация с `SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md` v1.1 |
| 2.1.2 | 2026-04-12 | Фаза 11 Path_B: `gateway_ws_benchmark` — `/health`, scrape gateway + ingestion metrics, JSON `--json-out`, env для CI |
| 2.1.3 | 2026-04-13 | B10: smoke **S7–S9** в `tests/pilot/smoke_tests.py` (lean query, golden→S8, chunks); `SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md` **v1.3** |
