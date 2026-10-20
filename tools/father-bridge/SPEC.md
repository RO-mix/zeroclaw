# Father Bridge — спецификация (v1.0, 20.10.2026, Ram утверждён)

## 1. Назначение

Канал делегирования от агентов zeroclaw (первый — Демиург) к внешнему
исполнителю — выделенной сессии Kimi Code («father session»). Агенты не получают
привилегий на опасные операции (конфиг, сервис, git, создание агентов); они
подают заявки, исполнитель действует с полными правами и способностью
самовосстановления (рестарт сервиса, git, бэкапы).

Иерархия: **Ram (вето) → father session (руки) → Демиург (разум, распределитель)
→ подопечные агенты**. Человек в контуре — один.

## 2. Архитектура

```
Демиург (zeroclaw service, SYSTEM)
  │  file_write: C:/Users/Homework/.zeroclaw/father-inbox/<id>.json
  ▼
father-bridge-watcher (Scheduled Task, user Homework, каждые 1–2 мин)
  │  kimi -p "<заявка>" --session <father-session-id> --output-format stream-json
  ▼
father-outbox/<id>.json (+ <id>.log человекочитаемый)
  ▲
Демиург читает следующим ходом / в патруле
```

- **Father session**: сессия Kimi Code, cwd `D:/PROG/zeroclaw`, доп. каталог
  `C:/Users/Homework/.zeroclaw`. Создаётся один раз внутри постоянного сервера
  `kimi web`; контекст экосистемы накапливается (реестр агентов, конвенции,
  история решений). Session id хранить в `father-inbox/SESSION_ID`.
- **Транспорт — `kimi web` (REST + WebSocket)**, не `kimi -p`:
  `POST /api/v1/sessions/{id}/prompts` — адаптер пушит заявку в живую сессию;
  `GET .../status` / `.../prompts` — отслеживание исполнения;
  `GET .../messages` / WS `/api/v1/ws` — события и история.
  API экспериментальный → адаптер тонкий, сверяться с `/openapi.json` своей
  версии CLI. Сервер держит bearer-токен (`~/.kimi-code/server.token`),
  бинд 127.0.0.1, порт по умолчанию 58627.
- **Watcher-адаптер**: python-скрипт `tools/father-bridge/father_bridge_watcher.py`:
  скан inbox → лимиты → POST заявки → поллинг статуса → outbox → аудит.
  Одна заявка за раз. При недоступности сервера — заявка остаётся в очереди
  (inbox — буфер), refused с reason=bridge_down.
- **Интерактивный цикл** (уточнения father'а → Демиург): сессия НЕ обязана
  в yolo. Адаптер поллит `GET .../questions?status=pending` и
  `GET .../approvals?status=pending`: вопросы/запросы разрешений кладутся в
  outbox (`type: question|approval`); ответ Демиурга (inbox `type: answer`)
  адаптер отправляет через `POST .../questions/{id}` / `POST .../approvals/{id}`.
  Режим исполнения заявки — per-request override у POST /prompts:
  рутина — auto/yolo, рискованное — режим с вопросами.
- **Наблюдение (Ram)**: desktop-аппа Kimi Code (основной вариант — тот же
  store сессий `~/.kimi-code/sessions`, father-сессия с cwd репо видна в ней
  живьём); fallback — web UI сервера в браузере. Вмешательство из аппы
  (ответ на вопрос father'а) — проверить на первом интерактивном тесте.
  Консоль не держать.
- **SYSTEM→Homework**: заявка пишется сервисом (SYSTEM), исполнение —
  планировщиком под Homework (как sentinel/mcp-hub); сервер `kimi web` —
  тоже задача планировщика под Homework с перезапуском (триггер: вход в
  систему; машина живёт залогиненной). ENV-файл рядом с watcher'ом.

## 3. Контракт заявки (inbox JSON)

```json
{
  "id": "req-20261020-001",
  "type": "agent.create | config.edit | service.restart | cron.op | git.op | investigate | answer",
  "task": "что сделать / ответ на вопрос father'а (для type=answer: question_id + текст)",
  "justification": "почему это выше моего уровня / зачем",
  "urgency": "routine | soon | urgent",
  "mode": "auto | interactive (по умолчанию interactive для рискованных типов)",
  "requested_by": "demiurge",
  "created_at": "ISO"
}
```

Ответ (outbox JSON): `id`, `status` (done | refused | failed | timeout),
`summary` (≤15 строк), `artifacts` (пути/коммиты/trace_id), `followups`
(что попросить у Демиурга). Для интерактивных ходов дополнительно
`type: question|approval` с полями `question_id`, `text`, `options`,
`expires_at` (approvals живут 24ч).

## 4. Политика типов

| Тип | Автоматически | Требует визы Ram |
|---|---|---|
| agent.create (личный, приватный) | да, `enabled=true` | — |
| agent.create (публичный/внешний контур) | — | всегда |
| config.edit (runtime_profiles, cron, agents' non-core) | да | — |
| config.edit ([providers] ключи, [channels] токены, model_provider, [gateway]) | — | всегда |
| service.restart | да (с уведомлением Демиурга: его текущий ход оборвётся) | — |
| git.op (коммиты в ветки контура) | да | push наружу — по правилам Рама |
| upstream (PR/issues) | — | да |
| investigate (разбор трейса/логов, диагностика) | да | — |

Отказ исполнителя оформляется как `status: refused` с причиной — не молча.

## 5. Лимиты (бюджет)

- ≤ 10 заявок/сутки (счётчик `father-inbox/daily-counter.json`, watcher
  отказывает сверх лимита: `status: refused, reason: daily_limit`).
- Таймаут исполнения одной заявки: 20 минут; сверх — kill, `status: timeout`,
  предложение разбить задачу.
- Urgency=urgent не даёт привилегий лимита, только порядок в очереди.
- Демиургу контракт (TOOLS.md): мостик — только операции выше его уровня;
  рутина — сам; каждая заявка с justification.

## 6. SOP: создание агента (формализованные знания)

Порядок для type=agent.create. Скилл `zc-agent-create` — процедурная версия.

1. **Сбор спецификации** (от Демиурга в заявке): alias, роль/назначение,
   каналы, модель (по умолчанию moonshot.k3_reserve), риск-профиль,
   приватность (личный/публичный).
2. **Свободный каталог**: `C:/Users/Homework/.zeroclaw/agents/<alias>/` — должен
   отсутствовать (иначе эскалация: конфликт).
3. **Секция `[agents.<alias>]`** в config.toml:
   - обязательные: `enabled`, `channels` (должны существовать в
     `[channels.telegram.<x>]`), `model_provider`, `risk_profile`,
     `runtime_profile`, `skill_bundles`, `mcp_bundles`, `acp_enable_mcp`,
     `cron_jobs = []`, `delegates` (при необходимости);
   - companion-секции: `[agents.<alias>.workspace]` (path,
     unrestricted_filesystem=false), `[agents.<alias>.identity]`,
     `[agents.<alias>.memory]` (backend sqlite | none),
     `[agents.<alias>.a2a]` (published=false для личных),
     `[agents.<alias>.precheck]` (enabled=true).
4. **Risk profile** (если новый): копировать с ближайшего существующего;
   `allowed_tools` — строго под протокол агента (урок Дмитрия: инструмент,
   разрешённый политикой, но запрещённый промптом, будет дёргаться);
   `delegation_policy.mode = allow|forbidden`.
5. **Runtime profile** (если новый): main-поля, `compact_context=false` (старый
   резак не использовать), при желании `[runtime_profiles.<x>.context_compression]`
   (enabled, trigger_tokens, summary_max_output_tokens — копия порта компакции);
   `history_pruning` НЕ включать вместе с компакцией (мешает триггеру).
6. **Workspace bootstrap**: `workspace/` с файлами по паттерну:
   AGENTS.md (роль, протокол, whitelist-правки, обработка вложений, запреты),
   SOUL.md (ядро поведения), IDENTITY.md, MEMORY.md (с маркером
   APPEND_MEMORY_BELOW), TOOLS.md (инструментальные границы), USER.md;
   пустой HEARTBEAT.md; при необходимости `wiki/` по skill llm-wiki.
7. **Канал**: бот создаётся у @BotFather, токен вставляется в конфиг — ПОСЛЕ чего
   gateway при перезапуске сам перешифрует в enc2. Никогда не писать enc2 руками.
8. **Валидация**: `zeroclaw.exe config migrate` — exit 0; `zeroclaw doctor`
   если есть; визуальный grep дублей секций (В КОНФИГЕ СЕКЦИИ ДУБЛИРУЮТСЯ
   В ДВУХ БЛОКАХ — перед добавлением grep'ить `[agents.<alias>` и
   `[runtime_profiles.<x>` по всему файлу).
9. **Применение**: бэкап `config.toml.bak-<метка>` → правка → валидация →
   при ошибке откат. Рестарт: Stop-Service → Start-Service, проверка Status.
10. **Диагностика**: одноразовый cron `cron once 2m --prompt «<alias>: ответь
    одной строкой 'жив'» --channel telegram.<alias> --to <chat Ram>`; сверка
    трейса.
11. **Реестр**: Демиург дописывает BODY/REGISTRY.md; отчёт Раму в Telegram.
12. **Self-review**: если у агента нет крона саморевью — предложить Демиургу
    добавить по образцу legalplat (c48e23de).

### Ловушки (зафиксированные опытом)

- **Дубли TOML-секций**: config содержит два блока runtime_profiles; дубль
  таблицы = весь runtime_profiles сбросится на дефолты молча. Правило: новую
  секцию — только в нижний (ручной) блок, после grep.
- **enc2**: расшифровывает только gateway при старте; ключи не дублировать
  в отчёты.
- **Cron**: создавать ТОЛЬКО через `zeroclaw.exe cron` (jobs.db), не через
  конфиг; джобы-мистериально исчезали при сбоях конфига (20.10) — после
  любой правки конфига сверять `cron list` с ожиданиями.
- **Рестарт убивает текущий ход Демиурга** — рестарты только по заявке или
  штатные, с предупреждением в outbox.
- **Прокси**: любые cargo — с `env -u HTTP_PROXY -u HTTPS_PROXY -u ALL_PROXY
  -u http_proxy -u https_proxy -u all_proxy`; тесты zeroclaw-runtime с
  `--config profile.test.opt-level=1`, `CARGO_BUILD_JOBS=1`; release —
  `CARGO_BUILD_JOBS=2`, `CODEGEN_UNITS=16`, `LTO=thin`.
- **safe.directory**: git в workspace агентов работает только потому, что
  прописан в systemprofile/.gitconfig для обоих workspace; для нового агента —
  добавить туда же при первом коммите.

## 7. Скиллы исполнителя

Каталог `D:/PROG/zeroclaw/.agents/skills/` (автообнаружение сессиями репо):

- `zc-agent-create` — процедура из §6: по спецификации собрать пакет
  (конфиг-блоки + workspace + валидация + диагностика), чек-лист, ловушки.
- `zc-config-surgery` — ритуал правки config: бэкап → grep дублей → правка →
  `config migrate` → откат при ошибке; правила слияния дубль-блоков.
- `zc-service-ops` — рестарт/статус/диагностика сервиса, mcp-hub, sentinel,
  gateway-порт; проверка cron list после рестарта.
- `zc-cron-ops` — добавление/правка кронов через CLI, контракты доставки
  (`--channel telegram.<alias>` dotted ref), сверка jobs.db.

## 8. План внедрения

1. Задача планировщика `zeroclaw-kimi-web` под Homework: `kimi web --no-open`,
   перезапуск при падении; фиксация порта/токена для адаптера.
2. Написать watcher-адаптер (inbox → POST /prompts → поллинг → outbox,
   цикл questions/approvals) + задача `zeroclaw-father-bridge`.
3. Создать father session (REST: создать сессию с cwd репо + add-dir .zeroclaw)
   и первой живой заявкой investigate: «сверь cron list с ожиданиями»;
   SESSION_ID в father-inbox/.
4. Контракт Демиургу в TOOLS.md (п.5 лимиты, формат заявки, type=answer).
5. Тест end-to-end: investigate → ответ; интерактив: заявка с mode=interactive,
   вопрос father'а → outbox → ответ Демиурга → завершение; лимиты
   (11-я заявка отказана).
6. Первый боевой сценарий: agent.create по материалам Рама из Telegram.

## 9. Риски

- **Квота Kimi**: лимиты п.5; при исчерпании недельной квоты мостик молчит —
  watcher фиксирует refused/quota, Демиург эскалирует Раму (как 19.10).
- **Рост father-сессии**: компакция сессии ок; при деградации — форк с переносом
  REGISTRY/знаний (раз в квартал).
- **Watcher как точка отказа**: задача планировщика с рестартом; sentinel R4/R6
  косвенно покрывают.
