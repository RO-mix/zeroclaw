//! AgREE-style iterative evaluation (stage 8) — isolate behind a trait.

use crate::query::decompose::SubQuestion;
use crate::query::local_graph::LocalGraphAnalysis;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Verdict from an agreement / coverage check (names align with Python `Verdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgreeVerdict {
    Complete,
    GapsFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgreeEvaluation {
    pub verdict: AgreeVerdict,
    pub coverage_score: f64,
    pub refined_sub_questions: Vec<SubQuestion>,
}

#[async_trait]
pub trait AgreeEngine: Send + Sync {
    async fn evaluate(
        &self,
        analysis: &LocalGraphAnalysis,
        sub_questions: &[SubQuestion],
        keywords: &[String],
    ) -> anyhow::Result<AgreeEvaluation>;
}

/// Heuristic AgREE using graph size signals + keyword coverage over [`LocalGraphAnalysis::context_blob`]
/// (populated by [`crate::query::PassageAdjacencyGraphBuilder`](super::local_graph::PassageAdjacencyGraphBuilder)).
#[derive(Debug, Clone)]
pub struct GraphHeuristicAgreeEngine {
    /// Minimum chunk nodes before treating evidence as present.
    pub min_nodes: usize,
    /// Minimum fraction of `keywords` that must appear in `context_blob`.
    pub min_keyword_coverage: f64,
}

impl Default for GraphHeuristicAgreeEngine {
    fn default() -> Self {
        Self {
            min_nodes: 1,
            min_keyword_coverage: 0.35,
        }
    }
}

#[async_trait]
impl AgreeEngine for GraphHeuristicAgreeEngine {
    async fn evaluate(
        &self,
        analysis: &LocalGraphAnalysis,
        _sub_questions: &[SubQuestion],
        keywords: &[String],
    ) -> anyhow::Result<AgreeEvaluation> {
        let blob = &analysis.context_blob;
        if analysis.node_count < self.min_nodes {
            let hint = keywords
                .first()
                .cloned()
                .unwrap_or_else(|| "context".to_string());
            return Ok(AgreeEvaluation {
                verdict: AgreeVerdict::GapsFound,
                coverage_score: 0.15,
                refined_sub_questions: vec![SubQuestion {
                    text: format!("retrieve evidence for: {hint}"),
                    keywords: vec![hint.clone()],
                    weight: 1.0,
                    parent_relation: "AND".into(),
                }],
            });
        }

        if keywords.is_empty() {
            return Ok(AgreeEvaluation {
                verdict: AgreeVerdict::Complete,
                coverage_score: 1.0,
                refined_sub_questions: vec![],
            });
        }

        let mut hits = 0usize;
        let mut first_miss: Option<String> = None;
        for k in keywords {
            let kl = k.to_lowercase();
            if blob.contains(&kl) {
                hits += 1;
            } else if first_miss.is_none() {
                first_miss = Some(k.clone());
            }
        }

        let cov = hits as f64 / keywords.len() as f64;
        if cov >= self.min_keyword_coverage {
            return Ok(AgreeEvaluation {
                verdict: AgreeVerdict::Complete,
                coverage_score: cov,
                refined_sub_questions: vec![],
            });
        }

        let miss_kw = first_miss.unwrap_or_else(|| keywords[0].clone());
        Ok(AgreeEvaluation {
            verdict: AgreeVerdict::GapsFound,
            coverage_score: cov,
            refined_sub_questions: vec![SubQuestion {
                text: format!("narrow retrieval for: {miss_kw}"),
                keywords: vec![miss_kw.clone()],
                weight: 1.0,
                parent_relation: "AND".into(),
            }],
        })
    }
}
