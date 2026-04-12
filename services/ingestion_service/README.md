# Universal Ingestion Hub (Docling SOTA v1.4 Hardened)

Высокопроизводительный асинхронный микросервис для промышленного парсинга документов и векторизации.

## 🚀 SOTA Особенности
- **Subprocess Playwright (CLI)**: 100% изоляция памяти при парсинге JS-сайтов. Браузер запускается во внешнем процессе и полностью очищается ОС.
- **Smart Deduplication**: Использование SHA-256 хешей для предотвращения повторной обработки одних и тех же файлов.
- **Kamikaze Workers**: Celery воркеры с `max-tasks-per-child=1` для борьбы с утечками памяти в C++ библиотеках.
- **Binary gRPC Pipeline**: Сверхбыстрая передача векторов в [Embedding Hub](D:/prog/embedding_service) с поддержкой ретраев.
- **Storage GC**: Автоматическая очистка старых результатов (Retention Policy).
- **Flower Monitoring**: Визуальный контроль очередей на порту `5555`.

## 🛠 Архитектура
- **API**: FastAPI (8000)
- **Worker**: Celery + Docling
- **Scheduler**: Celery Beat (Storage Cleanup)
- **Monitoring**: Flower (5555)
- **Cache**: Redis Persistent

## 📡 API (REST)
**Headers:** `X-API-Key: <your-key>`

### POST `/v1/ingest`
**Params:**
- `file`: Загрузка файла (Multipart).
- `url`: Скачивание по ссылке (поддерживает arXiv, GitHub).
- `use_browser`: Использовать Playwright CLI для SPA сайтов.
- `vectorize`: Включить векторизацию чанков через gRPC.

### GET `/v1/jobs/{id}`
Возвращает статус или `result_url` для скачивания JSON.

## 📡 gRPC Интерфейс (Port 50052)
Используйте `protos/ingestion.proto` для высокоскоростного получения результатов (рекомендуется для backend-агентов).

## 🚀 Запуск
```bash
docker-compose up --build -d
```
Для работы GPU убедитесь в наличии `nvidia-container-toolkit`.

## ⚙️ Настройка (config.yaml)
Конфигурация управляется через файл `config.yaml` в корне:
```yaml
server:
  port: 8888
  grpc_port: 50052
  api_key: "textnet-secret-key"

redis:
  url: "redis://localhost:6380/0"

inference_hub:
  url: "localhost:50051"   # fallback if ZeroClaw config / env not set

storage:
  upload_dir: "/app/data/uploads"
  results_dir: "/app/data/results"
  retention_days: 7
```

## ZeroClaw `config.toml` (single source of truth)

Ingestion reads **`[memory.project].inference_hub_grpc`** from the same TOML as the ZeroClaw daemon when **`ZEROCLAW_CONFIG_DIR`** points at that directory (read-only mount in `docker-compose.prod.yml`).

Example: host `.zeroclaw/config.toml` (same path as the daemon with `ZEROCLAW_CONFIG_DIR`). If the key is absent there, ingestion tries `.zeroclaw/workspace/config.toml`.

```toml
[memory.project]
inference_hub_grpc = "host.docker.internal:50051"
```

Use `host:port` only (no `http://`). **`EMBEDDING_HUB_URL`** still overrides this if set (deployment escape hatch).

## Grafeo / query-time local graph (Cypher contract)

Эфемерный граф в `core/local_graph_builder.py` вызывает процедуры Grafeo с ожидаемыми именами колонок в `YIELD` (например `pagerank` → `score`, `betweenness_centrality` → `centrality`). При смене образа Grafeo или набора процедур сверяйте ошибки Cypher в `pipeline_log` с этим модулем; расхождение имён `YIELD` даёт пустые метрики или отказ шага без явного падения HTTP.
