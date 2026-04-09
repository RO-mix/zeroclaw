# Интеграция Когнитивной Памяти Honcho v3

## 1. Архитектура "Tri-Brain"
ZeroClaw использует три уровня памяти:
1.  **Базовый (SQLite)**: Сырые логи и быстрый поиск.
2.  **Семантический (Grafeo)**: Граф знаний.
3.  **Когнитивный (Honcho)**: Саммаризация, выводы и Peer Card пользователя.

## 2. Идентификация и Сессии
Система работает автономно, динамически маппируя каналы на сущности Honcho.

### Формат Session ID
`channel:chat_id:thread_id:sender_id` (или `channel__sender_id` для совместимости).

Для **каналов** (Telegram и др.) в хуки передаётся тот же идентификатор, что и для истории и памяти: `conversation_history_key` (см. `src/channels/mod.rs`) — стабильный ключ беседы с учётом `reply_target` и `thread_ts`.

- **Workspace**: По умолчанию `zeroclaw`.
- **Peer ID**: 
    - Если `sender_id` в `master_aliases` -> `master`.
    - Иначе -> `channel_sender_id`.
- **Session**: Темы (thread_ts) в Telegram изолируются в отдельные сессии Honcho.

### Два входа в агента
1. **Каналы** (Telegram, CLI, …): `run_tool_call_loop` + `HookRunner` — вызываются `fire_session_start` / `fire_session_end`, `fire_llm_input`, `run_before_prompt_build`, `fire_message_sent`.
2. **Gateway Web UI / WebSocket**: тот же `HookRunner` передаётся в `AppState` и в `Agent::set_integration_hooks`; события те же (`session_id` = `memory_session_id` соединения, канал `"gateway"`).

Требуется `[hooks] enabled = true` и `[memory.honcho] enabled = true`.

## 3. Настройка (`config.toml`)

Фактический путь к файлу зависит от разрешения конфигурации (см. [Config path resolution](reference/api/config-reference.md#config-path-resolution) в `docs/reference/api/config-reference.md`); при workspace-root layout это может быть `<ваш_workspace>/config.toml`, а не только `~/.zeroclaw/config.toml`.

```toml
[memory.honcho]
enabled = true
url = "http://localhost:8000/v3"
workspace = "zeroclaw"
# Параметры Honcho OpenAPI для GET .../sessions/.../context при search_query:
# search_top_k = 5
# limit_to_session = false

[memory.honcho.master_aliases]
telegram = ["ramrambaba", "123456789"] # Владелец
cli = ["user"]
```

Ответ контекста соответствует OpenAPI `SessionContext`: поле `summary` может быть строкой или объектом с полем `content`; дополнительно используются `peer_representation`, `peer_card`, `conclusions`.

## 4. Оптимизации
- **LruCache**: Кэширование регистраций сессий убирает задержки API.
- **JIT Registration**: Автоматическое создание пиров для новых пользователей.
- **Metacognitive Reflection**: Агент получает `### 🧠 COGNITIVE REFLECTION` при обогащении промпта (`before_prompt_build`) и при recall через когнитивный слой.

## 5. Миграция
Для переноса данных из старого ворксплейса (`gemini_cli_space` -> `zeroclaw`):
`node scripts/migrate_honcho.js --from gemini_cli_space --to zeroclaw`
