# PORTING — перенос лупа Kimi Code в zeroclaw (план)

Статус: v1, 2026-10-16. Источник: D:\PROG\kimi-code-src (MIT).
Цель: довести рантайм zeroclaw до паритета поведения лупа Kimi Code по механикам ниже.
Каждый пункт: что в источнике (file) → что в zeroclaw сейчас (file, из карты agent-23) → действие.

## Этап P0 — компакция с пересказом (в работе)

Ветка `feature/context-compaction` (субагент реализует по PRD/epics). Дельты источника,
подлежащие применению к ветке до мержа (AGENT_LOOP.md §11):

| Дельта | Суть | Применение |
|---|---|---|
| D1 | Context Recovery footer после компакции (путь к журналу + как читать) | добавить в компакцию: заметка в контекст со ссылкой на трейс/стор |
| D2 | triggerRatio 0.85, резерв 50k под ответ, окно ≤4 сообщ./20%, ≤3 попыток overflow | параметры в конфиг/стратегию |
| D3 | ВСЕ user-сообщения дословно (Infinity), не входят в компакцию | поправить FR3/выбор спана |
| D4 | Саммари — direct-task с handoff-инструкцией (язык, защита запроса, честность, forward-plan) | заменить/дополнить промпт саммари |
| D5 | Фоновые задачи переживают компакцию, переанонсируются | совместить с P1 или отдельным коммитом |

## Этап P1 — push-доставка (notify-канал)

Источник: `LoopNotify.notify()` (loop/loop.ts) — сообщения в работающий луп, bypassMaxSteps,
turnScoped, drop-семантика onConsume/onDrop; taskService переанонсирует задачи после splice.
Zeroclaw: pull через check_result ≤120с (delegate.rs), outbox крона есть.
Действие: очередь нотификаций на тёрн; завершение background-delegate → notify (bypass итераций);
drop при переполнении с событием в трейс.

## Этап P2 — журнал и инфраструктура контекста

- D8: двухъярусный тримминг (50k контекст / 10M spill-файл, outputPath-указатель,
  построчная подрезка 2k) — toolResultTruncationService.ts.
- Единый append-only журнал сессии вместо тройного состояния (кэш+sqlite+crumbs).
- Footer (D1) как постоянный элемент контекста, не только после компакции.

## Паритет достаточен (порт НЕ требуется)

- Дедуп вызовов (D9: сигнатура+счётчик ≈ LoopDetector/identical-output abort).
- Steering-инъекции (D7: у zeroclaw есть; доформовать очередь — часть P1).
- Approval/risk-профили (семантика своя, достаточна).
- Субагенты/делегирование, todo, бюджеты — есть с нюансами (карта agent-23).

## Полная карта (agent-25, 2026-10-16) — дополнения и уточнения

**Поправка к D3:** user-сообщения — голова (2k) + хвост (≤20k), середина — elision
(compactionHandoff.ts:172-299). Критический перенос: **origin-разметка сообщений**
(PromptOrigin: user|injection|compaction_summary|task|retry|skill_activation,
human/agent/origin.ts) — предусловие корректной компакции/undo/дедупа нотификаций.
В zeroclaw: добавить origin в ChatMessage ДО реализации P0.

**Оркестрация шага (P0-контекст):** двухуровневые state-machine (agent machine
human/agent/machine.ts:303 + turn machine turn.ts:365): gating → thinking → acting
(все вызовы параллельно, ждутся ВСЕ outcomes, turn.ts:748) → draining (notify, maxSteps).
Ретрай LLM с backoff и recovery-предложениями; сброс ретрай-счётчика на новый user-ввод.

**Recovery pointer (уточнение D1):** футер содержит точные ДИАПАЗОНЫ СТРОК wire-журнала
(fullCompactionService.ts:852-872), не просто путь.

**P1-уточнение:** дедуп доставки нотификаций персистится (task.notificationDelivery,
taskService.ts:97-117) и переживает рестарт; потерянные задачи дают «lost contact»
reminder. Детач — через событие tool.detached, вызов переезжает в context.background.

**P2-дополнения:** undo как ветвление журнала (wire/tree, новые записи вместо удаления);
blob-offload медиа (sha256, порог 4k, LRU 50MB); конфликт-планировщик параллельных
вызовов (toolScheduler.ts, сериализация по conflict-графу путей).

**Todo (worth porting):** durable-актор в wire (tools.update_store), todo-лист
пере-прикрепляется к саммари из живого источника при компакции (fullCompactionService.ts:844-850).

**Чек-лист «10 механик не-теряющего контекста»** — в отчёте agent-25 (top-10 с file:line);
используется как приёмочный список порта.

## P0-предусловие: origin-разметка сообщений (дизайн для zeroclaw)

Из карты: PromptOrigin (human/agent/origin.ts) — kind: user | injection | compaction_summary
| system_trigger | task | retry | skill_activation. Компакция, undo, дедуп нотификаций
и recovery-pointer опираются на origin, а не на эвристики по содержимому.

Маппинг на концепты zeroclaw (файлы — по карте agent-23):

| Origin (kimi) | Zeroclaw-эквивалент | Точка установки |
|---|---|---|
| user | сообщение пользователя из канала | orchestrator history append |
| injection | memory-recall преамбула, steering-инъекции, [turn-context] | turn/mod.rs:1479, steering :1625 |
| compaction_summary | сообщение-саммари P0 | turn/compaction.rs (новое) |
| task | нотификации фоновых delegate, cron-доставка | delegate notify (P1) |
| retry | повторная materialизация после malformed-protocol | turn/mod.rs:2546 |
| skill_activation | (нет прямого; оставить задел) | — |

Дизайн: поле `origin: Option<MessageOrigin>` в ChatMessage (сериализуемо, default None =
наследование поведения). Правила: (1) преамбулы/orchestrator-обёртки ставят origin при
сборке, не при парсинге; (2) volatile-преамбулы (memory recall, turn-context) уже срезаются
при persist — origin фиксирует это семантически; (3) P0-компакция выбирает спан только
среди origin=None|injection|task, user — head+tail правило (D3); (4) trace-эвенты получают
origin для наблюдаемости.

Порядок: land origin-поле отдельным коммитом до compaction (обратная совместимость —
Option), затем compaction использует; P1-дедуп нотификаций опирается на task-origin.

## P0-приёмка: как доказываем, что компакция работает

Синтетический длинный сценарий (evals-инфраструктура zeroclaw-eval или канальный прогон):

1. **Сессия с принудительным переполнением:** профиль с маленьким max_context_tokens
   (например 8k), сценарий из 15+ шагов с tool-вызовами и ≥3 пользовательскими
   сообщениями, включая ПЕРВОЕ (постановка задачи) — то, что компакция обязана защитить.
2. **Контрольные точки (assert'ы):**
   - после срабатывания компакции в контексте есть саммари с origin=compaction_summary;
   - первое пользовательское сообщение дословно на месте (head-правило D3);
   - footer-восстановление (D1) присутствует и ссылается на журнал;
   - трейс содержит TurnEvent компакции (mode=summary, размеры, provider);
   - тёрн завершился, агент продолжил задачу, не «проснулся» (финальный ответ ссылается
     на постановку задачи).
3. **Fallback-путь:** summary-provider недоступен → breadcrumb-trim, тёрн не упал,
   событие mode=breadcrumb в трейсе.
4. **Byte-parity:** enabled=false → дифф поведения отсутствует (существующие тесты
   зелёные без изменений, структурное сравнение событий тёрна).
5. **Метрика до/после:** на сценарии из п.1 замерить «пробуждений» (ответ не по теме
   постановки) до и после: было N≥1, стало 0.
