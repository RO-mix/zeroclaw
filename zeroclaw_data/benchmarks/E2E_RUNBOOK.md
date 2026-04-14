# Graph-RAG E2E: ingest → query → режимы A и B

## Предпосылки

- Docker: `qdrant`, `grafeo`, `redis`, `ingestion-api` (порты как в `docker-compose.prod.yml`: Qdrant `6444`, ingestion **`8888`**, Grafeo `7474`). ZeroClaw gateway (daemon) по умолчанию — **`http://localhost:42617`** (`GET /health`, WebSocket `/ws/chat`); порт **`8080`** бывает только если явно задан в `[gateway]` / compose.
- gRPC Inference Hub на `127.0.0.1:50051` (или `host.docker.internal:50051` из контейнера ingestion).
- Ключ API совпадает с `services/ingestion_service/config.yaml` (`server.api_key`) или переменная `INGEST_API_KEY`.

## 1. Ингест документации (корпус бенчмарка)

Из корня репозитория:

```bash
py -3 tests/pilot/ingest_benchmark_doc.py
```

или фаза 2 оркестратора:

```bash
py -3 tests/pilot/sota_benchmark_full.py --phases 2
```

Документ по умолчанию: `docs/architecture/sota-hybrid-memory.md`, namespace `sota_benchmark`.

## 2. Режим A — HTTP (Path_A, pilot Python)

```bash
set INGEST_API_KEY=textnet-secret-key
py -3 tests/pilot/sota_benchmark_full.py --phases 1,4 --output zeroclaw_data/benchmarks/sota_machine.json
py -3 tests/pilot/human_judge_path_a.py --namespace sota_benchmark --out zeroclaw_data/benchmarks/human_judge_path_a.json
```

Ожидание: в ответе `/v1/query` есть `passages` и/или после гидратации сидов — непустой `context_chunks` в Path A.

### Опционально: золотой smoke

```bash
set RUN_GOLDEN_SMOKE=1
py -3 tests/pilot/smoke_tests.py
```

Проверяется **S8**: минимум один passage для L1-запроса в namespace `sota_benchmark` (золотой smoke; S7/S9 всегда в том же прогоне).

## 3. Режим B — инструмент `project_knowledge` → `query_ingestion_graph_rag`

Тот же HTTP API, что в Path_A; вызов через инструмент проекта (LLM-facing имя **`project_knowledge`**, модуль `ProjectQueryTool`):

1. В конфиге workspace задайте `memory.project.ingestion_http_url` (например `http://localhost:8888`).
2. В среде процесса `zeroclaw`:

   ```text
   set INGEST_API_KEY=textnet-secret-key
   ```

3. Вызов инструмента **`project_knowledge`** с действием `query_ingestion_graph_rag` и аргументами:

   - `query` — текст вопроса;
   - `namespace` — `sota_benchmark`;
   - `top_k`, `max_agree_iterations`, `include_analysis` — по необходимости.

JSON-ответ должен совпадать по структуре с прямым `POST /v1/query` (Path_A).

Реализация: `src/tools/project_query_tool.rs`, метод `handle_query_ingestion_graph_rag`.

### 3.1 Path_B — WebSocket gateway (multi-turn)

Для непрерывного диалога и событий `tool_call` / `tool_result` используйте **`ws://<gateway>/ws/chat`** (см. `src/gateway/ws.rs`). Оркестратор: фаза **11** — `py -3 tests/pilot/sota_benchmark_full.py --phases 11` (нужен пакет `websockets`, переменные `ZEROCLAW_BASE_URL`, при необходимости `ZEROCLAW_GATEWAY_TOKEN`; отключение: `ZEROCLAW_SKIP_GATEWAY_WS=1`).

## 4. Интеграционные тесты (pytest)

Файл `tests/pilot/test_integration_graphrag.py` вызывает реальный gRPC Embedding Hub. В полном прогоне `tests/pilot/` модули с моками `protos` (например `test_query_endpoint.py`) загружаются раньше, поэтому часть кейсов **автоматически пропускается** (`pytest.skip`). Для полной проверки на живом стеке:

```bash
py -3 -m pytest tests/pilot/test_integration_graphrag.py -m integration
```

## 5. Проверка пайплайна

- В `pipeline_log` смотрите шаги `vector_search` (поле `errors` при несовпадении размерности вектора с коллекцией), `hydrate_graph_seeds`, `local_graph`, `agree`.
- При нуле извлечённых чанков AgREE должен давать `GAPS_FOUND` с типом зазора `no_retrieved_passages`, а не ложный `SUFFICIENT`.
