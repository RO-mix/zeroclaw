//! T-case harness (story 10-4-4, CAP-4): сравнение движка v2 с прод-движком
//! sqlite на юридических T-кейсах контура. Один датасет, три колонки:
//! v1-default (prod sqlite, search_mode=hybrid, NoopEmbedding → keyword-путь,
//! агентская семантика store = upsert),
//! v1-chain (prod sqlite + search_mode=chain + chain_recall_enabled,
//! замещение через `supersede_for_agent` — аналог consolidation/ратификации),
//! v2 (ядро `zeroclaw_memory_v2`, rlib; кодопуть WASM-гостя, e2e через
//! WasmMemory покрыт сторей 10-3-2/10-4-2).
//!
//! Тест ассертит детерминированные ожидания и печатает метрики
//! (`METRIC`-строки, `cargo test -- --nocapture`) для отчёта
//! `_bmad-output/implementation-artifacts/memory-v2-tcase-report.md`.
//! LLM не вызывается: стоимость и недетерминизм модели вне сравнения
//! движков (методика 10-4-4, экстракция — ядро по AD-2).

use std::time::Instant;

use zeroclaw_api::memory_traits::{ExportFilter as V1ExportFilter, Memory, MemoryCategory};
use zeroclaw_config::schema::SearchMode;
use zeroclaw_memory::sqlite::SqliteMemory;
use zeroclaw_providers::embedding::NoopEmbedding;

use zeroclaw_memory_v2::envelope::{EnvelopeFilter, ExportMeta, export_envelope};
use zeroclaw_memory_v2::qa::{QaReflection, format_qa_reflection, parse_qa_reflection};
use zeroclaw_memory_v2::recall::{
    self, ExportFilter as V2ExportFilter, RecallQuery, recall as v2_recall,
};
use zeroclaw_memory_v2::store::{Category, StoreInput, StoreOutcome, V2Store};

/// RFC 3339 метка i-й операции: детерминированные метки, растущие по минуте.
/// Контракт: i < 60 (поле минут двузначное).
fn ts(i: u32) -> String {
    assert!(i < 60, "ts(): minute field overflows at i >= 60");
    format!("2026-12-23T10:{i:02}:00Z")
}

/// Запись канона v2.
fn v2_input(
    key: &str,
    content: &str,
    category: Category,
    session_id: Option<&str>,
    namespace: Option<&str>,
    importance: Option<f64>,
) -> StoreInput {
    StoreInput {
        key: key.to_string(),
        content: content.to_string(),
        category,
        session_id: session_id.map(str::to_string),
        namespace: namespace.map(str::to_string),
        importance,
        agent_alias: None,
        agent_id: None,
    }
}

struct Dataset {
    romashka: &'static str,
    gk303: &'static str,
    fns_old: &'static str,
    fns_new: &'static str,
    qa_old: String,
    qa_new: String,
    a40_msg1: &'static str,
    a40_msg2: &'static str,
    ops_deploy: &'static str,
    journal: &'static str,
}

/// Юридический датасет контура: реквизиты, норма (ст. 303 ГК РФ), факт ФНС,
/// QA-reflection, дело А40 (две session-записи), ops/daily плоскости.
fn dataset() -> Dataset {
    Dataset {
        romashka: "ООО Ромашка, ИНН 7700000000, ОГРН 1027700000000, г. Москва",
        gk303: "ст. 303 ГК РФ — встречное исполнение обязательства: право приостановить исполнение до предоставления встречного исполнения",
        fns_old: "Срок ответа ФНС на уведомление по общему правилу — 30 дней",
        fns_new: "Срок ответа ФНС на уведомление — 20 дней (изменение 2026)",
        qa_old: format_qa_reflection(&QaReflection {
            question: "Срок ответа ФНС на уведомление?".to_string(),
            answer: "30 дней".to_string(),
            predicted: Some("запрос уйдёт за 5 дней".to_string()),
            observed: None,
        }),
        qa_new: format_qa_reflection(&QaReflection {
            question: "Срок ответа ФНС на уведомление?".to_string(),
            answer: "20 дней".to_string(),
            predicted: Some("запрос уйдёт за 5 дней".to_string()),
            observed: Some("ушёл за 12 дней, прогноз неверен".to_string()),
        }),
        a40_msg1: "Дело А40-123456/2026: клиент просит отсрочку исполнения",
        a40_msg2: "Дело А40-123456/2026: готовим возражения на отзыв оппонента",
        ops_deploy: "legalplat: плановый деплой в субботу 02:00",
        journal: "legalplat дневник: 12-й день витка",
    }
}

/// Засев v2: тот же датасет и ключи; возвращает стор после supersession,
/// QA-обновления, agent-scoped близнеца и sentinel-архивации msg1.
fn seed_v2(data: &Dataset) -> V2Store {
    let mut store = V2Store::new();
    let ops = [
        v2_input(
            "rek:romashka",
            data.romashka,
            Category::Core,
            None,
            Some("legal"),
            Some(0.9),
        ),
        v2_input("gk:303", data.gk303, Category::Core, None, None, None),
        v2_input(
            "fns:srok-otveta",
            data.fns_old,
            Category::Core,
            None,
            Some("legal"),
            None,
        ),
        v2_input(
            "qa:fns-srok",
            &data.qa_old,
            Category::Custom("qa-reflection".to_string()),
            None,
            None,
            None,
        ),
        v2_input(
            "case:a40-msg1",
            data.a40_msg1,
            Category::Conversation,
            Some("s1"),
            None,
            None,
        ),
        v2_input(
            "case:a40-msg2",
            data.a40_msg2,
            Category::Conversation,
            Some("s1"),
            None,
            None,
        ),
        v2_input(
            "ops:deploy",
            data.ops_deploy,
            Category::Daily,
            None,
            Some("ops"),
            None,
        ),
        v2_input(
            "daily:journal",
            data.journal,
            Category::Daily,
            None,
            None,
            None,
        ),
    ];
    for (i, input) in ops.into_iter().enumerate() {
        let outcome = store.store(input, &ts(i as u32)).expect("seed v2");
        assert!(matches!(outcome, StoreOutcome::Inserted { .. }));
    }
    // Supersession факта: тот же ключ — WORM-цепочка.
    let outcome = store
        .store(
            v2_input(
                "fns:srok-otveta",
                data.fns_new,
                Category::Core,
                None,
                Some("legal"),
                None,
            ),
            &ts(8),
        )
        .expect("supersede v2");
    assert!(matches!(outcome, StoreOutcome::Superseded { .. }));
    // QA-reflection: наблюдение дописано — той же механикой замещения.
    let outcome = store
        .store(
            v2_input(
                "qa:fns-srok",
                &data.qa_new,
                Category::Custom("qa-reflection".to_string()),
                None,
                None,
                None,
            ),
            &ts(9),
        )
        .expect("qa update v2");
    assert!(matches!(outcome, StoreOutcome::Superseded { .. }));
    // Agent-scoped близнец ключа (изоляция по agent_id).
    let mut scoped = v2_input(
        "rek:romashka",
        "agent-private romashka note",
        Category::Core,
        None,
        None,
        None,
    );
    scoped.agent_id = Some("tc".to_string());
    store.store(scoped, &ts(10)).expect("scoped v2");

    // Retention-архивация разговорной плоскости: sentinel-ребро (§4 схемы).
    let a40_msg1_id = store
        .head_for("case:a40-msg1", None)
        .expect("a40-msg1 head")
        .id
        .clone();
    assert_eq!(
        store
            .archive(std::slice::from_ref(&a40_msg1_id), &ts(11))
            .unwrap(),
        1
    );

    // Инварианты канона после засева: 11 записей, 2 живых ребра, 1 sentinel.
    assert_eq!(store.count(), 11, "канон: 8 seed + 2 преемника + 1 scoped");
    assert_eq!(store.live_edge_count(), 2, "fns + qa");
    assert_eq!(store.sentinel_edge_count(), 1);
    store
}

struct V1Seed {
    a40_msg1_id: String,
    tc_uuid: String,
}

async fn v1_store(
    mem: &SqliteMemory,
    tc: &str,
    key: &str,
    content: &str,
    category: MemoryCategory,
    session: Option<&str>,
    ns: Option<&str>,
    imp: Option<f64>,
) {
    mem.store_with_agent(key, content, category, session, ns, imp, Some(tc))
        .await
        .unwrap();
}

/// Засев v1 под агентом tc. `chain_semantics`: замещение как у
/// consolidation/ратификации (преемник — новая строка под новым ключом,
/// старая замыкается через `supersede_for_agent`); иначе — агентский upsert.
async fn seed_v1(mem: &SqliteMemory, data: &Dataset, chain_semantics: bool) -> V1Seed {
    let tc_uuid = mem.ensure_agent_uuid("tc").await.unwrap();
    let tc = tc_uuid.as_str();
    v1_store(
        mem,
        tc,
        "rek:romashka",
        data.romashka,
        MemoryCategory::Core,
        None,
        Some("legal"),
        Some(0.9),
    )
    .await;
    v1_store(
        mem,
        tc,
        "gk:303",
        data.gk303,
        MemoryCategory::Core,
        None,
        None,
        None,
    )
    .await;
    v1_store(
        mem,
        tc,
        "fns:srok-otveta",
        data.fns_old,
        MemoryCategory::Core,
        None,
        Some("legal"),
        None,
    )
    .await;
    v1_store(
        mem,
        tc,
        "qa:fns-srok",
        &data.qa_old,
        MemoryCategory::Custom("qa-reflection".to_string()),
        None,
        None,
        None,
    )
    .await;
    v1_store(
        mem,
        tc,
        "case:a40-msg1",
        data.a40_msg1,
        MemoryCategory::Conversation,
        Some("s1"),
        None,
        None,
    )
    .await;
    v1_store(
        mem,
        tc,
        "case:a40-msg2",
        data.a40_msg2,
        MemoryCategory::Conversation,
        Some("s1"),
        None,
        None,
    )
    .await;
    v1_store(
        mem,
        tc,
        "ops:deploy",
        data.ops_deploy,
        MemoryCategory::Daily,
        None,
        Some("ops"),
        None,
    )
    .await;
    v1_store(
        mem,
        tc,
        "daily:journal",
        data.journal,
        MemoryCategory::Daily,
        None,
        None,
        None,
    )
    .await;

    if chain_semantics {
        // В v1 преемник не может взять тот же (agent, key): upsert
        // перезаписал бы старую строку. Преемник — новая строка, ребро —
        // supersede_for_agent (тот же приём, что у consolidation).
        v1_store(
            mem,
            tc,
            "fns:srok-otveta#2026",
            data.fns_new,
            MemoryCategory::Core,
            None,
            Some("legal"),
            None,
        )
        .await;
        let fns_old_id = mem
            .get_for_agent("fns:srok-otveta", &tc_uuid)
            .await
            .unwrap()
            .expect("fns seed")
            .id;
        mem.supersede_for_agent(&[fns_old_id], "fns:srok-otveta#2026", &tc_uuid)
            .await
            .unwrap();
        // QA-наблюдение: той же механикой.
        v1_store(
            mem,
            tc,
            "qa:fns-srok#2026",
            &data.qa_new,
            MemoryCategory::Custom("qa-reflection".to_string()),
            None,
            None,
            None,
        )
        .await;
        let qa_old_id = mem
            .get_for_agent("qa:fns-srok", &tc_uuid)
            .await
            .unwrap()
            .expect("qa seed")
            .id;
        mem.supersede_for_agent(&[qa_old_id], "qa:fns-srok#2026", &tc_uuid)
            .await
            .unwrap();
    } else {
        // Агентский путь v1: тот же (agent, key) — upsert, старая версия
        // факта уничтожается без следа.
        v1_store(
            mem,
            tc,
            "fns:srok-otveta",
            data.fns_new,
            MemoryCategory::Core,
            None,
            Some("legal"),
            None,
        )
        .await;
        v1_store(
            mem,
            tc,
            "qa:fns-srok",
            &data.qa_new,
            MemoryCategory::Custom("qa-reflection".to_string()),
            None,
            None,
            None,
        )
        .await;
    }

    let a40_msg1_id = mem
        .get_for_agent("case:a40-msg1", &tc_uuid)
        .await
        .unwrap()
        .expect("a40-msg1")
        .id;
    V1Seed {
        a40_msg1_id,
        tc_uuid,
    }
}

/// Retention-архивация одной строки v1 тем же механизмом, что hygiene.rs:
/// `UPDATE memories SET superseded_by = '__archived__'`.
async fn archive_via_sentinel(workspace: &std::path::Path, id: &str) {
    let path = workspace.join("memory").join("brain.db");
    let conn = rusqlite::Connection::open(&path).expect("open v1 db for archive");
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    conn.execute(
        "UPDATE memories SET superseded_by = '__archived__' WHERE id = ?1 AND superseded_by IS NULL",
        [id],
    )
    .expect("archive via sentinel");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tcase_comparison() {
    let data = dataset();

    // ── Колонка v2 (ядро пакета, rlib) ──────────────────────────────────
    let v2 = seed_v2(&data);

    // ── Колонки v1 (прод sqlite: default и chain) ───────────────────────
    let tmp_default = tempfile::TempDir::new().unwrap();
    let v1_default = SqliteMemory::new("tc", tmp_default.path()).unwrap();
    let seed_default = seed_v1(&v1_default, &data, false).await;
    archive_via_sentinel(tmp_default.path(), &seed_default.a40_msg1_id).await;

    let tmp_chain = tempfile::TempDir::new().unwrap();
    let v1_chain = SqliteMemory::with_embedder(
        "tc",
        tmp_chain.path(),
        std::sync::Arc::new(NoopEmbedding),
        0.7,
        0.3,
        10_000,
        None,
        SearchMode::Chain,
    )
    .unwrap()
    .with_chain_recall_enabled(true);
    let seed_chain = seed_v1(&v1_chain, &data, true).await;
    archive_via_sentinel(tmp_chain.path(), &seed_chain.a40_msg1_id).await;

    let metric = |line: &str| println!("METRIC {line}");

    // ── TC-01..03: реквизиты и нормы (keyword recall, top-3) ────────────
    keyword_case(
        &metric,
        "TC-01",
        "инн 7700000000",
        "rek:romashka",
        &v2,
        &v1_default,
        &v1_chain,
    )
    .await;
    keyword_case(
        &metric,
        "TC-02",
        "встречное исполнение обязательства",
        "gk:303",
        &v2,
        &v1_default,
        &v1_chain,
    )
    .await;
    keyword_case(
        &metric,
        "TC-03",
        "ст. 303 ГК РФ",
        "gk:303",
        &v2,
        &v1_default,
        &v1_chain,
    )
    .await;

    // ── TC-04: recall после замещения по новым терминам ─────────────────
    // Все три колонки должны найти живую версию факта.
    let q = "срок ответа ФНС 20 дней";
    let v2_hits = v2_recall(
        &v2,
        &RecallQuery {
            query: q,
            limit: 5,
            ..RecallQuery::default()
        },
    );
    let v2_fns = v2_hits
        .iter()
        .find(|h| h.record.key == "fns:srok-otveta")
        .expect("TC-04 v2 fns head");
    assert!(
        v2_fns.record.content.contains("20 дней"),
        "TC-04 v2: голова несёт новую правду"
    );
    let d = v1_default.recall(q, 5, None, None, None).await.unwrap();
    assert!(
        d.iter()
            .any(|h| h.key == "fns:srok-otveta" && h.content.contains("20 дней")),
        "TC-04 v1-default"
    );
    let c = v1_chain.recall(q, 5, None, None, None).await.unwrap();
    assert!(
        c.iter().any(|h| h.content.contains("20 дней")),
        "TC-04 v1-chain: преемник"
    );
    metric("TC-04|recall-new-terms|v2=hit(head)|v1-default=hit(upsert)|v1-chain=hit(successor)");

    // ── TC-05: recall по СТАРОМУ содержимому замещённого факта ──────────
    // Критерий 10-4-4: recall по старому ключу должен вести к преемнику.
    let q = "срок ответа ФНС 30 дней";
    let v2_hits = v2_recall(
        &v2,
        &RecallQuery {
            query: q,
            limit: 5,
            ..RecallQuery::default()
        },
    );
    let v2_fns = v2_hits
        .iter()
        .find(|h| h.record.key == "fns:srok-otveta")
        .expect("TC-05 v2: развёртка к голове");
    assert!(v2_fns.expanded, "TC-05 v2: матч был на предшественнике");
    assert!(
        v2_fns.record.content.contains("20 дней"),
        "TC-05 v2: выдача — преемник"
    );
    let d = v1_default.recall(q, 5, None, None, None).await.unwrap();
    assert!(
        d.iter().all(|h| !h.content.contains("30 дней")),
        "TC-05 v1-default: upsert уничтожил историю — преемника по старым терминам нет"
    );
    let c = v1_chain.recall(q, 5, None, None, None).await.unwrap();
    assert!(
        c.iter().any(|h| h.content.contains("20 дней")),
        "TC-05 v1-chain: развёртка цепочки к преемнику"
    );
    metric(
        "TC-05|recall-superseded-content|v2=hit(expanded-to-head)|v1-default=MISS(history-destroyed)|v1-chain=hit(expanded)",
    );

    // ── TC-06: get по ключу после замещения ─────────────────────────────
    let v2_head = v2.head_for("fns:srok-otveta", None).expect("TC-06 v2 head");
    assert!(
        v2_head.content.contains("20 дней"),
        "TC-06 v2: ключ ведёт к преемнику"
    );
    let d = v1_default
        .get("fns:srok-otveta")
        .await
        .unwrap()
        .expect("TC-06 v1-default");
    assert!(
        d.content.contains("20 дней"),
        "TC-06 v1-default: upsert — ключ несёт новое"
    );
    let c = v1_chain
        .get("fns:srok-otveta")
        .await
        .unwrap()
        .expect("TC-06 v1-chain");
    assert!(
        c.content.contains("30 дней") && c.superseded_by.is_some(),
        "TC-06 v1-chain: get отдаёт ЗАМЕЩЁННУЮ строку (фильтра superseded_by нет) — stale read"
    );
    metric("TC-06|get-after-supersession|v2=head(20d)|v1-default=new(20d)|v1-chain=STALE(30d)");

    // ── TC-07: namespace-изоляция в recall ──────────────────────────────
    let v2_ns = v2_recall(
        &v2,
        &RecallQuery {
            query: "деплой",
            limit: 5,
            namespace: Some("default"),
            ..RecallQuery::default()
        },
    );
    assert!(
        v2_ns.is_empty(),
        "TC-07 v2: namespaced recall не течёт из ops"
    );
    let v2_ops = v2_recall(
        &v2,
        &RecallQuery {
            query: "деплой",
            limit: 5,
            namespace: Some("ops"),
            ..RecallQuery::default()
        },
    );
    assert_eq!(v2_ops.len(), 1, "TC-07 v2: ops-скоуп видит запись");
    let d = v1_default
        .recall("деплой", 5, None, None, None)
        .await
        .unwrap();
    assert_eq!(
        d.len(),
        1,
        "TC-07 v1: recall без ns-фильтра видит ops-запись"
    );
    metric(
        "TC-07|namespace-isolation|v2=filtered(recall_namespaced)|v1=trait-recall-has-no-namespace-filter",
    );

    // ── TC-08: export-фильтр по namespace (оба умеют) ───────────────────
    let v2_export = recall::export(
        &v2,
        &V2ExportFilter {
            namespace: Some("legal"),
            ..V2ExportFilter::default()
        },
    );
    assert!(
        v2_export.iter().all(|r| r.namespace == "legal"),
        "TC-08 v2 export filter"
    );
    assert!(v2_export.iter().any(|r| r.key == "rek:romashka"));
    assert!(
        v2_export
            .iter()
            .any(|r| r.key == "fns:srok-otveta" && r.content.contains("20 дней"))
    );
    let d_export = v1_default
        .export(&V1ExportFilter {
            namespace: Some("legal".to_string()),
            ..V1ExportFilter::default()
        })
        .await
        .unwrap();
    assert!(
        d_export.iter().all(|r| r.namespace == "legal"),
        "TC-08 v1 export filter"
    );
    assert!(d_export.iter().any(|r| r.key == "rek:romashka"));
    metric("TC-08|export-filter-namespace|v2=ok|v1=ok");

    // ── TC-09: session-фильтр ───────────────────────────────────────────
    let v2_s1 = v2_recall(
        &v2,
        &RecallQuery {
            query: "дело А40",
            limit: 5,
            session_id: Some("s1"),
            ..RecallQuery::default()
        },
    );
    assert_eq!(v2_s1.len(), 1, "TC-09 v2: msg1 архивирована, видна msg2");
    assert_eq!(v2_s1[0].record.key, "case:a40-msg2");
    let d_s1 = v1_default
        .recall("дело А40", 5, Some("s1"), None, None)
        .await
        .unwrap();
    assert_eq!(
        d_s1.len(),
        1,
        "TC-09 v1: msg1 архивирована (superseded), видна msg2"
    );
    assert_eq!(d_s1[0].key, "case:a40-msg2");
    metric("TC-09|session-filter|v2=ok|v1=ok");

    // ── TC-10: архивная запись — recall/get ─────────────────────────────
    let v2_arch = v2_recall(
        &v2,
        &RecallQuery {
            query: "отсрочку",
            limit: 5,
            ..RecallQuery::default()
        },
    );
    assert!(v2_arch.is_empty(), "TC-10 v2: архивная не всплывает");
    assert!(
        v2.head_for("case:a40-msg1", None).is_none(),
        "TC-10 v2: get архивной — None"
    );
    let d_arch = v1_default
        .recall("отсрочку", 5, None, None, None)
        .await
        .unwrap();
    assert!(d_arch.is_empty(), "TC-10 v1: recall фильтрует superseded");
    let d_get = v1_default
        .get("case:a40-msg1")
        .await
        .unwrap()
        .expect("TC-10 v1 get");
    assert_eq!(
        d_get.superseded_by.as_deref(),
        Some("__archived__"),
        "TC-10 v1: get отдаёт архивную строку"
    );
    metric(
        "TC-10|archive-recall-get|v2=recall-miss+get-none|v1=recall-miss+get-STALE-archived-row",
    );

    // ── TC-11: QA-reflection — запись/извлечение ────────────────────────
    let v2_qa = v2_recall(
        &v2,
        &RecallQuery {
            query: "запрос уйдёт",
            limit: 5,
            ..RecallQuery::default()
        },
    );
    assert_eq!(v2_qa.len(), 1, "TC-11 v2: матч по predicted-строке");
    let parsed = parse_qa_reflection(&v2_qa[0].record.content)
        .expect("TC-11 v2: content-конвенция парсится");
    assert_eq!(
        parsed.observed.as_deref(),
        Some("ушёл за 12 дней, прогноз неверен")
    );
    let d_qa = v1_default
        .recall("запрос уйдёт", 5, None, None, None)
        .await
        .unwrap();
    assert_eq!(d_qa.len(), 1, "TC-11 v1: keyword-матч по тем же полям");
    let c_qa = v1_chain
        .recall("запрос уйдёт", 5, None, None, None)
        .await
        .unwrap();
    assert_eq!(c_qa.len(), 1, "TC-11 v1-chain: голова QA-цепочки");
    assert!(
        c_qa[0].content.contains("ушёл за 12 дней"),
        "TC-11 v1-chain: преемник с observed"
    );
    metric(
        "TC-11|qa-reflection|v2=hit+parsed(observed-in-chain)|v1=hit(upsert,old-version-lost)|v1-chain=hit(successor)",
    );

    // ── TC-12: time-only recall ─────────────────────────────────────────
    let v2_recent = v2_recall(
        &v2,
        &RecallQuery {
            query: "*",
            limit: 3,
            ..RecallQuery::default()
        },
    );
    assert_eq!(v2_recent.len(), 3, "TC-12 v2: три свежайшие головы");
    let d_recent = v1_default.recall("*", 3, None, None, None).await.unwrap();
    assert_eq!(d_recent.len(), 3, "TC-12 v1: три свежайшие строки");
    metric("TC-12|time-only-recall|v2=ok|v1=ok");

    // ── TC-13: idempotent store ─────────────────────────────────────────
    let mut v2_idem = V2Store::new();
    v2_idem
        .store(
            v2_input("k", "same", Category::Core, None, None, None),
            &ts(0),
        )
        .unwrap();
    let before = (v2_idem.count(), v2_idem.live_edge_count());
    let outcome = v2_idem
        .store(
            v2_input("k", "same", Category::Core, None, None, None),
            &ts(1),
        )
        .unwrap();
    assert!(
        matches!(outcome, StoreOutcome::Idempotent { .. }),
        "TC-13 v2: no-op"
    );
    assert_eq!(
        (v2_idem.count(), v2_idem.live_edge_count()),
        before,
        "TC-13 v2: канон не растёт"
    );
    let d_before = v1_default.count().await.unwrap();
    v1_store(
        &v1_default,
        &seed_default.tc_uuid,
        "k-idem",
        "same",
        MemoryCategory::Core,
        None,
        None,
        None,
    )
    .await;
    v1_store(
        &v1_default,
        &seed_default.tc_uuid,
        "k-idem",
        "same",
        MemoryCategory::Core,
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        v1_default.count().await.unwrap(),
        d_before + 1,
        "TC-13 v1: upsert не дублирует"
    );
    metric("TC-13|idempotent-store|v2=no-op(WORM)|v1=upsert-no-dup");

    // ── TC-14: agent-scope (уникальность (key, agent)) ──────────────────
    let shared = v2
        .head_for("rek:romashka", None)
        .expect("TC-14 v2 shared head");
    assert_eq!(shared.content, data.romashka);
    let scoped = v2
        .head_for("rek:romashka", Some("tc"))
        .expect("TC-14 v2 scoped head");
    assert_eq!(scoped.content, "agent-private romashka note");
    let d_scoped = v1_default
        .get_for_agent("rek:romashka", &seed_default.tc_uuid)
        .await
        .unwrap()
        .expect("TC-14 v1 scoped");
    assert_eq!(d_scoped.content, data.romashka);
    metric("TC-14|agent-scope|v2=isolated-heads|v1=isolated-rows");

    // ── Латентность: 6 keyword-запросов × 100 повторов ──────────────────
    let queries = [
        "инн 7700000000",
        "встречное исполнение обязательства",
        "ст. 303 ГК РФ",
        "срок ответа ФНС 30 дней",
        "дело А40",
        "запрос уйдёт",
    ];
    let reps = 100u32;
    // Прогрев: первый вызов каждого движка несёт разовые издержки
    // (инициализация FTS/блокировок), без прогрева среднее смещено.
    for q in queries {
        let _ = v2_recall(
            &v2,
            &RecallQuery {
                query: q,
                limit: 5,
                ..RecallQuery::default()
            },
        );
        let _ = v1_default.recall(q, 5, None, None, None).await.unwrap();
        let _ = v1_chain.recall(q, 5, None, None, None).await.unwrap();
    }
    let per_query = |elapsed: std::time::Duration| -> f64 {
        elapsed.as_secs_f64() * 1000.0 / (reps * queries.len() as u32) as f64
    };

    let t0 = Instant::now();
    for _ in 0..reps {
        for q in queries {
            let _ = v2_recall(
                &v2,
                &RecallQuery {
                    query: q,
                    limit: 5,
                    ..RecallQuery::default()
                },
            );
        }
    }
    let v2_ms = per_query(t0.elapsed());

    let t0 = Instant::now();
    for _ in 0..reps {
        for q in queries {
            let _ = v1_default.recall(q, 5, None, None, None).await.unwrap();
        }
    }
    let v1_ms = per_query(t0.elapsed());

    let t0 = Instant::now();
    for _ in 0..reps {
        for q in queries {
            let _ = v1_chain.recall(q, 5, None, None, None).await.unwrap();
        }
    }
    let v1c_ms = per_query(t0.elapsed());

    metric(&format!(
        "LATENCY|recall-avg-ms|v2={v2_ms:.4}|v1-default={v1_ms:.4}|v1-chain={v1c_ms:.4}"
    ));

    // ── Объём состояния ─────────────────────────────────────────────────
    let v2_env = export_envelope(
        &v2,
        &EnvelopeFilter::default(),
        &ExportMeta {
            exported_at: "2026-12-23T12:00:00Z".to_string(),
        },
    )
    .unwrap();
    let v1_bytes = v1_state_bytes(tmp_default.path());
    let v1c_bytes = v1_state_bytes(tmp_chain.path());
    metric(&format!(
        "STATE|bytes|v2-envelope-json={}|v1-default-brain.db={}|v1-chain-brain.db={}",
        v2_env.len(),
        v1_bytes,
        v1c_bytes
    ));
    metric(&format!(
        "STATE|v2-canon|records={}|live_heads={}|live_edges={}|sentinel_edges={}",
        v2.count(),
        v2.live_record_count(),
        v2.live_edge_count(),
        v2.sentinel_edge_count()
    ));

    // ── Приборы §4: v1 — реальный SQL read-only; v2 — логическая модель ─
    instruments_v1(tmp_default.path(), "default", &seed_default.a40_msg1_id);
    instruments_v1(tmp_chain.path(), "chain", &seed_chain.a40_msg1_id);
    println!(
        "METRIC INSTRUMENTS|v2-logical|sentinel_edges={}|live_edges={}|live_records={}",
        v2.sentinel_edge_count(),
        v2.live_edge_count(),
        v2.live_record_count()
    );
    assert_eq!(
        v2.live_record_count(),
        8,
        "11 канонических − 2 замещённые − 1 архивная"
    );
}

/// Keyword-кейс TC-01..03: ожидаемый ключ в top-3 всех трёх колонок.
async fn keyword_case(
    metric: &dyn Fn(&str),
    id: &str,
    query: &str,
    expected_key: &str,
    v2: &V2Store,
    v1_default: &SqliteMemory,
    v1_chain: &SqliteMemory,
) {
    let v2_hits = v2_recall(
        v2,
        &RecallQuery {
            query,
            limit: 3,
            ..RecallQuery::default()
        },
    );
    let v2_hit = v2_hits.iter().take(3).any(|h| h.record.key == expected_key);
    let d = v1_default.recall(query, 3, None, None, None).await.unwrap();
    let d_hit = d.iter().take(3).any(|h| h.key == expected_key);
    let c = v1_chain.recall(query, 3, None, None, None).await.unwrap();
    let c_hit = c.iter().take(3).any(|h| h.key == expected_key);
    assert!(
        v2_hit,
        "{id} v2: expected key {expected_key} in top-3, got {:?}",
        v2_hits.iter().map(|h| &h.record.key).collect::<Vec<_>>()
    );
    assert!(
        d_hit,
        "{id} v1-default: expected key {expected_key} in top-3, got {:?}",
        d.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
    assert!(
        c_hit,
        "{id} v1-chain: expected key {expected_key} in top-3, got {:?}",
        c.iter().map(|h| &h.key).collect::<Vec<_>>()
    );
    metric(&format!(
        "{id}|keyword-recall|query={query}|expected={expected_key}|v2=top3|v1-default=top3|v1-chain=top3"
    ));
}

/// Полный байтовый объём v1-состояния: sqlite в WAL-режиме держит данные в
/// `-wal`, пока нет чекпойнта, поэтому brain.db alone занижает метрику.
fn v1_state_bytes(workspace: &std::path::Path) -> u64 {
    let dir = workspace.join("memory");
    ["brain.db", "brain.db-wal", "brain.db-shm"]
        .iter()
        .map(|name| {
            std::fs::metadata(dir.join(name))
                .map(|m| m.len())
                .unwrap_or(0)
        })
        .sum()
}

/// SQL-предикаты §4 schema-v2-store.md против тестового brain.db v1
/// (read-only соединение). v1 хранит замещение колонкой `superseded_by`, а
/// не таблицей рёбер, поэтому предикаты переложены на неё; sentinel-различие
/// §4 сохраняется ('__archived__' — тот же зарезервированный псевдо-id).
fn instruments_v1(workspace: &std::path::Path, tag: &str, archived_id: &str) {
    let db = workspace.join("memory").join("brain.db");
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open v1 db read-only");
    let sentinel: i64 = conn
        .query_row(
            "SELECT count(*) FROM memories WHERE superseded_by = '__archived__'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let live_edges: i64 = conn
        .query_row(
            "SELECT count(*) FROM memories WHERE superseded_by IS NOT NULL AND superseded_by <> '__archived__'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let live_records: i64 = conn
        .query_row(
            "SELECT count(*) FROM memories WHERE superseded_by IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let total: i64 = conn
        .query_row("SELECT count(*) FROM memories", [], |row| row.get(0))
        .unwrap();
    // Линтер-инвариант §4: записи с id '__archived__' существовать не должно.
    let sentinel_rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM memories WHERE id = '__archived__'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(sentinel_rows, 0, "§4: записи с id=__archived__ нет");
    let archived: String = conn
        .query_row(
            "SELECT superseded_by FROM memories WHERE id = ?1",
            [archived_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(archived, "__archived__");
    println!(
        "METRIC INSTRUMENTS|v1-{tag}|total={total}|live_records={live_records}|superseded_live={live_edges}|archived_sentinel={sentinel}"
    );
}
