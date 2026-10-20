# Father Bridge — спецификация (v1.3, 20.10.2026, Ram утверждён)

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
father (Kimi Code TUI в herdr-пейне, auto, цикл самодвижения)
  │  читает inbox → исполняет → пишет father-outbox/<id>.json + <id>.md
  ▼
Демиург читает следующим ходом / в патруле
```

- **Father — самодвижущийся пейн, никакого адаптера-процесса.** Kimi Code
  (auto) в персистентном herdr-пейне с cwd `D:/PROG/zeroclaw` и add-dir
  `C:/Users/Homework/.zeroclaw`. Стартовая инструкция (bootstrap-промпт,
  хранится в `father-inbox/BOOTSTRAP.md` и повторяется при рестарте пейна):
  цикл «подожди 30–60 с → проверь inbox → новая заявка: исполни по контракту
  §3–§4 → outbox → уведомление Ram (type=question/urgent — telegram.demiurge)»
  Herdr держит пейн живым; контекст экосистемы копится (реестр, конвенции,
  история решений). Имя агента в herdr: `father`.
- **Интерактив — файловый протокол, без маркеров в TUI.** Вопросы father'а —
  отдельным файлом `father-outbox/<id>.question.json` (`type: question`,
  поля: к заявке, текст, варианты если есть); ответ Демиурга приходит как
  новая заявка `type: answer` с `in_reply_to`. Рискованные действия —
  `type: approval` с описанием; Демиург отвечает `approve|reject` в заявке
  `type: answer`. Отчёты — человекочитаемый `<id>.md` + машинный `<id>.json`.
- **Здоровье контура**: заявка в inbox старше 30 минут без outbox → правило R7
  sentinel'а («father не исполняет») → будение Демиурга; Демиург проверяет
  пейн (`herdr` недоступен из zeroclaw — по факту отсутствия outbox эскалирует
  Раму/отцу-сессии в другом окне).
- **Наблюдение (Ram)**: консоль — `herdr` / attach к пейну father (живой цикл
  виден); альтернатива — desktop-аппа Kimi Code (тот же store сессий). Окно
  держать не обязательно — herdr сервер живёт без attach.
- **SYSTEM→Homework**: заявка пишется сервисом (SYSTEM), herdr server и пейн
  father живут под Homework; задача планировщика `zeroclaw-herdr` (вход в
  систему + перезапуск при падении).

### Исследование плагинов (зафиксировано, не входит в v1.3)

Маркетплейн herdr (топик herdr-plugin, ~40 шт.) прямого моста внешняя
система↔herdr не имеет; перспективные для эволюции: `smarzban/tsk` (доска
задач с CLI для агентов — замена сырых JSON-inbox), `nicosuave/memex`
(трекинг токенов по транскриптам — бюджет мостика), `herdr-radar` (видимость
«кто ждёт»), `herdr-dagr`/`herdr-board`/`herdr-projects` (оркестрация роем —
ориентир для будущего «Демиурга внутри herdr»). Плагин own — опция, если
файловый протокол упрётся.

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

**Статус 20.10: п.1–5 выполнено, п.6 (интерактивный тест) — на первом боевом
сценарии, п.7 — ждёт материалов Рама.**

1. ✅ Задача планировщика `zeroclaw-herdr` под Homework: herdr server с
   перезапуском (вход в систему).
2. ✅ Пейн `father` в воркспейсе: `kimi` (auto), bootstrap из
   `tools/father-bridge/BOOTSTRAP.md` (цикл самодвижения, контракты §3–§4).
3. ✅ Первый живой ход father'а: investigate «сверь cron list» — отчёт
   получен, канал работает.
4. ✅ Контракт Демиургу в TOOLS.md (лимиты п.5, формат заявки, type=answer).
5. ✅ Правило R7 в sentinel (inbox старше 30 мин без outbox → аларм).
6. ⏳ Тест интерактива: вопрос father'а → `.question.json` → ответ Демиурга →
   завершение (на первом реальном agent.create).
7. ⏳ Первый боевой сценарий: agent.create по материалам Рама из Telegram.

Известные огрехи первого прогона: father заявил «SPEC.md отсутствует в репо» —
файл на месте, ложный негатив инструмента поиска (урок: проверять путь
напрямую через Read). Пейн father создан в воркспейсе w2 («Herdr consultant»)
— при желании перенести в w3 («zeroclaw») одной командой.

## 9. Риски

- **Квота Kimi**: лимиты п.5; при исчерпании недельной квоты мостик молчит —
  watcher фиксирует refused/quota, Демиург эскалирует Раму (как 19.10).
- **Рост father-сессии**: компакция сессии ок; при деградации — форк с переносом
  REGISTRY/знаний (раз в квартал).
- **Watcher как точка отказа**: задача планировщика с рестартом; sentinel R4/R6
  косвенно покрывают.

### Урок первого боевого прогона (20.10)

Демиург делегировал прозой (не JSON) → прокси ответил текстом-представлением
и не записал файл (отказ исполнения при low-thinking). Контракт прокси
переписан: **проза tolerated** — любой текст поручения принимается, type
по умолчанию investigate, id генерирует прокси (glob + write, 2 вызова),
запрет отвечать без записи файла в явном виде. Урок общий: контракты между
агентами должны переживать «естественное поведение» отправителя — строгость
ритуала на приёмнике, не требование формата от отправителя.

### Эволюция 20.10 (вечер): переезд службы на Homework

- Служба zeroclaw переведена с SYSTEM на Homework (пароль учётки установлен,
  автологон сохранён). Граница SYSTEM→Homework исчезла: git, herdr, пути —
  единый контекст. Костыли (safe.directory в systemprofile) не мешают, но
  больше не нужны для новых workspace.
- Wake переведён с минутного опроса на событийный триггер
  (watch_inbox.py, watchdog; задача zeroclaw-father-wake, вход в систему).
  Реакция ~1–2 с вместо ≤60 с. Лимиты и idle-guard прежние.
- **father-прокси (relay agent) снят** ([agents.father] удалён): ретрансляция
  моделью давала 2 отказа из 3 прогонов и жгла токены; прямая запись
  Демиурга в inbox детерминирована и бесплатна. Путь подачи — прямая запись
  JSON (zc-скилл father-bridge). Урок: между агентами предпочтительнее
  детерминированные протоколы; модель-посредник — только когда нет пути
  без неё.

### Тип advice (21.10)

Заявка type=advice — запрос рассуждения, не исполнения: Демиург описывает
ситуацию и варианты, father отвечает разбором (как смотрит, что выбрал бы и
почему). Механика ответа стандартная (outbox). Закрывает задачу менторства:
сыновья учатся почерку отца на примерах. В лимит 10/сутки advice входит.
