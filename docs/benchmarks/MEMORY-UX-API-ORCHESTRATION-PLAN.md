# План: UX и память через API с оркестрацией диалога (внешний агент + ZeroClaw)

## Зачем это

Проверить **реальное** поведение движка (память, контекст, инструменты) не юнит-тестами, а **симуляцией пользовательских диалогов** по HTTP/WebSocket API. Диалог **ведёт ZeroClaw-агент** (модель + runtime); **оркестратор** (вы + ассистент в Cursor) задаёт сценарий пошагово, интерпретирует ответы и параллельно смотрит **метрики и логи**.

### Двойная цель: UX и качество графовых алгоритмов

Один и тот же прогон должен отвечать на **два** класса вопросов:

1. **UX / продукт** — удобен ли ответ пользователю: ясность реплик, вызов нужных инструментов, стабильность сессии, доступность `/api/memory` и транскрипта, отсутствие «молчания» при ошибках embedding/ingestion.
2. **Алгоритмы графа / Graph-RAG** — насколько хорошо отработала цепочка ingestion (декомпозиция, граф, AgREE, выдача evidence), когда срабатывает Path B через `project_knowledge` → `POST /v1/query` (см. `docs/architecture/sota-query-paths.md`).

**Path B по UX** и **Path A по диагностике** согласованы: ответ агента пользователю идёт через gateway, а **тот же** 6-stage pipeline и AgREE выполняются в Ingestion (реестр алгоритмов A1–A7 в `docs/benchmarks/SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md`). Оркестратор связывает оба слоя: фиксирует `X-Request-ID` / `request_id` в логах и по возможности разбирает JSON ответа инструмента (поля анализа, субвопросы, итерации AgREE, цепочки evidence), не смешивая выводы «понравилось пользователю» и «корректно отработал граф».

Разделение ролей:

| Роль | Что делает |
|------|------------|
| **Оркестратор** (Cursor) | Ведёт сценарий по API; **параллельно** оценивает UX-сигналы и сигналы графа (логи Ingestion + ZeroClaw, метрики, опционально сравнение с эталонным Path A `POST /v1/query` на тот же текст запроса) |
| **ZeroClaw** | Принимает сообщения, ведёт агента, вызывает память и инструменты |
| **Ingestion / Grafeo / Qdrant** | Исполняют graph-RAG pipeline при вызове `project_knowledge` или при прямом Path A |
| **Наблюдаемость** | Gateway `GET /metrics`, Ingestion `GET /v1/metrics`, логи демона и ingestion по **`X-Request-ID`** (`docs/ops/INGESTION_LOG_CORRELATION.md`); для воспроизводимости на демоне — **`ZEROCLAW_FORCE_REQUEST_ID`** |

## Транспорт API для «диалога»

- **Предпочтительно WebSocket** `GET /ws/chat?token=...&session_id=<фиксированный_id>` — один `session_id` на весь сценарий краткосрочной ветки; сервер присылает `session_start` с `message_count`, `resumed` (см. `src/gateway/ws.rs`).
- **POST /webhook** — удобен для одиночных реплик; **между запросами контекст сессии как у WS не задаётся тем же механизмом**, поэтому для многоходовки с единой сессией памяти лучше **WS**.

Оркестратор на каждом шаге: отправить `{"type":"message","content":"..."}`, собрать поток (`tool_call`, `done`, `error`).

## Параллельный анализ метрик и логов (каждый прогон)

В окне до/после блока ходов (или между фазами):

1. **ZeroClaw:** `GET {ZEROCLAW_BASE_URL}/metrics` (Prometheus text, если включён observer).
2. **Ingestion (если включён Graph-RAG):** `GET {INGESTION}/v1/metrics` (JSON).
3. **Логи:** stderr/файл демона; для `project_knowledge` искать `request_id` / target `zeroclaw.tools.project_knowledge` и ту же цепочку в логах Ingestion (`docs/ops/INGESTION_LOG_CORRELATION.md`).

Скриптовая опора: `tests/pilot/prometheus_collector.py`, `tests/pilot/gateway_ws_benchmark.py` (можно упростить до «только scrape», без LLM-нагрузки).

## Что проверяем: краткосрочная vs долгосрочная память

### Краткосрочная (одна сессия, один `session_id`)

**Цель:** контекст диалога и recall в рамках сессии.

- Несколько ходов в одном WS без смены `session_id`.
- Промпты с явными «якорями» (кодовое слово, факт), затем запрос на воспроизведение **в той же сессии**.
- Наблюдение: события `tool_call` (memory, project_knowledge и т.д.), полнота ответа в `done`.

### Долгосрочная (между сессиями или после явного store)

**Цель:** данные переживают новый заход.

Варианты сценария (выбрать минимум один):

1. **Новый WebSocket с новым `session_id`**, но тот же workspace: попросить агента вспомнить факт, который **раньше был сохранён** через инструмент памяти или согласованный сценарий (например явный `memory` store в первой сессии — если инструмент доступен политикой).
2. **Проверка через API памяти:** после фазы диалога — `GET /api/memory?query=...` (с Bearer) и убедиться, что записи видны согласно категориям/ключам.
3. **Path B + Ingestion:** отдельная ветка — вспомнить знание из ingestion namespace после ingest (долгосрочно относится к внешнему хранилищу, не только к SQLite сессии).

Краткосрочная и долгосрочная проверки **не должны смешиваться в одном утверждении**: фиксируйте, что именно вы доказываете (session transcript vs persisted memory vs graph-rag index).

## Оркестрация «тобой» (ассистентом в Cursor)

Рабочий цикл (оркестратор = внешний агент, который **одновременно** смотрит UX и граф):

1. Утвердить сценарий: ветки **gateway-only** / **+ Path B (ingestion)** / **долгосрочная память**; для графа — заранее зафиксировать **namespace**, наличие ingest корпуса и эталонный запрос (при необходимости тот же запрос отдельно отправить Path A для сравнения структуры ответа).
2. Выполнить ходы через API (`memory_ux_orchestrator.py` или ручной `websockets`/`curl`), сохранить **`--json-out`** и при Path B — **`X-Request-ID`** из логов демона.
3. После каждой фазы — **двухколоночная** таблица (или два блока):

   | UX | Граф / Graph-RAG |
   |----|------------------|
   | ход; превью ответа пользователю; `tool_call` / ошибки | по `request_id`: стадии pipeline, AgREE итерации, seed entities, предупреждения; срез `GET /v1/metrics` до/после; при наличии — ключевые поля из JSON `project_knowledge` |

4. Итог **раздельно**: (а) приемлемость UX; (б) вывод по алгоритмам (достаточность evidence, деградация без Qdrant, шум multihop — см. S6/S7 и `SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md`).

Ограничение: это **исследовательский** прогон с человеческой оценкой UX; количественные пороги по графу задаются в диагностическом плане и пилотах Phase 4+, а не заменяются одним LLM-judge без опоры на логи/метрики.

## Политика supervised и UX

- `[autonomy] level = "supervised"`: опасные инструменты могут требовать интерактивного approve в **терминале демона** — заранее сузьте сценарий к безопасным инструментам или держите консоль рядом.
- Для чисто API-наблюдения одобрение = **наблюдение `tool_call` + политика auto_approve**, а не отдельный HTTP «approve» (в текущем API не описан как универсальный контракт).

## Минимальный чеклист приёмки

1. Health + pairing + один WS-диалог на 3+ хода с одним `session_id`.
2. Зафиксированы фрагменты логов/метрик «до и после» хотя бы одной фазы.
3. Краткосрочная проверка: якорь вспоминается в той же сессии.
4. Долгосрочная проверка: повтор с новым `session_id` и/или `GET /api/memory` согласно сценарию.
5. (Опционально) Ingestion + совпадение `X-Request-ID` в логах.
6. **Граф (минимум при Path B):** для хотя бы одного вызова `project_knowledge` — в логах Ingestion по `request_id` видно прохождение pipeline; в отчёте оркестратора кратко зафиксировано: были ли sub_questions / AgREE / evidence (по телу ответа или логам), без смешения с оценкой «понравился ответ».

## Связанные документы

- `docs/architecture/sota-query-paths.md` — Path A vs B (один pipeline в Ingestion).
- `docs/benchmarks/SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md` — реестр алгоритмов A1–A7 (ingestion) и фазы бенчмарков; использовать как чеклист **качества графа** рядом с UX-прогоном.
- `docs/ops/INGESTION_LOG_CORRELATION.md` — корреляция логов (`X-Request-ID`, target `zeroclaw.tools.project_knowledge`).
- `.claude/skills/zeroclaw/references/rest-api.md` — контракты API.

## Скрипт оркестрации (реализовано)

Основной вход: **`tests/pilot/memory_ux_orchestrator.py`** (Python 3). Вспомогательно: `tests/pilot/gateway_ws_benchmark.py` (Path B, health/metrics). Фокус harness: **SOTA hybrid** (SQLite / Qdrant / Grafeo / ingestion); сценарии **Honcho (S4)** в этот скрипт не входят.

### Сценарии `--scenario` и связь с частью D

| `--scenario` | Часть D | Назначение |
|--------------|---------|------------|
| `short_term` | S1 | Один `session_id`, 3+ хода, якорь в той же сессии |
| `long_term` | S2 | Две сессии + опционально `GET /api/memory` |
| `path_b` | S3 (+ S7 по промпту) | `project_knowledge` / ingestion, блок корреляции логов |
| `acceptance` | S1 + S3 [+ S2] | Цепочка short_term → path_b; флаги long_term и strict |
| `local_dream` | S5 | Хостовый `zeroclaw graph dream` (см. `ZEROCLAW_BIN`, `MEMORY_UX_REPO_ROOT`) |
| `retrieval_metrics_snapshot` | S6 | Срез `/metrics` + ingestion `/v1/metrics`, опционально diff с прошлым `--json-out` |
| `metrics_only` | наблюдаемость | Скрап метрик без WS |

**S7 (multi-hop):** для `path_b` и `acceptance` используйте **`--path-b-focus multihop`**.

### Полезные флаги и переменные

- **`--metrics`** / `MEMORY_UX_SCRAPE_METRICS=1` — Prometheus до/после (через `path_b_metrics_*`).
- **`--memory-query`** — после части сценариев: `GET /api/memory?query=...` (Bearer: **`ZEROCLAW_GATEWAY_TOKEN`** при включённом pairing).
- **`--fetch-session-transcript`** / `MEMORY_UX_FETCH_SESSION_TRANSCRIPT=1` — после WS: `GET /api/sessions/{id}/messages` (нужны персист сессий и при необходимости токен).
- **`--compare-metrics-json`** — для `retrieval_metrics_snapshot`: сравнение с сохранённым отчётом (поле `retrieval_metric_lines.matching_lines`).
- **`--acceptance-include-long-term`** / `MEMORY_UX_ACCEPTANCE_INCLUDE_LONG_TERM=1`, **`--acceptance-strict`**.
- **`MEMORY_UX_SKIP=1`** — выход 0 без запуска (CI / локальная заглушка).
- Воспроизводимый **`X-Request-ID`** в логах демона: задайте **`ZEROCLAW_FORCE_REQUEST_ID`** на процессе ZeroClaw (не на пилоте). Подробнее: `docs/ops/INGESTION_LOG_CORRELATION.md`.

### Пример полного прогона (вручную)

```bash
python3 tests/pilot/memory_ux_orchestrator.py --scenario acceptance \
  --metrics --acceptance-include-long-term \
  --fetch-session-transcript \
  --json-out tests/pilot/benchmark_results/acceptance_run.json
```

Артефакты A/B по метрикам (S6) удобно складывать в **`tests/pilot/benchmark_results/`** (см. README в этой папке).

## Следующий шаг (исполнение)

Чеклист приёмки из раздела выше прогоняется вручную или в ночном CI со стеком; автоматический PR-gate ограничивается **синтаксической проверкой** pilot-скриптов (см. `.github/workflows/checks-on-pr.yml`).

---

## Часть B: Выравнивание с концепцией OCF (PRD) и архитектурой ZeroClaw

Источник концепции продукта: `d:\prog\ocf\doc\1_PRD.md`, `2_Architecture.md`, `4_API_and_Interfaces.md` (OmniGraph / 3T-CAM). ZeroClaw реализует **родственные идеи** (KAG-мысль, dual-channel retrieval, фоновая консолидация, маршрутизация), но **не клон OCF**: стек БД другой (Grafeo/Qdrant/SQLite вместо PuppyGraph/PostgreSQL/Memgraph), оркестрация — Rust-агент, не LangGraph.

### B.1 Сопоставление «ожидание PRD → механизм в ZeroClaw»

| Идея OCF (PRD / C4) | Где в ZeroClaw | Что считать «успехом» при тесте |
|---------------------|----------------|----------------------------------|
| Agentic RAG / маршрутизация запросов (`direct_answer`, `factual`, `reasoning`…) | `src/agent/router.rs` (Intent), retrieval stages в `src/memory/retrieval.rs`, опционально ingestion `query_intent` (Path A) | Разные формулировки запросов приводят к ожидаемым стадиям / tool_use; в логах видны `log_retrieval` и стадии |
| Dual-channel: вектор + граф | `RetrievalPipeline`: `vector`, `graph` / `graph_rag`, RRF в `librarian.rs`; Ingestion: vector + Grafeo | Метрики и счётчики по стадиям; при отключении одного канала — graceful degradation, не молчаливый ноль без записи в лог |
| «Сон» / консолидация | **Два параллельных семейства:** (1) **Honcho** `honcho_dream` / schedule (`src/tools/honcho_tools.rs`, хуки); (2) **локальный DreamingCycle** `src/dreaming/` + SQLite observations (`graph dream`, `SqliteObservationStore`) | Honcho: ответ API Honcho, расписание; Local dream: рост счётчика observations, логи `log_dreaming` — см. раздел B.4 |
| Непрерывное самообучение, дистилляция | Consolidation `src/memory/consolidation.rs`, deriver `src/agent/deriver.rs`, peer cards | После длительного диалога — проверяемые артефакты в памяти / выводы инструментов по политике |
| Наблюдаемость (NFR-4 OCF: LangSmith/Phoenix) | JSON-логи `src/observability/json_log.rs`, Prometheus gateway, structured tracing targets; корреляция с Ingestion (`X-Request-ID`) | Единый сквозной `request_id` / session id в экспортируемых логах; дашборд или хотя бы grep-пакет |

### B.2 Как «реально» формируется контекст (что доказать тестами)

Цепочка уровней (упрощённо):

```mermaid
flowchart LR
  subgraph turn [Один ход агента]
    WS[WS message]
    Hooks[Hooks Honcho graph]
    Recall[RetrievalPipeline / PipelinedMemoryLoader]
    LLM[Provider]
    WS --> Hooks
    Hooks --> Recall
    Recall --> LLM
  end
```

- **Краткосрочно:** история сессии gateway (`session_id`), промпт компрессии, лимиты в `agent/loop_.rs` — проверяются многоходовым WS и при необходимости `GET /api/sessions/.../messages`.
- **Среднесрок:** hybrid / sqlite / vector стадии — через `log_retrieval(query, results_count, …)` и конфиг `retrieval_stages`.
- **Долгосрок:** Honcho conclusions, consolidation, graph ingest — отдельные сценарии и часто отдельный **временной горизонт** (не один прогон).

**Вопрос «экономит ли граф токены»** — не бинарный: нужно сравнить **размер вставленного контекста** (оценка токенов или символов) при сценариях «только FTS/vector» vs «с graph/graph_rag» при сопоставимой полезности ответа. Это выносится в **сравнительный** сценарий с фиксированным эталонным запросом и двумя конфигурациями.

### B.3 Роль движка памяти в диалоге

- Движок не «ведёт диалог» сам: он **подаёт в LLM** куски из стадий recall и опционально обогащает хуки Honcho.
- **Тест:** явные якоря только в памяти (не в текущем user message) — если модель отвечает с якорём, трассировать: был ли `memory` / `honcho_retrieve` / `project_knowledge` в `tool_call`.

### B.4 Dream: Honcho vs локальный цикл

| | Honcho dream | Локальный `DreamingCycle` (`zeroclaw graph dream`) |
|---|--------------|---------------------------------------------------|
| Хранилище выводов | Сервис Honcho | SQLite `cognitive_observations.db` |
| Триггер | API / cron / tool | CLI |
| Сходство | Идея фоновой переработки опыта | Surprisal → Deduction → Induction (аналог «переработки») |
| Тест | Вызов tool + проверка стороны Honcho | CLI + `observations` count / логи `log_dreaming` |

Не смешивать в одном отчёте «сработал Honcho» и «сработал local dream» без явной метки.

### B.5 Qdrant отключён: «штатная память + граф»

- В `MultiplexMemory` векторный слой опционален; retrieval по умолчанию включает стадию `vector`, если в конфиге есть Qdrant — при отсутствии бэкенда поведение зависит от **реализации стадии** (degrade vs пустой результат). Это **обязательная** ветка для UX-теста: зафиксировать конфиг (`[memory.qdrant]` пустой / отключён), включить при необходимости только Grafeo + SQLite, прогнать те же запросы, что и с Qdrant, и сравнить `log_retrieval` и качество.

---

## Часть C: От «чёрного ящика» к наблюдаемой системе — стратегия SOTA

### C.1 Уже сделано в коде (опоры)

- Структурированные события: `log_retrieval`, `log_tool_call`, `log_dreaming`, `log_memory_op` (`docs/architecture/sota-hybrid-memory.md` §5.7).
- Сквозная корреляция tool → Ingestion: `X-Request-ID` (`docs/ops/INGESTION_LOG_CORRELATION.md`).
- Пилоты метрик: `tests/pilot/prometheus_collector.py`, Path B `gateway_ws_benchmark.py`.

### C.2 Пробелы (что добавить стратегически, не обязательно в одном PR)

1. **Единый trace id на весь turn агента** (от WS message id до LLM completion) — если ещё не везде проброшен; иначе ручная склейка по времени.
2. **Таблица «гипотеза → метрика/лог → порог»** для регрессий (например: «graph стадия не должна быть 0 ms при включённом Grafeo и непустом запросе»).
3. **Сценарный пакет** под OCF-акценты: (a) routing-like запросы, (b) dual-channel, (c) sleep/dream ветки, (d) qdrant-off.
4. **LLM-as-judge** только как **слой 4** по PRD OCF — на стабильном наборе диалогов; не подменяет проверку механизмов.

### C.3 Итеративный цикл улучшения алгоритмов

```mermaid
flowchart LR
  H[Гипотеза из PRD]
  S[Сценарий API]
  O[Логи метрики]
  G[Gap в коде]
  P[Патч алгоритма]
  H --> S --> O --> G --> P
  P --> H
```

Каждый провал теста должен давать **одну** явную заявку: конфиг, данные, ожидание, фактическое поведение, предполагаемый слой (retrieval / hooks / ingestion / dream).

---

## Часть D: Каталог сценариев (черновик под детализацию)

Сценарии проектируются из **целей PRD** и **вопросов из части B**, а не из названий файлов.

| ID | Цель | Минимальная техника | Наблюдаемые артефакты |
|----|------|----------------------|------------------------|
| S1 | Краткосрочный контекст WS | 3+ реплики, один `session_id` | `tool_call`, `done`, при необходимости transcript API |
| S2 | Долгосрочное хранение | store + новая сессия или `/api/memory` | Записи по ключу/категории |
| S3 | Path B + project knowledge | Промпт на ingestion | Ingestion лог + `X-Request-ID` |
| S4 | Honcho cognitive | Включить honcho, вызвать `honcho_retrieve` / контекст | Ответы инструментов, Honcho логи |
| S5 | Local dream | `graph dream` или scheduled | SQLite observations, `log_dreaming` |
| S6 | Без Qdrant | Конфиг без вектора, те же вопросы | Сравнение `log_retrieval` и полноты ответа |
| S7 | Граф как фокус | Запросы с multi-hop смыслом при включённом Grafeo | Стадия graph/graph_rag, снижение шума vs baseline |

Детальные тексты промптов и пороги — заполняются после приоритизации (что критично для релиза памяти на `feature/sota-memory`).

---

## Связь с внешними документами

- OCF PRD / архитектура: `d:\prog\ocf\doc\*.md` (не в этом репозитории).
- Локально ZeroClaw: `docs/architecture/sota-hybrid-memory.md`, `docs/architecture/sota-query-paths.md`, `docs/benchmarks/SOTA-DIAGNOSTIC-BENCHMARK-PLAN.md`.
