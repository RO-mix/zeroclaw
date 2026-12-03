//! Граф-фидер (epic 9-5, контур RAM): наполнение графа знаний из
//! accepted-исходов ратификации 9-4 — без единого LLM-вызова.
//!
//! Единственный производитель узлов графа: accepted proposals → узлы
//! `decision`/`lesson` с provenance-ссылками на episode key; supersede-
//! цепочки исходов → рёбра `replaces` + temporal-инвалидация (non-destructive,
//! reuse би-темпоральной ДНК схемы). `knowledge.auto_capture` — главный ключ
//! фидера (ранее мёртвый конфиг-ключ, читается здесь впервые); gate полный:
//! `knowledge.auto_capture && ratification.enabled` (worker не стартует при
//! выключенной ратификации — байт-в-байт прежнее поведение).
//!
//! Epic 9-24 (за `knowledge.feeder_edges_enabled`): рёбра к записям памяти —
//! refs исхода и revision target резолвятся общим links в идемпотентные
//! memory-узлы (снимки записей brain.db) и рёбра `derived_from`/`targets`;
//! уже-fed исходы при реплее достраивают рёбра (включение флага на живом
//! графе — штатный сценарий).
//!
//! Момент записи — календарная фаза ratification-worker'а (батчем, ёмко),
//! не онлайн-путь поворота. Дельта по state-метке `graph_feeder_last_id`
//! (state-file в data_dir, паттерн ratification/dream worker'ов).
//! Идемпотентность двойная: метка дельты + UNIQUE source_hash узла.
//!
//! Запись только из подписанных исходов (status='accepted'): pending/rejected/
//! expired proposals не читаются. max_nodes — pre-check до записи: отказ с
//! WARN, ложного receipt нет, отказ копится в счётчике stats; метка НЕ
//! продвигается за отказ — необработанное доедет следующим прогоном.

use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{Connection, params};
use zeroclaw_api::memory_traits::RatificationProposal;

use crate::knowledge_graph::{KnowledgeGraph, NodeType, Relation};
use crate::proposals::{self, STATUS_ACCEPTED, source_hash};

/// State-file фидера в data_dir (паттерн ratification/dream worker'ов).
pub const GRAPH_FEEDER_STATE_FILE: &str = "graph_feeder_state.json";

/// Длина title узла из payload (узел — карточка исхода, не простыня).
const TITLE_MAX_CHARS: usize = 80;

/// epic 9-24: cap целей ссылок за один исход (защита от раздутых refs;
/// bounded-правило эпика).
const MAX_TARGETS_PER_OUTCOME: usize = 8;

/// Состояние фидера: дельта-метка и накопленный счётчик отказов по max_nodes.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FeederState {
    /// Последний обработанный id accepted-предложения.
    pub last_id: i64,
    /// Сколько раз запись была отказана по max_nodes (накопительно).
    pub refused_max_nodes: u64,
}

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(GRAPH_FEEDER_STATE_FILE)
}

/// Загрузить состояние; файла нет/мусор — пустое (первый прогон начнёт с дельты 0).
#[must_use]
pub fn load_state(data_dir: &Path) -> FeederState {
    std::fs::read_to_string(state_path(data_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state(data_dir: &Path, state: &FeederState) -> Result<()> {
    let path = state_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(state)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Сводка для `memory stats` (CLI читает state-file напрямую).
#[must_use]
pub fn stats_at(data_dir: &Path) -> FeederState {
    load_state(data_dir)
}

/// Исход одного прогона фидера (честный отчёт: считается только реально
/// записанное — ложного receipt нет по построению).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedReport {
    /// Сколько accepted-исходов вошло в окно дельты.
    pub scanned: u64,
    /// Новые узлы (source_hash ранее не встречался).
    pub nodes_added: u64,
    /// Новые узлы-цели (memory-записи, 9-24).
    pub target_nodes_added: u64,
    /// Новые рёбра (replaces + derived_from/targets, 9-24).
    pub edges_added: u64,
    /// Исходы, уже представленные в графе (идемпотентный skip).
    pub duplicates_skipped: u64,
    /// Цели ссылок вне brain.db (9-24, skip — не ошибка).
    pub targets_skipped: u64,
    /// Цели, отказанные по cap (max_nodes или MAX_TARGETS_PER_OUTCOME, 9-24);
    /// WARN в трейсе, реплей после поднятия лимита достраивает.
    pub targets_refused_cap: u64,
    /// Отказы по max_nodes за этот прогон.
    pub refused_max_nodes: u64,
    /// Метка дельты после прогона (продвинута только за обработанные).
    pub last_id: i64,
}

/// Одна accepted-запись окна дельты.
struct AcceptedOutcome {
    id: i64,
    agent: Option<String>,
    kind: String,
    payload: String,
    refs: Vec<String>,
}

/// Выборка accepted-исходов строго после метки (подписанное — единственное
/// сырьё фидера; pending/rejected/expired не читаются).
fn accepted_after(conn: &Connection, last_id: i64) -> Result<Vec<AcceptedOutcome>> {
    let mut stmt = conn.prepare(
        "SELECT id, agent, kind, payload FROM proposals \
         WHERE status = ?1 AND id > ?2 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![STATUS_ACCEPTED, last_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<Vec<(i64, Option<String>, String, String)>, _>>()?;
    drop(stmt);

    let mut outcomes = Vec::with_capacity(rows.len());
    for (id, agent, kind, payload) in rows {
        let mut refs_stmt = conn.prepare(
            "SELECT ref_key FROM proposal_refs WHERE proposal_id = ?1 ORDER BY position, id",
        )?;
        let refs = refs_stmt
            .query_map(params![id], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        outcomes.push(AcceptedOutcome {
            id,
            agent,
            kind,
            payload,
            refs,
        });
    }
    Ok(outcomes)
}

/// Маппинг accepted-исхода в узел графа: kind=revision → `decision`
/// (payload — строгий JSON RevisionOp 9-6, target — supersede-цель),
/// остальные kind (trend/correction/contradiction/expensive_episode) →
/// `lesson`. source_hash детерминирован от (kind, payload) — повторная
/// подача того же исхода схлопывается в idempotent skip.
fn map_outcome(outcome: &AcceptedOutcome) -> (NodeType, String, String, Option<String>) {
    if outcome.kind == RatificationProposal::KIND_REVISION {
        match proposals::parse_revision_ops(&outcome.payload, 1) {
            Ok(mut ops) if !ops.is_empty() => {
                let op = ops.remove(0);
                let label = op.target.clone().unwrap_or_else(|| op.rationale.clone());
                let title = truncate_title(&format!("[{}] {}", op.action, label));
                let memory_key = format!("dream_{}_{}", op.action, outcome.id);
                (
                    NodeType::Decision,
                    title,
                    outcome.payload.clone(),
                    Some(memory_key),
                )
            }
            _ => (
                NodeType::Lesson,
                truncate_title(&outcome.payload),
                outcome.payload.clone(),
                None,
            ),
        }
    } else {
        (
            NodeType::Lesson,
            truncate_title(&outcome.payload),
            outcome.payload.clone(),
            None,
        )
    }
}

/// Supersede-цель revision-исхода (memory key затронутой core-записи).
fn revision_target(payload: &str) -> Option<String> {
    proposals::parse_revision_ops(payload, 1)
        .ok()
        .and_then(|mut ops| ops.pop())
        .and_then(|op| op.target)
}

/// epic 9-24: резолв цели ссылки в memory-узел. Резолв ссылки — общим
/// `links::resolve_key` (key|id, инвариант «один резолвер»); superseded-
/// запись — валидная цель (историческая связь). Узел — идемпотентный
/// снимок контента (source_hash от канонического ключа, WORM); инвариант
/// «один memory-узел на канонический ключ» обеспечен source_hash, поэтому
/// first() по provenance детерминирован. Возвращает `(node_id, created)`;
/// `None` — цель вне brain.db или cap узлов (skip, не ошибка: ложный отказ
/// хуже пропуска; cap-отказ журналируется вызывающим).
fn resolve_target_node(
    brain: &Connection,
    graph: &KnowledgeGraph,
    key_or_id: &str,
    max_nodes: usize,
) -> Result<Option<(String, bool)>> {
    let Some(canonical_key) = crate::links::resolve_key(brain, key_or_id)? else {
        return Ok(None);
    };
    // Provenance-поиск с проверкой живости узла: битая provenance-строка
    // (узел удалён внешне) не должна вечно возвращать мёртвый id —
    // add_edge_counted упал бы, а метка дельты стопорила drain навсегда.
    for id in graph.nodes_by_provenance("memory", &canonical_key)? {
        if graph.get_node(&id)?.is_some() {
            return Ok(Some((id, false)));
        }
    }
    // pre-check cap: add_node_feed бросил бы ошибку и уронил drain целиком.
    if graph.node_count() >= max_nodes {
        return Ok(None);
    }
    let content: Option<String> = brain
        .query_row(
            "SELECT content FROM memories WHERE key = ?1",
            params![canonical_key],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|e| match e {
            // Гонка с hygiene-delete между resolve и чтением — skip по
            // контракту, не ошибка drain.
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })?;
    let Some(content) = content else {
        return Ok(None);
    };
    let hash = source_hash(&["graph-feed-target", &canonical_key]);
    if let Some(id) = graph.add_node_feed(
        NodeType::Memory,
        &truncate_title(&content),
        &content,
        &["memory-target".to_string()],
        None,
        &hash,
    )? {
        graph.add_provenance(&id, "memory", &canonical_key)?;
        return Ok(Some((id, true)));
    }
    // source_hash уже был, но живого provenance нет (прошлый прогон упал
    // между insert и provenance) — recovery: id по source_hash, provenance
    // доставляется (идемпотентен), узел не дублируется.
    let Some(id) = graph.node_id_by_source_hash(&hash)? else {
        return Ok(None);
    };
    graph.add_provenance(&id, "memory", &canonical_key)?;
    Ok(Some((id, false)))
}

fn truncate_title(text: &str) -> String {
    let single_line = text.lines().next().unwrap_or(text).trim();
    let mut title: String = single_line.chars().take(TITLE_MAX_CHARS).collect();
    if single_line.chars().count() > TITLE_MAX_CHARS {
        title.push('…');
    }
    title
}

/// Один прогон фидера: accepted-исходы после метки → узлы/рёбра графа,
/// метка и счётчик отказов — в state-file. Гейт главного флага — на caller'е
/// (worker проверяет `knowledge.auto_capture` до вызова); `feeder_edges`
/// (9-24) — параметр: false = поведение 9-5 байт-в-байт (только узлы исходов
/// и replaces), true = дополнительно memory-узлы целей и рёбра
/// derived_from/targets, включая достройку рёбер на уже-fed исходах.
pub fn drain(
    brain: &Connection,
    graph: &KnowledgeGraph,
    data_dir: &Path,
    max_nodes: usize,
    feeder_edges: bool,
) -> Result<FeedReport> {
    let mut state = load_state(data_dir);
    let window = accepted_after(brain, state.last_id)?;

    let mut report = FeedReport {
        scanned: window.len() as u64,
        last_id: state.last_id,
        ..FeedReport::default()
    };

    for outcome in &window {
        // max_nodes — pre-check ДО записи: отказ с WARN, метка не продвигается
        // за отказ, необработанное доедет следующим прогоном.
        if graph.node_count() >= max_nodes {
            report.refused_max_nodes += 1;
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({
                        "proposal_id": outcome.id,
                        "max_nodes": max_nodes,
                    })),
                "graph feeder refused write: max_nodes reached"
            );
            break;
        }

        let (node_type, title, content, memory_key) = map_outcome(outcome);
        let hash = source_hash(&["graph-feed", &outcome.kind, &outcome.payload]);
        let episode_key = format!("ratification_accepted_{}", outcome.id);
        let node_id = match graph.add_node_feed(
            node_type,
            &title,
            &content,
            &["ratified".to_string(), outcome.kind.clone()],
            outcome.agent.as_deref(),
            &hash,
        )? {
            Some(id) => id,
            None => {
                report.duplicates_skipped += 1;
                // epic 9-24: уже-fed исход (drain при выключенном флаге рёбер)
                // при реплее достраивает рёбра — операционный сценарий
                // включения 9-24 на живом графе. Узел не переписывается
                // (WORM), рёбра идемпотентны (add_edge_counted).
                if feeder_edges
                    && let Some(existing) = graph
                        .nodes_by_provenance("episode", &episode_key)?
                        .into_iter()
                        .next()
                {
                    feed_outcome_edges(brain, graph, outcome, &existing, max_nodes, &mut report)?;
                }
                report.last_id = outcome.id;
                continue;
            }
        };
        report.nodes_added += 1;

        // Provenance: таблица ссылок, не json — episode key обязателен
        // (докопываемость узла → исход ратификации), дальше — следы.
        graph.add_provenance(&node_id, "episode", &episode_key)?;
        graph.add_provenance(&node_id, "proposal", &outcome.id.to_string())?;
        if let Some(key) = &memory_key {
            graph.add_provenance(&node_id, "memory", key)?;
        }
        for reference in &outcome.refs {
            graph.add_provenance(&node_id, "ref", reference)?;
        }

        // Supersession: revision-исход с target → ребро replaces к узлам,
        // затронутым target (resolution через provenance episode/memory).
        if let Some(target) = revision_target(&outcome.payload) {
            let mut old_ids = graph.nodes_by_provenance("episode", &target)?;
            old_ids.extend(graph.nodes_by_provenance("memory", &target)?);
            for old_id in old_ids {
                if old_id == node_id {
                    continue;
                }
                graph.add_replaces_edge(&node_id, &old_id)?;
                report.edges_added += 1;
            }
        }

        if feeder_edges {
            feed_outcome_edges(brain, graph, outcome, &node_id, max_nodes, &mut report)?;
        }

        report.last_id = outcome.id;
    }

    state.last_id = report.last_id;
    state.refused_max_nodes += report.refused_max_nodes;
    save_state(data_dir, &state)?;
    Ok(report)
}

/// epic 9-24 (за флагом knowledge.feeder_edges_enabled): рёбра исхода к
/// записям памяти — граф соединяется с brain.db, а не живёт изолированными
/// узлами. Revision target (семантически главная связь) идёт ПЕРВЫМ —
/// cap не должен жертвовать им ради refs; дальше refs → derived_from.
/// Сверх cap и cap-отказы max_nodes считаются в targets_refused_cap
/// (WARN — потеря не молчаливa; реплей после поднятия лимита достроит).
fn feed_outcome_edges(
    brain: &Connection,
    graph: &KnowledgeGraph,
    outcome: &AcceptedOutcome,
    node_id: &str,
    max_nodes: usize,
    report: &mut FeedReport,
) -> Result<()> {
    let mut targets: Vec<(String, Relation)> = Vec::new();
    if let Some(target) = revision_target(&outcome.payload) {
        targets.push((target, Relation::Targets));
    }
    targets.extend(
        outcome
            .refs
            .iter()
            .map(|reference| (reference.clone(), Relation::DerivedFrom)),
    );
    let total = targets.len();
    for (key, relation) in targets.into_iter().take(MAX_TARGETS_PER_OUTCOME) {
        match resolve_target_node(brain, graph, &key, max_nodes)? {
            Some((target_id, created)) => {
                if created {
                    report.target_nodes_added += 1;
                }
                if graph.add_edge_counted(node_id, &target_id, relation)? {
                    report.edges_added += 1;
                }
            }
            None => report.targets_skipped += 1,
        }
    }
    let dropped = total.saturating_sub(MAX_TARGETS_PER_OUTCOME);
    if dropped > 0 {
        report.targets_refused_cap += dropped as u64;
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({
                    "proposal_id": outcome.id,
                    "dropped": dropped,
                    "cap": MAX_TARGETS_PER_OUTCOME,
                })),
            "graph feeder: outcome targets over cap, edges dropped"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_graph::Relation;
    use tempfile::TempDir;

    /// brain.db с таблицами proposals (DDL через SqliteMemory); knowledge.db —
    /// отдельный файл в том же tempdir.
    fn fixture() -> (TempDir, Connection, KnowledgeGraph) {
        let tmp = TempDir::new().unwrap();
        let mem = crate::sqlite::SqliteMemory::new("test", tmp.path()).unwrap();
        drop(mem);
        let brain = Connection::open(crate::proposals::proposals_db_path(tmp.path())).unwrap();
        let graph = KnowledgeGraph::new(&tmp.path().join("knowledge.db"), 1000).unwrap();
        (tmp, brain, graph)
    }

    fn accept(brain: &Connection, kind: &str, payload: &str, agent: Option<&str>) -> i64 {
        brain
            .execute(
                "INSERT INTO proposals (agent, kind, payload, priority, status, source_hash, created_at, resolved_at) \
                 VALUES (?1, ?2, ?3, 'normal', ?4, ?5, ?6, ?6)",
                params![
                    agent,
                    kind,
                    payload,
                    STATUS_ACCEPTED,
                    proposals::source_hash(&["test", kind, payload]),
                    chrono::Local::now().to_rfc3339(),
                ],
            )
            .unwrap();
        brain.last_insert_rowid()
    }

    #[test]
    fn drain_maps_lesson_with_episode_provenance() {
        let (tmp, brain, graph) = fixture();
        let id = accept(&brain, "trend", "deploys drift to Mondays", Some("agent-a"));

        let report = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(report.scanned, 1);
        assert_eq!(report.nodes_added, 1);
        assert_eq!(report.last_id, id);

        let stats = graph.stats().unwrap();
        assert_eq!(stats.total_nodes, 1);
        assert_eq!(stats.nodes_by_type.get("lesson"), Some(&1));

        let nodes = graph.nodes_by_provenance("episode", &format!("ratification_accepted_{id}"));
        assert_eq!(nodes.unwrap().len(), 1);
        let node = graph
            .query_by_type(NodeType::Lesson, 10)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(node.source_project.as_deref(), Some("agent-a"));
        assert!(node.tags.contains(&"ratified".to_string()));
    }

    #[test]
    fn drain_is_idempotent_by_source_hash() {
        let (tmp, brain, graph) = fixture();
        accept(&brain, "trend", "deploys drift to Mondays", None);

        let first = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(first.nodes_added, 1);

        // Сброс метки (restore/перенос) — source-hash всё равно схлопывает.
        save_state(tmp.path(), &FeederState::default()).unwrap();
        let second = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(second.scanned, 1);
        assert_eq!(second.nodes_added, 0);
        assert_eq!(second.duplicates_skipped, 1);
        assert_eq!(graph.stats().unwrap().total_nodes, 1);
    }

    #[test]
    fn drain_empty_queue_is_noop() {
        let (tmp, brain, graph) = fixture();
        let report = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(report.scanned, 0);
        assert_eq!(graph.stats().unwrap().total_nodes, 0);
        // State-file обновлён (пустой прогон — завершение, не побочных эффектов).
        assert!(state_path(tmp.path()).exists());
    }

    #[test]
    fn drain_builds_replaces_chain_for_revision_supersede() {
        let (tmp, brain, graph) = fixture();
        // Первый исход — обычный trend (узел-урок, episode key = его memory key).
        let first = accept(&brain, "trend", "deploys drift to Mondays", None);
        // Revision-исход суперседит episode key первого исхода (payload —
        // строгий JSON-список операций, форма apply_signed 9-6).
        let op = format!(
            r#"[{{"action":"supersede","target":"ratification_accepted_{first}","content":"deploys moved to Tuesdays","rationale":"two episodes contradict Monday deploys","refs":[]}}]"#
        );
        accept(&brain, "revision", &op, None);

        let report = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(report.nodes_added, 2);
        assert_eq!(report.edges_added, 1);

        // Ребро replaces от нового к старому; старый узел на месте.
        let stats = graph.stats().unwrap();
        assert_eq!(stats.total_nodes, 2);
        assert_eq!(stats.edges_by_relation.get("replaces"), Some(&1));
        assert_eq!(stats.replaces_chain_lengths, vec![2]);

        let old_nodes = graph
            .nodes_by_provenance("episode", &format!("ratification_accepted_{first}"))
            .unwrap();
        let inbound = graph.find_inbound(&old_nodes[0], 10).unwrap();
        assert!(inbound.iter().any(|(_, r)| *r == Relation::Replaces));
    }

    #[test]
    fn drain_prefers_decision_node_for_revision_kind() {
        let (tmp, brain, graph) = fixture();
        let op = r#"[{"action":"promote","content":"new ratified fact","rationale":"fresh episodes confirm","refs":["ep-1"]}]"#;
        accept(&brain, "revision", op, None);

        let report = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(report.nodes_added, 1);
        let stats = graph.stats().unwrap();
        assert_eq!(stats.nodes_by_type.get("decision"), Some(&1));

        // memory-key provenance: позиция адресуется последующими revision-операциями.
        let nodes = graph.nodes_by_provenance("memory", "dream_promote_1");
        assert_eq!(nodes.unwrap().len(), 1);
    }

    #[test]
    fn drain_refuses_past_max_nodes_without_false_receipt() {
        let (tmp, brain, graph) = fixture();
        accept(&brain, "trend", "first fact", None);
        accept(&brain, "trend", "second fact", None);

        // Лимит 1: первый узел влезает, второй — отказ до записи.
        let report = drain(&brain, &graph, tmp.path(), 1, false).unwrap();
        assert_eq!(report.nodes_added, 1);
        assert_eq!(report.refused_max_nodes, 1);
        assert_eq!(graph.stats().unwrap().total_nodes, 1);

        // Метка остановилась за отказом: поднятие лимита доедает остаток.
        let report = drain(&brain, &graph, tmp.path(), 10, false).unwrap();
        assert_eq!(report.nodes_added, 1);
        assert_eq!(graph.stats().unwrap().total_nodes, 2);

        // Счётчик отказов накопительный в state-file (сырьё stats).
        assert_eq!(load_state(tmp.path()).refused_max_nodes, 1);
    }

    #[test]
    fn drain_skips_pending_and_rejected_outcomes() {
        let (tmp, brain, graph) = fixture();
        brain
            .execute(
                "INSERT INTO proposals (kind, payload, priority, status, source_hash, created_at) \
                 VALUES ('trend', 'pending noise', 'normal', 'pending', 'h1', '2026-11-18T00:00:00Z')",
                [],
            )
            .unwrap();
        accept(&brain, "trend", "signed fact", None);
        brain
            .execute(
                "UPDATE proposals SET status = 'rejected' WHERE payload = 'signed fact'",
                [],
            )
            .unwrap();
        // Оба не accepted — в граф ничего не попадает.
        let report = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(report.scanned, 0);
        assert_eq!(graph.stats().unwrap().total_nodes, 0);
    }

    // ── epic 9-24: рёбра к записям памяти (за флагом feeder_edges) ──

    /// Запись в brain.memories (цель ссылки); возвращает id строки.
    fn insert_memory(
        brain: &Connection,
        key: &str,
        content: &str,
        superseded_by: Option<&str>,
    ) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        brain
            .execute(
                "INSERT INTO memories (id, key, content, category, created_at, updated_at, agent_id) \
                 VALUES (?1, ?2, ?3, 'core', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', \
                         (SELECT id FROM agents LIMIT 1))",
                params![id, key, content],
            )
            .unwrap();
        if let Some(by) = superseded_by {
            brain
                .execute(
                    "UPDATE memories SET superseded_by = ?1 WHERE key = ?2",
                    params![by, key],
                )
                .unwrap();
        }
        id
    }

    /// Accepted-исход с refs (proposal_refs, position по порядку).
    fn accept_with_refs(brain: &Connection, kind: &str, payload: &str, refs: &[&str]) -> i64 {
        let id = accept(brain, kind, payload, None);
        for (pos, reference) in refs.iter().enumerate() {
            brain
                .execute(
                    "INSERT INTO proposal_refs (proposal_id, ref_key, position, created_at) VALUES (?1, ?2, ?3, '2026-12-03T00:00:00Z')",
                    params![id, reference, pos as i64],
                )
                .unwrap();
        }
        id
    }

    #[test]
    fn feeder_edges_build_derived_from_to_memory_targets() {
        let (tmp, brain, graph) = fixture();
        insert_memory(&brain, "core_live", "живой факт о деплоях", None);
        let dead_id = insert_memory(
            &brain,
            "core_dead",
            "старая версия факта",
            Some("core_live"),
        );
        // contradiction ссылается на живую запись (по ключу) и superseded
        // (по id — полиморфный резолв links).
        accept_with_refs(
            &brain,
            "contradiction",
            "resolved contradiction: deploys moved",
            &["core_live", &dead_id],
        );

        let report = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        assert_eq!(report.nodes_added, 1, "узел исхода");
        assert_eq!(report.target_nodes_added, 2, "два memory-узла");
        assert_eq!(report.edges_added, 2, "два derived_from");
        assert_eq!(report.targets_skipped, 0);

        let stats = graph.stats().unwrap();
        assert_eq!(stats.nodes_by_type.get("memory"), Some(&2));
        assert_eq!(stats.edges_by_relation.get("derived_from"), Some(&2));
        // Superseded-запись — валидная цель (историческая связь).
        assert_eq!(
            graph
                .nodes_by_provenance("memory", "core_dead")
                .unwrap()
                .len(),
            1
        );

        // Идемпотентный реплей: метка сброшена, ничего не дублируется.
        std::fs::remove_file(state_path(tmp.path())).unwrap();
        let replay = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        assert_eq!(replay.duplicates_skipped, 1);
        assert_eq!(replay.edges_added, 0);
        assert_eq!(graph.stats().unwrap().total_nodes, 3);
    }

    #[test]
    fn feeder_edges_build_targets_for_revision() {
        let (tmp, brain, graph) = fixture();
        insert_memory(&brain, "core_deploys", "деплои по понедельникам", None);
        let op = r#"[{"action":"supersede","target":"core_deploys","content":"деплои по вторникам","rationale":"episodes contradict","refs":[]}]"#;
        accept(&brain, "revision", op, None);

        let report = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        assert_eq!(report.target_nodes_added, 1);
        assert_eq!(report.edges_added, 1, "targets-ребро к записи цели");

        let stats = graph.stats().unwrap();
        assert_eq!(stats.edges_by_relation.get("targets"), Some(&1));
        // Decision-узел исхода соединён с memory-узлом цели.
        let target = graph.nodes_by_provenance("memory", "core_deploys").unwrap();
        let inbound = graph.find_inbound(&target[0], 10).unwrap();
        assert!(inbound.iter().any(|(_, r)| *r == Relation::Targets));
    }

    #[test]
    fn feeder_edges_skip_unresolvable_refs() {
        let (tmp, brain, graph) = fixture();
        accept_with_refs(
            &brain,
            "contradiction",
            "contradiction with a dangling ref",
            &["no_such_memory_key"],
        );

        let report = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        assert_eq!(report.nodes_added, 1);
        assert_eq!(report.target_nodes_added, 0);
        assert_eq!(report.edges_added, 0);
        assert_eq!(report.targets_skipped, 1, "висячий ref — skip, не ошибка");
    }

    #[test]
    fn feeder_edges_flag_off_is_byte_identical() {
        let (tmp, brain, graph) = fixture();
        insert_memory(&brain, "core_live", "живой факт", None);
        accept_with_refs(
            &brain,
            "contradiction",
            "contradiction payload",
            &["core_live"],
        );

        let report = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(report.nodes_added, 1);
        assert_eq!(report.target_nodes_added, 0);
        assert_eq!(report.edges_added, 0);

        let stats = graph.stats().unwrap();
        assert_eq!(stats.total_nodes, 1, "только узел исхода, как в 9-5");
        assert!(stats.nodes_by_type.get("memory").is_none());
    }

    #[test]
    fn feeder_edges_replay_after_flag_off_builds_edges() {
        // Операционный сценарий включения 9-24 на живом графе: журнал уже
        // слит при выключенном флаге; реплей (сброс метки) достраивает рёбра
        // на уже-fed исходах, не дублируя узлы.
        let (tmp, brain, graph) = fixture();
        insert_memory(&brain, "core_live", "живой факт о деплоях", None);
        accept_with_refs(
            &brain,
            "contradiction",
            "contradiction payload",
            &["core_live"],
        );

        let off = drain(&brain, &graph, tmp.path(), 1000, false).unwrap();
        assert_eq!(off.edges_added, 0);
        assert_eq!(graph.stats().unwrap().total_nodes, 1);

        std::fs::remove_file(state_path(tmp.path())).unwrap();
        let on = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        assert_eq!(on.duplicates_skipped, 1, "узел исхода не переписан");
        assert_eq!(on.nodes_added, 0);
        assert_eq!(on.target_nodes_added, 1, "memory-узел цели создан");
        assert_eq!(on.edges_added, 1, "ребро достроено на уже-fed исходе");

        let stats = graph.stats().unwrap();
        assert_eq!(stats.total_nodes, 2);
        assert_eq!(stats.edges_by_relation.get("derived_from"), Some(&1));
    }

    #[test]
    fn feeder_edges_cap_keeps_revision_target() {
        // Cap целей: revision target семантически главнее refs и идёт
        // первым — cap жертвует derived_from, не targets; отказ посчитан.
        let (tmp, brain, graph) = fixture();
        insert_memory(&brain, "core_target", "цель revision", None);
        let mut refs: Vec<String> = Vec::new();
        for i in 0..MAX_TARGETS_PER_OUTCOME {
            let key = format!("core_ref_{i}");
            insert_memory(&brain, &key, &format!("факт {i}"), None);
            refs.push(key);
        }
        let op = r#"[{"action":"supersede","target":"core_target","content":"новая версия","rationale":"r","refs":[]}]"#;
        let id = accept(&brain, "revision", op, None);
        for (pos, key) in refs.iter().enumerate() {
            brain
                .execute(
                    "INSERT INTO proposal_refs (proposal_id, ref_key, position, created_at) \
                     VALUES (?1, ?2, ?3, '2026-12-03T00:00:00Z')",
                    params![id, key, pos as i64],
                )
                .unwrap();
        }

        let report = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        // 1 target + 8 refs = 9 целей, cap 8: одна derived_from отброшена.
        assert_eq!(report.targets_refused_cap, 1);
        let stats = graph.stats().unwrap();
        assert_eq!(
            stats.edges_by_relation.get("targets"),
            Some(&1),
            "targets-ребро пережило cap"
        );
        assert_eq!(
            stats.edges_by_relation.get("derived_from"),
            Some(&(MAX_TARGETS_PER_OUTCOME - 1))
        );
    }

    #[test]
    fn feeder_edges_revision_with_refs_and_target() {
        // Один revision-исход несёт оба вида рёбер: targets к цели и
        // derived_from к своим refs.
        let (tmp, brain, graph) = fixture();
        insert_memory(&brain, "core_target", "цель revision", None);
        insert_memory(&brain, "core_source", "эпизод-основание", None);
        let op = r#"[{"action":"supersede","target":"core_target","content":"новая версия","rationale":"r","refs":["core_source"]}]"#;
        let id = accept(&brain, "revision", op, None);
        brain
            .execute(
                "INSERT INTO proposal_refs (proposal_id, ref_key, position, created_at) \
                 VALUES (?1, 'core_source', 0, '2026-12-03T00:00:00Z')",
                params![id],
            )
            .unwrap();

        let report = drain(&brain, &graph, tmp.path(), 1000, true).unwrap();
        assert_eq!(report.edges_added, 2);
        let stats = graph.stats().unwrap();
        assert_eq!(stats.edges_by_relation.get("targets"), Some(&1));
        assert_eq!(stats.edges_by_relation.get("derived_from"), Some(&1));
    }
}
