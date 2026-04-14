//! Query decomposition and Graph-RAG pipeline building blocks (SOTA / ingestion Path B).
//!
//! Deterministic decomposition matches `services/ingestion_service/core/query_decomposer.py`.
//! Optional LLM refine uses [`Provider`](crate::providers::traits::Provider) and configured model routes.

pub mod agree;
pub mod decompose;
pub mod intent;
pub mod json;
pub mod local_graph;
pub mod pipeline;
pub mod project_qdrant;
pub mod refine;
pub mod retrieval;
pub mod stack;

#[cfg(feature = "graph-grpc")]
pub mod grpc;

pub use agree::{AgreeEngine, AgreeEvaluation, AgreeVerdict, GraphHeuristicAgreeEngine};
pub use decompose::{
    DecompositionNode, DecompositionResult, DecompositionTier, NodeType, QueryDecomposer,
    SubQuestion,
};
pub use intent::{IntentResult, QueryIntent, QueryIntentClassifier};
pub use json::{decompose_result_to_http_json, decompose_result_to_json_string};
pub use local_graph::{EphemeralGraphBuilder, LocalGraphAnalysis, PassageAdjacencyGraphBuilder};
#[cfg(feature = "graph-grpc")]
pub use pipeline::graph_rag_query_via_ingestion_client;
pub use pipeline::{
    GraphRagQueryParams, NoopAgreeEngine, NoopEphemeralGraph, NoopVectorRetriever,
    dry_run_decompose_only, graph_rag_query_rust_native,
};
pub use project_qdrant::ProjectQdrantVectorRetriever;
pub use refine::decompose_with_optional_llm;
pub use stack::{
    RustNativeGraphRagOwnedStack, project_qdrant_retriever_from_config, resolve_qdrant_base_url,
};
