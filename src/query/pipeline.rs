//! Orchestration shell for a full Rust-native Graph-RAG pipeline (stages 6–9).
//!
//! Ingestion still runs the Python `execute_graph_rag_query` for production-grade retrieval; this
//! module wires decomposition, traits for vector/graph/AgREE, and a JSON response shape compatible
//! with `POST /v1/query`. Pass real Qdrant/Grafeo-backed adapters for richer behavior.

use crate::memory::embeddings::EmbeddingProvider;
use crate::query::agree::{AgreeEngine, AgreeEvaluation, AgreeVerdict};
use crate::query::decompose::{DecompositionResult, QueryDecomposer, SubQuestion};
use crate::query::local_graph::{EphemeralGraphBuilder, LocalGraphAnalysis};
use crate::query::retrieval::{PassageHit, VectorRetriever};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Instant;

/// Parameters matching `GraphRagQueryRequest` / HTTP `POST /v1/query`.
#[derive(Debug, Clone)]
pub struct GraphRagQueryParams {
    pub query: String,
    pub namespace: String,
    pub top_k: i32,
    pub max_agree_iterations: i32,
    pub include_analysis: bool,
    pub include_pipeline_debug: bool,
}

/// Run the Rust Graph-RAG orchestration shell: decompose → embed per sub-question → Qdrant retrieval → ephemeral graph → AgREE (optional extra retrieval rounds).
///
/// **Embedding parity:** use the same embedding model and vector size as ingestion (`EmbeddingClient` /
/// Inference Hub in Python). Mismatched dimensions against indexed points will make search useless or error.
/// For production Path A/B parity today, prefer [`crate::ingest::IngestionClient::graph_rag_query`] (gRPC);
/// this function is the in-process staging shell ([`ProjectQdrantVectorRetriever`](crate::query::ProjectQdrantVectorRetriever) + [`EmbeddingProvider`]).
pub async fn graph_rag_query_rust_native(
    decomposer: &QueryDecomposer,
    params: &GraphRagQueryParams,
    embedder: &dyn EmbeddingProvider,
    vector: &dyn VectorRetriever,
    graph: &dyn EphemeralGraphBuilder,
    agree: &dyn AgreeEngine,
) -> anyhow::Result<Value> {
    let t_start = Instant::now();
    let decomposition = dry_run_decompose_only(decomposer, params);

    let top_k = usize::try_from(params.top_k.max(1)).unwrap_or(1);
    let mut all_passages: Vec<PassageHit> = Vec::new();
    let mut seen_chunk_ids: HashSet<String> = HashSet::new();
    let mut vector_sub_debug: Vec<Value> = Vec::new();

    append_vector_hits_for_subquestions(
        embedder,
        vector,
        &params.namespace,
        top_k,
        &decomposition.sub_questions,
        &mut all_passages,
        &mut seen_chunk_ids,
        &mut vector_sub_debug,
        params.include_pipeline_debug,
        "initial",
    )
    .await?;

    let max_rounds = params.max_agree_iterations.max(1).min(32);
    let mut agree_rounds: i32 = 0;
    let mut analysis: LocalGraphAnalysis;
    let mut evaluation: AgreeEvaluation;

    loop {
        agree_rounds += 1;
        graph
            .build_from_passages(&params.namespace, &all_passages)
            .await?;
        analysis = graph.analyze().await?;
        evaluation = agree
            .evaluate(
                &analysis,
                &decomposition.sub_questions,
                &decomposition.keywords,
            )
            .await?;

        if evaluation.verdict == AgreeVerdict::Complete {
            break;
        }
        if agree_rounds >= max_rounds || evaluation.refined_sub_questions.is_empty() {
            break;
        }

        append_vector_hits_for_subquestions(
            embedder,
            vector,
            &params.namespace,
            top_k,
            &evaluation.refined_sub_questions,
            &mut all_passages,
            &mut seen_chunk_ids,
            &mut vector_sub_debug,
            params.include_pipeline_debug,
            "agree_refine",
        )
        .await?;
    }

    graph.cleanup().await?;

    let total_ms = u64::try_from(t_start.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(build_pipeline_json(
        params,
        &decomposition,
        &all_passages,
        &analysis,
        &evaluation,
        agree_rounds,
        total_ms,
        &vector_sub_debug,
    ))
}

/// Vector search for each sub-question, deduping by `chunk_id` into `passages`.
async fn append_vector_hits_for_subquestions(
    embedder: &dyn EmbeddingProvider,
    vector: &dyn VectorRetriever,
    namespace: &str,
    top_k: usize,
    sub_questions: &[SubQuestion],
    passages: &mut Vec<PassageHit>,
    seen_chunk_ids: &mut HashSet<String>,
    vector_sub_debug: &mut Vec<Value>,
    include_pipeline_debug: bool,
    trace_label: &str,
) -> anyhow::Result<()> {
    for sq in sub_questions {
        let preview: String = sq.text.chars().take(160).collect();
        let emb = match embedder.embed_one(&sq.text).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "embedding failed for sub-question");
                if include_pipeline_debug {
                    vector_sub_debug.push(json!({
                        "trace": trace_label,
                        "sub_question_preview": preview,
                        "error": format!("embed: {e}"),
                    }));
                }
                continue;
            }
        };
        if emb.is_empty() {
            if include_pipeline_debug {
                vector_sub_debug.push(json!({
                    "trace": trace_label,
                    "sub_question_preview": preview,
                    "skipped": "empty_embedding",
                }));
            }
            continue;
        }

        let before = seen_chunk_ids.len();
        match vector.search_by_embedding(namespace, &emb, top_k).await {
            Ok(hits) => {
                let q_hits = hits.len();
                for h in hits {
                    if !h.chunk_id.is_empty() && seen_chunk_ids.insert(h.chunk_id.clone()) {
                        passages.push(h);
                    }
                }
                if include_pipeline_debug {
                    vector_sub_debug.push(json!({
                        "trace": trace_label,
                        "sub_question_preview": preview,
                        "qdrant_hits": q_hits,
                        "new_unique_chunks": seen_chunk_ids.len().saturating_sub(before),
                    }));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "vector search failed for sub-question");
                if include_pipeline_debug {
                    vector_sub_debug.push(json!({
                        "trace": trace_label,
                        "sub_question_preview": preview,
                        "error": format!("search: {e}"),
                    }));
                }
            }
        }
    }
    Ok(())
}

fn build_pipeline_json(
    params: &GraphRagQueryParams,
    decomp: &DecompositionResult,
    passages: &[PassageHit],
    analysis: &LocalGraphAnalysis,
    evaluation: &AgreeEvaluation,
    agree_iterations: i32,
    total_ms: u64,
    vector_sub_debug: &[Value],
) -> Value {
    let tier_name = serde_json::to_value(decomp.tier)
        .ok()
        .and_then(|v| v.as_str().map(std::string::ToString::to_string))
        .unwrap_or_else(|| "DETERMINISTIC".into());

    let mut response = json!({
        "query": params.query,
        "sub_questions": decomp.sub_questions.iter().map(|sq| json!({ "text": sq.text, "keywords": sq.keywords })).collect::<Vec<_>>(),
        "passages": passages.iter().take(20).map(|p| json!({ "chunk_id": p.chunk_id, "doc_id": p.doc_id, "score": p.score })).collect::<Vec<_>>(),
        "evidence_chains": analysis.evidence_chains,
        "agree": {
            "verdict": evaluation.verdict,
            "iterations": agree_iterations,
            "coverage_score": evaluation.coverage_score,
            "gaps": [],
        },
        "graph_seeds": [],
        "keywords": decomp.keywords,
        "total_ms": total_ms,
        "pipeline_log": [
            { "step": "decompose", "tier": tier_name, "sub_questions": decomp.sub_questions.len() },
            { "step": "vector_search", "passages": passages.len() },
            { "step": "local_graph", "nodes": analysis.node_count, "edges": analysis.edge_count },
            { "step": "agree", "verdict": evaluation.verdict, "iterations": agree_iterations }
        ],
        "rust_native": true,
    });

    if params.include_analysis {
        response["analysis"] = json!({
            "node_count": analysis.node_count,
            "edge_count": analysis.edge_count,
        });
    }

    if params.include_pipeline_debug {
        response["pipeline_debug"] = json!({
            "vector_per_subquestion": vector_sub_debug,
            "local_graph_namespace": analysis.namespace,
        });
    }

    response
}

/// No-op vector retriever for tests and staging (no Qdrant hits).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopVectorRetriever;

#[async_trait]
impl VectorRetriever for NoopVectorRetriever {
    async fn search_by_embedding(
        &self,
        _namespace: &str,
        _query_embedding: &[f32],
        _limit: usize,
    ) -> anyhow::Result<Vec<PassageHit>> {
        Ok(vec![])
    }
}

/// No-op ephemeral graph (empty analysis) until Grafeo/local builder is fully ported.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopEphemeralGraph;

#[async_trait]
impl EphemeralGraphBuilder for NoopEphemeralGraph {
    async fn build_from_passages(
        &self,
        _namespace: &str,
        _passages: &[PassageHit],
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn analyze(&self) -> anyhow::Result<LocalGraphAnalysis> {
        Ok(LocalGraphAnalysis {
            node_count: 0,
            edge_count: 0,
            namespace: "noop".to_string(),
            evidence_chains: vec![],
            context_blob: String::new(),
        })
    }

    async fn cleanup(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// AgREE engine that always reports complete (for wiring tests).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAgreeEngine;

#[async_trait]
impl AgreeEngine for NoopAgreeEngine {
    async fn evaluate(
        &self,
        _analysis: &LocalGraphAnalysis,
        _sub_questions: &[SubQuestion],
        _keywords: &[String],
    ) -> anyhow::Result<AgreeEvaluation> {
        Ok(AgreeEvaluation {
            verdict: AgreeVerdict::Complete,
            coverage_score: 1.0,
            refined_sub_questions: vec![],
        })
    }
}

/// Decomposition-only slice of the pipeline (for tests and incremental wiring).
#[must_use]
pub fn dry_run_decompose_only(
    decomposer: &QueryDecomposer,
    params: &GraphRagQueryParams,
) -> DecompositionResult {
    decomposer.decompose(&params.query)
}

#[cfg(feature = "graph-grpc")]
/// Delegate Graph-RAG to the ingestion service (same JSON as HTTP `POST /v1/query`).
pub async fn graph_rag_query_via_ingestion_client(
    client: &mut crate::ingest::IngestionClient,
    params: &GraphRagQueryParams,
) -> anyhow::Result<Value> {
    client
        .graph_rag_query(
            &params.query,
            &params.namespace,
            params.top_k,
            params.max_agree_iterations,
            params.include_analysis,
            params.include_pipeline_debug,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_returns_subquestions() {
        let d = QueryDecomposer::new();
        let p = GraphRagQueryParams {
            query: "What is X?".into(),
            namespace: "default".into(),
            top_k: 10,
            max_agree_iterations: 2,
            include_analysis: true,
            include_pipeline_debug: false,
        };
        let r = dry_run_decompose_only(&d, &p);
        assert_eq!(r.sub_questions.len(), 1);
    }

    #[tokio::test]
    async fn rust_native_pipeline_runs_with_noop_adapters() {
        let d = QueryDecomposer::new();
        let p = GraphRagQueryParams {
            query: "What is X?".into(),
            namespace: "default".into(),
            top_k: 10,
            max_agree_iterations: 2,
            include_analysis: true,
            include_pipeline_debug: true,
        };
        let r = graph_rag_query_rust_native(
            &d,
            &p,
            &crate::memory::embeddings::NoopEmbedding,
            &NoopVectorRetriever,
            &NoopEphemeralGraph,
            &NoopAgreeEngine,
        )
        .await
        .expect("pipeline");
        assert_eq!(r.get("rust_native").and_then(|x| x.as_bool()), Some(true));
        assert!(r.get("pipeline_log").is_some());
    }

    #[tokio::test]
    async fn rust_native_fills_passages_with_embed_and_retriever() {
        struct TinyEmbedder;

        #[async_trait::async_trait]
        impl EmbeddingProvider for TinyEmbedder {
            fn name(&self) -> &str {
                "tiny"
            }

            fn dimensions(&self) -> usize {
                2
            }

            async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f32>>> {
                Ok(texts.iter().map(|_| vec![0.1_f32, 0.2_f32]).collect())
            }
        }

        struct OneHitRetriever;

        #[async_trait::async_trait]
        impl VectorRetriever for OneHitRetriever {
            async fn search_by_embedding(
                &self,
                _namespace: &str,
                query_embedding: &[f32],
                _limit: usize,
            ) -> anyhow::Result<Vec<PassageHit>> {
                if query_embedding.is_empty() {
                    return Ok(vec![]);
                }
                Ok(vec![PassageHit {
                    chunk_id: "c1".into(),
                    text: "hello".into(),
                    doc_id: "d1".into(),
                    score: 0.9,
                }])
            }
        }

        let d = QueryDecomposer::new();
        let p = GraphRagQueryParams {
            query: "What is X?".into(),
            namespace: "default".into(),
            top_k: 10,
            max_agree_iterations: 2,
            include_analysis: true,
            include_pipeline_debug: false,
        };
        let r = graph_rag_query_rust_native(
            &d,
            &p,
            &TinyEmbedder,
            &OneHitRetriever,
            &NoopEphemeralGraph,
            &NoopAgreeEngine,
        )
        .await
        .expect("pipeline");
        let passages = r["passages"].as_array().expect("passages array");
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0]["chunk_id"], "c1");
    }
}
