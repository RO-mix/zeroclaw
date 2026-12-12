//! Слой суждений с пакетной ратификацией (контур RAM, epic 9-4, Д0).
//!
//! Очередь `proposals` в brain.db с жизненным циклом
//! propose → review → accept/reject/withdraw → исход эпизодом.
//! Четыре генератора пишут сюда (trend из consolidation, correction из
//! явных фраз оператора и молчаливого канала file-events, contradiction из
//! разрешённых конфликтов, expensive_episode из дорогих эпизодов);
//! ратификация — только от principal из конфига, подпись текстом
//! «утверждаю [N]» / «отклоняю [N]: причина».
//!
//! Таблицы создаёт `SqliteMemory::init_schema` (единый источник DDL,
//! как memory_refs в 9-2 и self_change_receipts в 9-3); здесь — только
//! чтение/запись поверх существующего файла. Чистая логика над rusqlite:
//! вызывающий с путём к brain.db открывает файл напрямую (паттерн 9-2/9-3),
//! без изменения Memory-трейта апстрима.
//!
//! Гарантии:
//! - propose идемпотентен по `source_hash` (UNIQUE);
//! - apply_signed атомарен: записи DEPLOY (accepted/rejected эпизоды +
//!   смена статусов) и receipt с prev-цепочкой — в одной транзакции;
//!   частичный отказ оставляет остаток pending;
//! - подпись принимается только от principal (тройная привязка
//!   packet_id + mirror_hash + principal);
//! - отказ оператора — сохранённый эпизод (с комментарием), дороже
//!   принятия по следу аудита;
//! - proposals-строки не удаляются: старые без подписи «затухают с аудитом»
//!   (status='expired') и исключены из retention-очистки по построению.

use crate::receipts::{RECEIPT_BUSY_TIMEOUT, brain_db_path};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::Path;
use zeroclaw_api::memory_traits::RatificationProposal;

/// Имя таблицы очереди предложений.
pub const PROPOSALS_TABLE: &str = "proposals";
/// Имя таблицы ссылок предложений на память.
pub const PROPOSAL_REFS_TABLE: &str = "proposal_refs";
/// Имя append-only журнала ратификации.
pub const RATIFICATION_RECEIPTS_TABLE: &str = "ratification_receipts";
/// Имя узкого журнала фактов file_write (без diff — ADR-016).
pub const FILE_EVENTS_TABLE: &str = "file_events";

/// Busy-timeout прямых открытий brain.db из runtime (паттерн receipts.rs:
/// агентский ход, worker и CLI могут держать БД одновременно).
pub const PROPOSALS_BUSY_TIMEOUT: std::time::Duration = RECEIPT_BUSY_TIMEOUT;

/// Статус: ждёт ратификации.
pub const STATUS_PENDING: &str = "pending";
/// Статус: принято, исход задеплоен.
pub const STATUS_ACCEPTED: &str = "accepted";
/// Статус: отклонено оператором, эпизод сохранён.
pub const STATUS_REJECTED: &str = "rejected";
/// Статус: затухло без подписи (с аудитом, строка остаётся).
pub const STATUS_EXPIRED: &str = "expired";

/// Стабильный source-hash от частей (SHA-256 hex). Производители предложений
/// обязаны давать детерминированный ключ: повторная генерация того же факта
/// схлопывается в одну строку очереди.
#[must_use]
pub fn source_hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

/// Исход propose: создана новая строка или существовала (идемпотентность).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProposeOutcome {
    pub created: bool,
    pub proposal_id: i64,
}

/// Одна позиция пакета (порядок нумерации в подписи оператора — 1-based).
/// `agent` — алиас агента, чьё суждение/файл правятся (None — общий план).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketItem {
    pub proposal_id: i64,
    pub position: u32,
    pub kind: String,
    pub payload: String,
    pub priority: String,
    pub agent: Option<String>,
}

/// Пакет из pending-предложений, собранный для доставки оператору.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub packet_id: String,
    pub items: Vec<PacketItem>,
    /// Сколько кандидатов удержано throttle'ем при сборке.
    pub throttled: u32,
}

/// Одна запись append-only журнала ратификации. Одна подпись пишет по
/// receipt на каждого агента, чьи позиции разрешены (agent=None — общий
/// план); prev-цепочка идёт сквозь все подряд.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub id: i64,
    pub packet_id: String,
    pub mirror_hash: String,
    pub principal: String,
    pub prev_hash: String,
    pub created_at: String,
    pub agent: Option<String>,
}

/// Решение оператора по одной позиции пакета.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemDecision {
    Accept,
    Reject,
}

/// Исход apply_signed: что разрешено, что отклонено, что осталось ждать,
/// и receipt (только когда хотя бы одна позиция разрешена).
#[derive(Debug, Clone, Default)]
pub struct ApplyOutcome {
    pub accepted: Vec<i64>,
    pub rejected: Vec<i64>,
    /// По одному receipt на каждого агента, чьи позиции разрешены
    /// (плюс один на общие позиции с agent=None, если есть).
    pub receipts: Vec<Receipt>,
    /// epic 9-26: manifest-операции, применённые к safety_manifest.toml
    /// после commit (файл вне БД-транзакции).
    pub manifest_applied: u64,
    /// epic 9-26: manifest-операции, не применённые к файлу (ошибка файла
    /// или отсутствие data_dir). Receipts на месте — рассинхрон виден,
    /// чинится повторным propose.
    pub manifest_failed: u64,
}

/// Счётчики proposals по статусам (расширение `memory stats`, паттерн 9-3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProposalCounts {
    pub pending: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub expired: u64,
}

impl ProposalCounts {
    #[must_use]
    pub fn total(&self) -> u64 {
        self.pending + self.accepted + self.rejected + self.expired
    }
}

/// Факт file_write из узкого журнала (без содержимого — ADR-016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEvent {
    pub id: i64,
    pub path: String,
    pub agent: Option<String>,
    pub turn_id: Option<String>,
    pub created_at: String,
}

// ── Dream revision operations (epic 9-6) ─────────────────────────────

/// The ten dream revision actions with equal status in the queue
/// (OQ: «очередь только новых фактов обречена» — validate/prune/relink
/// идут с тем же весом, что и promote; reflect/observe — QA-формат 9-25).
pub const REVISION_ACTIONS: &[&str] = &[
    "promote",
    "demote",
    "link",
    "archive",
    "supersede",
    "merge",
    "validate",
    "refute",
    "reflect",
    "observe",
];

/// Одна revision-операция из строгого JSON-ответа сна. Ратифицируются
/// факты и доказательства, не формат (Anthropic-вывод): `rationale` —
/// обязательное обоснование, `refs` — durable-ссылки на эпизоды/строки,
/// по которым принимается решение.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RevisionOp {
    /// Одно из [`REVISION_ACTIONS`].
    pub action: String,
    /// Целевая строка памяти (key) для операций над существующим суждением.
    #[serde(default)]
    pub target: Option<String>,
    /// Новый текст (новая версия/факт) для promote/supersede/merge/refute,
    /// QA-текст с маркерами Q:/A: для reflect, текст наблюдения для observe.
    #[serde(default)]
    pub content: Option<String>,
    /// Обязательное обоснование операции.
    pub rationale: String,
    /// Durable-ссылки (keys) на доказательства.
    #[serde(default)]
    pub refs: Vec<String>,
    /// epic 9-25 (reflect): ожидание, зафиксированное В МОМЕНТ создания
    /// суждения. Проспективно по построению — apply не имеет пути дописать
    /// predicted задним числом (инвариант 1 концепции памяти).
    #[serde(default)]
    pub predicted: Option<String>,
}

/// Разобрать строгий JSON ответ сна в список операций (не прозу).
/// Принимает либо JSON-массив операций, либо объект с полем `operations`.
/// Каждая операция валидируется: action ∈ REVISION_ACTIONS, rationale
/// непуст, для операций над существующим суждением target обязателен;
/// 9-25: reflect не несёт target, predicted допустим только у reflect.
/// Результат усечён до `max_ops` — остаток входов остаётся в дельте.
pub fn parse_revision_ops(payload: &str, max_ops: usize) -> Result<Vec<RevisionOp>> {
    let trimmed = payload.trim();
    let value: serde_json::Value = serde_json::from_str(trimmed)
        .with_context(|| "dream output is not valid JSON (operations, not prose)")?;
    let list = match &value {
        serde_json::Value::Array(items) => items.clone(),
        serde_json::Value::Object(map) => map
            .get("operations")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .with_context(|| "dream output object lacks an `operations` array")?,
        _ => bail!("dream output must be a JSON array of operations"),
    };
    let mut ops = Vec::new();
    for item in list {
        let op: RevisionOp = serde_json::from_value(item)
            .with_context(|| "dream operation has invalid structure")?;
        if !REVISION_ACTIONS.contains(&op.action.as_str()) {
            bail!("unknown dream revision action: {}", op.action);
        }
        if op.rationale.trim().is_empty() {
            bail!("dream revision operation '{}' lacks a rationale", op.action);
        }
        // promote/reflect создают новую запись (target не нужен); все
        // операции над существующими суждениями — включая link и observe —
        // требуют target: иначе link маппил бы обоснование как source_key
        // и писал мусорные memory_refs.
        let needs_target = !matches!(op.action.as_str(), "promote" | "reflect");
        if needs_target && op.target.as_deref().is_none_or(str::is_empty) {
            bail!("dream revision operation '{}' lacks a target", op.action);
        }
        // epic 9-25: reflect создаёт новое QA-суждение — target у него
        // бессмыслен и почти наверняка галлюцинация контракта; отвергаем
        // fail-closed, а не молча игнорируем.
        if op.action == "reflect" && op.target.as_deref().is_some_and(|t| !t.is_empty()) {
            bail!("dream revision operation 'reflect' must not carry a target");
        }
        if matches!(
            op.action.as_str(),
            "promote" | "supersede" | "merge" | "refute" | "reflect" | "observe"
        ) && op.content.as_deref().is_none_or(str::is_empty)
        {
            bail!("dream revision operation '{}' lacks content", op.action);
        }
        // predicted — только у reflect и только проспективно (9-25):
        // остальным действиям он не принадлежит.
        if op.action != "reflect" && op.predicted.as_deref().is_some_and(|p| !p.is_empty()) {
            bail!(
                "dream revision operation '{}' must not carry predicted",
                op.action
            );
        }
        ops.push(op);
        if ops.len() >= max_ops {
            break;
        }
    }
    Ok(ops)
}

/// Предложение kind=revision из dream-операции (payload — строгий JSON,
/// схема proposals не меняется).
///
/// `source_hash` — семантический (epic 9-8, DR-1): части
/// `[dream-revision, action, target, content]`. `_run_tag` вызывающий
/// (dream.rs) передаёт по-прежнему, но в хэш не входит; `rationale`
/// исключён намеренно — переформулировка обоснования не должна порождать
/// дубль и не должна маскировать тот же факт. Механика propose прежняя:
/// UNIQUE + `ON CONFLICT DO NOTHING` — семантический дубль от
/// последующих прогонов сна молча скипается (pending/accepted/rejected
/// одинаково: отклонённое не воскресает само).
#[must_use]
pub fn revision_proposal(
    agent: Option<&str>,
    op: &RevisionOp,
    _run_tag: &str,
) -> RatificationProposal {
    let mut refs: Vec<String> = op.refs.clone();
    if let Some(target) = &op.target
        && !refs.contains(target)
    {
        refs.push(target.clone());
    }
    let payload = serde_json::to_string(op).unwrap_or_default();
    let target = op.target.as_deref().unwrap_or_default();
    let content = op.content.as_deref().unwrap_or_default();
    // epic 9-25: predicted — часть семантики reflect (два QA с одним Q/A,
    // но разными ожиданиями — разные суждения). Часть хэша — только когда
    // predicted есть: хэши операций 9-6 остаются байт-в-байт прежними и
    // существующая очередь pending не дублируется новыми прогонами.
    let hash = match op.predicted.as_deref().filter(|p| !p.is_empty()) {
        Some(predicted) => source_hash(&["dream-revision", &op.action, target, content, predicted]),
        None => source_hash(&["dream-revision", &op.action, target, content]),
    };
    let mut proposal = RatificationProposal::new(
        RatificationProposal::KIND_REVISION,
        payload,
        RatificationProposal::PRIORITY_NORMAL,
        hash,
    )
    .with_refs(refs);
    proposal.agent = agent.map(str::to_string);
    proposal
}

/// Очередь ревалидации: принятые ратификатором факты (исходные эпизоды
/// accepted, Core, не-суперседнутые) старше `older_than_days` возвращаются
/// на переоценку против свежих эпизодов. Per-agent scope через join на
/// agents; `agent = None` — общий план (системный сон отдельной визой).
pub fn revalidate_queue(
    conn: &Connection,
    older_than_days: u32,
    agent: Option<&str>,
    limit: usize,
) -> Result<Vec<String>> {
    let cutoff = chrono::Local::now() - chrono::Duration::days(i64::from(older_than_days));
    let cutoff = cutoff.to_rfc3339();
    let agent_clause = if agent.is_some() {
        "AND (SELECT alias FROM agents WHERE agents.id = memories.agent_id) = ?2"
    } else {
        ""
    };
    let sql = format!(
        "SELECT key FROM memories \
         WHERE category = 'core' AND superseded_by IS NULL \
           AND key LIKE 'ratification_accepted_%' AND updated_at <= ?1 \
           {agent_clause} \
         ORDER BY updated_at LIMIT ?3"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        rusqlite::params![cutoff, agent.unwrap_or(""), limit as i64],
        |row| row.get(0),
    )?;
    rows.collect::<Result<Vec<String>, _>>().map_err(Into::into)
}

/// Исполнить revision-операцию детерминированно, non-destructive: старые
/// версии суперседятся (supersede-цепочка memories, reuse 9-2 sentinel),
/// никаких DELETE. Выполняется внутри транзакции apply_signed — только
/// после подписи оператора (сон сам ничего не пишет в memories).
fn execute_revision_op(
    tx: &rusqlite::Transaction,
    op: &RevisionOp,
    now: &str,
    proposal_id: i64,
) -> Result<()> {
    // epic 9-25: kind QA-суждения — сериализацией самого типа (единый
    // источник истины; ручная JSON-строка была бы дубликатом serde-формата).
    // Infallible по построению (простой enum без custom-сериализаторов).
    let judgment_kind = serde_json::to_string(&zeroclaw_api::memory_traits::MemoryKind::Semantic(
        zeroclaw_api::memory_traits::SemanticSubtype::Judgment,
    ))
    .context("serialize Judgment kind")?;
    let insert_version = |tx: &rusqlite::Transaction,
                          key: &str,
                          content: &str,
                          kind: Option<&str>,
                          importance: Option<f64>|
     -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO memories (
                id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id,
                superseded_by
             )
             VALUES (?1, ?2, ?3, 'core', ?4, ?5, NULL, 'default', ?7,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     ?6, 0, NULL, NULL)",
            rusqlite::params![id, key, content, now, now, kind, importance.unwrap_or(0.5)],
        )?;
        Ok(id)
    };
    let link_refs = |tx: &rusqlite::Transaction, source_key: &str| -> Result<()> {
        for reference in &op.refs {
            tx.execute(
                "INSERT OR IGNORE INTO memory_refs (source_key, target_key, created_at) \
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![source_key, reference, now],
            )?;
        }
        Ok(())
    };
    let supersede_target = |tx: &rusqlite::Transaction, target: &str, new_id: &str| -> Result<()> {
        tx.execute(
            "UPDATE memories SET superseded_by = ?1 WHERE key = ?2 AND superseded_by IS NULL",
            rusqlite::params![new_id, target],
        )?;
        Ok(())
    };

    match op.action.as_str() {
        "promote" => {
            let key = format!("dream_promote_{proposal_id}");
            insert_version(
                tx,
                &key,
                op.content.as_deref().unwrap_or_default(),
                None,
                None,
            )?;
            link_refs(tx, &key)?;
        }
        "demote" => {
            // Обратимое понижение значимости; строка остаётся находимой.
            tx.execute(
                "UPDATE memories SET importance = MAX(importance - 0.2, 0.05), updated_at = ?1 \
                 WHERE key = ?2 AND superseded_by IS NULL",
                rusqlite::params![now, op.target],
            )?;
        }
        "link" => {
            let source = op.target.as_deref().unwrap_or(op.rationale.as_str());
            link_refs(tx, source)?;
        }
        "archive" => {
            // Архивирование = обратимое скрытие (sentinel 9-2), не DELETE.
            tx.execute(
                "UPDATE memories SET superseded_by = ?1, updated_at = ?2 \
                 WHERE key = ?3 AND superseded_by IS NULL",
                rusqlite::params![crate::ARCHIVED_SENTINEL, now, op.target],
            )?;
        }
        "supersede" | "refute" => {
            let key = format!("dream_{}_{proposal_id}", op.action);
            let body = match op.action.as_str() {
                "refute" => format!(
                    "REFUTED: {}\n{}",
                    op.rationale,
                    op.content.as_deref().unwrap_or_default()
                ),
                _ => op.content.clone().unwrap_or_default(),
            };
            let new_id = insert_version(tx, &key, &body, None, None)?;
            if let Some(target) = &op.target {
                supersede_target(tx, target, &new_id)?;
            }
            link_refs(tx, &key)?;
        }
        "merge" => {
            let key = format!("dream_merge_{proposal_id}");
            let new_id = insert_version(
                tx,
                &key,
                op.content.as_deref().unwrap_or_default(),
                None,
                None,
            )?;
            if let Some(target) = &op.target {
                supersede_target(tx, target, &new_id)?;
            }
            for reference in &op.refs {
                supersede_target(tx, reference, &new_id)?;
            }
        }
        "validate" => {
            // Продление статуса: факт подтверждён свежими эпизодами.
            tx.execute(
                "UPDATE memories SET updated_at = ?1 WHERE key = ?2 AND superseded_by IS NULL",
                rusqlite::params![now, op.target],
            )?;
            link_refs(tx, op.target.as_deref().unwrap_or_default())?;
        }
        // epic 9-25: QA-суждение (слой опыта). Контент — структурированный
        // текст Q:/A: (+ predicted из отдельного поля op — проспективно,
        // дописать задним числом некуда: apply не правит существующие строки).
        "reflect" => {
            let key = format!("dream_reflect_{proposal_id}");
            let mut body = op.content.clone().unwrap_or_default();
            if let Some(predicted) = op.predicted.as_deref().filter(|p| !p.trim().is_empty()) {
                body.push_str(&format!("\npredicted: {predicted}"));
            }
            insert_version(tx, &key, &body, Some(&judgment_kind), None)?;
            link_refs(tx, &key)?;
        }
        // epic 9-25: наблюдение по QA — новая версия с секцией observed,
        // замещающая целевую запись (WORM-цепочка). Цель обязана быть живой
        // QA-записью (kind=Judgment): наблюдение не реклассифицирует чужие
        // факты — не-Judgment цель и исчезнувшая цель — молчаливый skip,
        // консистентно supersede. Голова несёт базу Q:/A:/predicted и только
        // ПОСЛЕДНЕЕ наблюдение: история наблюдений живёт в цепочке
        // supersession (explain), квадратичного роста контента нет.
        "observe" => {
            let target = op.target.as_deref().unwrap_or_default();
            let target_row: Option<(String, Option<String>, f64)> = tx
                .query_row(
                    "SELECT content, kind, importance FROM memories \
                     WHERE key = ?1 AND superseded_by IS NULL",
                    rusqlite::params![target],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((target_content, target_kind, target_importance)) = target_row {
                if target_kind.as_deref() != Some(judgment_kind.as_str()) {
                    return Ok(());
                }
                let base = target_content
                    .split("\nobserved:")
                    .next()
                    .unwrap_or(&target_content);
                let key = format!("dream_observe_{proposal_id}");
                let body = format!(
                    "{base}\nobserved: {}",
                    op.content.as_deref().unwrap_or_default()
                );
                let new_id = insert_version(
                    tx,
                    &key,
                    &body,
                    Some(&judgment_kind),
                    Some(target_importance),
                )?;
                supersede_target(tx, target, &new_id)?;
                link_refs(tx, &key)?;
            }
        }
        other => bail!("unknown dream revision action: {other}"),
    }
    Ok(())
}

fn sha256_hex(data: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn genesis_hash() -> String {
    sha256_hex("zeroclaw-ratification-genesis")
}

/// Хеш-отпечаток записи receipt (звено prev-цепочки следующей записи).
#[must_use]
pub fn receipt_hash(receipt: &Receipt) -> String {
    sha256_hex(&format!(
        "{}|{}|{}|{}|{}",
        receipt.packet_id,
        receipt.mirror_hash,
        receipt.principal,
        receipt.prev_hash,
        receipt.created_at
    ))
}

/// Канонический mirror пакета: JSON-массив позиций в порядке id.
/// serde_json::Map — BTreeMap (preserve_order не включён), поэтому
/// сериализация детерминирована.
#[must_use]
pub fn mirror_hash(items: &[PacketItem]) -> String {
    let value: Vec<serde_json::Value> = items
        .iter()
        .map(|item| {
            serde_json::json!({
                "id": item.proposal_id,
                "kind": item.kind,
                "priority": item.priority,
                "payload": item.payload,
            })
        })
        .collect();
    sha256_hex(&serde_json::to_string(&value).unwrap_or_default())
}

/// Открыть соединение поверх brain.db с busy_timeout (паттерн receipts.rs).
fn open_connection(db_path: &Path) -> Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.busy_timeout(RECEIPT_BUSY_TIMEOUT)?;
    Ok(conn)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |row| row.get(0),
    )?;
    Ok(n > 0)
}

/// Предложить item в очередь. Идемпотентно по `source_hash`: существующая
/// строка (в любом статусе) не дублируется.
pub fn propose(conn: &Connection, proposal: &RatificationProposal) -> Result<ProposeOutcome> {
    let now = chrono::Local::now().to_rfc3339();
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "INSERT INTO proposals (agent, kind, payload, status, priority, source_hash, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(source_hash) DO NOTHING",
        params![
            proposal.agent,
            proposal.kind,
            proposal.payload,
            STATUS_PENDING,
            proposal.priority,
            proposal.source_hash,
            now,
        ],
    )?;
    let proposal_id: i64 = tx.query_row(
        "SELECT id FROM proposals WHERE source_hash = ?1",
        params![proposal.source_hash],
        |row| row.get(0),
    )?;
    if changed > 0 {
        for (idx, reference) in proposal.source_refs.iter().enumerate() {
            tx.execute(
                "INSERT INTO proposal_refs (proposal_id, position, ref_key, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![proposal_id, idx as i64, reference, now],
            )?;
        }
    }
    tx.commit()?;
    Ok(ProposeOutcome {
        created: changed > 0,
        proposal_id,
    })
}

/// `propose` по пути к БД; файла нет — no-op Ok(false) (паттерн receipts.rs:
/// receipt не может существовать без БД, в которой правили).
pub fn propose_at(db_path: &Path, proposal: &RatificationProposal) -> Result<ProposeOutcome> {
    if !db_path.exists() {
        return Ok(ProposeOutcome {
            created: false,
            proposal_id: 0,
        });
    }
    let conn = open_connection(db_path)?;
    propose(&conn, proposal)
}

/// Авто-принятое предложение (teacher-correction, контур RAM 12.12): та же
/// строка proposals, что у очередных, но сразу `accepted` + resolved_at и
/// без packet_id — пакет и подпись не участвуют, учительская реплика сама
/// есть authority. Идемпотентно по source_hash: повтор `false`, первичная
/// запись `true` (caller по этому решает, аппендить ли строку в файл).
pub fn record_auto_accepted(
    conn: &Connection,
    agent: Option<&str>,
    kind: &str,
    payload: &str,
    source_hash: &str,
) -> Result<bool> {
    let now = chrono::Local::now().to_rfc3339();
    let changed = conn.execute(
        "INSERT INTO proposals (agent, kind, payload, status, priority, source_hash, created_at, resolved_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
         ON CONFLICT(source_hash) DO NOTHING",
        params![
            agent,
            kind,
            payload,
            STATUS_ACCEPTED,
            zeroclaw_api::memory_traits::RatificationProposal::PRIORITY_HIGHEST,
            source_hash,
            now,
        ],
    )?;
    Ok(changed > 0)
}

/// Счётчики по статусам. Таблицы нет (БД старше миграции) — нули, не ошибка.
pub fn counts(conn: &Connection) -> Result<ProposalCounts> {
    let mut stats = ProposalCounts::default();
    if !table_exists(conn, PROPOSALS_TABLE)? {
        return Ok(stats);
    }
    let mut stmt = conn.prepare("SELECT status, COUNT(*) FROM proposals GROUP BY status")?;
    let mapped = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in mapped {
        let (status, n) = row?;
        let n = u64::try_from(n).unwrap_or(0);
        match status.as_str() {
            STATUS_PENDING => stats.pending = n,
            STATUS_ACCEPTED => stats.accepted = n,
            STATUS_REJECTED => stats.rejected = n,
            STATUS_EXPIRED => stats.expired = n,
            _ => {}
        }
    }
    Ok(stats)
}

/// Счётчики по пути к БД; файла нет — нули.
pub fn counts_at(db_path: &Path) -> Result<ProposalCounts> {
    if !db_path.exists() {
        return Ok(ProposalCounts::default());
    }
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(RECEIPT_BUSY_TIMEOUT)?;
    counts(&conn)
}

/// Pending-предложения старше `older_than_days` (календарный триггер;
/// коррекции оператора бессрочны и сюда не попадают).
pub fn aged_pending(conn: &Connection, older_than_days: u32) -> Result<Vec<i64>> {
    let cutoff = chrono::Local::now() - chrono::Duration::days(i64::from(older_than_days));
    let cutoff = cutoff.to_rfc3339();
    let mut stmt = conn.prepare(
        "SELECT id FROM proposals \
         WHERE status = ?1 AND kind != ?2 AND created_at <= ?3 \
         ORDER BY id",
    )?;
    let rows = stmt.query_map(
        params![
            STATUS_PENDING,
            RatificationProposal::KIND_CORRECTION,
            cutoff
        ],
        |row| row.get(0),
    )?;
    rows.collect::<Result<Vec<i64>, _>>().map_err(Into::into)
}

/// Коррекции оператора без пакета (событийный триггер — немедленная сборка).
pub fn unpacked_corrections(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM proposals \
         WHERE status = ?1 AND kind = ?2 AND packet_id IS NULL \
         ORDER BY id",
    )?;
    let rows = stmt.query_map(
        params![STATUS_PENDING, RatificationProposal::KIND_CORRECTION],
        |row| row.get(0),
    )?;
    rows.collect::<Result<Vec<i64>, _>>().map_err(Into::into)
}

fn load_items(conn: &Connection, ids: &[i64]) -> Result<Vec<PacketItem>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::with_capacity(ids.len());
    for id in ids.iter() {
        let item = conn
            .query_row(
                "SELECT id, kind, payload, priority, agent FROM proposals \
                 WHERE id = ?1 AND status = ?2",
                params![id, STATUS_PENDING],
                |row| {
                    Ok(PacketItem {
                        proposal_id: row.get(0)?,
                        position: 0,
                        kind: row.get(1)?,
                        payload: row.get(2)?,
                        priority: row.get(3)?,
                        agent: row.get(4)?,
                    })
                },
            )
            .with_context(|| format!("loading pending proposal {id}"))?;
        items.push(item);
    }
    for (idx, item) in items.iter_mut().enumerate() {
        item.position = (idx + 1) as u32;
    }
    Ok(items)
}

/// Throttle: коррекции оператора бессрочны и бюджету не подлежат; revision-
/// операции сна (epic 9-6) идут с равным статусом (validate/prune/relink —
/// не дно очереди); остальные классы удерживаются в порядке ценности
/// (expensive_episode, contradiction, trend) в пределах недельного бюджета —
/// trend вырезается первым.
/// Возвращает (admitted, throttled_count).
fn apply_throttle(
    items: Vec<PacketItem>,
    weekly_budget: u32,
    manifest_enabled: bool,
) -> (Vec<PacketItem>, u32) {
    let mut admitted: Vec<PacketItem> = items
        .iter()
        .filter(|item| item.kind == RatificationProposal::KIND_CORRECTION)
        .cloned()
        .collect();
    let mut remaining = (weekly_budget as usize).saturating_sub(admitted.len());
    // epic 9-26: manifest — за флагом (вход в пакет; подписанное применяется
    // всегда). Первым в бюджетном списке: правки always-on политики важнее
    // рядовых revision.
    let budgeted: &[&str] = if manifest_enabled {
        &[
            RatificationProposal::KIND_MANIFEST,
            RatificationProposal::KIND_REVISION,
            RatificationProposal::KIND_EXPENSIVE_EPISODE,
            RatificationProposal::KIND_CONTRADICTION,
            RatificationProposal::KIND_TREND,
        ]
    } else {
        &[
            RatificationProposal::KIND_REVISION,
            RatificationProposal::KIND_EXPENSIVE_EPISODE,
            RatificationProposal::KIND_CONTRADICTION,
            RatificationProposal::KIND_TREND,
        ]
    };
    for keep in budgeted {
        for item in items.iter().filter(|item| item.kind == *keep) {
            if remaining == 0 {
                break;
            }
            admitted.push(item.clone());
            remaining -= 1;
        }
    }
    admitted.sort_by_key(|item| item.proposal_id);
    for (idx, item) in admitted.iter_mut().enumerate() {
        item.position = (idx + 1) as u32;
    }
    let throttled = items.len() - admitted.len();
    (admitted, throttled as u32)
}

/// Собрать пакет из id кандидатов: throttle по бюджету, привязка packet_id.
/// Возвращает None, если после throttle не осталось позиций.
pub fn assemble_packet(
    conn: &Connection,
    packet_id: &str,
    candidate_ids: &[i64],
    weekly_budget: u32,
    manifest_enabled: bool,
) -> Result<Option<Packet>> {
    let items = load_items(conn, candidate_ids)?;
    if items.is_empty() {
        return Ok(None);
    }
    let (items, throttled) = apply_throttle(items, weekly_budget, manifest_enabled);
    if items.is_empty() {
        return Ok(None);
    }
    let tx = conn.unchecked_transaction()?;
    for item in &items {
        tx.execute(
            "UPDATE proposals SET packet_id = ?1 WHERE id = ?2 AND status = ?3",
            params![packet_id, item.proposal_id, STATUS_PENDING],
        )?;
    }
    tx.commit()?;
    Ok(Some(Packet {
        packet_id: packet_id.to_string(),
        items,
        throttled,
    }))
}

/// Активный пакет: последний доставленный пакет с pending-позициями
/// (подпись принимается только на то, что оператор видел).
pub fn active_packet(conn: &Connection) -> Result<Option<Packet>> {
    let mut stmt = conn.prepare(
        "SELECT packet_id FROM proposals \
         WHERE status = ?1 AND packet_id IS NOT NULL AND delivered_at IS NOT NULL \
         GROUP BY packet_id \
         ORDER BY MAX(delivered_at) DESC, MAX(id) DESC \
         LIMIT 1",
    )?;
    let packet_id: Option<String> = stmt
        .query_row(params![STATUS_PENDING], |row| row.get(0))
        .optional()?;
    let Some(packet_id) = packet_id else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT id FROM proposals \
         WHERE status = ?1 AND packet_id = ?2 \
         ORDER BY id",
    )?;
    let ids: Vec<i64> = stmt
        .query_map(params![STATUS_PENDING, packet_id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let items = load_items(conn, &ids)?;
    Ok(Some(Packet {
        packet_id,
        items,
        throttled: 0,
    }))
}

/// Пакеты, назначенные но не доставленные (retry по расписанию).
pub fn undelivered_packets(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT packet_id FROM proposals \
         WHERE status = ?1 AND packet_id IS NOT NULL AND delivered_at IS NULL \
         ORDER BY packet_id",
    )?;
    let rows = stmt.query_map(params![STATUS_PENDING], |row| row.get(0))?;
    rows.collect::<Result<Vec<String>, _>>().map_err(Into::into)
}

/// Открытые пакеты для команды «список» (req-20261203-001): (packet_id,
/// pending-позиций), новейшие первыми — тот же порядок активности, что у
/// active_packet, чтобы «утверждаю все» и «список» называли один пакет первым.
pub fn open_packet_summaries(conn: &Connection) -> Result<Vec<(String, u32)>> {
    let mut stmt = conn.prepare(
        "SELECT packet_id, COUNT(*) FROM proposals \
         WHERE status = ?1 AND packet_id IS NOT NULL AND delivered_at IS NOT NULL \
         GROUP BY packet_id \
         ORDER BY MAX(delivered_at) DESC, MAX(id) DESC \
         LIMIT 10",
    )?;
    let rows = stmt.query_map(params![STATUS_PENDING], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Загрузить пакет по id (для доставки/retry).
pub fn packet_by_id(conn: &Connection, packet_id: &str) -> Result<Option<Packet>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM proposals \
         WHERE status = ?1 AND packet_id = ?2 \
         ORDER BY id",
    )?;
    let ids: Vec<i64> = stmt
        .query_map(params![STATUS_PENDING, packet_id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Ok(None);
    }
    let items = load_items(conn, &ids)?;
    Ok(Some(Packet {
        packet_id: packet_id.to_string(),
        items,
        throttled: 0,
    }))
}

/// Отметить пакет доставленным (время — канонический порядок активности).
pub fn mark_delivered(conn: &Connection, packet_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE proposals SET delivered_at = ?1 \
         WHERE packet_id = ?2 AND status = ?3 AND delivered_at IS NULL",
        params![chrono::Local::now().to_rfc3339(), packet_id, STATUS_PENDING],
    )?;
    Ok(())
}

fn last_receipt(conn: &Connection) -> Result<Option<Receipt>> {
    let receipt = conn
        .query_row(
            "SELECT id, packet_id, mirror_hash, principal, prev_hash, created_at, agent \
             FROM ratification_receipts ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok(Receipt {
                    id: row.get(0)?,
                    packet_id: row.get(1)?,
                    mirror_hash: row.get(2)?,
                    principal: row.get(3)?,
                    prev_hash: row.get(4)?,
                    created_at: row.get(5)?,
                    agent: row.get(6)?,
                })
            },
        )
        .optional()?;
    Ok(receipt)
}

/// Развернуть решение оператора по пакету.
///
/// `decisions` адресует позиции пакета (1-based, как в подписи); пустой
/// список = все позиции. Транзакция: accepted → запись в memories (Core),
/// rejected → сохранённый эпизод (Daily, archived-sentinel) с комментарием,
/// смена статусов и receipt с prev-цепочкой. Остаток остаётся pending.
/// Отказ не-principal — до любой записи, receipt не пишется.
pub fn apply_signed(
    conn: &Connection,
    ratification: &zeroclaw_config::schema::MemoryRatificationConfig,
    packet: &Packet,
    signer: &str,
    decisions: &[(u32, ItemDecision)],
    reject_reason: Option<&str>,
    manifest_dir: Option<&std::path::Path>,
    debug_decisions: bool,
) -> Result<ApplyOutcome> {
    if signer != ratification.principal || ratification.principal.is_empty() {
        bail!("ratification refused: signer is not the configured principal");
    }
    // Тройная привязка: mirror вычисляется заново над текущим pending-составом.
    if mirror_hash(&packet.items) != mirror_hash_of(conn, &packet.packet_id)? {
        bail!("ratification refused: packet mirror changed since delivery");
    }

    let selected: Vec<&PacketItem> = if decisions.is_empty() {
        packet.items.iter().collect()
    } else {
        // Неоднозначная подпись не применяется частично: если оператор назвал
        // позицию, которой нет в пакете, — отказ с объяснением, receipt не
        // пишется. Молчаливое отбрасывание (живой дефект 01.12: «A 1 2» по
        // однопозиционному пакету одобрило один пункт и не сказало о втором)
        // ломает доверие к ответу подписанта.
        let unknown: Vec<u32> = decisions
            .iter()
            .map(|(pos, _)| *pos)
            .filter(|pos| !packet.items.iter().any(|item| item.position == *pos))
            .collect();
        if !unknown.is_empty() {
            // Сколько ещё пакетов ждут подписи — номера позиций пер-пакетные
            // (всегда с 1 по контигентно), поэтому «A 1 2» через два пакета
            // по одному пункту до фикса молча одобряло один (живой кейс
            // 01.12). Подсказка про другие пакеты снимает путаницу сразу.
            let other_packets: i64 = conn
                .query_row(
                    "SELECT COUNT(DISTINCT packet_id) FROM proposals \
                     WHERE status = 'pending' AND packet_id IS NOT NULL \
                       AND delivered_at IS NOT NULL AND packet_id <> ?1",
                    params![packet.packet_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            bail!(
                "ratification refused: position(s) {} not in active packet (it has {} item(s)); \
                     {} other packet(s) still await signature (each numbers its positions from 1) — \
                     sign the active packet, then the next",
                unknown
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                packet.items.len(),
                other_packets
            );
        }
        packet
            .items
            .iter()
            .filter(|item| decisions.iter().any(|(pos, _)| *pos == item.position))
            .collect()
    };
    if selected.is_empty() {
        bail!("ratification refused: no matching pending items in the packet");
    }
    let decision_of = |position: u32| -> ItemDecision {
        decisions
            .iter()
            .find(|(pos, _)| *pos == position)
            .map_or(ItemDecision::Accept, |(_, d)| *d)
    };

    // Revision-позиции (epic 9-6): payload — строгий JSON операции. Разбор
    // до транзакции: мусорный payload отказывает применение целиком
    // (receipt не пишется, DEPLOY не выполняется).
    let mut revision_ops: std::collections::HashMap<i64, RevisionOp> =
        std::collections::HashMap::new();
    for item in &selected {
        if item.kind == RatificationProposal::KIND_REVISION
            && decision_of(item.position) == ItemDecision::Accept
        {
            let op = parse_revision_ops(&item.payload, 1)
                .with_context(|| {
                    format!("revision proposal {} has invalid payload", item.proposal_id)
                })?
                .into_iter()
                .next()
                .with_context(|| {
                    format!("revision proposal {} has empty payload", item.proposal_id)
                })?;
            revision_ops.insert(item.proposal_id, op);
        }
    }

    // epic 9-26: manifest-позиции — тот же контракт, что revision: разбор
    // строгого JSON до транзакции, мусорный payload отказывает применение
    // целиком. Сами операции применяются к файлу ПОСЛЕ commit (файл вне
    // БД-транзакции).
    let mut manifest_ops: Vec<crate::safety_manifest::ManifestOp> = Vec::new();
    for item in &selected {
        if item.kind == RatificationProposal::KIND_MANIFEST
            && decision_of(item.position) == ItemDecision::Accept
        {
            let op =
                crate::safety_manifest::parse_manifest_op(&item.payload).with_context(|| {
                    format!("manifest proposal {} has invalid payload", item.proposal_id)
                })?;
            manifest_ops.push(op);
        }
    }
    // Dry-run валидация (живость ключей, caps) — ДО commit: отказ после
    // receipts был бы рассинхроном «принято, но не применено».
    if !manifest_ops.is_empty()
        && let Some(data_dir) = manifest_dir
    {
        crate::safety_manifest::validate_ops(conn, data_dir, &manifest_ops).with_context(
            || "manifest ops failed pre-commit validation (live-key/caps); nothing applied",
        )?;
    }

    let now = chrono::Local::now().to_rfc3339();
    let tx = conn.unchecked_transaction()?;
    let mut outcome = ApplyOutcome::default();
    for item in &selected {
        let status = match decision_of(item.position) {
            ItemDecision::Accept => STATUS_ACCEPTED,
            ItemDecision::Reject => STATUS_REJECTED,
        };
        let episode_key = format!("ratification_{status}_{}", item.proposal_id);
        let mut episode_content = match decision_of(item.position) {
            ItemDecision::Accept => {
                if let Some(op) = revision_ops.get(&item.proposal_id) {
                    // Исход — эпизод с action/обоснованием/source-refs;
                    // сама операция исполняется ниже (non-destructive).
                    format!(
                        "[ratified revision] {}: {} refs=[{}]",
                        op.action,
                        op.rationale,
                        op.refs.join(", ")
                    )
                } else {
                    format!("[ratified {}] {}", item.kind, item.payload)
                }
            }
            ItemDecision::Reject => {
                format!(
                    "[rejected {}] {} — reason: {}",
                    item.kind,
                    item.payload,
                    reject_reason.unwrap_or("no reason given")
                )
            }
        };
        // Провенанс исхода — прямо в эпизод: универсальный канал
        // объяснения для ЛЮБОГО агента (не только операторского бота):
        // packet_id связывает эпизод со строкой receipt в brain.db, подписант
        // и агент отвечают на «кем» и «кого касалось» без доступа к БД —
        // обычный recall находит это целиком (виза 01.12, архитектурная
        // универсальность механизма перепросмотра).
        {
            let item_agent = item.agent.as_deref().unwrap_or("-");
            episode_content = format!(
                "[packet {} | signed {} | agent {}] {}",
                packet.packet_id, signer, item_agent, episode_content
            );
        };
        // Исход — эпизодом: accepted → Core (исход задеплоирован), rejected →
        // архивный эпизод (затухает с аудитом, direct get находит).
        // Скоупинг — по агенту позиции (RAM 12.12): раньше всё падало под
        // 'default', и scoped-агенты не видели своих ратифицированных уроков
        // в recall (agent-scope фильтр). Позиция без агента — прежний default.
        let (category, superseded_by): (&str, Option<&str>) = match decision_of(item.position) {
            ItemDecision::Accept => ("core", None),
            ItemDecision::Reject => ("daily", Some(crate::ARCHIVED_SENTINEL)),
        };
        tx.execute(
            "INSERT INTO memories (
                id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id,
                superseded_by
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 'default', 0.5,
                     COALESCE(
                         (SELECT id FROM agents WHERE alias = ?7 LIMIT 1),
                         (SELECT id FROM agents WHERE alias = 'default' LIMIT 1)
                     ),
                     NULL, 0, NULL, ?8)",
            params![
                uuid::Uuid::new_v4().to_string(),
                episode_key,
                episode_content,
                category,
                now,
                now,
                item.agent,
                superseded_by,
            ],
        )?;
        tx.execute(
            "UPDATE proposals SET status = ?1, resolved_at = ?2 WHERE id = ?3",
            params![status, now, item.proposal_id],
        )?;
        if let Some(op) = revision_ops.get(&item.proposal_id) {
            execute_revision_op(&tx, op, &now, item.proposal_id)
                .with_context(|| format!("executing revision proposal {}", item.proposal_id))?;
        }
        match decision_of(item.position) {
            ItemDecision::Accept => outcome.accepted.push(item.proposal_id),
            ItemDecision::Reject => outcome.rejected.push(item.proposal_id),
        }
    }

    // Receipts — только после успеха ВСЕХ записей DEPLOY (та же транзакция).
    // По одному на агента: подпись отвечает на оба вопроса — кем подписано
    // и КОГО касалось (живое требование 01.12: агентов много). Порядок групп
    // детерминирован: именованные агенты по алфавиту, общий план (NULL) — последним.
    let ids: Vec<i64> = selected.iter().map(|item| item.proposal_id).collect();
    let agents_of_selected = agents_of_items(&tx, &ids)?;
    let mirror = mirror_hash(&packet.items);
    let mut prev_hash = last_receipt(&tx)?
        .map(|receipt| receipt_hash(&receipt))
        .unwrap_or_else(genesis_hash);
    for agent in agents_of_selected {
        let receipt = Receipt {
            id: 0,
            packet_id: packet.packet_id.clone(),
            mirror_hash: mirror.clone(),
            principal: signer.to_string(),
            prev_hash: prev_hash.clone(),
            created_at: now.clone(),
            agent,
        };
        tx.execute(
            "INSERT INTO ratification_receipts \
                 (packet_id, mirror_hash, principal, prev_hash, created_at, agent) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                receipt.packet_id,
                receipt.mirror_hash,
                receipt.principal,
                receipt.prev_hash,
                receipt.created_at,
                receipt.agent,
            ],
        )?;
        let receipt_id = tx.last_insert_rowid();
        prev_hash = receipt_hash(&Receipt {
            id: receipt_id,
            ..receipt.clone()
        });
        outcome.receipts.push(Receipt {
            id: receipt_id,
            ..receipt
        });
    }
    tx.commit()?;

    // epic 9-26: подписанные manifest-операции применяются к файлу ПОСЛЕ
    // commit — sqlite-транзакция не покрывает файл. Файловая ошибка не
    // откатывает БД: receipts на месте, рассинхрон виден в счётчике и WARN,
    // чинится повторным propose (ложного молчания нет).
    if !manifest_ops.is_empty() {
        match manifest_dir {
            Some(data_dir) => {
                match crate::safety_manifest::apply_ops(conn, data_dir, &manifest_ops) {
                    Ok(report) => {
                        // applied — только реальные изменения файла;
                        // идемпотентные повторы сюда не входят.
                        outcome.manifest_applied = report.added + report.removed + report.updated;
                    }
                    Err(e) => {
                        outcome.manifest_failed = manifest_ops.len() as u64;
                        ::zeroclaw_log::record!(
                            WARN,
                            ::zeroclaw_log::Event::new(
                                module_path!(),
                                ::zeroclaw_log::Action::Note
                            )
                            .with_outcome(::zeroclaw_log::EventOutcome::Failure)
                            .with_attrs(::serde_json::json!({
                                "error": e.to_string(),
                                "ops": manifest_ops.len(),
                            })),
                            "manifest apply failed after commit: receipts recorded, file unchanged"
                        );
                    }
                }
            }
            None => {
                outcome.manifest_failed = manifest_ops.len() as u64;
                ::zeroclaw_log::record!(
                    WARN,
                    ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                        .with_outcome(::zeroclaw_log::EventOutcome::Failure)
                        .with_attrs(::serde_json::json!({
                            "ops": manifest_ops.len(),
                        })),
                    "manifest apply skipped: no data_dir provided to apply_signed"
                );
            }
        }
    }

    // Наблюдаемость решений (9-17): вердикты — строго ПОСЛЕ commit, событие
    // не влияет на исход (best-effort по построению record!).
    if debug_decisions {
        for item in &selected {
            let decision = match decision_of(item.position) {
                ItemDecision::Accept => "accepted",
                ItemDecision::Reject => "rejected",
            };
            ::zeroclaw_log::record!(
                INFO,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_attrs(::serde_json::json!({
                        "error_key": "memory.proposal_verdict",
                        "subsystem": "proposals",
                        "decision": decision,
                        "source": "ratification",
                        "keys_count": 1,
                        "has_reason": decision == "rejected" && reject_reason.is_some(),
                    })),
                "memory proposal verdict"
            );
        }
    }
    Ok(outcome)
}

/// Различные агенты среди выбранных позиций: именованные по алфавиту,
/// NULL (общий план) — последним. Детерминированный порядок нужен, чтобы
/// prev-цепочка receipts была воспроизводима.
fn agents_of_items(tx: &rusqlite::Transaction<'_>, ids: &[i64]) -> Result<Vec<Option<String>>> {
    let mut named: Vec<String> = Vec::new();
    let mut shared = false;
    for id in ids {
        let agent: Option<String> = tx.query_row(
            "SELECT agent FROM proposals WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        match agent {
            Some(alias) => {
                if !named.contains(&alias) {
                    named.push(alias);
                }
            }
            None => shared = true,
        }
    }
    named.sort();
    let mut out: Vec<Option<String>> = named.into_iter().map(Some).collect();
    if shared {
        out.push(None);
    }
    Ok(out)
}

/// Mirror текущего pending-состава пакета (для сверки при подписи).
fn mirror_hash_of(conn: &Connection, packet_id: &str) -> Result<String> {
    let packet = packet_by_id(conn, packet_id)?;
    Ok(packet.map_or_else(|| genesis_hash(), |p| mirror_hash(&p.items)))
}

/// Весь журнал receipts (новые сверху нет — по id, для verify_chain/статиста).
pub fn receipts(conn: &Connection) -> Result<Vec<Receipt>> {
    if !table_exists(conn, RATIFICATION_RECEIPTS_TABLE)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, packet_id, mirror_hash, principal, prev_hash, created_at, agent \
         FROM ratification_receipts ORDER BY id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Receipt {
            id: row.get(0)?,
            packet_id: row.get(1)?,
            mirror_hash: row.get(2)?,
            principal: row.get(3)?,
            prev_hash: row.get(4)?,
            created_at: row.get(5)?,
            agent: row.get(6)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Проверить prev-цепочку журнала: genesis → receipt_hash звено за звеном.
#[must_use]
pub fn verify_chain(receipts: &[Receipt]) -> bool {
    let mut expected = genesis_hash();
    for receipt in receipts {
        if receipt.prev_hash != expected {
            return false;
        }
        expected = receipt_hash(receipt);
    }
    true
}

/// Затухание-с-аудитом: pending-не-коррекции старше `days` → expired.
/// Строки не удаляются — retention-очистка proposals не предусмотрена,
/// исключение до resolved выполнено по построению. Коррекции бессрочны.
pub fn expire_stale(conn: &Connection, days: u32, debug_decisions: bool) -> Result<u64> {
    let cutoff = chrono::Local::now() - chrono::Duration::days(i64::from(days));
    let changed = conn.execute(
        "UPDATE proposals SET status = ?1, resolved_at = ?2 \
         WHERE status = ?3 AND kind != ?4 AND created_at <= ?5",
        params![
            STATUS_EXPIRED,
            chrono::Local::now().to_rfc3339(),
            STATUS_PENDING,
            RatificationProposal::KIND_CORRECTION,
            cutoff.to_rfc3339(),
        ],
    )?;
    let changed = u64::try_from(changed).unwrap_or(0);
    // Наблюдаемость решений (9-17): строго после персистента вердикта.
    if debug_decisions && changed > 0 {
        ::zeroclaw_log::record!(
            INFO,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note).with_attrs(
                ::serde_json::json!({
                    "error_key": "memory.proposal_verdict",
                    "subsystem": "proposals",
                    "decision": "expired",
                    "source": "expiry",
                    "keys_count": changed,
                    "has_reason": false,
                })
            ),
            "memory proposal verdict"
        );
    }
    Ok(changed)
}

/// Записать факт file_write в узкий журнал (путь, метка, turn-id — не diff).
pub fn record_file_event(
    conn: &Connection,
    path: &str,
    agent: Option<&str>,
    turn_id: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO file_events (path, agent, turn_id, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![path, agent, turn_id, chrono::Local::now().to_rfc3339()],
    )?;
    Ok(())
}

/// Записать факт file_write по пути к БД; файла нет — no-op.
pub fn record_file_event_at(
    db_path: &Path,
    path: &str,
    agent: Option<&str>,
    turn_id: Option<&str>,
) -> Result<()> {
    if !db_path.exists() {
        return Ok(());
    }
    let conn = open_connection(db_path)?;
    record_file_event(&conn, path, agent, turn_id)
}

/// Последние факты file_events (детектор молчаливого канала коррекций).
pub fn recent_file_events(conn: &Connection, limit: usize) -> Result<Vec<FileEvent>> {
    if !table_exists(conn, FILE_EVENTS_TABLE)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, path, agent, turn_id, created_at FROM file_events \
         ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit as i64], |row| {
        Ok(FileEvent {
            id: row.get(0)?,
            path: row.get(1)?,
            agent: row.get(2)?,
            turn_id: row.get(3)?,
            created_at: row.get(4)?,
        })
    })?;
    let mut events: Vec<FileEvent> = rows.collect::<Result<Vec<_>, _>>()?;
    events.reverse();
    Ok(events)
}

/// Помощник для вызывающих с data_dir: путь к brain.db (единый источник —
/// receipts::brain_db_path).
#[must_use]
pub fn proposals_db_path(data_dir: &Path) -> std::path::PathBuf {
    brain_db_path(data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroclaw_config::schema::MemoryRatificationConfig;

    fn test_ratification() -> MemoryRatificationConfig {
        MemoryRatificationConfig {
            enabled: true,
            principal: "operator-1".into(),
            ..MemoryRatificationConfig::default()
        }
    }

    /// Tempdir + свежая БД со всеми миграциями (DDL создаёт SqliteMemory).
    fn mem_db() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
        let tmp = tempfile::tempdir().unwrap();
        let db = proposals_db_path(tmp.path());
        let mem = crate::sqlite::SqliteMemory::new("test", tmp.path()).unwrap();
        drop(mem);
        let conn = open_connection(&db).unwrap();
        (tmp, db, conn)
    }

    fn proposal(kind: &str, payload: &str, hash: &str) -> RatificationProposal {
        RatificationProposal::new(kind, payload, RatificationProposal::PRIORITY_NORMAL, hash)
    }

    #[test]
    fn apply_signed_refuses_unknown_positions_without_touching_state() {
        // Живой дефект 01.12: «A 1 2» по однопозиционному пакету молча
        // одобряло позицию 1 и отбрасывало 2. Теперь — отказ целиком,
        // receipt не пишется, позиция остаётся pending.
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let a = propose(&conn, &proposal("correction", "corr A", "ua")).unwrap();
        let packet = assemble_packet(&conn, "pkt-unk", &[a.proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-unk").unwrap();

        let err = apply_signed(
            &conn,
            &rat,
            &packet,
            "operator-1",
            &[(1, ItemDecision::Accept), (2, ItemDecision::Accept)],
            None,
            None,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("position(s) 2 not in active packet"),
            "refusal names the unknown position: {err}"
        );
        assert!(
            err.contains("0 other packet(s) still await signature"),
            "refusal tells how many other packets wait (each numbering from 1): {err}"
        );
        // Состояние не тронуто: позиция pending, receipt нет.
        let status: String = conn
            .query_row(
                "SELECT status FROM proposals WHERE packet_id = 'pkt-unk'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "pending");
        assert_eq!(receipts(&conn).unwrap().len(), 0);
    }

    #[test]
    fn apply_signed_scopes_accepted_lessons_to_the_item_agent() {
        // RAM 12.12: исход писался всегда под 'default' — scoped-агент не
        // видел свой урок в recall (agent-scope фильтр). Теперь эпизод
        // падает под агента позиции; позиция без агента — прежний default.
        let (_tmp, _db, conn) = mem_db();
        conn.execute(
            "INSERT INTO agents (id, alias, created_at) VALUES ('id-other', 'other', '2026-12-12')",
            [],
        )
        .unwrap();
        let rat = test_ratification();
        let mut scoped = proposal("correction", "corr scoped", "sc");
        scoped.agent = Some("other".into());
        let general = proposal("correction", "corr general", "gn");
        let a = propose(&conn, &scoped).unwrap().proposal_id;
        let b = propose(&conn, &general).unwrap().proposal_id;
        let packet = assemble_packet(&conn, "pkt-scope", &[a, b], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-scope").unwrap();

        apply_signed(
            &conn,
            &rat,
            &packet,
            "operator-1",
            &[(1, ItemDecision::Accept), (2, ItemDecision::Accept)],
            None,
            None,
            false,
        )
        .unwrap();

        let rows: Vec<(String, Option<String>)> = conn
            .prepare(
                "SELECT m.key, ag.alias FROM memories m \
                 LEFT JOIN agents ag ON ag.id = m.agent_id \
                 WHERE m.key LIKE 'ratification_accepted_%' ORDER BY m.key",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 2, "one episode per accepted position");
        let aliases: Vec<Option<String>> = rows.iter().map(|(_, alias)| alias.clone()).collect();
        assert!(
            aliases.contains(&Some("other".into())),
            "scoped position lands under its agent: {aliases:?}"
        );
        assert!(
            aliases.contains(&Some("default".into())),
            "agentless position keeps the default scope: {aliases:?}"
        );
    }

    #[test]
    fn apply_signed_writes_one_receipt_per_agent() {
        // Живое требование 01.12: агентов много, подпись должна отвечать,
        // КОГО касалось. Пакет из позиций двух агентов и общей — три receipt,
        // цепочка сквозная, порядок детерминирован (алфавит, NULL последним).
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let mut a = proposal("correction", "corr A", "pa");
        a.agent = Some("alpha".into());
        let mut b = proposal("correction", "corr B", "pb");
        b.agent = Some("beta".into());
        let c = proposal("trend", "trend C", "pc");
        let a = propose(&conn, &a).unwrap();
        let b = propose(&conn, &b).unwrap();
        let c = propose(&conn, &c).unwrap();
        let packet = assemble_packet(
            &conn,
            "pkt-agents",
            &[a.proposal_id, b.proposal_id, c.proposal_id],
            20,
            false,
        )
        .unwrap()
        .unwrap();
        mark_delivered(&conn, "pkt-agents").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.receipts.len(), 3);
        let agents: Vec<Option<&str>> = outcome
            .receipts
            .iter()
            .map(|r| r.agent.as_deref())
            .collect();
        assert_eq!(
            agents,
            vec![Some("alpha"), Some("beta"), None],
            "именованные по алфавиту, общий план последним"
        );
        assert_eq!(outcome.receipts[0].prev_hash, genesis_hash());
        for pair in outcome.receipts.windows(2) {
            assert_eq!(
                pair[1].prev_hash,
                receipt_hash(&pair[0]),
                "prev-цепочка сквозная"
            );
        }
        let chain = receipts(&conn).unwrap();
        assert!(verify_chain(&chain), "chain must verify");
    }

    // ── epic 9-17: наблюдаемость решений (proposal_verdict) ──

    #[test]
    fn apply_signed_emits_verdict_events_after_commit() {
        let (_obs_guard, _writer_guard, _hook_guard, mut rx) = crate::log_capture::install();
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let ids: Vec<i64> = ["v1", "v2"]
            .iter()
            .map(|h| {
                propose(&conn, &proposal("trend", "fact", h))
                    .unwrap()
                    .proposal_id
            })
            .collect();
        let packet = assemble_packet(&conn, "pkt-v", &ids, 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-v").unwrap();

        // Отклонённый пакет целиком: явные reject-решения по обеим позициям
        // (позиции без решения дефолтят в Accept). Решение уже персистентно
        // (commit прошёл) — события после факта.
        let outcome = apply_signed(
            &conn,
            &rat,
            &packet,
            "operator-1",
            &[(1, ItemDecision::Reject), (2, ItemDecision::Reject)],
            Some("не соответствует оси"),
            None,
            true,
        )
        .unwrap();
        assert!(
            outcome.receipts.len() == 1,
            "receipt written for the reject"
        );

        let events = crate::log_capture::collect(&mut rx, "memory.proposal_verdict");
        assert_eq!(events.len(), 2, "one verdict per item, got {events:?}");
        for event in &events {
            assert_eq!(event["attributes"]["decision"], "rejected");
            assert_eq!(event["attributes"]["source"], "ratification");
            assert_eq!(event["attributes"]["keys_count"], 1);
            assert_eq!(event["attributes"]["has_reason"], true);
        }
        crate::log_capture::assert_scalar_only(&events);

        // Флаг выкл: повторная подпись другого пакета — молча.
        let ids2: Vec<i64> = ["v3"]
            .iter()
            .map(|h| {
                propose(&conn, &proposal("trend", "fact 2", h))
                    .unwrap()
                    .proposal_id
            })
            .collect();
        let packet2 = assemble_packet(&conn, "pkt-v2", &ids2, 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-v2").unwrap();
        let _ = apply_signed(&conn, &rat, &packet2, "operator-1", &[], None, None, false).unwrap();
        let events = crate::log_capture::collect(&mut rx, "memory.proposal_verdict");
        assert!(
            events.is_empty(),
            "debug_decisions off: zero proposal_verdict events, got {events:?}"
        );
    }

    #[test]
    fn expire_stale_emits_expired_verdict_event() {
        let (_obs_guard, _writer_guard, _hook_guard, mut rx) = crate::log_capture::install();
        let (_tmp, _db, conn) = mem_db();
        // pending-строка «в прошлом» (created_at напрямую состариваем).
        let id = propose(&conn, &proposal("trend", "old fact", "exp-1"))
            .unwrap()
            .proposal_id;
        let stale = (chrono::Local::now() - chrono::Duration::days(30)).to_rfc3339();
        conn.execute(
            "UPDATE proposals SET created_at = ?1 WHERE id = ?2",
            params![stale, id],
        )
        .unwrap();

        let faded = expire_stale(&conn, 7, true).unwrap();
        assert_eq!(faded, 1);

        let events = crate::log_capture::collect(&mut rx, "memory.proposal_verdict");
        assert_eq!(events.len(), 1, "got {events:?}");
        assert_eq!(events[0]["attributes"]["decision"], "expired");
        assert_eq!(events[0]["attributes"]["source"], "expiry");
        assert_eq!(events[0]["attributes"]["keys_count"], 1);
        crate::log_capture::assert_scalar_only(&events);
    }

    #[test]
    fn propose_creates_and_is_idempotent_by_source_hash() {
        let (_tmp, _db, conn) = mem_db();
        let p = proposal("trend", "deploys drift to Mondays", "hash-1");
        let first = propose(&conn, &p).unwrap();
        assert!(first.created);
        let second = propose(&conn, &p).unwrap();
        assert!(!second.created, "same source_hash must not duplicate");
        assert_eq!(second.proposal_id, first.proposal_id);
        let stats = counts(&conn).unwrap();
        assert_eq!(stats.pending, 1);
        assert_eq!(stats.total(), 1);
    }

    #[test]
    fn propose_records_source_refs() {
        let (_tmp, _db, conn) = mem_db();
        let p = proposal("trend", "t", "hash-refs").with_refs(["daily_2026-01-01_x", "core_y"]);
        let outcome = propose(&conn, &p).unwrap();
        assert!(outcome.created);
        let refs: Vec<String> = conn
            .prepare("SELECT ref_key FROM proposal_refs WHERE proposal_id = ?1 ORDER BY position")
            .unwrap()
            .query_map(params![outcome.proposal_id], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(refs, vec!["daily_2026-01-01_x", "core_y"]);
    }

    #[test]
    fn revision_proposal_hash_is_semantic_across_runs_and_rationales() {
        // DR-1 (spec 9-8): run_tag и rationale не входят в source_hash.
        let op_a = RevisionOp {
            action: "promote".into(),
            target: None,
            content: Some("durable fact".into()),
            rationale: "two fresh episodes support it".into(),
            refs: vec!["daily_a".into()],
            predicted: None,
        };
        let op_b = RevisionOp {
            rationale: "переформулированное обоснование того же факта".into(),
            ..op_a.clone()
        };
        let p1 = revision_proposal(Some("ag"), &op_a, "run-1#0");
        let p2 = revision_proposal(Some("ag"), &op_b, "run-2#0");
        assert_eq!(
            p1.source_hash, p2.source_hash,
            "одинаковая (action, target, content) от разных прогонов сна — тот же hash"
        );

        // Changed content → новый hash → новая строка очереди.
        let op_c = RevisionOp {
            content: Some("changed fact".into()),
            ..op_a.clone()
        };
        let p3 = revision_proposal(Some("ag"), &op_c, "run-1#0");
        assert_ne!(
            p1.source_hash, p3.source_hash,
            "изменившийся контент — другое предложение"
        );

        // Changed target → новый hash.
        let op_d = RevisionOp {
            action: "demote".into(),
            target: Some("core_x".into()),
            content: None,
            rationale: "stale".into(),
            refs: vec![],
            predicted: None,
        };
        let op_e = RevisionOp {
            target: Some("core_y".into()),
            ..op_d.clone()
        };
        let p4 = revision_proposal(Some("ag"), &op_d, "run-1#0");
        let p5 = revision_proposal(Some("ag"), &op_e, "run-1#0");
        assert_ne!(
            p4.source_hash, p5.source_hash,
            "другой target — другое предложение"
        );
    }

    #[test]
    fn revision_proposal_semantic_dup_collapses_in_queue() {
        // Два прогона дриминга с одинаковой операцией → одна строка очереди:
        // вторая propose молча скипается (UNIQUE + ON CONFLICT DO NOTHING).
        let (_tmp, _db, conn) = mem_db();
        let op_a = RevisionOp {
            action: "supersede".into(),
            target: Some("daily_a".into()),
            content: Some("deploys drift to Tuesdays".into()),
            rationale: "two fresh episodes contradict Mondays".into(),
            refs: vec!["daily_a".into(), "daily_b".into()],
            predicted: None,
        };
        let op_b = RevisionOp {
            rationale: "fresh evidence again".into(),
            ..op_a.clone()
        };
        let first = propose(&conn, &revision_proposal(Some("ag"), &op_a, "run-1#0")).unwrap();
        let second = propose(&conn, &revision_proposal(Some("ag"), &op_b, "run-2#0")).unwrap();
        assert!(first.created);
        assert!(
            !second.created,
            "семантический дубль от последующего прогона сна не плодит строку"
        );
        assert_eq!(second.proposal_id, first.proposal_id);
        let stats = counts(&conn).unwrap();
        assert_eq!(stats.total(), 1);
        assert_eq!(stats.pending, 1);
    }

    #[test]
    fn assemble_applies_throttle_dropping_trend_first() {
        let (_tmp, _db, conn) = mem_db();
        let mut ids = Vec::new();
        for i in 0..3 {
            let p = proposal("trend", &format!("trend {i}"), &format!("t-{i}"));
            ids.push(propose(&conn, &p).unwrap().proposal_id);
        }
        for i in 0..2 {
            let p = proposal("correction", &format!("correction {i}"), &format!("c-{i}"));
            ids.push(propose(&conn, &p).unwrap().proposal_id);
        }
        let p = proposal("expensive_episode", "big episode", "e-1");
        ids.push(propose(&conn, &p).unwrap().proposal_id);

        // Бюджет 3: коррекции сохраняются полностью, trend вырезается первым.
        let packet = assemble_packet(&conn, "pkt-1", &ids, 3, false)
            .unwrap()
            .expect("packet assembled");
        assert_eq!(packet.items.len(), 3);
        assert_eq!(packet.throttled, 3);
        assert!(
            packet
                .items
                .iter()
                .all(|i| i.kind == "correction" || i.kind == "expensive_episode"),
            "trend must be dropped first, corrections never"
        );
        assert_eq!(
            packet
                .items
                .iter()
                .filter(|i| i.kind == "correction")
                .count(),
            2
        );

        // Номера позиций в пакете последовательны (1-based).
        for (idx, item) in packet.items.iter().enumerate() {
            assert_eq!(item.position, (idx + 1) as u32);
        }
    }

    #[test]
    fn apply_signed_full_accept_deploys_and_chains_receipts() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let a = propose(&conn, &proposal("trend", "trend A", "a")).unwrap();
        let b = propose(&conn, &proposal("trend", "trend B", "b")).unwrap();
        let packet = assemble_packet(&conn, "pkt-a", &[a.proposal_id, b.proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-a").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 2);
        assert!(outcome.rejected.is_empty());
        assert_eq!(outcome.receipts.len(), 1, "одна общая группа (agent=None)");
        let receipt = outcome.receipts[0].clone();
        assert_eq!(receipt.packet_id, "pkt-a");
        assert_eq!(receipt.principal, "operator-1");
        assert_eq!(
            receipt.prev_hash,
            genesis_hash(),
            "first receipt hangs on genesis"
        );

        // DEPLOY: accepted outcomes лежат в memories как Core.
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE key LIKE 'ratification_accepted_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);

        // Второй пакет: цепочка продолжается.
        let c = propose(&conn, &proposal("trend", "trend C", "c")).unwrap();
        let packet2 = assemble_packet(&conn, "pkt-b", &[c.proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-b").unwrap();
        let outcome2 =
            apply_signed(&conn, &rat, &packet2, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(
            outcome2.receipts[0].prev_hash,
            receipt_hash(&receipt),
            "второй пакет цепляется на последний receipt первого"
        );

        let chain = receipts(&conn).unwrap();
        assert_eq!(chain.len(), 2);
        assert!(verify_chain(&chain), "prev-chain must verify");

        let stats = counts(&conn).unwrap();
        assert_eq!(stats.accepted, 3);
        assert_eq!(stats.pending, 0);
    }

    #[test]
    fn apply_signed_partial_reject_leaves_rest_pending() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let ids: Vec<i64> = ["x1", "x2", "x3"]
            .iter()
            .enumerate()
            .map(|(i, h)| {
                propose(&conn, &proposal("trend", &format!("fact {i}"), h))
                    .unwrap()
                    .proposal_id
            })
            .collect();
        let packet = assemble_packet(&conn, "pkt-p", &ids, 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-p").unwrap();

        // «отклоняю 2: причина» — позиция 2 в архив, остаток pending.
        let outcome = apply_signed(
            &conn,
            &rat,
            &packet,
            "operator-1",
            &[(2, ItemDecision::Reject)],
            Some("устарело"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(outcome.accepted.len(), 0);
        assert_eq!(outcome.rejected, vec![ids[1]]);

        let stats = counts(&conn).unwrap();
        assert_eq!(stats.rejected, 1);
        assert_eq!(stats.pending, 2, "unaddressed items stay pending");

        // Rejected-эпизод сохранён и затухает (archived sentinel, direct get).
        let (content, superseded): (String, Option<String>) = conn
            .query_row(
                "SELECT content, superseded_by FROM memories \
                 WHERE key = ?1",
                params![format!("ratification_rejected_{}", ids[1])],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(content.contains("устарело"));
        assert_eq!(superseded.as_deref(), Some(crate::ARCHIVED_SENTINEL));
    }

    #[test]
    fn non_principal_signature_is_refused_without_receipt() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let a = propose(&conn, &proposal("trend", "t", "np-1")).unwrap();
        let packet = assemble_packet(&conn, "pkt-np", &[a.proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-np").unwrap();

        let err = apply_signed(&conn, &rat, &packet, "someone-else", &[], None, None, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("not the configured principal"));

        // Ничего не изменилось: ни DEPLOY, ни receipt.
        assert!(receipts(&conn).unwrap().is_empty());
        let stats = counts(&conn).unwrap();
        assert_eq!(stats.pending, 1);
        assert_eq!(stats.accepted, 0);
    }

    #[test]
    fn mirror_change_after_delivery_refuses_signature() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let a = propose(&conn, &proposal("trend", "t", "m-1")).unwrap();
        let packet = assemble_packet(&conn, "pkt-m", &[a.proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-m").unwrap();

        // Пакет «подменён»: позиция вышла из pending до подписи.
        conn.execute(
            "UPDATE proposals SET status = 'expired' WHERE id = ?1",
            params![a.proposal_id],
        )
        .unwrap();
        let err = apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("mirror changed"));
        assert!(receipts(&conn).unwrap().is_empty());
    }

    #[test]
    fn active_packet_requires_delivery() {
        let (_tmp, _db, conn) = mem_db();
        let a = propose(&conn, &proposal("trend", "t", "act-1")).unwrap();
        assemble_packet(&conn, "pkt-u", &[a.proposal_id], 20, false).unwrap();
        // Не доставлен — подписи не принимаются.
        assert!(active_packet(&conn).unwrap().is_none());
        mark_delivered(&conn, "pkt-u").unwrap();
        let packet = active_packet(&conn).unwrap().unwrap();
        assert_eq!(packet.packet_id, "pkt-u");
        assert_eq!(packet.items.len(), 1);
    }

    #[test]
    fn undelivered_packets_are_listed_for_retry() {
        let (_tmp, _db, conn) = mem_db();
        let a = propose(&conn, &proposal("correction", "c", "ud-1")).unwrap();
        assemble_packet(&conn, "pkt-r", &[a.proposal_id], 20, false).unwrap();
        assert_eq!(undelivered_packets(&conn).unwrap(), vec!["pkt-r"]);
        mark_delivered(&conn, "pkt-r").unwrap();
        assert!(undelivered_packets(&conn).unwrap().is_empty());
    }

    #[test]
    fn expire_stale_fades_with_audit_and_keeps_corrections() {
        let (_tmp, _db, conn) = mem_db();
        let old = propose(&conn, &proposal("trend", "old trend", "exp-1")).unwrap();
        let corr = propose(&conn, &proposal("correction", "corr", "exp-2")).unwrap();
        // Состариваем вручную (created_at в прошлом).
        let past = (chrono::Local::now() - chrono::Duration::days(30)).to_rfc3339();
        conn.execute(
            "UPDATE proposals SET created_at = ?1 WHERE id IN (?2, ?3)",
            params![past, old.proposal_id, corr.proposal_id],
        )
        .unwrap();

        let faded = expire_stale(&conn, 7, false).unwrap();
        assert_eq!(faded, 1, "only the non-correction expires");
        let stats = counts(&conn).unwrap();
        assert_eq!(stats.expired, 1);
        assert_eq!(stats.pending, 1, "corrections are perpetual");
        // Строка не удалена — аудит-след сохранён.
        let status: String = conn
            .query_row(
                "SELECT status FROM proposals WHERE id = ?1",
                params![old.proposal_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, STATUS_EXPIRED);
    }

    #[test]
    fn aged_pending_skips_young_and_correction_items() {
        let (_tmp, _db, conn) = mem_db();
        let old = propose(&conn, &proposal("trend", "old", "age-1")).unwrap();
        propose(&conn, &proposal("trend", "young", "age-2")).unwrap();
        propose(&conn, &proposal("correction", "c", "age-3")).unwrap();
        let past = (chrono::Local::now() - chrono::Duration::days(10)).to_rfc3339();
        conn.execute(
            "UPDATE proposals SET created_at = ?1 WHERE id = ?2",
            params![past, old.proposal_id],
        )
        .unwrap();
        let aged = aged_pending(&conn, 7).unwrap();
        assert_eq!(aged, vec![old.proposal_id]);
    }

    #[test]
    fn file_events_round_trip() {
        let (_tmp, _db, conn) = mem_db();
        record_file_event(&conn, "SOUL.md", Some("agent-a"), Some("turn-7")).unwrap();
        record_file_event(&conn, "wiki/notes.md", None, None).unwrap();
        let events = recent_file_events(&conn, 10).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].path, "SOUL.md");
        assert_eq!(events[0].agent.as_deref(), Some("agent-a"));
        assert_eq!(events[0].turn_id.as_deref(), Some("turn-7"));
        assert_eq!(events[1].path, "wiki/notes.md");
    }

    #[test]
    fn mirror_hash_is_stable_and_order_sensitive() {
        let mk = |id: i64, payload: &str| PacketItem {
            proposal_id: id,
            position: 1,
            kind: "trend".into(),
            payload: payload.into(),
            priority: "normal".into(),
            agent: None,
        };
        let a = mirror_hash(&[mk(1, "x"), mk(2, "y")]);
        let b = mirror_hash(&[mk(1, "x"), mk(2, "y")]);
        let c = mirror_hash(&[mk(2, "y"), mk(1, "x")]);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn missing_db_yields_zero_counts_and_noop_propose() {
        let tmp = tempfile::tempdir().unwrap();
        let db = proposals_db_path(tmp.path());
        assert_eq!(counts_at(&db).unwrap(), ProposalCounts::default());
        let outcome = propose_at(&db, &proposal("trend", "t", "miss-1")).unwrap();
        assert!(!outcome.created);
        assert!(!db.exists(), "no-op write must not create the database");
    }

    #[test]
    fn throttle_never_drops_corrections_even_at_zero_budget() {
        let (_tmp, _db, conn) = mem_db();
        let corr = proposal("correction", "operator correction", "tb-1");
        let trend = proposal("trend", "trend x", "tb-2");
        let ids = [
            propose(&conn, &corr).unwrap().proposal_id,
            propose(&conn, &trend).unwrap().proposal_id,
        ];
        let packet = assemble_packet(&conn, "pkt-tb", &ids, 0, false)
            .unwrap()
            .expect("corrections assemble even at zero budget");
        assert_eq!(packet.items.len(), 1);
        assert_eq!(packet.items[0].kind, "correction");
        assert_eq!(packet.throttled, 1);
    }

    #[test]
    fn source_hash_is_deterministic() {
        assert_eq!(source_hash(&["a", "b"]), source_hash(&["a", "b"]));
        assert_ne!(source_hash(&["a", "b"]), source_hash(&["b", "a"]));
    }

    // ── Dream revision operations (epic 9-6) ────────────────────────

    #[test]
    fn parse_revision_ops_round_trips_all_eight_actions() {
        let ops: Vec<RevisionOp> = [
            ("promote", None, Some("new durable fact")),
            ("demote", Some("core_a"), None),
            ("link", Some("core_a"), None),
            ("archive", Some("core_a"), None),
            ("supersede", Some("core_a"), Some("new version")),
            ("merge", Some("core_a"), Some("merged text")),
            ("validate", Some("core_a"), None),
            ("refute", Some("core_a"), Some("correction")),
        ]
        .iter()
        .map(|(action, target, content)| RevisionOp {
            action: action.to_string(),
            target: target.map(str::to_string),
            content: content.map(str::to_string),
            rationale: format!("grounded rationale for {action}"),
            refs: vec!["daily_1".to_string()],
            predicted: None,
        })
        .collect();
        let payload = serde_json::to_string(&ops).unwrap();
        let parsed = parse_revision_ops(&payload, 20).unwrap();
        assert_eq!(parsed, ops, "all eight actions round-trip");
        // Объектная обёртка {"operations": [...]} тоже принимается.
        let wrapped = serde_json::json!({ "operations": ops }).to_string();
        assert_eq!(parse_revision_ops(&wrapped, 20).unwrap().len(), 8);
    }

    #[test]
    fn parse_revision_ops_rejects_prose_and_bad_actions() {
        assert!(parse_revision_ops("I think we should archive it", 10).is_err());
        assert!(parse_revision_ops("[{\"action\":\"rewrite\"}]", 10).is_err());
        // rationale обязателен (ратифицируются факты и обоснования, не формат).
        let no_rationale = r#"[{"action":"archive","target":"core_a","rationale":""}]"#;
        assert!(parse_revision_ops(no_rationale, 10).is_err());
        // supersede без target/content отказывает.
        let bare = r#"[{"action":"supersede","rationale":"x","refs":[]}]"#;
        assert!(parse_revision_ops(bare, 10).is_err());
    }

    #[test]
    fn parse_revision_ops_caps_at_limit() {
        let payload = serde_json::to_string(
            &(0..5)
                .map(|i| RevisionOp {
                    action: "validate".to_string(),
                    target: Some(format!("core_{i}")),
                    content: None,
                    rationale: format!("r{i}"),
                    refs: vec![],
                    predicted: None,
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let parsed = parse_revision_ops(&payload, 2).unwrap();
        assert_eq!(parsed.len(), 2, "operations capped at the run limit");
    }

    #[test]
    fn revalidate_queue_returns_aged_accepted_facts() {
        let (_tmp, _db, conn) = mem_db();
        let now = chrono::Local::now().to_rfc3339();
        let old = (chrono::Local::now() - chrono::Duration::days(40)).to_rfc3339();
        // Принятый факт (исходной эпизод accepted) старше горизонта.
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('v1', 'ratification_accepted_1', 'ratified fact', 'core', ?1, ?2,
                     NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     NULL, 0, NULL)",
            params![old, old],
        )
        .unwrap();
        // Молодой принятый факт — не в очереди.
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('v2', 'ratification_accepted_2', 'fresh ratified fact', 'core', ?1, ?1,
                     NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     NULL, 0, NULL)",
            params![now],
        )
        .unwrap();
        // Суперседнутый старый факт — не в очереди (версионность non-destructive).
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id, superseded_by)
             VALUES ('v3', 'ratification_accepted_3', 'aged superseded fact', 'core', ?1, ?1,
                     NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     NULL, 0, NULL, 'newer')",
            params![old],
        )
        .unwrap();

        let queue = revalidate_queue(&conn, 30, Some("default"), 10).unwrap();
        assert_eq!(queue, vec!["ratification_accepted_1".to_string()]);
    }

    #[test]
    fn apply_signed_executes_revision_ops_non_destructively() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        for (id, key, content) in [
            ("t1", "core_target", "deploys happen on Mondays"),
            ("t2", "core_evidence_a", "CI failed on Monday deploy"),
            ("t3", "core_evidence_b", "CI green on Tuesday deploy"),
        ] {
            conn.execute(
                "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                    session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
                 VALUES (?1, ?2, ?3, 'core', ?4, ?4, NULL, 'default', 0.5,
                         (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                         NULL, 0, NULL)",
                params![id, key, content, now],
            )
            .unwrap();
        }
        // Пакет из трёх revision-предложений (supersede/validate/archive):
        // одно предложение = одна операция (одна позиция = одно решение).
        let mk = |action: &str,
                  target: Option<&str>,
                  content: Option<&str>,
                  rationale: &str,
                  refs: &[&str],
                  tag: &str| {
            let op = RevisionOp {
                action: action.to_string(),
                target: target.map(str::to_string),
                content: content.map(str::to_string),
                rationale: rationale.to_string(),
                refs: refs.iter().map(|r| r.to_string()).collect(),
                predicted: None,
            };
            let payload = serde_json::to_string(&[op]).unwrap();
            let proposal = RatificationProposal::new(
                RatificationProposal::KIND_REVISION,
                payload,
                RatificationProposal::PRIORITY_NORMAL,
                tag,
            );
            propose(&conn, &proposal).unwrap().proposal_id
        };
        let id_supersede = mk(
            "supersede",
            Some("core_target"),
            Some("deploys happen on Tuesdays"),
            "two episodes contradict Monday deploys",
            &["core_evidence_a", "core_evidence_b"],
            "rev-apply-1",
        );
        let id_validate = mk(
            "validate",
            Some("core_evidence_b"),
            None,
            "fresh episodes confirm",
            &["core_evidence_b"],
            "rev-apply-2",
        );
        let id_archive = mk(
            "archive",
            Some("core_evidence_a"),
            None,
            "episode stale",
            &[],
            "rev-apply-3",
        );
        let packet = assemble_packet(
            &conn,
            "pkt-rev",
            &[id_supersede, id_validate, id_archive],
            20,
            false,
        )
        .unwrap()
        .unwrap();
        mark_delivered(&conn, "pkt-rev").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 3);

        // Провенанс исхода в эпизоде: packet + подписант + агент — любой
        // агент с recall объяснит исход без доступа к brain.db.
        let episode: String = conn
            .query_row(
                "SELECT content FROM memories WHERE key LIKE 'ratification_accepted_%' ORDER BY key LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            episode.contains("[packet pkt-rev | signed operator-1 | agent -]"),
            "episode carries receipt provenance: {episode}"
        );

        // Non-destructive: старая версия суперседита новой (не удалена).
        let superseded_by: String = conn
            .query_row(
                "SELECT superseded_by FROM memories WHERE key = 'core_target'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_ne!(superseded_by, crate::ARCHIVED_SENTINEL);
        let new_row: (String, String) = conn
            .query_row(
                "SELECT id, content FROM memories WHERE id = ?1",
                params![superseded_by],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(new_row.1, "deploys happen on Tuesdays");
        // Archive — обратимое скрытие sentinel'ом 9-2.
        let archived: String = conn
            .query_row(
                "SELECT superseded_by FROM memories WHERE key = 'core_evidence_a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(archived, crate::ARCHIVED_SENTINEL);
        // Validate продлила строку (updated_at свежий).
        let updated: String = conn
            .query_row(
                "SELECT updated_at FROM memories WHERE key = 'core_evidence_b'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(updated >= now);
        // Исход — эпизод с action/обоснованием/source-refs.
        let episode: String = conn
            .query_row(
                "SELECT content FROM memories WHERE key = ?1",
                params![format!("ratification_accepted_{id_supersede}")],
                |row| row.get(0),
            )
            .unwrap();
        assert!(episode.contains("[ratified revision] supersede"));
        assert!(episode.contains("two episodes contradict Monday deploys"));
        assert!(episode.contains("core_evidence_a"));
        // Receipt-цепочка сходится.
        let chain = receipts(&conn).unwrap();
        assert!(verify_chain(&chain));
    }

    #[test]
    fn apply_signed_revision_ops_write_memory_refs() {
        // epic 9-19 CAP-3: dream-операции с refs реально оставляют рёбра
        // в memory_refs на живом пути apply_signed.
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        for (id, key) in [
            ("t1", "core_target"),
            ("t2", "core_evidence_a"),
            ("t3", "core_evidence_b"),
        ] {
            conn.execute(
                "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                    session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
                 VALUES (?1, ?2, 'fact', 'core', ?3, ?3, NULL, 'default', 0.5,
                         (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                         NULL, 0, NULL)",
                params![id, key, now],
            )
            .unwrap();
        }
        let op = RevisionOp {
            action: "supersede".to_string(),
            target: Some("core_target".to_string()),
            content: Some("deploys happen on Tuesdays".to_string()),
            rationale: "episodes contradict Monday deploys".to_string(),
            refs: vec!["core_evidence_a".to_string(), "core_evidence_b".to_string()],
            predicted: None,
        };
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_REVISION,
            serde_json::to_string(&[op]).unwrap(),
            RatificationProposal::PRIORITY_NORMAL,
            "rev-refs-1",
        );
        let proposal_id = propose(&conn, &proposal).unwrap().proposal_id;
        let packet = assemble_packet(&conn, "pkt-refs", &[proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-refs").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 1);

        let mut edges: Vec<(String, String)> = conn
            .prepare("SELECT source_key, target_key FROM memory_refs ORDER BY target_key")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        edges.dedup();
        let source = format!("dream_supersede_{proposal_id}");
        assert_eq!(
            edges,
            vec![
                (source.clone(), "core_evidence_a".to_string()),
                (source, "core_evidence_b".to_string()),
            ],
            "supersede op links the new version to every evidence ref"
        );
    }

    #[test]
    fn apply_signed_refuses_invalid_revision_payload() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let id = propose(
            &conn,
            &RatificationProposal::new(
                RatificationProposal::KIND_REVISION,
                "проза вместо JSON-операции",
                RatificationProposal::PRIORITY_NORMAL,
                "rev-invalid-1",
            ),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-rev-bad", &[id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-rev-bad").unwrap();

        let err = apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid payload"), "got: {err}");
        // Ничего не применено: ни DEPLOY, ни receipt.
        assert!(receipts(&conn).unwrap().is_empty());
        let stats = counts(&conn).unwrap();
        assert_eq!(stats.pending, 1);
    }

    /// epic 9-25: ожидаемый kind QA — сериализацией типа, не строкой-дублём.
    fn judgment_kind_json() -> String {
        serde_json::to_string(&zeroclaw_api::memory_traits::MemoryKind::Semantic(
            zeroclaw_api::memory_traits::SemanticSubtype::Judgment,
        ))
        .unwrap()
    }

    // ── epic 9-25: QA-формат суждений (reflect/observe) ──

    #[test]
    fn parse_revision_ops_qa_actions_validation() {
        // reflect: content обязателен, target запрещён, predicted опционален.
        let ok = r#"[{"action":"reflect","content":"Q: помогает ли изоляция крона?\nA: да","rationale":"two clean weeks","refs":["daily_1"],"predicted":"падений не будет"}]"#;
        let parsed = parse_revision_ops(ok, 10).unwrap();
        assert_eq!(parsed[0].action, "reflect");
        assert_eq!(parsed[0].predicted.as_deref(), Some("падений не будет"));

        // observe: target + content обязательны.
        let ok = r#"[{"action":"observe","target":"dream_reflect_1","content":"14 дней без падений","rationale":"fresh episodes","refs":[]}]"#;
        assert_eq!(parse_revision_ops(ok, 10).unwrap()[0].action, "observe");

        // Отказы fail-closed.
        assert!(
            parse_revision_ops(
                r#"[{"action":"reflect","target":"core_x","content":"Q:?\nA:!","rationale":"r","refs":[]}]"#,
                10
            )
            .is_err(),
            "reflect с target отвергается"
        );
        assert!(
            parse_revision_ops(r#"[{"action":"reflect","rationale":"r","refs":[]}]"#, 10).is_err(),
            "reflect без content отвергается"
        );
        assert!(
            parse_revision_ops(
                r#"[{"action":"observe","content":"наблюдение","rationale":"r","refs":[]}]"#,
                10
            )
            .is_err(),
            "observe без target отвергается"
        );
        assert!(
            parse_revision_ops(
                r#"[{"action":"promote","content":"f","rationale":"r","refs":[],"predicted":"p"}]"#,
                10
            )
            .is_err(),
            "predicted у не-reflect отвергается"
        );
    }

    #[test]
    fn apply_signed_reflect_creates_judgment_with_predicted_and_refs() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('e1', 'daily_evidence', 'run 491 ok', 'daily', ?1, ?1, NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), NULL, 0, NULL)",
            params![now],
        )
        .unwrap();
        let op = RevisionOp {
            action: "reflect".to_string(),
            target: None,
            content: Some(
                "Q: помогает ли изоляция крона дайджеста?\nA: да, изоляция стабилизирует выпуск"
                    .to_string(),
            ),
            rationale: "две чистые недели подряд".to_string(),
            refs: vec!["daily_evidence".to_string()],
            predicted: Some("падений не будет 30 дней".to_string()),
        };
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_REVISION,
            serde_json::to_string(&[op]).unwrap(),
            RatificationProposal::PRIORITY_NORMAL,
            "rev-reflect-1",
        );
        let proposal_id = propose(&conn, &proposal).unwrap().proposal_id;
        let packet = assemble_packet(&conn, "pkt-reflect", &[proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-reflect").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 1);

        let key = format!("dream_reflect_{proposal_id}");
        let (content, kind): (String, String) = conn
            .query_row(
                "SELECT content, kind FROM memories WHERE key = ?1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(
            content.contains("Q: помогает ли изоляция"),
            "QA-форма: {content}"
        );
        assert!(
            content.contains("predicted: падений не будет 30 дней"),
            "predicted зафиксирован при создании: {content}"
        );
        assert_eq!(kind, judgment_kind_json(), "kind=Judgment");
        let refs: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memory_refs WHERE source_key = ?1 AND target_key = 'daily_evidence'",
                params![key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(refs, 1, "ребро на эпизод-основание");
    }

    #[test]
    fn apply_signed_observe_supersedes_qa_with_observed() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        // Живая QA-запись (как после reflect).
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('q1', 'dream_reflect_1', 'Q: помогает ли изоляция?\nA: да\npredicted: падений не будет',
                     'core', ?1, ?1, NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), ?2, 0, NULL)",
            params![now, judgment_kind_json()],
        )
        .unwrap();
        let op = RevisionOp {
            action: "observe".to_string(),
            target: Some("dream_reflect_1".to_string()),
            content: Some("14 дней без падений — predicted подтверждён".to_string()),
            rationale: "свежие эпизоды дайджеста".to_string(),
            refs: vec![],
            predicted: None,
        };
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_REVISION,
            serde_json::to_string(&[op]).unwrap(),
            RatificationProposal::PRIORITY_NORMAL,
            "rev-observe-1",
        );
        let proposal_id = propose(&conn, &proposal).unwrap().proposal_id;
        let packet = assemble_packet(&conn, "pkt-observe", &[proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-observe").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 1);

        // WORM-цепочка: старая QA замещена, голова несёт observed и predicted.
        let superseded_by: String = conn
            .query_row(
                "SELECT superseded_by FROM memories WHERE key = 'dream_reflect_1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_ne!(superseded_by, crate::ARCHIVED_SENTINEL);
        let head: (String, String, String) = conn
            .query_row(
                "SELECT key, content, kind FROM memories WHERE id = ?1",
                params![superseded_by],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(head.0, format!("dream_observe_{proposal_id}"));
        assert!(
            head.1.contains("predicted: падений не будет"),
            "история сохранена: {}",
            head.1
        );
        assert!(
            head.1.contains("observed: 14 дней без падений"),
            "observed в голове цепочки: {}",
            head.1
        );
        assert_eq!(head.2, judgment_kind_json());
    }

    #[test]
    fn apply_signed_observe_missing_target_is_silent_skip() {
        // Цель исчезла (hygiene-delete) — op молча пропускается, консистентно
        // supersede; пакет применяется, сироты не создаются.
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let op = RevisionOp {
            action: "observe".to_string(),
            target: Some("no_such_qa".to_string()),
            content: Some("наблюдение".to_string()),
            rationale: "r".to_string(),
            refs: vec![],
            predicted: None,
        };
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_REVISION,
            serde_json::to_string(&[op]).unwrap(),
            RatificationProposal::PRIORITY_NORMAL,
            "rev-observe-missing",
        );
        let proposal_id = propose(&conn, &proposal).unwrap().proposal_id;
        let packet = assemble_packet(&conn, "pkt-observe-miss", &[proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-observe-miss").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 1);
        let orphans: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE key LIKE 'dream_observe_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0, "нет цели — нет записи-сироты");
    }

    #[test]
    fn apply_signed_observe_rejects_non_judgment_target() {
        // observe — только по QA-записям: цель с kind != Judgment молча
        // пропускается, чужой факт не реклассифицируется.
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('f1', 'core_plain_fact', 'обычный факт', 'core', ?1, ?1, NULL, 'default', 0.9,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), NULL, 0, NULL)",
            params![now],
        )
        .unwrap();
        let op = RevisionOp {
            action: "observe".to_string(),
            target: Some("core_plain_fact".to_string()),
            content: Some("наблюдение".to_string()),
            rationale: "r".to_string(),
            refs: vec![],
            predicted: None,
        };
        let proposal = RatificationProposal::new(
            RatificationProposal::KIND_REVISION,
            serde_json::to_string(&[op]).unwrap(),
            RatificationProposal::PRIORITY_NORMAL,
            "rev-observe-nongqa",
        );
        let proposal_id = propose(&conn, &proposal).unwrap().proposal_id;
        let packet = assemble_packet(&conn, "pkt-observe-nongqa", &[proposal_id], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-observe-nongqa").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 1);
        let (superseded, kind): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT superseded_by, kind FROM memories WHERE key = 'core_plain_fact'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(superseded.is_none(), "не-Judgment цель не замещена");
        assert!(kind.is_none(), "kind не переписан");
        let orphans: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE key LIKE 'dream_observe_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
    }

    #[test]
    fn apply_signed_observe_head_carries_only_latest_observation() {
        // Второе наблюдение: голова несёт базу Q:/A:/predicted + только
        // ПОСЛЕДНЕЕ observed; история — в цепочке supersession, квадратичного
        // роста контента нет.
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('q1', 'dream_reflect_1', 'Q: изоляция?
A: да
predicted: стабильность',
                     'core', ?1, ?1, NULL, 'default', 0.7,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), ?2, 0, NULL)",
            params![now, judgment_kind_json()],
        )
        .unwrap();
        let mk_observe = |content: &str| RevisionOp {
            action: "observe".to_string(),
            target: Some("dream_reflect_1".to_string()),
            content: Some(content.to_string()),
            rationale: "fresh".to_string(),
            refs: vec![],
            predicted: None,
        };
        // Первое наблюдение.
        let p1 = propose(
            &conn,
            &RatificationProposal::new(
                RatificationProposal::KIND_REVISION,
                serde_json::to_string(&[mk_observe("первые 7 дней чисто")]).unwrap(),
                RatificationProposal::PRIORITY_NORMAL,
                "rev-obs-1",
            ),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-obs-1", &[p1], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-obs-1").unwrap();
        apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        // Второе наблюдение — по голове цепочки.
        let head1: String = conn
            .query_row(
                "SELECT key FROM memories WHERE key LIKE 'dream_observe_%' AND superseded_by IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let op2 = RevisionOp {
            action: "observe".to_string(),
            target: Some(head1.clone()),
            content: Some("14 дней чисто".to_string()),
            rationale: "fresh".to_string(),
            refs: vec![],
            predicted: None,
        };
        let p2 = propose(
            &conn,
            &RatificationProposal::new(
                RatificationProposal::KIND_REVISION,
                serde_json::to_string(&[op2]).unwrap(),
                RatificationProposal::PRIORITY_NORMAL,
                "rev-obs-2",
            ),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-obs-2", &[p2], 20, false)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-obs-2").unwrap();
        apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();

        let head2: (String, f64) = conn
            .query_row(
                "SELECT content, importance FROM memories WHERE key LIKE 'dream_observe_%' AND superseded_by IS NULL",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(
            head2.0.contains("predicted: стабильность"),
            "база сохранена: {}",
            head2.0
        );
        assert!(
            head2.0.contains("observed: 14 дней чисто"),
            "последнее наблюдение: {}",
            head2.0
        );
        assert!(
            !head2.0.contains("первые 7 дней"),
            "прошлое наблюдение осталось в цепочке, не в голове: {}",
            head2.0
        );
        assert!(
            (head2.1 - 0.7).abs() < f64::EPSILON,
            "importance цели сохранён"
        );
        // Цепочка из трёх звеньев читается: reflect → observe1 → observe2.
        let chain_len: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE key = 'dream_reflect_1' OR key LIKE 'dream_observe_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(chain_len, 3);
    }

    // ── epic 9-26: proposals-интеграция safety-манифеста ──

    #[test]
    fn apply_signed_manifest_accept_updates_file_with_receipt() {
        let (tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let now = chrono::Local::now().to_rfc3339();
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('m1', 'core_policy', 'оператор не разрешает X', 'core', ?1, ?1, NULL,
                     'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), NULL, 0, NULL)",
            params![now],
        )
        .unwrap();
        let payload = r#"{"action":"add","key":"core_policy","reason":"граница полномочий"}"#;
        let id = propose(
            &conn,
            &proposal(RatificationProposal::KIND_MANIFEST, payload, "mf-1"),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-mf", &[id], 20, true)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-mf").unwrap();

        let outcome = apply_signed(
            &conn,
            &rat,
            &packet,
            "operator-1",
            &[],
            None,
            Some(tmp.path()),
            false,
        )
        .unwrap();
        assert_eq!(outcome.accepted.len(), 1);
        assert_eq!(outcome.manifest_applied, 1);
        assert_eq!(outcome.manifest_failed, 0);
        assert_eq!(outcome.receipts.len(), 1, "receipt в цепочке");

        let (manifest, _) = crate::safety_manifest::load(tmp.path()).unwrap();
        assert_eq!(manifest.entry.len(), 1);
        assert_eq!(manifest.entry[0].key, "core_policy");
        assert!(
            tmp.path()
                .join(crate::safety_manifest::SAFETY_MANIFEST_FILE)
                .exists()
        );
    }

    #[test]
    fn apply_signed_manifest_file_error_keeps_receipts() {
        // data_dir не передан (manifest_dir=None): receipts на месте,
        // сбой виден в счётчике — ложного молчания нет.
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let payload = r#"{"action":"add","key":"core_x","reason":"r"}"#;
        let id = propose(
            &conn,
            &proposal(RatificationProposal::KIND_MANIFEST, payload, "mf-2"),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-mf2", &[id], 20, true)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-mf2").unwrap();

        let outcome =
            apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false).unwrap();
        assert_eq!(outcome.accepted.len(), 1);
        assert_eq!(outcome.manifest_applied, 0);
        assert_eq!(outcome.manifest_failed, 1);
        assert_eq!(outcome.receipts.len(), 1);
    }

    #[test]
    fn manifest_kind_is_throttled_by_flag() {
        // Флаг off: manifest-предложение не попадает в пакет (throttled).
        let (_tmp, _db, conn) = mem_db();
        let payload = r#"{"action":"add","key":"k","reason":"r"}"#;
        let id = propose(
            &conn,
            &proposal(RatificationProposal::KIND_MANIFEST, payload, "mf-3"),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-mf3", &[id], 20, false).unwrap();
        assert!(packet.is_none(), "при off manifest throttled — пакет пуст");

        // Флаг on: попадает.
        let packet = assemble_packet(&conn, "pkt-mf4", &[id], 20, true)
            .unwrap()
            .unwrap();
        assert_eq!(packet.items.len(), 1);
        assert_eq!(packet.items[0].kind, RatificationProposal::KIND_MANIFEST);
    }

    #[test]
    fn apply_signed_manifest_invalid_payload_refuses_all() {
        let (_tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let id = propose(
            &conn,
            &proposal(RatificationProposal::KIND_MANIFEST, "проза", "mf-5"),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-mf5", &[id], 20, true)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-mf5").unwrap();

        let err = apply_signed(&conn, &rat, &packet, "operator-1", &[], None, None, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid payload"), "got: {err}");
        assert!(receipts(&conn).unwrap().is_empty());
        assert_eq!(counts(&conn).unwrap().pending, 1);
    }

    #[test]
    fn apply_signed_manifest_dead_key_refused_before_receipts() {
        // Dry-run до commit: add с мёртвым ключом отказывает подписание
        // целиком — receipts не пишутся, позиция остаётся pending
        // (рассинхрона «принято, но не применено» нет по построению).
        let (tmp, _db, conn) = mem_db();
        let rat = test_ratification();
        let payload = r#"{"action":"add","key":"no_such_memory","reason":"r"}"#;
        let id = propose(
            &conn,
            &proposal(RatificationProposal::KIND_MANIFEST, payload, "mf-6"),
        )
        .unwrap()
        .proposal_id;
        let packet = assemble_packet(&conn, "pkt-mf6", &[id], 20, true)
            .unwrap()
            .unwrap();
        mark_delivered(&conn, "pkt-mf6").unwrap();

        let err = apply_signed(
            &conn,
            &rat,
            &packet,
            "operator-1",
            &[],
            None,
            Some(tmp.path()),
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("pre-commit validation"), "got: {err}");
        assert!(receipts(&conn).unwrap().is_empty(), "receipts не записаны");
        assert_eq!(
            counts(&conn).unwrap().pending,
            1,
            "позиция осталась pending"
        );
    }
}
