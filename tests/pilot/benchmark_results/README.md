# Pilot benchmark artifacts (local)

Сюда удобно сохранять вывод **`memory_ux_orchestrator.py`** с **`--json-out`**, например:

- прогоны **`acceptance`** / **`short_term`** для регрессии UX;
- пары снимков **`retrieval_metrics_snapshot`** (S6: Qdrant on/off) и второй прогон с **`--compare-metrics-json`**.

Файлы в этой директории по умолчанию **не коммитятся** (см. `.gitignore`). При необходимости зафиксировать эталон в git — переименуйте и положите под контролируемый путь или ослабьте ignore для одного файла.

См. также `docs/benchmarks/MEMORY-UX-API-ORCHESTRATION-PLAN.md` (раздел «Скрипт оркестрации»).
