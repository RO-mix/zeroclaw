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

## Версионирование

| Версия | Дата | Изменения |
|--------|------|-----------|
| 1.0.0 | 2024-01-15 | Initial benchmark specification |
| 1.1.0 | TBD | Add reranker benchmarks |
| 1.2.0 | TBD | Add cognitive/graph stage benchmarks |
