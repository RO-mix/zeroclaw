//! Retrieval целиком в guest (AD-7): keyword-ранжирование над каноном с
//! развёрткой supersession-цепочек к живым головам. Векторный ранг
//! резервируется конфигом эмбеддинга (`config.rs`); пока эмбеддинг
//! недоступен, выдача keyword-only — честно и fail-closed, не молча.

use crate::store::{Category, MemoryRecord, V2Store};
use crate::timestamp;

/// Скоуп агентов для `recall-for-agents` (WIT `agent-filter`).
#[derive(Debug, Clone, Copy, Default)]
pub enum AgentScope<'a> {
    /// Пустой слайс агентов: без фильтра.
    #[default]
    All,
    /// Только записи с `agent_id` из списка.
    Some(&'a [String]),
}

/// Параметры выборки recall (WIT `recall` + `recall-namespaced`).
#[derive(Debug, Clone, Default)]
pub struct RecallQuery<'a> {
    pub query: &'a str,
    pub limit: usize,
    pub session_id: Option<&'a str>,
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
    pub namespace: Option<&'a str>,
    pub agents: AgentScope<'a>,
}

/// Одно попадание: живая голова цепочки и служебная информация о матче.
/// `score` — внутренний keyword-ранг; в WIT `memory-entry.score` он не
/// уходит (поле зарезервировано под векторный ранг, §WIT).
#[derive(Debug, Clone)]
pub struct RecallHit {
    pub record: MemoryRecord,
    pub score: f64,
    /// Какая запись канона реально сматчилась до развёртки к голове —
    /// наблюдаемость развёртки (граф-экспансия, ступень А 9-23).
    pub matched_record_id: String,
    /// `true`, если матч был по замещённой/архивной записи и выдача
    /// поднялась к голове цепочки.
    pub expanded: bool,
}

/// Пустой или `*` запрос = time-only recall (свежие головы первыми).
pub fn is_time_only(query: &str) -> bool {
    query.is_empty() || query == "*"
}

/// Recall: матчинг по токенам над всем каноном → развёртка к головам →
/// фильтры → ранжирование → лимит.
pub fn recall(store: &V2Store, query: &RecallQuery) -> Vec<RecallHit> {
    let mut hits: Vec<RecallHit> = if is_time_only(query.query) {
        store
            .records()
            .filter(|record| store.is_live_head(&record.id))
            .map(|record| RecallHit {
                record: record.clone(),
                score: 0.0,
                matched_record_id: record.id.clone(),
                expanded: false,
            })
            .collect()
    } else {
        let tokens: Vec<String> = query
            .query
            .split_whitespace()
            .map(|token| token.to_lowercase())
            .filter(|token| !token.is_empty())
            .collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        let mut best: std::collections::HashMap<String, RecallHit> =
            std::collections::HashMap::new();
        for record in store.records() {
            let haystack = format!(
                "{} {}",
                record.key.to_lowercase(),
                record.content.to_lowercase()
            );
            let matched = tokens
                .iter()
                .filter(|token| haystack.contains(token.as_str()))
                .count();
            if matched == 0 {
                continue;
            }
            let Some(head_id) = store.resolve_head_id(&record.id) else {
                continue; // архивная: из as_of-чтения исключается (§4)
            };
            // Данглинг-ребро (импорт фильтрованного envelope несёт проекцию
            // за пределы фильтра) — запись матчится, но голова вне стора;
            // отбрасываем матч вместо panic на `expect` ниже.
            if store.record(&head_id).is_none() {
                continue;
            }
            let score = matched as f64 / tokens.len() as f64;
            let expanded = head_id != record.id;
            let entry = best.entry(head_id.clone());
            match entry {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    let head = store.record(&head_id).expect("head id resolves").clone();
                    slot.insert(RecallHit {
                        record: head,
                        score,
                        matched_record_id: record.id.clone(),
                        expanded,
                    });
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    let hit = slot.get_mut();
                    if score > hit.score {
                        hit.score = score;
                        hit.matched_record_id = record.id.clone();
                        hit.expanded = expanded;
                    }
                }
            }
        }
        best.into_values().collect()
    };

    hits.retain(|hit| {
        query
            .session_id
            .is_none_or(|session| hit.record.session_id.as_deref() == Some(session))
            && query
                .namespace
                .is_none_or(|namespace| hit.record.namespace == namespace)
            && match query.agents {
                AgentScope::All => true,
                AgentScope::Some(ids) => hit
                    .record
                    .agent_id
                    .as_deref()
                    .is_some_and(|agent| ids.iter().any(|id| id == agent)),
            }
            && timestamp::in_range(&hit.record.recorded_at, query.since, query.until)
    });

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(
                b.record
                    .importance
                    .unwrap_or(0.5)
                    .total_cmp(&a.record.importance.unwrap_or(0.5)),
            )
            .then(b.record.recorded_at.cmp(&a.record.recorded_at))
    });
    if query.limit == 0 {
        return Vec::new();
    }
    hits.truncate(query.limit);
    hits
}

/// Фильтр `export-entries` (GDPR Art. 20, WIT `export-filter`):
/// живые головы, `recorded_at` по возрастанию, эмбеддинги не входят.
#[derive(Debug, Clone, Default)]
pub struct ExportFilter<'a> {
    pub namespace: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub category: Option<Category>,
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
}

pub fn export(store: &V2Store, filter: &ExportFilter) -> Vec<MemoryRecord> {
    let mut records: Vec<MemoryRecord> = store
        .live_heads()
        .filter(|record| {
            filter
                .namespace
                .is_none_or(|namespace| record.namespace == namespace)
                && filter
                    .session_id
                    .is_none_or(|session| record.session_id.as_deref() == Some(session))
                && filter
                    .category
                    .as_ref()
                    .is_none_or(|category| &record.category == category)
                && timestamp::in_range(&record.recorded_at, filter.since, filter.until)
        })
        .cloned()
        .collect();
    records.sort_by(|a, b| a.recorded_at.cmp(&b.recorded_at));
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{StoreInput, StoreOutcome};

    const NOW: &str = "2026-12-23T12:00:00.000000000Z";
    const LATER: &str = "2026-12-23T12:05:00.000000000Z";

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

    fn seeded() -> V2Store {
        let mut store = V2Store::new();
        store
            .store(input("rek", "ООО Ромашка, ИНН 7700000000, Москва"), NOW)
            .unwrap();
        store
            .store(input("addr", "Юр. адрес: г. Москва, ул. Ленина, 1"), NOW)
            .unwrap();
        store
    }

    #[test]
    fn keyword_recall_matches_content_and_key() {
        let store = seeded();
        let hits = recall(
            &store,
            &RecallQuery {
                query: "ромашка",
                limit: 10,
                ..RecallQuery::default()
            },
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].record.key, "rek");
        assert!((hits[0].score - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn recall_expands_superseded_match_to_head() {
        let mut store = seeded();
        store
            .store(
                input("rek", "ООО Ромашка переименовано в ООО Хризантема"),
                LATER,
            )
            .unwrap();
        // Запрос по СТАРОМУ содержимому поднимает голову цепочки.
        let hits = recall(
            &store,
            &RecallQuery {
                query: "инн",
                limit: 10,
                ..RecallQuery::default()
            },
        );
        assert_eq!(hits.len(), 1);
        assert!(hits[0].expanded, "match was on the superseded record");
        assert_eq!(
            hits[0].record.content,
            "ООО Ромашка переименовано в ООО Хризантема"
        );
        assert_ne!(
            hits[0].matched_record_id, hits[0].record.id,
            "matched record is the superseded predecessor, result is the head"
        );
    }

    #[test]
    fn recall_drops_archived_records() {
        let mut store = seeded();
        let outcome = store.store(input("chat", "шум переписки"), NOW).unwrap();
        let id = match outcome {
            StoreOutcome::Inserted { id } => id,
            _ => panic!("expected insert"),
        };
        store.archive(&[id], LATER).unwrap();
        let hits = recall(
            &store,
            &RecallQuery {
                query: "шум",
                limit: 10,
                ..RecallQuery::default()
            },
        );
        assert!(hits.is_empty(), "archived records are excluded from recall");
    }

    #[test]
    fn time_only_recall_returns_recent_heads() {
        let mut store = seeded();
        store.store(input("new", "свежая запись"), LATER).unwrap();
        let hits = recall(
            &store,
            &RecallQuery {
                query: "*",
                limit: 2,
                ..RecallQuery::default()
            },
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].record.key, "new", "most recent first");
    }

    #[test]
    fn filters_apply_to_namespace_session_and_time() {
        let mut store = seeded();
        let mut namespaced = input("rek", "legal plane romashka");
        namespaced.namespace = Some("legal".to_string());
        namespaced.session_id = Some("s1".to_string());
        store.store(namespaced, LATER).unwrap();

        let ns_hits = recall(
            &store,
            &RecallQuery {
                query: "romashka",
                limit: 10,
                namespace: Some("legal"),
                ..RecallQuery::default()
            },
        );
        assert_eq!(ns_hits.len(), 1);
        assert_eq!(ns_hits[0].record.namespace, "legal");

        let session_hits = recall(
            &store,
            &RecallQuery {
                query: "*",
                limit: 10,
                session_id: Some("s1"),
                ..RecallQuery::default()
            },
        );
        assert_eq!(session_hits.len(), 1);

        let bounded = recall(
            &store,
            &RecallQuery {
                query: "*",
                limit: 10,
                since: Some("2026-12-23T12:01:00Z"),
                ..RecallQuery::default()
            },
        );
        assert_eq!(bounded.len(), 1);
        assert!(bounded.iter().all(|hit| hit.record.recorded_at == LATER));
    }

    #[test]
    fn agent_scope_filters_strictly() {
        let mut store = V2Store::new();
        let mut mine = input("rek", "agent romashka");
        mine.agent_id = Some("a1".to_string());
        store.store(mine, NOW).unwrap();
        store.store(input("rek", "shared romashka"), NOW).unwrap();

        let scoped = recall(
            &store,
            &RecallQuery {
                query: "romashka",
                limit: 10,
                agents: AgentScope::Some(&["a1".to_string()]),
                ..RecallQuery::default()
            },
        );
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].record.agent_id.as_deref(), Some("a1"));
    }

    #[test]
    fn export_orders_by_recorded_at_and_filters_namespace() {
        let mut store = seeded();
        let mut namespaced = input("doc", "legal doc romashka");
        namespaced.namespace = Some("legal".to_string());
        store.store(namespaced, LATER).unwrap();

        let legal = export(
            &store,
            &ExportFilter {
                namespace: Some("legal"),
                ..ExportFilter::default()
            },
        );
        assert_eq!(legal.len(), 1);
        assert_eq!(legal[0].key, "doc");

        let all = export(&store, &ExportFilter::default());
        assert_eq!(all.len(), 3);
        assert!(
            all.windows(2)
                .all(|pair| pair[0].recorded_at <= pair[1].recorded_at),
            "export is ordered by recorded_at ascending"
        );

        let until_now = export(
            &store,
            &ExportFilter {
                until: Some(NOW),
                ..ExportFilter::default()
            },
        );
        assert_eq!(until_now.len(), 2);
        assert!(until_now.iter().all(|record| record.recorded_at == NOW));
    }

    #[test]
    fn keyword_score_partial_match() {
        let store = seeded();
        let hits = recall(
            &store,
            &RecallQuery {
                query: "ромашка москва",
                limit: 10,
                ..RecallQuery::default()
            },
        );
        let rek = hits
            .iter()
            .find(|hit| hit.record.key == "rek")
            .expect("rek hit");
        assert!((rek.score - 1.0).abs() < f64::EPSILON);
    }
}
