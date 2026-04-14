# Оркестрация бенчмарков и оценка агента (локально)

**Дата:** 2026-04-12  
**Ветка / среда:** локальная разработка, Docker-сервисы на `localhost` (как в `tests/pilot/sota_benchmark_full.py`).  
**Ключ:** `INGEST_API_KEY` совпадает с `config.yaml` ingestion.

**Живой прогон (подтверждено агентом):** 2026-04-12, PowerShell, `INGEST_API_KEY=textnet-secret-key`.

**Исправления в ходе прогона:** (1) В `docker-compose.prod.yml` для **ingestion-api** и **ingestion-worker** зафиксировано `EMBEDDING_HUB_URL=host.docker.internal:50051` + `extra_hosts`, чтобы `.env` с `127.0.0.1:50051` не ломал gRPC к Inference Hub из контейнера (в логах был `Connection refused` на `127.0.0.1:50051`). (2) В `local_graph_builder.py` вызовы Grafeo PageRank / Betweenness: `YIELD node_id, centrality` (вместо устаревшего `score`). После пересборки образа ingestion-api векторный этап снова заполняет `passages`.

**Финальный прогон:** фаза **2** (51 чанк в Qdrant, 162 узла / 45 рёбер в Grafeo) → SOTA 1,4,8,9,10 → Path A → diagnostic → smoke `RUN_GOLDEN_SMOKE=1`. В `run_sota_20260412.json` **`passage_count` 13–20** на запросы (раньше 0). D6 E2E ~8 s/запрос (реальный embed + граф). **Smoke S1–S7: 7/7**.

## Порядок прогона (выполнено по очереди)

1. **Diagnostic bench (все фазы)** — `tests/pilot/diagnostic_bench.py` без `--phases` → D1, D2, D4, D5, D6.  
   Артефакт: `zeroclaw_data/benchmarks/run_diag_full_20260412.json`
2. **SOTA integration** — фазы 1, 4, 8, 9, 10.  
   Артефакт: `zeroclaw_data/benchmarks/run_sota_20260412.json`
3. **Path A (human judge bundle)** — `tests/pilot/human_judge_path_a.py`.  
   Артефакт: `zeroclaw_data/benchmarks/run_path_a_20260412.json`

Повторить у себя:

```text
set INGEST_API_KEY=textnet-secret-key
py -3 tests/pilot/diagnostic_bench.py --output zeroclaw_data/benchmarks/run_diag_full.json
py -3 tests/pilot/sota_benchmark_full.py --phases 1,4,8,9,10 --output zeroclaw_data/benchmarks/run_sota.json
py -3 tests/pilot/human_judge_path_a.py --namespace sota_benchmark --out zeroclaw_data/benchmarks/run_path_a.json
```

Дальше по плану (не запускалось в этом прогоне): фаза **2** оркестратора (ингест `sota-hybrid-memory.md`), smoke с `RUN_GOLDEN_SMOKE=1`, режим B через `project_query` / gateway.

---

## Сводка по алгоритмам (машинные метрики)

| Блок | Результат | Заметки |
|------|-----------|---------|
| **D1** QueryIntentClassifier | 20/20 PASS | В `bugs_found`: BUG#13 — высокая уверенность EXPLORATORY на бессмысленном вводе (ожидаемый «баг-детектор»). |
| **D2** QueryDecomposer | 30/30 PASS | Средняя задержка ~0.3 ms на кейс. |
| **D4** Grafeo (BFS, match, count, keyword) | 8/8 PASS | ~3–10 ms на запрос к тестовому подграфу. |
| **D5** AgREE (синтетика) | 19/19 PASS | Политика `empty_graph_no_retrieval` + автопасс по узлам отражены в отчёте. |
| **D6** Pipeline E2E (12 запросов L1–L4) | 12/12 PASS | Средняя задержка ~593 ms; в метриках: L1 entity_recall 3/3, L2 4/5, L3 1/6, L4 2/6 (прокси по именам сущностей в JSON). |
| **SOTA P1** Health | PASS | Все сервисы отвечают. |
| **SOTA P4** Graph-RAG (8 запросов) | PASS (HTTP) | Средняя задержка ~322 ms; **сумма `passage_count` = 0** в сохранённом JSON — векторный этап не отдаёт чанки в ответ (или коллекция/размерность/пустая коллекция). |
| **SOTA P8** `/v1/metrics` | PASS | — |
| **SOTA P9** Micro (decomposer, Grafeo, AgREE, Qdrant) | 39/39 PASS | Qdrant dense: до ~658 ms на один запрос. |

---

## Оценка агента-судьи: релевантность (Path A + согласование с P4)

Шкала **1–5** (5 = можно честно ответить только по контексту).

| Вопрос (Path A) | Релевантность контекста | Комментарий |
|-----------------|-------------------------|-------------|
| Backend types MultiplexMemory | **4/5** | После фикса embed: несколько чанков про 4 слоя, `sota_hybrid`, SQLite/Qdrant/Grafeo/Honcho — достаточно для перечисления типов бэкендов. |
| Qdrant hybrid search algorithms | **4/5** | Много смежного про Qdrant, RRF, граф-first; явный список BM25/MMR может быть размазан по документу — всё ещё не «идеальный» выжимок под формулировку вопроса. |
| AgREE: как детектит gaps | **3/5** | Контекст обогащён общими блоками про retrieval и граф; прямого абзаца только про AgREE может не хватать без доп. чанка из документа. |

**Вывод:** с рабочим **EMBEDDING_HUB_URL** в контейнере и ингестом фазы 2 векторный этап заполняет `passages`, Path A получает полноценные чанки; AgREE в SOTA P4 чаще даёт **GAPS_FOUND** при наличии пассажей и несовпадении покрытия — это ожидаемо для регрессии качества.

---

## Рекомендации следующего шага (тот же оркестратор)

1. `py -3 tests/pilot/sota_benchmark_full.py --phases 2` затем снова P4 + Path A.  
2. Включить `RUN_GOLDEN_SMOKE=1` и `smoke_tests.py` (S7).  
3. Режим B: один вызов `query_ingestion_graph_rag` с теми же параметрами, сравнить JSON с Path A (`E2E_RUNBOOK.md`).  
4. Пересобрать **ingestion-api** после правок в `local_graph_builder` / AgREE, повторить пункты 1–2.

---

## Файлы

- `zeroclaw_data/benchmarks/run_diag_full_20260412.json`  
- `zeroclaw_data/benchmarks/run_sota_20260412.json`  
- `zeroclaw_data/benchmarks/run_path_a_20260412.json`
