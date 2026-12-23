//! Internal retrieval strategies for the SQLite memory backend (CAP-2).
//!
//! [`RetrievalStrategy`] factors the three built-in recall paths out of
//! `SqliteMemory::recall_scoped` behind one internal trait: keyword-only
//! (FTS5 BM25), vector-only (cosine similarity), and the weighted hybrid
//! merge. The implementations are a pure move of the pre-existing
//! stage/merge code: stage gating, scoring, and ordering are byte-identical
//! to the former inline branching on `SearchMode`. The strategy is selected
//! per recall from the handle's canonical `search_mode` and blend weights,
//! so no new state is introduced on the handle. Chain recall (9-23) is a
//! decorator strategy ([`ChainRecallStrategy`], 10-2-2); the LIKE fallback
//! lives downstream of the strategy and is untouched.

mod chain;

pub use chain::{ChainExpansionContext, ChainExpansionOutcome, ChainRecallStrategy};

use rusqlite::Connection;
use std::sync::Arc;
use zeroclaw_config::schema::SearchMode;

use crate::sqlite::SqliteMemory;
use crate::vector::{self, ScoredResult};

/// How a strategy consumes the query embedding.
///
/// Mirrors the former `match self.search_mode` block in `recall_scoped`:
/// the keyword-only path never embeds, the vector-only path fails recall on
/// an embedder error, and the hybrid path degrades to keyword-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingNeed {
    /// Keyword-only: the query is never embedded.
    Unused,
    /// Vector-only: an embedder error aborts the recall.
    Required,
    /// Hybrid: an embedder error logs a warning and recall carries on
    /// keyword-only, the same path a deployment without an embedder takes.
    BestEffort,
}

/// Scope of a single recall request as seen by a retrieval strategy.
///
/// Every field is resolved by the caller from the recall arguments and the
/// handle config; the strategy applies them to the stage queries exactly
/// like the former inline code.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetrievalScope<'a> {
    /// Session filter; `None` recalls across sessions.
    pub session_id: Option<&'a str>,
    /// Allowed agent ids; `None` recalls across agents.
    pub agent_filter: Option<&'a [String]>,
    /// Durable global rows (`core`/`daily` saved without a session) reach a
    /// session-scoped recall. Computed by the caller: a live vector stage
    /// or the keyword-reach flag enables it.
    pub global_reach: bool,
}

/// Result of one strategy run: the merged, scored candidates plus the
/// observability path label the former inline code derived from which
/// stages produced rows.
#[derive(Debug)]
pub struct StrategyOutcome {
    /// `memory.recall_selection` path label: "hybrid", "vector", or "fts".
    pub path: &'static str,
    /// Merged candidates in final ranking order. The hybrid merge truncates
    /// to the recall limit; the FTS/vector-only paths leave truncation to
    /// the caller, as before.
    pub merged: Vec<ScoredResult>,
}

/// Internal retrieval strategy over the SQLite memory store (CAP-2).
pub trait RetrievalStrategy: Send + Sync {
    /// Strategy name for diagnostics and selection tests.
    fn name(&self) -> &'static str;

    /// How the recall path should produce the query embedding.
    fn embedding_need(&self) -> EmbeddingNeed;

    /// Run the strategy's stages and merge. Byte-identical to the former
    /// inline stage/merge block for the matching `SearchMode`.
    fn retrieve(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
        candidate_limit: usize,
        query_embedding: Option<&[f32]>,
        scope: &RetrievalScope<'_>,
    ) -> anyhow::Result<StrategyOutcome>;

    /// Chain expansion over the rejected superseded candidates (10-2-2,
    /// recall ступень А, 9-23 semantics). The kernel reports the candidates
    /// and the surviving direct-hit keys after its batch fetch; the strategy
    /// returns the expanded entries and their keys (the fact of expansion;
    /// the kernel keeps the `graph_expanded` observability). Default: no
    /// expansion, byte-identical to pre-10-2-2 behavior.
    fn expand_chains(
        &self,
        _ctx: &ChainExpansionContext<'_>,
    ) -> anyhow::Result<ChainExpansionOutcome> {
        Ok(ChainExpansionOutcome::default())
    }
}

/// Keyword stage shared by the FTS and hybrid strategies: the same
/// agent/global-reach branching the inline code applied.
fn keyword_stage(
    conn: &Connection,
    query: &str,
    candidate_limit: usize,
    scope: &RetrievalScope<'_>,
) -> Vec<(String, f32)> {
    if let Some(agent_filter) = scope.agent_filter {
        if scope.global_reach {
            SqliteMemory::fts5_search_for_session_and_agents(
                conn,
                query,
                candidate_limit,
                scope.session_id,
                agent_filter,
            )
            .unwrap_or_default()
        } else {
            SqliteMemory::fts5_search_scoped(conn, query, candidate_limit, None, Some(agent_filter))
                .unwrap_or_default()
        }
    } else if scope.global_reach {
        SqliteMemory::fts5_search_for_session(conn, query, candidate_limit, scope.session_id)
            .unwrap_or_default()
    } else {
        SqliteMemory::fts5_search(conn, query, candidate_limit).unwrap_or_default()
    }
}

/// Vector stage shared by the vector and hybrid strategies. Without a query
/// embedding the stage yields nothing, matching the former inline gating.
fn vector_stage(
    conn: &Connection,
    query_embedding: Option<&[f32]>,
    candidate_limit: usize,
    scope: &RetrievalScope<'_>,
) -> Vec<(String, f32)> {
    let Some(embedding) = query_embedding else {
        return Vec::new();
    };
    if let Some(agent_filter) = scope.agent_filter {
        SqliteMemory::vector_search_for_agents(
            conn,
            embedding,
            candidate_limit,
            None,
            scope.session_id,
            agent_filter,
        )
        .unwrap_or_default()
    } else {
        SqliteMemory::vector_search(conn, embedding, candidate_limit, None, scope.session_id)
            .unwrap_or_default()
    }
}

/// FTS-only survivors mapped onto the [0, 1] axis (batch-max BM25
/// normalization, matching hybrid_merge's internal keyword normalization)
/// so downstream relevance thresholding and the injection rerank stage see
/// one calibrated scale, whether or not the vector stage is live.
fn fts_only_merged(keyword_results: &[(String, f32)]) -> Vec<ScoredResult> {
    crate::normalize::bm25_to_unit(keyword_results)
        .into_iter()
        .map(|(id, score)| ScoredResult {
            id,
            vector_score: None,
            keyword_score: Some(score),
            final_score: score,
        })
        .collect()
}

fn vector_only_merged(vector_results: &[(String, f32)]) -> Vec<ScoredResult> {
    vector_results
        .iter()
        .map(|(id, score)| ScoredResult {
            id: id.clone(),
            vector_score: Some(*score),
            keyword_score: None,
            final_score: *score,
        })
        .collect()
}

/// Keyword-only retrieval (FTS5 BM25). Former `SearchMode::Bm25` path.
pub struct FtsStrategy;

impl RetrievalStrategy for FtsStrategy {
    fn name(&self) -> &'static str {
        "fts"
    }

    fn embedding_need(&self) -> EmbeddingNeed {
        EmbeddingNeed::Unused
    }

    fn retrieve(
        &self,
        conn: &Connection,
        query: &str,
        _limit: usize,
        candidate_limit: usize,
        _query_embedding: Option<&[f32]>,
        scope: &RetrievalScope<'_>,
    ) -> anyhow::Result<StrategyOutcome> {
        let keyword_results = keyword_stage(conn, query, candidate_limit, scope);
        // The vector stage never runs on this path, so the legacy path label
        // is "fts" whatever the keyword stage returned.
        Ok(StrategyOutcome {
            path: "fts",
            merged: fts_only_merged(&keyword_results),
        })
    }
}

/// Vector-only retrieval (cosine similarity). Former `SearchMode::Embedding`
/// path.
pub struct VectorStrategy;

impl RetrievalStrategy for VectorStrategy {
    fn name(&self) -> &'static str {
        "vector"
    }

    fn embedding_need(&self) -> EmbeddingNeed {
        EmbeddingNeed::Required
    }

    fn retrieve(
        &self,
        conn: &Connection,
        _query: &str,
        _limit: usize,
        candidate_limit: usize,
        query_embedding: Option<&[f32]>,
        scope: &RetrievalScope<'_>,
    ) -> anyhow::Result<StrategyOutcome> {
        let vector_results = vector_stage(conn, query_embedding, candidate_limit, scope);
        // Legacy label: "vector" when the stage produced rows, else "fts".
        let path = if vector_results.is_empty() {
            "fts"
        } else {
            "vector"
        };
        Ok(StrategyOutcome {
            path,
            merged: vector_only_merged(&vector_results),
        })
    }
}

/// Weighted hybrid retrieval (keyword + vector fusion). Former
/// `SearchMode::Hybrid` path.
pub struct HybridStrategy {
    vector_weight: f32,
    keyword_weight: f32,
}

impl RetrievalStrategy for HybridStrategy {
    fn name(&self) -> &'static str {
        "hybrid"
    }

    fn embedding_need(&self) -> EmbeddingNeed {
        EmbeddingNeed::BestEffort
    }

    fn retrieve(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
        candidate_limit: usize,
        query_embedding: Option<&[f32]>,
        scope: &RetrievalScope<'_>,
    ) -> anyhow::Result<StrategyOutcome> {
        let keyword_results = keyword_stage(conn, query, candidate_limit, scope);
        let vector_results = vector_stage(conn, query_embedding, candidate_limit, scope);
        let merged = if vector_results.is_empty() {
            fts_only_merged(&keyword_results)
        } else if keyword_results.is_empty() {
            vector_only_merged(&vector_results)
        } else {
            vector::hybrid_merge(
                &vector_results,
                &keyword_results,
                self.vector_weight,
                self.keyword_weight,
                limit,
            )
        };
        let path = if !vector_results.is_empty() && !keyword_results.is_empty() {
            "hybrid"
        } else if !vector_results.is_empty() {
            "vector"
        } else {
            "fts"
        };
        Ok(StrategyOutcome { path, merged })
    }
}

/// Select the built-in strategy for a handle's canonical search mode.
///
/// Pure function of the mode, blend weights, and the chain-recall flag: the
/// strategy holds no state beyond those inputs, so the per-recall selection
/// cannot drift from the handle's config. `SearchMode::Chain` composes the
/// chain decorator over the hybrid base; the legacy
/// `chain_recall_enabled` flag wraps any base mode in the same decorator, so
/// flag-only deployments keep their pre-10-2-2 expansion behavior
/// byte-identical (with the flag off no decorator is added at all).
pub fn select_strategy(
    search_mode: &SearchMode,
    vector_weight: f32,
    keyword_weight: f32,
    chain_recall_enabled: bool,
) -> Arc<dyn RetrievalStrategy> {
    let base: Arc<dyn RetrievalStrategy> = match search_mode {
        SearchMode::Bm25 => Arc::new(FtsStrategy),
        SearchMode::Embedding => Arc::new(VectorStrategy),
        SearchMode::Hybrid | SearchMode::Chain => Arc::new(HybridStrategy {
            vector_weight,
            keyword_weight,
        }),
    };
    if chain_recall_enabled || matches!(search_mode, SearchMode::Chain) {
        Arc::new(ChainRecallStrategy {
            inner: base,
            chain_recall_enabled,
        })
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_strategy_maps_search_mode_to_builtin_strategies() {
        assert_eq!(
            select_strategy(&SearchMode::Bm25, 0.7, 0.3, false).name(),
            "fts"
        );
        assert_eq!(
            select_strategy(&SearchMode::Embedding, 0.7, 0.3, false).name(),
            "vector"
        );
        assert_eq!(
            select_strategy(&SearchMode::Hybrid, 0.7, 0.3, false).name(),
            "hybrid"
        );
    }

    #[test]
    fn select_strategy_maps_chain_mode_and_flag_to_chain_decorator() {
        // 10-2-2: `search_mode = "chain"` selects the chain decorator even
        // with the flag off (inert: retrieval equals the hybrid base);
        // the legacy flag wraps any base mode in the same decorator.
        assert_eq!(
            select_strategy(&SearchMode::Chain, 0.7, 0.3, false).name(),
            "chain"
        );
        assert_eq!(
            select_strategy(&SearchMode::Hybrid, 0.7, 0.3, true).name(),
            "chain"
        );
        assert_eq!(
            select_strategy(&SearchMode::Bm25, 0.7, 0.3, true).name(),
            "chain"
        );
        // Flag off + a built-in mode: no decorator, byte-identical to 10-2-1.
        assert_eq!(
            select_strategy(&SearchMode::Bm25, 0.7, 0.3, false).name(),
            "fts"
        );
    }

    #[test]
    fn chain_decorator_embedding_need_mirrors_inner_base() {
        // Chain composes over the hybrid base: embedding is best-effort,
        // exactly like `search_mode = "hybrid"`.
        assert_eq!(
            select_strategy(&SearchMode::Chain, 0.7, 0.3, false).embedding_need(),
            EmbeddingNeed::BestEffort
        );
        assert_eq!(
            select_strategy(&SearchMode::Chain, 0.7, 0.3, true).embedding_need(),
            EmbeddingNeed::BestEffort
        );
    }

    #[test]
    fn non_chain_strategies_do_not_expand() {
        // Default (flag off): the built-in strategies never expand chains;
        // the kernel's observability stays at graph_expanded = 0.
        for mode in [SearchMode::Bm25, SearchMode::Embedding, SearchMode::Hybrid] {
            let strategy = select_strategy(&mode, 0.7, 0.3, false);
            let ctx = ChainExpansionContext {
                conn: &dummy_conn(),
                superseded_candidates: &[("id".into(), 1.0)],
                direct_keys: &Default::default(),
                session_id: None,
                agent_filter: None,
                vector_live: false,
                since: None,
                until: None,
            };
            let outcome = strategy.expand_chains(&ctx).unwrap();
            assert!(
                outcome.entries.is_empty() && outcome.keys.is_empty(),
                "mode {mode:?} must not expand"
            );
        }
    }

    #[test]
    fn chain_decorator_inert_without_flag() {
        // `search_mode = "chain"` with the flag off: no expansion. The
        // mode only takes effect together with `chain_recall_enabled`.
        let strategy = select_strategy(&SearchMode::Chain, 0.7, 0.3, false);
        let ctx = ChainExpansionContext {
            conn: &dummy_conn(),
            superseded_candidates: &[("id".into(), 1.0)],
            direct_keys: &Default::default(),
            session_id: None,
            agent_filter: None,
            vector_live: false,
            since: None,
            until: None,
        };
        let outcome = strategy.expand_chains(&ctx).unwrap();
        assert!(outcome.entries.is_empty() && outcome.keys.is_empty());
    }

    /// In-memory connection for expand_chains gating tests: the disabled
    /// paths return before touching the database.
    fn dummy_conn() -> rusqlite::Connection {
        rusqlite::Connection::open_in_memory().unwrap()
    }

    #[test]
    fn embedding_need_matches_legacy_search_mode_semantics() {
        assert_eq!(
            select_strategy(&SearchMode::Bm25, 0.7, 0.3, false).embedding_need(),
            EmbeddingNeed::Unused
        );
        assert_eq!(
            select_strategy(&SearchMode::Embedding, 0.7, 0.3, false).embedding_need(),
            EmbeddingNeed::Required
        );
        assert_eq!(
            select_strategy(&SearchMode::Hybrid, 0.7, 0.3, false).embedding_need(),
            EmbeddingNeed::BestEffort
        );
    }
}
