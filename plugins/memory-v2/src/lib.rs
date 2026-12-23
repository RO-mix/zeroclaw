//! Memory engine v2 — guest-компонент memory-backend (story 10.4.2).
//!
//! Реализует world `memory-plugin` из `wit/v0/memory.wit` поверх логической
//! модели v2-store (`schema-v2-store.md`, schema_version 1): строгий WORM,
//! supersession-цепочки с sentinel-архивацией, QA-reflection как
//! content-конвенция (AD-3), retrieval целиком в guest (AD-7).
//!
//! Хранение — в состоянии инстанса гостя: хост memory-world сегодня не
//! прилинковывает ни файловую систему (preopens нет), ни wasi:http egress,
//! ни инъекцию env с конфигом (см. deferred-work.md, сторя 10-4-2). Движок
//! fail-closed: без конфига эмбеддинга выдача keyword-only с одним честным
//! warn в host log. Ядро (store/recall/qa/config/timestamp) — обычный std-Rust,
//! собираемый и тестируемый на хосте; WIT-модуль ниже — тонкая прослойка.

pub mod config;
pub mod envelope;
pub mod qa;
pub mod recall;
pub mod store;
pub mod timestamp;

/// Имя плагина (manifest.toml `name`, WIT `plugin-info.plugin-name`,
/// envelope `source.engine`) — единый источник для всех поверхностей.
pub const PLUGIN_NAME: &str = "memory-v2";
/// Версия плагина (manifest.toml `version`, WIT `plugin-info.plugin-version`,
/// envelope `source.engine-version`).
pub const PLUGIN_VERSION: &str = "0.1.0";

#[cfg(target_family = "wasm")]
mod component {
    use std::cell::RefCell;

    wit_bindgen::generate!({
        path: "../../wit/v0",
        world: "memory-plugin",
        features: ["plugins-wit-v0"],
    });

    use exports::zeroclaw::plugin::memory::{
        AgentFilter, ExportFilter as WitExportFilter, Guest as Memory, MemoryCapabilities,
        MemoryCategory as WitMemoryCategory, MemoryEntry, ProceduralMessage,
    };
    use exports::zeroclaw::plugin::plugin_info::Guest as PluginInfo;
    use zeroclaw::plugin::logging::{LogLevel, PluginAction, PluginEvent, PluginOutcome};

    use crate::recall::{self, AgentScope, ExportFilter, RecallQuery};
    use crate::store::{Category, StoreInput, V2Store};
    use crate::timestamp;

    /// Состояние тёплого инстанса: канон + одноразовый честный warn про
    /// режим retrieval.
    struct EngineState {
        store: V2Store,
        embedding_warned: bool,
    }

    thread_local! {
        static ENGINE: RefCell<EngineState> = RefCell::new(EngineState {
            store: V2Store::new(),
            embedding_warned: false,
        });
    }

    /// Текущий момент в каноническом RFC 3339 — метаданные ставит движок.
    fn now_string() -> String {
        timestamp::format_rfc3339(timestamp::now())
    }

    /// Один warn на инстанс: почему выдача keyword-only. Через импорт
    /// `logging` (не wasi:logging) — единый контракт host log.
    fn warn_embedding_once() {
        ENGINE.with_borrow_mut(|engine| {
            if engine.embedding_warned {
                return;
            }
            engine.embedding_warned = true;
            let state = crate::config::load(|key| std::env::var(key).ok());
            zeroclaw::plugin::logging::log_record(
                LogLevel::Warn,
                &PluginEvent {
                    function_name: "zeroclaw_memory_v2::recall".to_string(),
                    action: PluginAction::Note,
                    outcome: Some(PluginOutcome::Success),
                    duration_ms: None,
                    attrs: None,
                    message: state.warn_message(),
                },
            );
        });
    }

    fn to_input(
        key: String,
        content: String,
        category: WitMemoryCategory,
        session_id: Option<String>,
        namespace: Option<String>,
        importance: Option<f64>,
        agent_id: Option<String>,
    ) -> StoreInput {
        StoreInput {
            key,
            content,
            category: from_wit_category(&category),
            session_id,
            namespace,
            importance,
            agent_alias: None,
            agent_id,
        }
    }

    fn from_wit_category(category: &WitMemoryCategory) -> Category {
        match category {
            WitMemoryCategory::Core => Category::Core,
            WitMemoryCategory::Daily => Category::Daily,
            WitMemoryCategory::Conversation => Category::Conversation,
            WitMemoryCategory::Custom(name) => Category::Custom(name.clone()),
        }
    }

    fn to_wit_category(category: &Category) -> WitMemoryCategory {
        match category {
            Category::Core => WitMemoryCategory::Core,
            Category::Daily => WitMemoryCategory::Daily,
            Category::Conversation => WitMemoryCategory::Conversation,
            Category::Custom(name) => WitMemoryCategory::Custom(name.clone()),
        }
    }

    /// ABI-проекция записи: `superseded-by` вычисляется на чтении из рёбер
    /// (§3.2 схемы); у живой головы всегда None. `score` не уходит — поле
    /// зарезервировано под векторный ранг (WIT), выдача keyword-only.
    fn to_wit_entry(store: &V2Store, record: &crate::store::MemoryRecord) -> MemoryEntry {
        MemoryEntry {
            id: record.id.clone(),
            key: record.key.clone(),
            content: record.content.clone(),
            category: to_wit_category(&record.category),
            timestamp: record.recorded_at.clone(),
            session_id: record.session_id.clone(),
            score: None,
            namespace: record.namespace.clone(),
            importance: record.importance,
            superseded_by: store.projection(&record.id),
            agent_alias: record.agent_alias.clone(),
            agent_id: record.agent_id.clone(),
        }
    }

    fn to_export_filter(filter: &WitExportFilter) -> ExportFilter<'_> {
        ExportFilter {
            namespace: filter.namespace.as_deref(),
            session_id: filter.session_id.as_deref(),
            category: filter.category.as_ref().map(from_wit_category),
            since: filter.since.as_deref(),
            until: filter.until.as_deref(),
        }
    }

    struct MemoryV2;

    impl PluginInfo for MemoryV2 {
        fn plugin_name() -> String {
            crate::PLUGIN_NAME.to_string()
        }

        fn plugin_version() -> String {
            crate::PLUGIN_VERSION.to_string()
        }
    }

    impl Memory for MemoryV2 {
        fn name() -> String {
            crate::PLUGIN_NAME.to_string()
        }

        fn get_memory_capabilities() -> MemoryCapabilities {
            MemoryCapabilities::GET_FOR_AGENT
                | MemoryCapabilities::RECALL_NAMESPACED
                | MemoryCapabilities::EXPORT_ENTRIES
                | MemoryCapabilities::STORE_WITH_METADATA
        }

        fn store_entry(
            key: String,
            content: String,
            category: WitMemoryCategory,
            session_id: Option<String>,
        ) -> Result<(), String> {
            Self::store_with_agent(key, content, category, session_id, None, None, None)
        }

        fn store_with_metadata(
            key: String,
            content: String,
            category: WitMemoryCategory,
            session_id: Option<String>,
            namespace: Option<String>,
            importance: Option<f64>,
        ) -> Result<(), String> {
            Self::store_with_agent(
                key, content, category, session_id, namespace, importance, None,
            )
        }

        fn store_with_agent(
            key: String,
            content: String,
            category: WitMemoryCategory,
            session_id: Option<String>,
            namespace: Option<String>,
            importance: Option<f64>,
            agent_id: Option<String>,
        ) -> Result<(), String> {
            let input = to_input(
                key, content, category, session_id, namespace, importance, agent_id,
            );
            ENGINE.with_borrow_mut(|engine| {
                engine
                    .store
                    .store(input, &now_string())
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
        }

        fn recall(
            query: String,
            limit: u64,
            session_id: Option<String>,
            since: Option<String>,
            until: Option<String>,
        ) -> Result<Vec<MemoryEntry>, String> {
            Self::recall_for_agents(AgentFilter::All, query, limit, session_id, since, until)
        }

        fn recall_for_agents(
            agents: AgentFilter,
            query: String,
            limit: u64,
            session_id: Option<String>,
            since: Option<String>,
            until: Option<String>,
        ) -> Result<Vec<MemoryEntry>, String> {
            warn_embedding_once();
            let agent_ids = match agents {
                AgentFilter::All => None,
                AgentFilter::Some(ids) => Some(ids),
            };
            let agents = match &agent_ids {
                None => AgentScope::All,
                Some(ids) => AgentScope::Some(ids.as_slice()),
            };
            let query = RecallQuery {
                query: &query,
                limit: usize::try_from(limit).unwrap_or(usize::MAX),
                session_id: session_id.as_deref(),
                since: since.as_deref(),
                until: until.as_deref(),
                namespace: None,
                agents,
            };
            Ok(ENGINE.with_borrow(|engine| {
                recall::recall(&engine.store, &query)
                    .into_iter()
                    .map(|hit| to_wit_entry(&engine.store, &hit.record))
                    .collect()
            }))
        }

        fn recall_namespaced(
            namespace: String,
            query: String,
            limit: u64,
            session_id: Option<String>,
            since: Option<String>,
            until: Option<String>,
        ) -> Result<Vec<MemoryEntry>, String> {
            warn_embedding_once();
            let query = RecallQuery {
                query: &query,
                limit: usize::try_from(limit).unwrap_or(usize::MAX),
                session_id: session_id.as_deref(),
                since: since.as_deref(),
                until: until.as_deref(),
                namespace: Some(&namespace),
                agents: AgentScope::All,
            };
            Ok(ENGINE.with_borrow(|engine| {
                recall::recall(&engine.store, &query)
                    .into_iter()
                    .map(|hit| to_wit_entry(&engine.store, &hit.record))
                    .collect()
            }))
        }

        fn get(key: String) -> Result<Option<MemoryEntry>, String> {
            Ok(ENGINE.with_borrow(|engine| {
                engine
                    .store
                    .head_for(&key, None)
                    .map(|record| to_wit_entry(&engine.store, record))
            }))
        }

        fn get_for_agent(key: String, agent_id: String) -> Result<Option<MemoryEntry>, String> {
            Ok(ENGINE.with_borrow(|engine| {
                engine
                    .store
                    .head_for(&key, Some(&agent_id))
                    .map(|record| to_wit_entry(&engine.store, record))
            }))
        }

        fn list_entries(
            category: Option<WitMemoryCategory>,
            session_id: Option<String>,
        ) -> Result<Vec<MemoryEntry>, String> {
            Ok(ENGINE.with_borrow(|engine| {
                engine
                    .store
                    .live_heads()
                    .filter(|record| {
                        session_id
                            .as_deref()
                            .is_none_or(|wanted| record.session_id.as_deref() == Some(wanted))
                    })
                    .filter(|record| {
                        category
                            .as_ref()
                            .is_none_or(|wanted| from_wit_category(wanted) == record.category)
                    })
                    .map(|record| to_wit_entry(&engine.store, record))
                    .collect()
            }))
        }

        fn export_entries(filter: WitExportFilter) -> Result<Vec<MemoryEntry>, String> {
            let filter = to_export_filter(&filter);
            Ok(ENGINE.with_borrow(|engine| {
                recall::export(&engine.store, &filter)
                    .into_iter()
                    .map(|record| to_wit_entry(&engine.store, &record))
                    .collect()
            }))
        }

        fn forget(_key: String) -> Result<bool, String> {
            Err(V2Store::worm_refusal("forget"))
        }

        fn forget_for_agent(_key: String, _agent_id: String) -> Result<bool, String> {
            Err(V2Store::worm_refusal("forget-for-agent"))
        }

        fn purge_namespace(_namespace: String) -> Result<u64, String> {
            Err(V2Store::worm_refusal("purge-namespace"))
        }

        fn purge_session(_session_id: String) -> Result<u64, String> {
            Err(V2Store::worm_refusal("purge-session"))
        }

        fn purge_session_for_agent(_session_id: String, _agent_id: String) -> Result<u64, String> {
            Err(V2Store::worm_refusal("purge-session-for-agent"))
        }

        fn purge_agent(_agent_alias: String) -> Result<u64, String> {
            Err(V2Store::worm_refusal("purge-agent"))
        }

        fn reindex() -> Result<u64, String> {
            Ok(ENGINE.with_borrow(|engine| engine.store.count()))
        }

        fn store_procedural(
            _messages: Vec<ProceduralMessage>,
            _session_id: Option<String>,
        ) -> Result<(), String> {
            Ok(())
        }

        fn ensure_agent_uuid(alias: String) -> Result<String, String> {
            Ok(alias)
        }

        fn count() -> Result<u64, String> {
            // Паритет с прод-движком (sqlite.rs): `superseded_by IS NULL` —
            // видимые записи, не весь канон. Полный канон — для приборов,
            // не для WIT count.
            Ok(ENGINE.with_borrow(|engine| engine.store.live_record_count()))
        }

        fn health_check() -> bool {
            true
        }
    }

    export!(MemoryV2);
}
