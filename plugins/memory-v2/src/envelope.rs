//! JSON-envelope — канонический копируемый актив v2-store
//! (`_bmad-output/planning-artifacts/schema-v2-store.md` §5, AD-9).
//!
//! Экспорт сериализует КАНОН (`store.records()` — включая замещённые и
//! архивные записи; WIT `export-entries` отдаёт только живые головы и
//! остаётся отдельной GDPR-операцией) в envelope-документ с фиксированным
//! порядком ключей из §5. `superseded_by` — проекция рёбер на чтении;
//! sentinel `__archived__` вывозится как есть, чтобы мисрид-различие §4
//! переживало перенос. Импорт идемпотентен (INSERT OR IGNORE по `id` записей
//! и по PRIMARY KEY рёбер); рёбра — единственный источник в envelope —
//! восстанавливаются из `superseded_by` записей.
//!
//! Форматные границы §5 (не отклонения): envelope несёт одну проекцию
//! `superseded_by` на запись — исторические рёбра, затенённые проекцией
//! (кейс реактивации архива: sentinel-ребро + живое ребро), в перенос не
//! входят; `memory_refs` форматом §5 не вывозятся.
//!
//! Surface: WIT memory-world не имеет import-операции и AD-3 запрещает
//! расширение ABI — импорт/экспорт envelope доступны как API ядра пакета
//! (rlib), host-вызов через порт — за freeze-разговором ABI
//! (см. deferred-work.md, сторя 10-4-3).

use serde::{Deserialize, Serialize};

use crate::store::{Category, DEFAULT_NAMESPACE, MemoryRecord, SCHEMA_VERSION, V2Store};
use crate::{PLUGIN_NAME, PLUGIN_VERSION};

/// Маркер envelope-документа (§5).
pub const ENVELOPE_MARKER: &str = "zeroclaw.memory.v2";
/// Имя стора в `source.store` (§5).
pub const STORE_NAME: &str = "v2-store";

/// Фильтр экспорта — owned-аналог `recall::ExportFilter` с паритетом WIT
/// `export-filter` (namespace / session-id / category / since / until).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvelopeFilter {
    pub namespace: Option<String>,
    pub session_id: Option<String>,
    pub category: Option<Category>,
    pub since: Option<String>,
    pub until: Option<String>,
}

/// Служебные метаданные экспорта, задаваемые вызывающей стороной
/// (`exported_at` — для тестов детерминированно).
#[derive(Debug, Clone)]
pub struct ExportMeta {
    /// RFC 3339 момента экспорта — envelope-поле `exported_at`.
    pub exported_at: String,
}

/// Документ envelope (§5, порядок ключей фиксирован образцом).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub envelope: String,
    pub schema_version: u32,
    pub source: EnvelopeSource,
    pub exported_at: String,
    pub filter: EnvelopeFilterDoc,
    pub records: Vec<EnvelopeRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeSource {
    pub store: String,
    pub engine: String,
    pub engine_version: String,
    pub namespace: String,
}

/// Эхо фильтра экспорта (§5): все пять ключей присутствуют, null = не задан.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeFilterDoc {
    pub namespace: Option<String>,
    pub session_id: Option<String>,
    pub category: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
}

/// Запись envelope: поля WIT `memory-entry` + би-темпоральная пара
/// `recorded_at`/`created_at` (§2, §5); `timestamp` дублирует событийное
/// время для паритета с WIT-формой.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeRecord {
    pub id: String,
    pub key: String,
    pub content: String,
    /// Кодировка колонки `category` (§2): `core` | `daily` |
    /// `conversation` | `custom:<name>`.
    pub category: String,
    pub timestamp: String,
    pub recorded_at: String,
    pub created_at: String,
    pub session_id: Option<String>,
    pub namespace: String,
    pub importance: Option<f64>,
    pub agent_alias: Option<String>,
    pub agent_id: Option<String>,
    /// Проекция рёбер: id преемника или строка `__archived__` (§3.2, §4).
    pub superseded_by: Option<String>,
}

/// Итог идемпотентного импорта.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Записи, реально вставленные (существующие id пропущены).
    pub records_inserted: u64,
    /// Записи, пропущенные по существующему id (INSERT OR IGNORE §5).
    pub records_skipped: u64,
    /// Рёбра, реально восстановленные из `superseded_by`.
    pub edges_restored: u64,
    /// Рёбра, пропущенные по существующему PRIMARY KEY (from_id, to_id).
    pub edges_skipped: u64,
}

/// Честные отказы импорта (двухфазный: вся валидация до любой мутации).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeError {
    /// JSON не парсится или типы полей не совпадают с форматом §5.
    InvalidJson(String),
    /// Отсутствует обязательное envelope-поле.
    MissingField(&'static str),
    /// Маркер `envelope` не равен `zeroclaw.memory.v2`.
    WrongMarker(String),
    /// `schema_version` выше известной движку (§7: честный отказ, не
    /// молчаливое искажение).
    UnsupportedSchemaVersion(u32),
    /// Категория вне кодировки колонки §2.
    UnknownCategory(String),
    EmptyKey,
    ImportanceOutOfRange,
    /// Две живые головы одного скоупа `(key, agent_id)` — импорт нарушил бы
    /// инвариант канона; отказ до мутации.
    LiveHeadConflict {
        key: String,
        agent_id: Option<String>,
        existing_id: String,
        imported_id: String,
    },
}

impl std::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidJson(detail) => write!(f, "envelope is not valid JSON: {detail}"),
            Self::MissingField(field) => write!(f, "envelope is missing required field `{field}`"),
            Self::WrongMarker(marker) => {
                write!(
                    f,
                    "envelope marker must be `{ENVELOPE_MARKER}`, got `{marker}`"
                )
            }
            Self::UnsupportedSchemaVersion(version) => write!(
                f,
                "envelope schema_version {version} is newer than supported {SCHEMA_VERSION}"
            ),
            Self::UnknownCategory(category) => {
                write!(f, "unknown memory category encoding `{category}`")
            }
            Self::EmptyKey => write!(f, "memory key must not be empty"),
            Self::ImportanceOutOfRange => write!(f, "importance must be within 0.0..=1.0"),
            Self::LiveHeadConflict {
                key,
                agent_id,
                existing_id,
                imported_id,
            } => write!(
                f,
                "live-head conflict on key `{key}` (agent {agent_id:?}): \
                 existing head {existing_id} vs imported {imported_id}"
            ),
        }
    }
}

impl std::error::Error for EnvelopeError {}

/// Экспорт: канон → envelope-документ (§5), записи по `recorded_at`
/// по возрастанию, эмбеддинги не входят (WIT). Возвращает сериализованный
/// JSON с фиксированным порядком ключей.
pub fn export_envelope(
    store: &V2Store,
    filter: &EnvelopeFilter,
    meta: &ExportMeta,
) -> Result<String, EnvelopeError> {
    let mut records: Vec<EnvelopeRecord> = store
        .records()
        .filter(|record| filter_matches(record, filter))
        .map(|record| EnvelopeRecord {
            id: record.id.clone(),
            key: record.key.clone(),
            content: record.content.clone(),
            category: record.category.encode(),
            timestamp: record.recorded_at.clone(),
            recorded_at: record.recorded_at.clone(),
            created_at: record.created_at.clone(),
            session_id: record.session_id.clone(),
            namespace: record.namespace.clone(),
            importance: record.importance,
            agent_alias: record.agent_alias.clone(),
            agent_id: record.agent_id.clone(),
            superseded_by: store.projection(&record.id),
        })
        .collect();
    // Стабильная сортировка: при равных recorded_at порядок вставки канона
    // сохраняется — re-export после round-trip идентичен оригиналу.
    records.sort_by(|a, b| a.recorded_at.cmp(&b.recorded_at));

    let doc = Envelope {
        envelope: ENVELOPE_MARKER.to_string(),
        schema_version: SCHEMA_VERSION,
        source: EnvelopeSource {
            store: STORE_NAME.to_string(),
            engine: PLUGIN_NAME.to_string(),
            engine_version: PLUGIN_VERSION.to_string(),
            namespace: DEFAULT_NAMESPACE.to_string(),
        },
        exported_at: meta.exported_at.clone(),
        filter: EnvelopeFilterDoc {
            namespace: filter.namespace.clone(),
            session_id: filter.session_id.clone(),
            category: filter.category.as_ref().map(|category| category.encode()),
            since: filter.since.clone(),
            until: filter.until.clone(),
        },
        records,
    };
    serde_json::to_string(&doc).map_err(|error| EnvelopeError::InvalidJson(error.to_string()))
}

/// Импорт: envelope-JSON → канон. Валидация полная и двухфазная (отказ не
/// оставляет частично применённого импорта); применение — INSERT OR IGNORE
/// по id записей и PRIMARY KEY рёбер, идемпотентно по §5.
pub fn import_envelope(
    store: &mut V2Store,
    json: &str,
    now: &str,
) -> Result<ImportReport, EnvelopeError> {
    let doc: Envelope = serde_json::from_str(json)
        .map_err(|error| EnvelopeError::InvalidJson(error.to_string()))?;
    validate(&doc, store)?;

    let mut report = ImportReport::default();
    for record in &doc.records {
        if store.import_record(record.to_memory_record()?) {
            report.records_inserted += 1;
        } else {
            report.records_skipped += 1;
        }
    }
    for record in &doc.records {
        if let Some(to_id) = &record.superseded_by {
            if store.restore_edge(&record.id, to_id, now) {
                report.edges_restored += 1;
            } else {
                report.edges_skipped += 1;
            }
        }
    }
    Ok(report)
}

/// Парсинг envelope без применения (для приборов и round-trip-диффов).
pub fn parse_envelope(json: &str) -> Result<Envelope, EnvelopeError> {
    serde_json::from_str(json).map_err(|error| EnvelopeError::InvalidJson(error.to_string()))
}

fn filter_matches(record: &MemoryRecord, filter: &EnvelopeFilter) -> bool {
    filter
        .namespace
        .as_deref()
        .is_none_or(|namespace| record.namespace == namespace)
        && filter
            .session_id
            .as_deref()
            .is_none_or(|session| record.session_id.as_deref() == Some(session))
        && filter
            .category
            .as_ref()
            .is_none_or(|category| &record.category == category)
        && crate::timestamp::in_range(
            &record.recorded_at,
            filter.since.as_deref(),
            filter.until.as_deref(),
        )
}

/// Полная валидация документа до мутации канона.
fn validate(doc: &Envelope, store: &V2Store) -> Result<(), EnvelopeError> {
    if doc.envelope != ENVELOPE_MARKER {
        return Err(EnvelopeError::WrongMarker(doc.envelope.clone()));
    }
    if doc.schema_version > SCHEMA_VERSION {
        return Err(EnvelopeError::UnsupportedSchemaVersion(doc.schema_version));
    }
    for record in &doc.records {
        record.to_memory_record()?;
        if record.superseded_by.as_deref() == Some(record.id.as_str()) {
            return Err(EnvelopeError::InvalidJson(format!(
                "record {} supersedes itself",
                record.id
            )));
        }
    }
    validate_live_heads(doc, store)
}

/// Инвариант канона: не более одной живой головы на скоуп `(key, agent_id)`
/// (§2: UNIQUE-индекс над живой проекцией). Проверяем заранее: импортированные
/// живые головы против существующих голов стора и между собой. Запись,
/// чей id уже в сторе, игнорируется (INSERT OR IGNORE) и конфликтовать не
/// может.
fn validate_live_heads(doc: &Envelope, store: &V2Store) -> Result<(), EnvelopeError> {
    let imported_ids: std::collections::HashSet<&str> = doc
        .records
        .iter()
        .map(|record| record.id.as_str())
        .collect();
    let mut live: Vec<&EnvelopeRecord> = Vec::new();
    for record in &doc.records {
        if record.superseded_by.is_some() {
            continue; // не голова: замещена или архивна
        }
        if store.record(&record.id).is_some() {
            continue; // существующий id: импорт её пропустит
        }
        live.push(record);
    }
    for (index, record) in live.iter().enumerate() {
        let scope = record.agent_id.clone().unwrap_or_default();
        // Против живых голов стора: существующая голова, которую импорт
        // не замещает (не является from_id импортированного ребра).
        for existing in store.live_heads() {
            if existing.key == record.key
                && existing.agent_id.clone().unwrap_or_default() == scope
                && !imported_ids.contains(existing.id.as_str())
            {
                return Err(EnvelopeError::LiveHeadConflict {
                    key: record.key.clone(),
                    agent_id: record.agent_id.clone(),
                    existing_id: existing.id.clone(),
                    imported_id: record.id.clone(),
                });
            }
        }
        // Между собой.
        for other in &live[..index] {
            if other.key == record.key && other.agent_id.clone().unwrap_or_default() == scope {
                return Err(EnvelopeError::LiveHeadConflict {
                    key: record.key.clone(),
                    agent_id: record.agent_id.clone(),
                    existing_id: other.id.clone(),
                    imported_id: record.id.clone(),
                });
            }
        }
    }
    Ok(())
}

impl EnvelopeRecord {
    /// Запись envelope → каноническая запись. Валидация кодировки категории,
    /// ключа и importance — здесь, до любой мутации стора.
    fn to_memory_record(&self) -> Result<MemoryRecord, EnvelopeError> {
        let category = Category::decode(&self.category)
            .ok_or_else(|| EnvelopeError::UnknownCategory(self.category.clone()))?;
        if self.id.is_empty() {
            return Err(EnvelopeError::MissingField("records[].id"));
        }
        if self.key.is_empty() {
            return Err(EnvelopeError::EmptyKey);
        }
        if self
            .importance
            .is_some_and(|importance| !(0.0..=1.0).contains(&importance))
        {
            return Err(EnvelopeError::ImportanceOutOfRange);
        }
        Ok(MemoryRecord {
            id: self.id.clone(),
            key: self.key.clone(),
            content: self.content.clone(),
            category,
            recorded_at: self.recorded_at.clone(),
            created_at: self.created_at.clone(),
            session_id: self.session_id.clone(),
            namespace: self.namespace.clone(),
            importance: self.importance,
            agent_alias: self.agent_alias.clone(),
            agent_id: self.agent_id.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ARCHIVED_SENTINEL, StoreInput, StoreOutcome};

    const NOW: &str = "2026-12-23T12:00:00.000000000Z";
    const LATER: &str = "2026-12-23T13:00:00.000000000Z";

    fn meta() -> ExportMeta {
        ExportMeta {
            exported_at: "2026-12-23T14:00:00Z".to_string(),
        }
    }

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

    /// Сид с цепочкой замещения и sentinel-архивацией — полный канон.
    fn seeded() -> (V2Store, String, String, String) {
        let mut store = V2Store::new();
        let first = store
            .store(input("rek", "ООО Ромашка, ИНН 7700000000"), NOW)
            .unwrap();
        let StoreOutcome::Inserted { id: first_id } = first else {
            panic!("expected insert");
        };
        let second = store
            .store(
                input("rek", "ООО Ромашка переименовано в ООО Хризантема"),
                LATER,
            )
            .unwrap();
        let StoreOutcome::Superseded { id: second_id, .. } = second else {
            panic!("expected supersession");
        };
        let archived = store.store(input("chat", "шум переписки"), NOW).unwrap();
        let archived_id = match archived {
            StoreOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        store
            .archive(std::slice::from_ref(&archived_id), LATER)
            .unwrap();
        (store, first_id, second_id, archived_id)
    }

    /// Envelope без служебных полей времени — норма round-trip-сравнения
    /// (семантика, не байтовая форма, §5).
    fn comparable(json: &str) -> Envelope {
        let mut doc = parse_envelope(json).expect("re-export parses");
        doc.exported_at = String::new();
        doc
    }

    #[test]
    fn round_trip_restores_equivalent_state() {
        let (store, first_id, second_id, archived_id) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();

        let mut restored = V2Store::new();
        let report = import_envelope(&mut restored, &exported, NOW).unwrap();
        assert_eq!(report.records_inserted, 3);
        assert_eq!(report.edges_restored, 2, "supersession + sentinel");

        // Дифф состояния: re-export совпадает modulo exported_at.
        let re_exported = export_envelope(&restored, &EnvelopeFilter::default(), &meta()).unwrap();
        assert_eq!(comparable(&exported), comparable(&re_exported));

        // Инварианты канона восстановлены: предикаты §4 и цепочки.
        assert_eq!(restored.count(), 3);
        assert_eq!(restored.live_edge_count(), 1);
        assert_eq!(restored.sentinel_edge_count(), 1);
        assert!(restored.is_superseded(&first_id));
        assert_eq!(restored.projection(&first_id), Some(second_id.clone()));
        assert!(restored.is_archived(&archived_id));
        assert_eq!(
            restored.projection(&archived_id),
            Some(ARCHIVED_SENTINEL.into())
        );
        assert_eq!(
            restored.head_for("rek", None).unwrap().id,
            second_id,
            "чтение по ключу ведёт к преемнику"
        );
        assert_eq!(restored.head_for("chat", None), None, "архивная не видна");
    }

    #[test]
    fn import_is_idempotent() {
        let (store, _, _, _) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();

        let mut restored = V2Store::new();
        import_envelope(&mut restored, &exported, NOW).unwrap();
        let before = format!("{:?}", restored);

        let report = import_envelope(&mut restored, &exported, NOW).unwrap();
        assert_eq!(report.records_inserted, 0);
        assert_eq!(report.records_skipped, 3);
        assert_eq!(report.edges_restored, 0);
        assert_eq!(report.edges_skipped, 2);
        assert_eq!(
            before,
            format!("{:?}", restored),
            "повторный импорт — no-op"
        );
        assert_eq!(restored.count(), 3);
    }

    #[test]
    fn import_merges_into_nonempty_store() {
        // Частичное пересечение по id: существующие пропускаются, новые
        // вставляются, локальный канон не тронут; повтор слияния стабилен.
        let mut source = V2Store::new();
        source.store(input("shared", "общая"), NOW).unwrap();
        source
            .store(input("extra", "только из envelope"), NOW)
            .unwrap();
        let exported = export_envelope(&source, &EnvelopeFilter::default(), &meta()).unwrap();

        let mut target = V2Store::new();
        target.store(input("shared", "общая"), NOW).unwrap();
        target.store(input("local", "локальная"), LATER).unwrap();

        let report = import_envelope(&mut target, &exported, NOW).unwrap();
        assert_eq!(report.records_inserted, 1);
        assert_eq!(report.records_skipped, 1, "пересечение по id — no-op");
        assert_eq!(target.count(), 3);
        assert!(target.head_for("local", None).is_some());
        assert_eq!(
            target.head_for("shared", None).unwrap().content,
            "общая",
            "существующая запись не перезаписана"
        );

        let again = import_envelope(&mut target, &exported, NOW).unwrap();
        assert_eq!(again.records_inserted, 0);
        assert_eq!(again.records_skipped, 2);
        assert_eq!(target.count(), 3);
    }

    #[test]
    fn filters_match_wit_export_filter_semantics() {
        let mut store = V2Store::new();
        let mut legal = input("rek", "legal romashka");
        legal.namespace = Some("legal".to_string());
        legal.session_id = Some("s1".to_string());
        store.store(legal, NOW).unwrap();
        let mut ops = input("ops", "ops note");
        ops.category = Category::Daily;
        store.store(ops, LATER).unwrap();
        let mut qa = input("qa", "qa reflection");
        qa.category = Category::Custom("qa-reflection".to_string());
        store.store(qa, LATER).unwrap();

        let legal_doc = export_envelope(
            &store,
            &EnvelopeFilter {
                namespace: Some("legal".to_string()),
                ..EnvelopeFilter::default()
            },
            &meta(),
        )
        .unwrap();
        let legal = parse_envelope(&legal_doc).unwrap();
        assert_eq!(legal.records.len(), 1);
        assert_eq!(legal.records[0].key, "rek");
        assert_eq!(legal.filter.namespace.as_deref(), Some("legal"));

        let daily = export_envelope(
            &store,
            &EnvelopeFilter {
                category: Some(Category::Daily),
                ..EnvelopeFilter::default()
            },
            &meta(),
        )
        .unwrap();
        assert_eq!(parse_envelope(&daily).unwrap().records.len(), 1);

        let custom_doc = export_envelope(
            &store,
            &EnvelopeFilter {
                category: Some(Category::Custom("qa-reflection".to_string())),
                ..EnvelopeFilter::default()
            },
            &meta(),
        )
        .unwrap();
        let custom_parsed = parse_envelope(&custom_doc).unwrap();
        assert_eq!(custom_parsed.records.len(), 1);
        assert_eq!(custom_parsed.records[0].category, "custom:qa-reflection");

        let session = export_envelope(
            &store,
            &EnvelopeFilter {
                session_id: Some("s1".to_string()),
                ..EnvelopeFilter::default()
            },
            &meta(),
        )
        .unwrap();
        assert_eq!(parse_envelope(&session).unwrap().records.len(), 1);

        let since_later = export_envelope(
            &store,
            &EnvelopeFilter {
                since: Some(LATER.to_string()),
                ..EnvelopeFilter::default()
            },
            &meta(),
        )
        .unwrap();
        let since_parsed = parse_envelope(&since_later).unwrap();
        assert_eq!(since_parsed.records.len(), 2);
        assert!(
            since_parsed
                .records
                .iter()
                .all(|record| record.recorded_at == LATER)
        );
    }

    #[test]
    fn sentinel_survives_export_and_import() {
        let (store, _, _, archived_id) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();
        let doc = parse_envelope(&exported).unwrap();
        let archived = doc
            .records
            .iter()
            .find(|record| record.id == archived_id)
            .expect("архивная запись вывозится");
        assert_eq!(
            archived.superseded_by.as_deref(),
            Some(ARCHIVED_SENTINEL),
            "sentinel вывозится как есть (мисрид-различие §4)"
        );

        let mut restored = V2Store::new();
        import_envelope(&mut restored, &exported, NOW).unwrap();
        assert_eq!(restored.sentinel_edge_count(), 1);
        assert!(restored.is_archived(&archived_id));
        assert_eq!(restored.live_record_count(), 1);
    }

    #[test]
    fn unknown_schema_version_is_an_honest_refusal() {
        let (store, _, _, _) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();
        let bumped = exported.replace("\"schema_version\":1", "\"schema_version\":2");
        let mut restored = V2Store::new();
        let error = import_envelope(&mut restored, &bumped, NOW).unwrap_err();
        assert_eq!(error, EnvelopeError::UnsupportedSchemaVersion(2));
        assert_eq!(restored.count(), 0, "отказ не оставляет частичного импорта");
    }

    #[test]
    fn wrong_marker_is_refused() {
        let (store, _, _, _) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();
        let wrong = exported.replace(ENVELOPE_MARKER, "zeroclaw.memory.v1");
        let mut restored = V2Store::new();
        let error = import_envelope(&mut restored, &wrong, NOW).unwrap_err();
        assert_eq!(
            error,
            EnvelopeError::WrongMarker("zeroclaw.memory.v1".to_string())
        );
    }

    #[test]
    fn corrupt_or_incomplete_envelope_is_refused() {
        let mut restored = V2Store::new();
        let error = import_envelope(&mut restored, "not json", NOW).unwrap_err();
        assert!(matches!(error, EnvelopeError::InvalidJson(_)));

        let (store, _, _, _) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();
        let no_records = exported.replace("\"records\":[", "\"records_missing\":[");
        let error = import_envelope(&mut restored, &no_records, NOW).unwrap_err();
        assert!(matches!(error, EnvelopeError::InvalidJson(_)));
        assert_eq!(restored.count(), 0);
    }

    #[test]
    fn bad_category_importance_and_conflict_are_refused_before_mutation() {
        let (store, _, second_id, _) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();

        let bad_category = exported.replace("\"category\":\"core\"", "\"category\":\"weird\"");
        let mut restored = V2Store::new();
        let error = import_envelope(&mut restored, &bad_category, NOW).unwrap_err();
        assert_eq!(error, EnvelopeError::UnknownCategory("weird".to_string()));
        assert_eq!(restored.count(), 0);

        // Importance вне диапазона — честный отказ до мутации.
        let mut rich_store = V2Store::new();
        let mut rich = input("k", "v");
        rich.importance = Some(0.7);
        rich_store.store(rich, NOW).unwrap();
        let rich_json = export_envelope(&rich_store, &EnvelopeFilter::default(), &meta()).unwrap();
        let corrupted = rich_json.replace("\"importance\":0.7", "\"importance\":1.5");
        let error = import_envelope(&mut restored, &corrupted, NOW).unwrap_err();
        assert_eq!(error, EnvelopeError::ImportanceOutOfRange);
        assert_eq!(restored.count(), 0);

        // Конфликт живых голов: в стор с живой головой того же ключа (чужой
        // id) импортируем envelope, где голова цепочки "rek" — её преемник.
        let mut occupied = V2Store::new();
        let foreign = occupied.store(input("rek", "чужая голова"), LATER).unwrap();
        let StoreOutcome::Inserted { id: foreign_id } = foreign else {
            panic!("expected insert");
        };
        assert_ne!(foreign_id, second_id);
        let error = import_envelope(&mut occupied, &exported, NOW).unwrap_err();
        assert_eq!(
            error,
            EnvelopeError::LiveHeadConflict {
                key: "rek".to_string(),
                agent_id: None,
                existing_id: foreign_id.clone(),
                imported_id: second_id.clone(),
            }
        );
        // Отказ двухфазный: чужая голова цела, ничего не вставлено.
        assert_eq!(occupied.count(), 1);
        assert_eq!(
            occupied.head_for("rek", None).unwrap().content,
            "чужая голова"
        );
    }

    #[test]
    fn filtered_export_keeps_projection_edges_and_recall_stays_safe() {
        // Фильтрованный envelope несёт проекцию за пределы фильтра
        // (преемник выброшен фильтром) — ребро сохраняется как есть,
        // recall на таком канале отбрасывает матч, а не падает.
        let mut store = V2Store::new();
        let first = store.store(input("rek", "ромашка v1"), NOW).unwrap();
        let StoreOutcome::Inserted { id: first_id } = first else {
            panic!("expected insert");
        };
        let mut second = input("rek", "ромашка v2");
        second.category = Category::Daily;
        let second_outcome = store.store(second, LATER).unwrap();
        let StoreOutcome::Superseded { id: second_id, .. } = second_outcome else {
            panic!("expected supersession");
        };

        let core_only = export_envelope(
            &store,
            &EnvelopeFilter {
                category: Some(Category::Core),
                ..EnvelopeFilter::default()
            },
            &meta(),
        )
        .unwrap();
        let doc = parse_envelope(&core_only).unwrap();
        assert_eq!(doc.records.len(), 1);
        assert_eq!(
            doc.records[0].superseded_by.as_deref(),
            Some(second_id.as_str())
        );

        let mut restored = V2Store::new();
        import_envelope(&mut restored, &core_only, NOW).unwrap();
        assert_eq!(restored.live_edge_count(), 1, "ребро сохранено");
        let hits = crate::recall::recall(
            &restored,
            &crate::recall::RecallQuery {
                query: "ромашка",
                limit: 10,
                ..crate::recall::RecallQuery::default()
            },
        );
        assert!(
            hits.is_empty(),
            "голова за пределами импорта: матч отброшен, не panic (id {first_id})"
        );
    }

    #[test]
    fn export_orders_by_recorded_at() {
        let (store, _, _, _) = seeded();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();
        let doc = parse_envelope(&exported).unwrap();
        assert!(
            doc.records
                .windows(2)
                .all(|pair| pair[0].recorded_at <= pair[1].recorded_at),
            "§5: записи по возрастанию recorded_at"
        );
        assert_eq!(doc.source.store, STORE_NAME);
        assert_eq!(doc.source.engine, PLUGIN_NAME);
        assert_eq!(doc.source.engine_version, PLUGIN_VERSION);
        assert_eq!(doc.envelope, ENVELOPE_MARKER);
        assert_eq!(doc.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn imported_ids_keep_new_records_unique() {
        // seq подтягивается за импортированными id: запись после импорта
        // при той же метке времени не коллидирует с импортированной.
        let mut store = V2Store::new();
        store.store(input("k", "v1"), NOW).unwrap();
        let exported = export_envelope(&store, &EnvelopeFilter::default(), &meta()).unwrap();

        let mut restored = V2Store::new();
        import_envelope(&mut restored, &exported, NOW).unwrap();
        let outcome = restored.store(input("k2", "v2"), NOW).unwrap();
        let StoreOutcome::Inserted { id } = outcome else {
            panic!("expected insert");
        };
        assert!(restored.record(&id).is_some());
        assert_eq!(restored.count(), 2);
    }
}
