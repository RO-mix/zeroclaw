//! Chain recall strategy (10-2-2): supersession-chain expansion (9-23) as a
//! [`RetrievalStrategy`] decorator. The strategy composes an inner base
//! strategy (selected from `SearchMode`) with the chain walk: a rejected
//! superseded candidate leads along its `superseded_by` chain to the live
//! successor, which joins the recall output with the candidate's score.
//!
//! The expansion semantics are a byte-identical move of the 9-23 kernel
//! block: walk depth ≤ 8 hops, at most 3 added entries, scope filters
//! mirroring the main batch (agent allowlist, session with the durable
//! global carve-out only under a live vector stage, RFC3339 instant time
//! window), dedup against surviving direct hits and prior expansions, and
//! second-echelon append order (direct hits first, no re-sort).
//!
//! The kernel keeps observability only: it reports the rejected superseded
//! candidates and the surviving direct-hit keys back via
//! [`ChainExpansionContext`], and emits `graph_expanded` from the returned
//! [`ChainExpansionOutcome`] keys itself (EMG post-truncate count).

use rusqlite::Connection;

use super::{EmbeddingNeed, RetrievalStrategy, StrategyOutcome};
use crate::sqlite::SqliteMemory;
use crate::traits::MemoryEntry;

/// Bounded walk depth along a supersession chain (9-23).
const CHAIN_HOPS_MAX: usize = 8;
/// Maximum number of chain-expanded entries added to one recall (9-23).
const EXPANDED_MAX: usize = 3;

/// Input for the chain expansion, reported back by the kernel after it
/// assembled and scope-filtered the direct hits from the strategy's merged
/// candidates. The kernel owns entry assembly; the strategy owns the chain
/// walk and the expansion's own scope policy.
pub struct ChainExpansionContext<'a> {
    /// Store connection (same lock the recall runs under).
    pub conn: &'a Connection,
    /// Rejected superseded candidates from the kernel's batch fetch:
    /// (candidate id, candidate score).
    pub superseded_candidates: &'a [(String, f32)],
    /// Keys of direct hits that survived the kernel's scope filters; the
    /// dedup baseline for expanded successors.
    pub direct_keys: &'a std::collections::HashSet<String>,
    /// Session filter; `None` recalls across sessions.
    pub session_id: Option<&'a str>,
    /// Allowed agent ids; `None` recalls across agents.
    pub agent_filter: Option<&'a [String]>,
    /// Whether the vector stage was live at recall time. Mirrors the 9-23
    /// session carve-out: durable global rows are exempt from the session
    /// filter only under a live vector stage.
    pub vector_live: bool,
    /// RFC3339 instant lower bound; `None` unbounded.
    pub since: Option<&'a str>,
    /// RFC3339 instant upper bound; `None` unbounded.
    pub until: Option<&'a str>,
}

/// Result of one chain expansion run: the fact of expansion for the kernel's
/// observability, not logic.
#[derive(Debug, Default)]
pub struct ChainExpansionOutcome {
    /// Live successor entries that passed the expansion scope filters, in
    /// second-echelon append order.
    pub entries: Vec<MemoryEntry>,
    /// Keys of the added entries, parallel to `entries`. The kernel counts
    /// those surviving its truncate as `graph_expanded` (EMG metric, 9-23).
    pub keys: Vec<String>,
}

/// Decorator adding chain recall to a base retrieval strategy (10-2-2).
///
/// Selected by `search_mode = "chain"` (base: hybrid) or by the legacy
/// `memory.chain_recall_enabled` flag over any base mode, so flag-only
/// deployments keep their pre-10-2-2 behavior byte-identical. With the flag
/// off the decorator is inert: retrieval is exactly the inner strategy's.
pub struct ChainRecallStrategy {
    pub(crate) inner: std::sync::Arc<dyn RetrievalStrategy>,
    pub(crate) chain_recall_enabled: bool,
}

impl RetrievalStrategy for ChainRecallStrategy {
    fn name(&self) -> &'static str {
        "chain"
    }

    fn embedding_need(&self) -> EmbeddingNeed {
        self.inner.embedding_need()
    }

    fn retrieve(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
        candidate_limit: usize,
        query_embedding: Option<&[f32]>,
        scope: &super::RetrievalScope<'_>,
    ) -> anyhow::Result<StrategyOutcome> {
        self.inner
            .retrieve(conn, query, limit, candidate_limit, query_embedding, scope)
    }

    fn expand_chains(
        &self,
        ctx: &ChainExpansionContext<'_>,
    ) -> anyhow::Result<ChainExpansionOutcome> {
        if !self.chain_recall_enabled || ctx.superseded_candidates.is_empty() {
            return Ok(ChainExpansionOutcome::default());
        }
        let mut outcome = ChainExpansionOutcome::default();
        let mut seen_keys: std::collections::HashSet<String> = ctx.direct_keys.clone();
        for (cand_id, cand_score) in ctx.superseded_candidates {
            if outcome.keys.len() >= EXPANDED_MAX {
                break;
            }
            // Старт — только реально заменённая строка: кандидат мог
            // выпасть из батча и по principal-фильтру; QueryReturnedNoRows
            // здесь — «не chain-head», прочие ошибки пробрасываются.
            let start: Option<String> = match ctx.conn.query_row(
                "SELECT superseded_by FROM memories WHERE id = ?1                          AND superseded_by IS NOT NULL",
                rusqlite::params![cand_id],
                |row| row.get(0),
            ) {
                Ok(sb) => Some(sb),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(e.into()),
            };
            let Some(mut cursor) = start.map(Some) else {
                continue;
            };
            let mut hops = 0usize;
            let live_key = loop {
                let Some(next) = cursor else { break None };
                if crate::links::is_archive_sentinel(&next) || hops >= CHAIN_HOPS_MAX {
                    break None;
                }
                hops += 1;
                let Some(key) = crate::links::resolve_key(ctx.conn, &next)? else {
                    break None;
                };
                let next_sb: Option<Option<String>> = match ctx.conn.query_row(
                    "SELECT superseded_by FROM memories WHERE key = ?1",
                    rusqlite::params![key],
                    |row| row.get(0),
                ) {
                    Ok(sb) => Some(sb),
                    Err(rusqlite::Error::QueryReturnedNoRows) => None,
                    Err(e) => return Err(e.into()),
                };
                match next_sb {
                    Some(None) => break Some(key),
                    Some(Some(sb)) => cursor = Some(sb),
                    None => break None,
                }
            };
            let Some(live_key) = live_key else {
                continue;
            };
            if !seen_keys.insert(live_key.clone()) {
                continue;
            }
            let Some(mut entry) = SqliteMemory::live_entry_by_key(ctx.conn, &live_key)? else {
                continue;
            };
            // Agent-scope: те же границы, что у стадий recall
            // (пустой allowlist = без фильтра).
            if let Some(allowed_ids) = ctx.agent_filter
                && let Some(aid) = entry.agent_id.as_deref()
                && !allowed_ids.iter().any(|allowed| allowed == aid)
            {
                continue;
            }
            // Session-фильтр: зеркало основного цикла (durable global
            // строки освобождены только при живом vector-стейдже).
            if let Some(filter_sid) = ctx.session_id
                && entry.session_id.as_deref() != Some(filter_sid)
                && !(ctx.vector_live
                    && SqliteMemory::is_durable_global_row(
                        &entry.category,
                        entry.session_id.as_deref(),
                    ))
            {
                continue;
            }
            // Time-window: зеркало основного цикла — расширенная
            // запись не выходит за запрошенное окно (инстант-сравнение
            // RFC3339, как у основного цикла).
            if !crate::timestamp_in_range(&entry.timestamp, ctx.since, ctx.until) {
                continue;
            }
            entry.score = Some(f64::from(*cand_score));
            // Порядок: расширенные записи — второй эшелон выдачи,
            // намеренно после прямых попаданий батча (append, без
            // пересортировки): прямое свидетельство сильнее
            // развёрнутого по цепочке.
            outcome.keys.push(entry.key.clone());
            outcome.entries.push(entry);
        }
        Ok(outcome)
    }
}
