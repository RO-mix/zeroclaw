//! Query-classification hint → retrieval pipeline profile (stages, graph hops).
//!
//! Used when `[memory] use_retrieval_pipeline` is true: `load_memory_context_unified` passes
//! the same hint string as model routing (`[[query-classification]]` rules).

use std::time::Duration;

use crate::config::{MemoryConfig, RetrievalHintOverride};
use crate::memory::RetrievalConfig;
use crate::memory::backend::{MemoryBackendKind, classify_memory_backend};

/// Build the base [`RetrievalConfig`] from `[memory]` (Grafeo URL/namespace when enabled).
pub fn base_retrieval_config(cfg: &MemoryConfig) -> RetrievalConfig {
    let (grafeo_url, grafeo_namespace) = if cfg.grafeo.enabled {
        let u = cfg.grafeo.url.trim();
        if u.is_empty() {
            (None, None)
        } else {
            (Some(u.to_string()), Some(cfg.grafeo.namespace.clone()))
        }
    } else {
        (None, None)
    };

    RetrievalConfig {
        stages: cfg.retrieval_stages.clone(),
        fts_early_return_score: cfg.fts_early_return_score,
        cache_max_entries: 256,
        cache_ttl: Duration::from_secs(300),
        stage_timeout_ms: cfg.stage_timeout_ms,
        cognitive_memory: None,
        grafeo_url,
        grafeo_namespace,
        use_rrf_fusion: true,
        rrf_k: 60,
        graph_rag_hops: 2,
        graph_rag_rel_type_allowlist: cfg.graph_rag_rel_type_allowlist.clone(),
        graph_rag_min_expansion_confidence: cfg.graph_rag_min_expansion_confidence,
        graph_rag_sample_first_drop_reason: cfg.graph_rag_sample_first_drop_reason,
    }
}

fn sota_hybrid_backend(cfg: &MemoryConfig) -> bool {
    matches!(
        classify_memory_backend(cfg.backend.trim()),
        MemoryBackendKind::SotaHybrid
    )
}

fn grafeo_configured_for_pipeline(cfg: &MemoryConfig) -> bool {
    cfg.grafeo.enabled && !cfg.grafeo.url.trim().is_empty()
}

/// Stages that require SOTA hybrid + Grafeo wiring for meaningful graph retrieval.
fn is_graph_stack_stage(name: &str) -> bool {
    matches!(name, "graph" | "graph_rag")
}

fn filter_stages_for_gating(
    cfg: &MemoryConfig,
    stages: Vec<String>,
    override_: &RetrievalHintOverride,
) -> Vec<String> {
    let allow_graph = sota_hybrid_backend(cfg) && grafeo_configured_for_pipeline(cfg);
    if allow_graph {
        return stages;
    }

    let before = stages.len();
    let filtered: Vec<String> = stages
        .into_iter()
        .filter(|s| !is_graph_stack_stage(s) && s != "cognitive")
        .collect();
    if filtered.len() < before {
        tracing::debug!(
            target: "memory",
            hint = %override_.hint,
            "Retrieval hint override: dropped graph/graph_rag/cognitive stages (requires hybrid backend + Grafeo)"
        );
    }
    filtered
}

/// Apply `[[memory.retrieval_hint_overrides]]` for a matched classification hint.
pub fn apply_retrieval_hint_overrides(
    cfg: &MemoryConfig,
    mut base: RetrievalConfig,
    query_hint: Option<&str>,
) -> RetrievalConfig {
    let Some(hint) = query_hint.map(str::trim).filter(|s| !s.is_empty()) else {
        return base;
    };

    let Some(override_) = cfg.retrieval_hint_overrides.iter().find(|o| o.hint == hint) else {
        return base;
    };

    if let Some(stages) = &override_.stages {
        let filtered = filter_stages_for_gating(cfg, stages.clone(), override_);
        base.stages = filtered;
    }

    if let Some(hops) = override_.graph_rag_hops {
        if sota_hybrid_backend(cfg) && grafeo_configured_for_pipeline(cfg) {
            base.graph_rag_hops = hops;
        }
    }

    tracing::info!(
        target: "memory",
        hint = %hint,
        stages = ?base.stages,
        graph_rag_hops = base.graph_rag_hops,
        "retrieval profile from query-classification hint"
    );

    base
}

/// Observability label for ADR-005 / plan §6: `"default"` or the classification `hint` when an override exists.
pub fn effective_retrieval_profile_label(cfg: &MemoryConfig, query_hint: Option<&str>) -> String {
    let Some(hint) = query_hint.map(str::trim).filter(|s| !s.is_empty()) else {
        return "default".into();
    };
    if cfg.retrieval_hint_overrides.iter().any(|o| o.hint == hint) {
        hint.to_string()
    } else {
        "default".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hybrid_memory_cfg() -> MemoryConfig {
        let mut cfg = MemoryConfig::default();
        cfg.backend = "hybrid".into();
        cfg.use_retrieval_pipeline = true;
        cfg.grafeo.enabled = true;
        cfg.grafeo.url = "http://localhost:7688".into();
        cfg
    }

    #[test]
    fn override_stages_when_hint_matches() {
        let mut cfg = hybrid_memory_cfg();
        cfg.retrieval_hint_overrides.push(RetrievalHintOverride {
            hint: "deep".into(),
            stages: Some(vec![
                "cache".into(),
                "fts".into(),
                "vector".into(),
                "graph_rag".into(),
            ]),
            graph_rag_hops: Some(3),
        });

        let base = base_retrieval_config(&cfg);
        let out = apply_retrieval_hint_overrides(&cfg, base, Some("deep"));
        assert!(out.stages.contains(&"graph_rag".to_string()));
        assert_eq!(out.graph_rag_hops, 3);
    }

    #[test]
    fn sqlite_backend_strips_graph_stages_from_override() {
        let mut cfg = MemoryConfig::default();
        cfg.backend = "sqlite".into();
        cfg.use_retrieval_pipeline = true;
        cfg.retrieval_hint_overrides.push(RetrievalHintOverride {
            hint: "x".into(),
            stages: Some(vec!["cache".into(), "fts".into(), "graph_rag".into()]),
            graph_rag_hops: None,
        });

        let base = base_retrieval_config(&cfg);
        let out = apply_retrieval_hint_overrides(&cfg, base, Some("x"));
        assert!(!out.stages.iter().any(|s| s == "graph_rag"));
    }

    #[test]
    fn profile_label_default_without_matching_override() {
        let cfg = MemoryConfig::default();
        assert_eq!(
            effective_retrieval_profile_label(&cfg, Some("unknown")),
            "default"
        );
    }

    #[test]
    fn profile_label_matches_when_override_exists() {
        let mut cfg = MemoryConfig::default();
        cfg.retrieval_hint_overrides.push(RetrievalHintOverride {
            hint: "code".into(),
            stages: None,
            graph_rag_hops: None,
        });
        assert_eq!(
            effective_retrieval_profile_label(&cfg, Some("code")),
            "code"
        );
    }

    /// `fts` and `vector` are separate stages; profiles may list both. Measure duplicate recall cost before merging (Grafeo plan §3.8).
    #[test]
    fn profile_may_include_fts_and_vector_distinct_stages() {
        let mut cfg = hybrid_memory_cfg();
        cfg.retrieval_hint_overrides.push(RetrievalHintOverride {
            hint: "bench".into(),
            stages: Some(vec!["fts".into(), "vector".into(), "graph_rag".into()]),
            graph_rag_hops: Some(2),
        });
        let base = base_retrieval_config(&cfg);
        let out = apply_retrieval_hint_overrides(&cfg, base, Some("bench"));
        assert!(out.stages.iter().any(|s| s == "fts"));
        assert!(out.stages.iter().any(|s| s == "vector"));
    }
}
