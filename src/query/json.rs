//! Serialize [`DecompositionResult`](crate::query::decompose::DecompositionResult) to the same JSON shape as `POST /v1/decompose` in `services/ingestion_service/app.py`.

use crate::query::decompose::{DecompositionResult, DecompositionTier, NodeType};
use crate::query::intent::QueryIntent;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
struct HttpDecompose<'a> {
    original_query: &'a str,
    tier: &'static str,
    is_complex: bool,
    intent: &'static str,
    keywords: &'a [String],
    sub_questions: Vec<HttpSubQuestion<'a>>,
    tree: HttpTree,
}

#[derive(Serialize)]
struct HttpSubQuestion<'a> {
    text: &'a str,
    keywords: &'a [String],
    weight: f64,
}

#[derive(Serialize)]
struct HttpTree {
    node_type: &'static str,
    cost: f64,
    children_count: usize,
}

fn tier_name(t: DecompositionTier) -> &'static str {
    match t {
        DecompositionTier::Passthrough => "PASSTHROUGH",
        DecompositionTier::Deterministic => "DETERMINISTIC",
        DecompositionTier::LlmRefined => "LLM_REFINED",
    }
}

fn intent_name(i: QueryIntent) -> &'static str {
    match i {
        QueryIntent::Factual => "FACTUAL",
        QueryIntent::LegalBasis => "LEGAL_BASIS",
        QueryIntent::Exploratory => "EXPLORATORY",
        QueryIntent::Comparison => "COMPARISON",
        QueryIntent::Timeline => "TIMELINE",
        QueryIntent::EntityLookup => "ENTITY_LOOKUP",
        QueryIntent::Summary => "SUMMARY",
    }
}

fn node_type_name(nt: &NodeType) -> &'static str {
    match nt {
        NodeType::And => "AND",
        NodeType::Or => "OR",
        NodeType::Leaf => "LEAF",
    }
}

#[must_use]
pub fn decompose_result_to_http_json(result: &DecompositionResult) -> Value {
    let sub_questions: Vec<HttpSubQuestion<'_>> = result
        .sub_questions
        .iter()
        .map(|sq| HttpSubQuestion {
            text: sq.text.as_str(),
            keywords: &sq.keywords,
            weight: sq.weight,
        })
        .collect();

    let tree = HttpTree {
        node_type: node_type_name(&result.tree.node_type),
        cost: result.tree.cost,
        children_count: result.tree.children.len(),
    };

    let body = HttpDecompose {
        original_query: result.original_query.as_str(),
        tier: tier_name(result.tier),
        is_complex: result.is_complex,
        intent: intent_name(result.intent.intent),
        keywords: &result.keywords,
        sub_questions,
        tree,
    };

    serde_json::to_value(&body).unwrap_or_else(|_| json!({}))
}

/// Tier / node strings without Debug formatting (stable Pascal names).
#[must_use]
pub fn decompose_result_to_json_string(result: &DecompositionResult) -> String {
    let v = decompose_result_to_http_json(result);
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::decompose::QueryDecomposer;

    #[test]
    fn roundtrip_shape() {
        let d = QueryDecomposer::new();
        let r = d.decompose("What is X?");
        let v = decompose_result_to_http_json(&r);
        assert!(v.get("tier").is_some());
        assert!(v.get("sub_questions").is_some());
    }
}
