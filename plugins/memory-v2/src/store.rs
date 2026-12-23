//! Логическая модель v2-store (`_bmad-output/planning-artifacts/schema-v2-store.md`,
//! schema_version 1) в памяти гостя.
//!
//! Канонические таблицы схемы — `schema_meta`, `memories`,
//! `supersession_edges`, `memory_refs` — представлены структурами с
//! append-only дисциплиной: мутаирующих операций над каноном в API нет
//! (строгий WORM, AD-8 и §3 схемы). Единственные изменения состояния —
//! `store` (вставка записи, возможно с ребром замещения), `archive`
//! (sentinel-ребро `__archived__`), `add_ref` (проспективное ребро).
//!
//! Физическое представление отклонено от sqlite (гостю не доступен ни
//! компилируемый в WASM sqlite, ни файловая система — см. deferred-work.md,
//! сторя 10-4-2): таблицы и инварианты сохранены как логическая модель ABI,
//! производные индексы пересоздаваемы. Уникальность `(key, agent)` трактуется
//! над живой проекцией (голова цепочки неархивированная) — та же семантика,
//! что у прод-движка: замещённая запись освобождает ключ для преемника.

use std::collections::{BTreeMap, HashMap, HashSet};

/// Версия схемы, которую пишет этот движок (`schema_meta.schema_version`).
pub const SCHEMA_VERSION: u32 = 1;
/// Sentinel архивации из §4 схемы: ребро `запись -> __archived__`.
pub const ARCHIVED_SENTINEL: &str = "__archived__";
/// Namespace по умолчанию (DDL схемы: `DEFAULT 'default'`).
pub const DEFAULT_NAMESPACE: &str = "default";

/// Классификация записи (AD-3): только поля WIT `memory-category`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Category {
    Core,
    Daily,
    Conversation,
    Custom(String),
}

impl Category {
    /// Кодировка колонки `category`: `core` | `daily` | `conversation` | `custom:<name>`.
    pub fn encode(&self) -> String {
        match self {
            Self::Core => "core".to_string(),
            Self::Daily => "daily".to_string(),
            Self::Conversation => "conversation".to_string(),
            Self::Custom(name) => format!("custom:{name}"),
        }
    }

    /// Обратное декодирование; `custom:` без имени — не валидна.
    pub fn decode(encoded: &str) -> Option<Self> {
        match encoded {
            "core" => Some(Self::Core),
            "daily" => Some(Self::Daily),
            "conversation" => Some(Self::Conversation),
            name => name
                .strip_prefix("custom:")
                .filter(|name| !name.is_empty())
                .map(|name| Self::Custom(name.to_string())),
        }
    }
}

/// Плоская запись канона `memories`. Би-темпоральность (§2): `recorded_at` —
/// событийное время (WIT timestamp), `created_at` — время вставки стором.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRecord {
    pub id: String,
    pub key: String,
    pub content: String,
    pub category: Category,
    pub recorded_at: String,
    pub created_at: String,
    pub session_id: Option<String>,
    pub namespace: String,
    pub importance: Option<f64>,
    pub agent_alias: Option<String>,
    pub agent_id: Option<String>,
}

/// Вход `store`: то, что ядро передаёт движку через порт. ID и временные
/// метки генерирует движок (модель метаданные не производит).
#[derive(Debug, Clone)]
pub struct StoreInput {
    pub key: String,
    pub content: String,
    pub category: Category,
    pub session_id: Option<String>,
    pub namespace: Option<String>,
    pub importance: Option<f64>,
    pub agent_alias: Option<String>,
    pub agent_id: Option<String>,
}

/// Результат `store`: что именно случилось с каноном.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreOutcome {
    /// Новая запись, новая живая голова.
    Inserted { id: String },
    /// Запись-преемник: старая голова замещена ребром в одной операции.
    Superseded { id: String, predecessor_id: String },
    /// Тот же контент у живой головы: no-op (идемпотентность записи).
    Idempotent { id: String },
    /// Ключ ранее архивирован (sentinel): новая запись поднимается свежей
    /// головой, sentinel-ребро старой не трогаем (WORM).
    Reactivated { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    EmptyKey,
    ImportanceOutOfRange,
    UnknownArchiveId(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyKey => write!(f, "memory key must not be empty"),
            Self::ImportanceOutOfRange => {
                write!(f, "importance must be within 0.0..=1.0")
            }
            Self::UnknownArchiveId(id) => {
                write!(f, "cannot archive unknown memory id {id}")
            }
        }
    }
}

/// Ребро замещения: append-only, PRIMARY KEY `(from_id, to_id)` — повторная
/// вставка идемпотентна (§3 схемы).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SupersessionEdge {
    from_id: String,
    to_id: String,
    created_at: String,
}

/// Проспективное типизированное ребро (наследие 9-19): ключи, не id;
/// UNIQUE `(source_key, target_key)`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemoryRef {
    source_key: String,
    target_key: String,
    created_at: String,
}

/// v2-store: канонические таблицы как структуры, производные индексы как
/// пересоздаваемые мапы. Все поля приватны — наружу торчат только операции
/// §3.1 (INSERT/SELECT) и отказы §3.2.
#[derive(Debug, Default)]
pub struct V2Store {
    meta: BTreeMap<String, String>,
    memories: Vec<MemoryRecord>,
    by_id: HashMap<String, usize>,
    edges: Vec<SupersessionEdge>,
    edge_keys: HashSet<(String, String)>,
    refs: Vec<MemoryRef>,
    ref_keys: HashSet<(String, String)>,
    /// Счётчик ID преемственности внутри инстанса.
    seq: u64,
}

impl V2Store {
    pub fn new() -> Self {
        let mut store = Self::default();
        store
            .meta
            .insert("schema_version".to_string(), SCHEMA_VERSION.to_string());
        store
    }

    /// Чтение `schema_meta` (§7: версия выше своей — честный отказ у читателей).
    pub fn schema_meta(&self, key: &str) -> Option<&str> {
        self.meta.get(key).map(String::as_str)
    }

    /// Записать служебный ключ `schema_meta` (например, `embedding_model`
    /// при смене модели — derived-данные канону не принадлежат).
    pub fn set_meta(&mut self, key: &str, value: &str) {
        self.meta.insert(key.to_string(), value.to_string());
    }

    /// Единственный писатель записей: вставка преемника + ребро замещения
    /// валидируются до любого изменения, поэтому операция неделима
    /// (аналог одной транзакции §3.1).
    pub fn store(&mut self, input: StoreInput, now: &str) -> Result<StoreOutcome, StoreError> {
        if input.key.is_empty() {
            return Err(StoreError::EmptyKey);
        }
        if input
            .importance
            .is_some_and(|importance| !(0.0..=1.0).contains(&importance))
        {
            return Err(StoreError::ImportanceOutOfRange);
        }
        let agent_scope = input.agent_id.clone().unwrap_or_default();
        let existing = self.live_head_for(&input.key, &agent_scope);
        if let Some(head) = existing {
            if head.content == input.content {
                return Ok(StoreOutcome::Idempotent {
                    id: head.id.clone(),
                });
            }
            let predecessor_id = head.id.clone();
            let id = self.insert_record(&input, now);
            self.push_edge(SupersessionEdge {
                from_id: predecessor_id.clone(),
                to_id: id.clone(),
                created_at: now.to_string(),
            });
            return Ok(StoreOutcome::Superseded { id, predecessor_id });
        }
        let archived_ids: Vec<String> = self
            .records_with_key(&input.key, &agent_scope)
            .filter(|record| self.is_archived(&record.id))
            .map(|record| record.id.clone())
            .collect();
        let id = self.insert_record(&input, now);
        if archived_ids.is_empty() {
            return Ok(StoreOutcome::Inserted { id });
        }
        // Реактивация: архивные записи ключа получают живое ребро к новой
        // голове — §4 сам переклассифицирует их из «архивных» в «замещённые»,
        // а as_of-развёртка старой цепочки доводится до текущей правды.
        for archived_id in archived_ids {
            self.push_edge(SupersessionEdge {
                from_id: archived_id,
                to_id: id.clone(),
                created_at: now.to_string(),
            });
        }
        Ok(StoreOutcome::Reactivated { id })
    }

    /// Архивация (уборка разговорной плоскости): sentinel-ребра по §4 —
    /// та же append-only механика, без DELETE.
    pub fn archive(&mut self, ids: &[String], now: &str) -> Result<u64, StoreError> {
        // Двухфазно: сначала валидация всех id, потом вставки — ошибка не
        // оставляет частично применённой архивации (неделимость §3.1).
        for id in ids {
            if !self.by_id.contains_key(id) {
                return Err(StoreError::UnknownArchiveId(id.clone()));
            }
        }
        let mut inserted = 0;
        for id in ids {
            if self.push_edge(SupersessionEdge {
                from_id: id.clone(),
                to_id: ARCHIVED_SENTINEL.to_string(),
                created_at: now.to_string(),
            }) {
                inserted += 1;
            }
        }
        Ok(inserted)
    }

    /// Проспективное ребро `memory_refs`: UNIQUE `(source_key, target_key)`,
    /// повтор — no-op (INSERT OR IGNORE §5).
    pub fn add_ref(&mut self, source_key: &str, target_key: &str, now: &str) {
        if self
            .ref_keys
            .insert((source_key.to_string(), target_key.to_string()))
        {
            self.refs.push(MemoryRef {
                source_key: source_key.to_string(),
                target_key: target_key.to_string(),
                created_at: now.to_string(),
            });
        }
    }

    /// Импорт записи канона из envelope (§5: INSERT OR IGNORE по `id`):
    /// существующий id не дублируется. Запись переносится verbatim —
    /// id и би-темпоральная пара — канонический факт, не метаданные инстанса.
    /// Возвращает `true`, если запись реально вставлена.
    pub fn import_record(&mut self, record: MemoryRecord) -> bool {
        if self.by_id.contains_key(&record.id) {
            return false;
        }
        // Счётчик ID не должен выдать id, уже занятый импортом (юнит-тесты
        // гоняют фиксированные метки времени): подтягиваем seq за хвостом
        // импортированного id формата `m<timestamp><seq:08x>`.
        if let Some(rest) = record.id.strip_prefix('m') {
            // Формат `m<now_id><seq:08x>`: seq — последние 8 hex-символов,
            // префикс компоненты времени переменной длины.
            if let Some(suffix) = rest.get(rest.len().saturating_sub(8)..)
                && let Ok(parsed) = u64::from_str_radix(suffix, 16)
            {
                self.seq = self.seq.max(parsed);
            }
        }
        self.by_id.insert(record.id.clone(), self.memories.len());
        self.memories.push(record);
        true
    }

    /// Восстановление ребра замещения из проекции `superseded_by` (§5:
    /// единственный источник рёбер в envelope). INSERT OR IGNORE по PRIMARY
    /// KEY `(from_id, to_id)`; sentinel-значение пересоздаёт sentinel-ребро.
    /// `now` — момент импорта: envelope не несёт времени рёбер.
    /// Возвращает `true`, если ребро реально добавлено.
    pub fn restore_edge(&mut self, from_id: &str, to_id: &str, now: &str) -> bool {
        self.push_edge(SupersessionEdge {
            from_id: from_id.to_string(),
            to_id: to_id.to_string(),
            created_at: now.to_string(),
        })
    }

    /// Единый текст отказа WORM для WIT-операций `forget`/`purge-*`:
    /// забвение — supersession-цепочка или sentinel, не DELETE (AD-8).
    pub fn worm_refusal(op: &str) -> String {
        format!(
            "v2-store is strict WORM (AD-8): {op} would DELETE canonical rows and is refused; \
             supersede the key with a new store-entry or archive with the __archived__ sentinel"
        )
    }

    /// Живая голова по `(key, agent)`: замещённые и архивные записи не
    /// видны — чтение по ключу ведёт к преемнику (критерий приёмки 10.4.2).
    pub fn head_for(&self, key: &str, agent_id: Option<&str>) -> Option<&MemoryRecord> {
        let agent_scope = agent_id.unwrap_or_default();
        self.live_head_for(key, agent_scope)
    }

    /// Проекция ABI-поля `superseded-by` (§3.2): цель исходящего ребра —
    /// реальный id преемника или строка `__archived__`; у живой головы — None.
    pub fn projection(&self, id: &str) -> Option<String> {
        self.edges
            .iter()
            .filter(|edge| edge.from_id == id)
            .max_by(|a, b| a.created_at.cmp(&b.created_at).then(a.to_id.cmp(&b.to_id)))
            .map(|edge| edge.to_id.clone())
    }

    /// Обход цепочки по живым рёбрам к текущей голове; sentinel-рёбра
    /// исключаются (§4: as_of-чтение идёт по живым рёбрам).
    pub fn resolve_head_id(&self, id: &str) -> Option<String> {
        let mut current = id.to_string();
        let mut visited = HashSet::from([current.clone()]);
        loop {
            let next = self
                .edges
                .iter()
                .filter(|edge| edge.from_id == current && edge.to_id != ARCHIVED_SENTINEL)
                .max_by(|a, b| a.created_at.cmp(&b.created_at).then(a.to_id.cmp(&b.to_id)))
                .map(|edge| edge.to_id.clone());
            match next {
                Some(next) if visited.insert(next.clone()) => current = next,
                Some(_) | None => break,
            }
        }
        if self.is_archived(id) {
            None
        } else {
            Some(current)
        }
    }

    /// Доступ к записи по id (read-only; приборная семантика §3.1).
    pub fn record(&self, id: &str) -> Option<&MemoryRecord> {
        self.by_id.get(id).map(|idx| &self.memories[*idx])
    }

    /// Все записи канона (heads + superseded + archived), порядок вставки.
    pub fn records(&self) -> impl Iterator<Item = &MemoryRecord> {
        self.memories.iter()
    }

    /// Живые головы — единственное, что видят `recall`/`get`/`list`/`export`.
    pub fn live_heads(&self) -> impl Iterator<Item = &MemoryRecord> {
        self.memories
            .iter()
            .filter(|record| self.is_live_head(&record.id))
    }

    /// `SELECT COUNT(*) FROM memories` (§6.4 схемы: всего, не только живых).
    pub fn count(&self) -> u64 {
        self.memories.len() as u64
    }

    // ── Предикаты §4 (ABI-стабильны; приборы читают их же) ──────────────

    /// Архивная: есть sentinel-ребро и нет живого ребра.
    pub fn is_archived(&self, id: &str) -> bool {
        let mut sentinel = false;
        for edge in &self.edges {
            if edge.from_id != id {
                continue;
            }
            if edge.to_id == ARCHIVED_SENTINEL {
                sentinel = true;
            } else {
                return false;
            }
        }
        sentinel
    }

    /// Замещена живым ребром (истинная зрелость supersession, §4).
    pub fn is_superseded(&self, id: &str) -> bool {
        self.edges
            .iter()
            .any(|edge| edge.from_id == id && edge.to_id != ARCHIVED_SENTINEL)
    }

    /// Живая голова: ни одного исходящего ребра.
    pub fn is_live_head(&self, id: &str) -> bool {
        !self.edges.iter().any(|edge| edge.from_id == id)
    }

    /// Доля sentinel-рёбер (мисрид-метрика §4).
    pub fn sentinel_edge_count(&self) -> u64 {
        self.edges
            .iter()
            .filter(|edge| edge.to_id == ARCHIVED_SENTINEL)
            .count() as u64
    }

    /// Живые замещения (истинная зрелость, §4).
    pub fn live_edge_count(&self) -> u64 {
        self.edges
            .iter()
            .filter(|edge| edge.to_id != ARCHIVED_SENTINEL)
            .count() as u64
    }

    /// Живые записи (справочный запрос §4).
    pub fn live_record_count(&self) -> u64 {
        self.live_heads().count() as u64
    }

    /// Число проспективных рёбер (read-only наблюдение канона).
    pub fn ref_count(&self) -> u64 {
        self.refs.len() as u64
    }

    // ── Внутреннее: вставки и индексы (private — WORM по построению) ─────

    fn insert_record(&mut self, input: &StoreInput, now: &str) -> String {
        self.seq += 1;
        let id = format!(
            "m{now_id}{seq:08x}",
            now_id = now_id_component(now),
            seq = self.seq
        );
        self.by_id.insert(id.clone(), self.memories.len());
        self.memories.push(MemoryRecord {
            id,
            key: input.key.clone(),
            content: input.content.clone(),
            category: input.category.clone(),
            recorded_at: now.to_string(),
            created_at: now.to_string(),
            session_id: input.session_id.clone(),
            namespace: input
                .namespace
                .clone()
                .unwrap_or_else(|| DEFAULT_NAMESPACE.to_string()),
            importance: input.importance,
            agent_alias: input.agent_alias.clone(),
            agent_id: input.agent_id.clone(),
        });
        self.memories
            .last()
            .map(|record| record.id.clone())
            .unwrap_or_default()
    }

    /// Возвращает `true`, если ребро реально добавлено (PRIMARY KEY `(from, to)`).
    fn push_edge(&mut self, edge: SupersessionEdge) -> bool {
        if !self
            .edge_keys
            .insert((edge.from_id.clone(), edge.to_id.clone()))
        {
            return false;
        }
        self.edges.push(edge);
        true
    }

    fn records_with_key(
        &self,
        key: &str,
        agent_scope: &str,
    ) -> impl Iterator<Item = &MemoryRecord> {
        self.memories.iter().filter(move |record| {
            record.key == key && record.agent_id.as_deref().unwrap_or_default() == agent_scope
        })
    }

    fn live_head_for(&self, key: &str, agent_scope: &str) -> Option<&MemoryRecord> {
        self.records_with_key(key, agent_scope)
            .find(|record| self.is_live_head(&record.id))
    }
}

/// Компонент ID из временной метки: детерминированная, сортируемая,
/// уникальная внутри инстанса (счётчик `seq` добивает коллизии).
fn now_id_component(now: &str) -> String {
    now.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-23T12:00:00.000000000Z";

    fn input(key: &str, content: &str) -> StoreInput {
        StoreInput {
            key: key.to_string(),
            content: content.to_string(),
            category: Category::Core,
            session_id: None,
            namespace: None,
            importance: None,
            agent_alias: None,
            agent_id: None,
        }
    }

    #[test]
    fn schema_version_written_at_init() {
        let store = V2Store::new();
        assert_eq!(store.schema_meta("schema_version"), Some("1"));
        assert_eq!(store.schema_meta("embedding_model"), None);
    }

    #[test]
    fn store_and_read_back_head() {
        let mut store = V2Store::new();
        let outcome = store
            .store(input("rek", "ООО Ромашка, ИНН 123"), NOW)
            .unwrap();
        let StoreOutcome::Inserted { id } = outcome else {
            panic!("expected insert, got {outcome:?}");
        };
        let head = store.head_for("rek", None).expect("head exists");
        assert_eq!(head.id, id);
        assert_eq!(head.content, "ООО Ромашка, ИНН 123");
        assert_eq!(head.namespace, DEFAULT_NAMESPACE);
        assert_eq!(store.count(), 1);
        assert_eq!(store.projection(&id), None, "head has no successor");
    }

    #[test]
    fn store_same_key_supersedes_into_chain() {
        let mut store = V2Store::new();
        let first = store.store(input("rek", "v1"), NOW).unwrap();
        let StoreOutcome::Inserted { id: first_id } = first else {
            panic!("expected insert");
        };
        let second = store.store(input("rek", "v2"), NOW).unwrap();
        let StoreOutcome::Superseded {
            id: second_id,
            predecessor_id,
        } = second
        else {
            panic!("expected supersession, got {second:?}");
        };
        assert_eq!(predecessor_id, first_id);

        // Чтение по старому ключу ведёт к преемнику.
        let head = store.head_for("rek", None).expect("head exists");
        assert_eq!(head.id, second_id);
        assert_eq!(head.content, "v2");

        // Канон несёт обе записи, рёбра — живые.
        assert_eq!(store.count(), 2);
        assert_eq!(store.live_edge_count(), 1);
        assert_eq!(store.sentinel_edge_count(), 0);
        assert_eq!(store.projection(&first_id), Some(second_id.clone()));

        // Третье звено.
        let third = store.store(input("rek", "v3"), NOW).unwrap();
        let StoreOutcome::Superseded { predecessor_id, .. } = third else {
            panic!("expected supersession");
        };
        assert_eq!(predecessor_id, second_id);
        assert_eq!(store.head_for("rek", None).unwrap().content, "v3");
        assert_eq!(store.live_edge_count(), 2);
        assert_eq!(store.live_record_count(), 1);
    }

    #[test]
    fn idempotent_store_does_not_grow_chain() {
        let mut store = V2Store::new();
        store.store(input("k", "same"), NOW).unwrap();
        let outcome = store.store(input("k", "same"), NOW).unwrap();
        assert_eq!(
            outcome,
            StoreOutcome::Idempotent {
                id: outcome_id(&outcome)
            }
        );
        assert_eq!(store.count(), 1);
        assert_eq!(store.live_edge_count(), 0);
    }

    fn outcome_id(outcome: &StoreOutcome) -> String {
        match outcome {
            StoreOutcome::Inserted { id }
            | StoreOutcome::Superseded { id, .. }
            | StoreOutcome::Idempotent { id }
            | StoreOutcome::Reactivated { id } => id.clone(),
        }
    }

    #[test]
    fn keys_are_unique_per_agent_scope() {
        let mut store = V2Store::new();
        let mut scoped = input("rek", "agent value");
        scoped.agent_id = Some("433553630".to_string());
        store.store(scoped, NOW).unwrap();
        // Тот же ключ на общей плоскости — независимая голова.
        store.store(input("rek", "shared value"), NOW).unwrap();
        assert_eq!(store.count(), 2);
        assert_eq!(store.head_for("rek", None).unwrap().content, "shared value");
        assert_eq!(
            store.head_for("rek", Some("433553630")).unwrap().content,
            "agent value"
        );
    }

    #[test]
    fn archive_uses_sentinel_and_frees_key_for_reactivation() {
        let mut store = V2Store::new();
        let outcome = store.store(input("chat", "noise"), NOW).unwrap();
        let id = outcome_id(&outcome);
        assert_eq!(store.archive(std::slice::from_ref(&id), NOW).unwrap(), 1);
        // Повторная архивация идемпотентна (PRIMARY KEY (from_id, to_id)).
        assert_eq!(store.archive(std::slice::from_ref(&id), NOW).unwrap(), 0);

        assert!(store.is_archived(&id));
        assert!(!store.is_superseded(&id));
        assert!(!store.is_live_head(&id));
        assert_eq!(store.sentinel_edge_count(), 1);
        assert_eq!(store.live_record_count(), 0);
        assert_eq!(store.head_for("chat", None), None);
        assert_eq!(
            store.resolve_head_id(&id),
            None,
            "archived resolves to nothing"
        );

        // Ключ освобождён: новая запись поднимается свежей головой, архивная
        // получает живое ребро к ней (§4: больше не «архивная», а «замещённая»).
        let outcome = store.store(input("chat", "fresh"), NOW).unwrap();
        let StoreOutcome::Reactivated { id: fresh_id } = outcome else {
            panic!("expected reactivation");
        };
        assert_eq!(store.head_for("chat", None).unwrap().content, "fresh");
        assert_eq!(store.count(), 2);
        assert_eq!(store.resolve_head_id(&id), Some(fresh_id.clone()));
        assert!(!store.is_archived(&id), "live edge reclassifies per §4");
        assert!(store.is_superseded(&id));
        assert_eq!(store.live_edge_count(), 1);
        assert_eq!(store.sentinel_edge_count(), 1, "sentinel edge is WORM-kept");
    }

    #[test]
    fn archive_refuses_unknown_id() {
        let mut store = V2Store::new();
        assert_eq!(
            store.archive(&["nope".to_string()], NOW),
            Err(StoreError::UnknownArchiveId("nope".to_string()))
        );
    }

    #[test]
    fn archive_validates_all_ids_before_touching_state() {
        let mut store = V2Store::new();
        let outcome = store.store(input("a", "1"), NOW).unwrap();
        let known = match outcome {
            StoreOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        assert_eq!(
            store.archive(&[known.clone(), "nope".to_string()], NOW),
            Err(StoreError::UnknownArchiveId("nope".to_string()))
        );
        assert!(
            store.is_live_head(&known),
            "failed archive must not leave partial sentinel edges"
        );
        assert_eq!(store.sentinel_edge_count(), 0);
    }

    #[test]
    fn importance_range_is_validated() {
        let mut store = V2Store::new();
        let mut bad = input("k", "v");
        bad.importance = Some(1.5);
        assert_eq!(store.store(bad, NOW), Err(StoreError::ImportanceOutOfRange));
        let mut edge = input("k", "v");
        edge.importance = Some(1.0);
        assert!(store.store(edge, NOW).is_ok());
        assert_eq!(store.count(), 1);
    }

    #[test]
    fn empty_key_refused() {
        let mut store = V2Store::new();
        assert_eq!(store.store(input("", "v"), NOW), Err(StoreError::EmptyKey));
    }

    #[test]
    fn refs_are_unique_and_append_only() {
        let mut store = V2Store::new();
        store.add_ref("a", "b", NOW);
        store.add_ref("a", "b", NOW);
        store.add_ref("b", "c", NOW);
        assert_eq!(store.ref_count(), 2);
    }

    #[test]
    fn worm_refusal_names_the_operation() {
        let text = V2Store::worm_refusal("forget");
        assert!(text.contains("forget"));
        assert!(text.contains("WORM"));
        assert!(text.contains(ARCHIVED_SENTINEL));
    }

    #[test]
    fn category_encoding_round_trip() {
        for category in [
            Category::Core,
            Category::Daily,
            Category::Conversation,
            Category::Custom("qa-reflection".to_string()),
        ] {
            assert_eq!(Category::decode(&category.encode()), Some(category));
        }
        assert_eq!(Category::decode("custom:"), None);
        assert_eq!(Category::decode("unknown"), None);
    }
}
