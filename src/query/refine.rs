//! Optional LLM refinement for query decomposition via [`Provider`](crate::providers::traits::Provider).

use crate::providers::traits::Provider;
use crate::query::decompose::{
    DecompositionResult, DecompositionTier, NodeType, QueryDecomposer, SubQuestion,
};

const LLM_DECOMPOSE_PROMPT: &str = "Decompose this question into 2-4 simpler sub-questions that together \
     answer the original. Return JSON:\n\
     {{\"sub_questions\": [\"q1\", \"q2\", ...], \"relation\": \"AND\"|\"OR\"}}\n\n\
     Question: {question}\n\nJSON:";

/// Run deterministic decomposition, then optionally refine with a single LLM call (parity with Python `decompose_async`).
pub async fn decompose_with_optional_llm(
    decomposer: &QueryDecomposer,
    provider: &dyn Provider,
    query: &str,
    refine_model: &str,
    llm_refine_enabled: bool,
    temperature: f64,
) -> anyhow::Result<DecompositionResult> {
    let mut result = decomposer.decompose(query);

    if !llm_refine_enabled
        || !result.is_complex
        || result.tier == DecompositionTier::LlmRefined
        || result.sub_questions.len() > 1
    {
        return Ok(result);
    }

    let prompt = LLM_DECOMPOSE_PROMPT.replace("{question}", query);
    let text = provider
        .chat_with_system(None, &prompt, refine_model, temperature)
        .await?;

    let mut body = text.trim().to_string();
    if body.starts_with("```") {
        let parts: Vec<&str> = body.split("```").collect();
        if parts.len() >= 2 {
            body = parts[1].to_string();
            if let Some(stripped) = body.strip_prefix("json") {
                body = stripped.to_string();
            } else if let Some(stripped) = body.strip_prefix("JSON") {
                body = stripped.to_string();
            }
        }
    }

    let v: serde_json::Value = serde_json::from_str(body.trim())?;
    let subs = v
        .get("sub_questions")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    let relation = v
        .get("relation")
        .and_then(|x| x.as_str())
        .unwrap_or("AND")
        .to_uppercase();

    if subs.len() < 2 {
        return Ok(result);
    }

    let mut new_subs: Vec<SubQuestion> = Vec::new();
    for s in subs.iter().take(4) {
        let t = match s {
            serde_json::Value::String(x) => x.trim(),
            _ => continue,
        };
        if t.is_empty() {
            continue;
        }
        new_subs.push(SubQuestion {
            text: t.to_string(),
            keywords: crate::query::decompose::extract_keywords(t, 10),
            weight: 1.0,
            parent_relation: relation.clone(),
        });
    }

    if new_subs.len() < 2 {
        return Ok(result);
    }

    result.sub_questions = new_subs;
    result.tier = DecompositionTier::LlmRefined;
    result.tree = crate::query::decompose::build_tree(
        &result.sub_questions,
        &NodeType::And,
        &result.original_query,
    );

    tracing::info!(target: "query_decomposition", "llm_refine_applied model={}", refine_model);

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::traits::Provider;
    use async_trait::async_trait;

    struct MockProvider;

    #[async_trait]
    impl Provider for MockProvider {
        async fn chat_with_system(
            &self,
            _system_prompt: Option<&str>,
            _message: &str,
            _model: &str,
            _temperature: f64,
        ) -> anyhow::Result<String> {
            Ok(r#"{"sub_questions": ["What is A?", "What is B?"], "relation": "AND"}"#.into())
        }
    }

    #[tokio::test]
    async fn refine_runs_once_for_long_complex_query() {
        let dec = QueryDecomposer::new();
        let q = "Trace the historical evolution of the legal framework surrounding digital assets in the European Union from 2010 to 2024";
        let out = decompose_with_optional_llm(&dec, &MockProvider, q, "any-model", true, 0.1)
            .await
            .expect("ok");
        assert_eq!(out.tier, DecompositionTier::LlmRefined);
        assert_eq!(out.sub_questions.len(), 2);
        assert_eq!(out.sub_questions[0].text, "What is A?");
    }
}
