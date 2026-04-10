//! Query intent routing (Universal AI Stack P0).
//!
//! Heuristic classification is always available; optional LLM classification uses
//! [`complete_json`](crate::llm::complete_json).

use super::complete_json;
use crate::providers::traits::Provider;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// High-level retrieval / reasoning strategy for a user query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QueryIntent {
    /// Short dialog, no heavy retrieval.
    DirectAnswer,
    /// Semantic / factual lookup (dense or lexical).
    Factual,
    /// Relationship or multi-hop reasoning over a graph.
    Reasoning,
    /// Global patterns (e.g. communities, themes).
    GlobalReasoning,
    /// Multi-step tool + planner workflows.
    WorkflowExecution,
    /// User-specific memory (peer card, observations).
    MemoryRecall,
}

/// Payload returned by [`complete_json`] when classifying with an LLM.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct IntentClassification {
    pub intent: QueryIntent,
    /// Short optional justification for debugging.
    #[serde(default)]
    pub rationale: String,
}

/// Fast path: keyword / length heuristics (no network).
#[must_use]
pub fn classify_intent_heuristic(query: &str) -> QueryIntent {
    let q = query.trim();
    let lower = q.to_ascii_lowercase();

    if lower.contains("what do you remember")
        || lower.contains("что ты помнишь")
        || lower.contains("помнишь обо мне")
        || lower.contains("my preferences")
        || lower.contains("memory about me")
    {
        return QueryIntent::MemoryRecall;
    }

    if lower.contains("workflow")
        || lower.contains("plan steps")
        || lower.contains("multi-step")
        || lower.contains("используй инструмент")
    {
        return QueryIntent::WorkflowExecution;
    }

    if lower.contains("community")
        || lower.contains("overall theme")
        || lower.contains("global pattern")
    {
        return QueryIntent::GlobalReasoning;
    }

    if lower.contains("relationship")
        || lower.contains("connected to")
        || lower.contains("path between")
        || lower.contains("связан")
    {
        return QueryIntent::Reasoning;
    }

    let word_count = q.split_whitespace().count();
    if word_count <= 5 && !q.contains('?') {
        return QueryIntent::DirectAnswer;
    }

    QueryIntent::Factual
}

/// LLM-based classification using structured JSON (small temperature).
pub async fn classify_intent_llm<P>(
    provider: &P,
    model: &str,
    query: &str,
) -> anyhow::Result<QueryIntent>
where
    P: Provider + ?Sized,
{
    let sys = "You classify user queries into exactly one intent label. Be concise in rationale.";
    let user = format!("User query:\n{query}");
    let parsed: IntentClassification = complete_json(provider, model, 0.1, sys, &user, 3).await?;
    Ok(parsed.intent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heuristic_short_chitchat() {
        assert_eq!(
            classify_intent_heuristic("hi there"),
            QueryIntent::DirectAnswer
        );
    }

    #[test]
    fn heuristic_memory_recall_ru() {
        assert_eq!(
            classify_intent_heuristic("Что ты помнишь обо мне?"),
            QueryIntent::MemoryRecall
        );
    }
}
