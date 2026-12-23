//! Интеграционный round-trip envelope через публичное API гостя (сторя 10-4-3).
//!
//! Surface-отклонение: WIT memory-world не имеет import-операции (AD-3
//! запрещает расширение ABI), поэтому перенос прогоняется хост-тестом через
//! store-API пакета — envelope проходит полный путь «экземпляр движка →
//! JSON-документ → другой экземпляр», как при миграции между инстансами.

use zeroclaw_memory_v2::envelope::{
    Envelope, EnvelopeFilter, ExportMeta, export_envelope, import_envelope, parse_envelope,
};
use zeroclaw_memory_v2::store::{Category, StoreInput, StoreOutcome, V2Store};

const T0: &str = "2026-12-23T10:00:00.000000000Z";
const T1: &str = "2026-12-23T11:00:00.000000000Z";
const T2: &str = "2026-12-23T12:00:00.000000000Z";

fn input(key: &str, content: &str, category: Category) -> StoreInput {
    StoreInput {
        key: key.to_string(),
        content: content.to_string(),
        category,
        session_id: None,
        namespace: None,
        importance: None,
        agent_alias: Some("clamps".to_string()),
        agent_id: Some("433553630".to_string()),
    }
}

fn meta() -> ExportMeta {
    ExportMeta {
        exported_at: "2026-12-23T13:00:00Z".to_string(),
    }
}

fn comparable(json: &str) -> Envelope {
    let mut doc = parse_envelope(json).expect("envelope parses");
    doc.exported_at.clear();
    doc
}

/// Полный перенос между двумя экземплярами движка: сид с цепочкой
/// замещения, sentinel-архивацией и кастомной категорией → export →
/// ОЧИСТКА (новый экземпляр) → import → re-export; дифф envelope пуст.
#[test]
fn store_to_store_migration_round_trip() {
    let mut source = V2Store::new();
    source
        .store(
            input("rek", "ООО Ромашка, ИНН 7700000000", Category::Core),
            T0,
        )
        .unwrap();
    let second = source
        .store(
            input(
                "rek",
                "ООО Ромашка переименовано в ООО Хризантема",
                Category::Core,
            ),
            T1,
        )
        .unwrap();
    let StoreOutcome::Superseded { id: head_id, .. } = second else {
        panic!("expected supersession");
    };
    let archived = source
        .store(input("chat", "шум переписки", Category::Conversation), T0)
        .unwrap();
    let archived_id = match archived {
        StoreOutcome::Inserted { id } => id,
        _ => panic!("expected insert"),
    };
    source
        .archive(std::slice::from_ref(&archived_id), T1)
        .unwrap();
    source
        .store(
            input(
                "qa",
                "QA-reflection: recall ответил неточно",
                Category::Custom("qa-reflection".to_string()),
            ),
            T2,
        )
        .unwrap();

    let document = export_envelope(&source, &EnvelopeFilter::default(), &meta()).unwrap();

    // Миграция: документ переносится между инстансами как единый артефакт.
    let mut target = V2Store::new();
    let report = import_envelope(&mut target, &document, T2).unwrap();
    assert_eq!(report.records_inserted, 4);
    assert_eq!(report.edges_restored, 2);

    let re_exported = export_envelope(&target, &EnvelopeFilter::default(), &meta()).unwrap();
    assert_eq!(comparable(&document), comparable(&re_exported));

    // Повторный импорт того же документа — no-op (идемпотентность §5).
    let again = import_envelope(&mut target, &document, T2).unwrap();
    assert_eq!(again.records_inserted, 0);
    assert_eq!(again.edges_restored, 0);
    assert_eq!(
        comparable(&document),
        comparable(&export_envelope(&target, &EnvelopeFilter::default(), &meta()).unwrap())
    );

    // Чтение на целевой стороне ведёт себя как на источнике.
    assert_eq!(
        target.head_for("rek", Some("433553630")).unwrap().id,
        head_id
    );
    assert!(target.is_archived(&archived_id));
    assert_eq!(target.live_record_count(), 2);
}
