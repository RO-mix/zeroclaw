//! Ephemeral local graph + Grafeo seed stage (stage 7).
//!
//! [`PassageAdjacencyGraphBuilder`] builds a lightweight co-occurrence view from retrieved
//! passages (chunk nodes, edges within the same `doc_id`). Full parity with Python
//! `LocalGraphBuilder` + Grafeo remains in the ingestion service; this type supports the
//! Rust-native `graph_rag_query_rust_native` path.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use uuid::Uuid;

/// Analysis snapshot after building an ephemeral graph from passages.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocalGraphAnalysis {
    pub node_count: usize,
    pub edge_count: usize,
    pub namespace: String,
    /// Evidence chains (shape aligned with ingestion `POST /v1/query`).
    #[serde(default)]
    pub evidence_chains: Vec<serde_json::Value>,
    /// Lowercased concatenation of passage text (capped) for keyword coverage in AgREE.
    #[serde(default)]
    pub context_blob: String,
}

#[async_trait]
pub trait EphemeralGraphBuilder: Send + Sync {
    async fn build_from_passages(
        &self,
        namespace: &str,
        passages: &[crate::query::retrieval::PassageHit],
    ) -> anyhow::Result<()>;

    async fn analyze(&self) -> anyhow::Result<LocalGraphAnalysis>;

    async fn cleanup(&self) -> anyhow::Result<()>;
}

const CONTEXT_BLOB_MAX: usize = 8192;

#[derive(Debug)]
struct PassageGraphState {
    /// Ephemeral namespace label (`_query_{uuid}`), aligned with Python temp graph pattern.
    query_ns: String,
    passages: Vec<crate::query::retrieval::PassageHit>,
}

/// Builds node/edge counts and evidence chains from retrieved passages (same-doc chunk links).
#[derive(Debug, Default)]
pub struct PassageAdjacencyGraphBuilder {
    state: Mutex<Option<PassageGraphState>>,
}

impl PassageAdjacencyGraphBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }
}

#[async_trait]
impl EphemeralGraphBuilder for PassageAdjacencyGraphBuilder {
    async fn build_from_passages(
        &self,
        _namespace: &str,
        passages: &[crate::query::retrieval::PassageHit],
    ) -> anyhow::Result<()> {
        let query_ns = format!("_query_{}", Uuid::new_v4());
        *self.state.lock().expect("passage graph mutex") = Some(PassageGraphState {
            query_ns,
            passages: passages.to_vec(),
        });
        Ok(())
    }

    async fn analyze(&self) -> anyhow::Result<LocalGraphAnalysis> {
        let guard = self.state.lock().expect("passage graph mutex");
        let Some(st) = guard.as_ref() else {
            return Ok(LocalGraphAnalysis {
                namespace: "unbuilt".to_string(),
                ..Default::default()
            });
        };

        let chunk_ids: HashSet<String> = st
            .passages
            .iter()
            .map(|p| p.chunk_id.clone())
            .filter(|s| !s.is_empty())
            .collect();
        let node_count = chunk_ids.len();

        let mut by_doc: HashMap<String, Vec<String>> = HashMap::new();
        for p in &st.passages {
            if p.chunk_id.is_empty() {
                continue;
            }
            by_doc
                .entry(p.doc_id.clone())
                .or_default()
                .push(p.chunk_id.clone());
        }

        let mut edge_count = 0usize;
        for chunks in by_doc.values() {
            let n = chunks.len();
            if n >= 2 {
                edge_count += n * (n - 1) / 2;
            }
        }

        let mut evidence_chains: Vec<serde_json::Value> = Vec::new();
        for (doc_id, cids) in &by_doc {
            if cids.is_empty() {
                continue;
            }
            evidence_chains.push(json!({
                "doc_id": doc_id,
                "chunk_ids": cids,
                "score": 1.0,
            }));
        }

        let mut blob = String::new();
        for p in &st.passages {
            if !blob.is_empty() {
                blob.push(' ');
            }
            blob.push_str(&p.text.to_lowercase());
            if blob.len() >= CONTEXT_BLOB_MAX {
                blob.truncate(CONTEXT_BLOB_MAX);
                break;
            }
        }

        Ok(LocalGraphAnalysis {
            node_count,
            edge_count,
            namespace: st.query_ns.clone(),
            evidence_chains,
            context_blob: blob,
        })
    }

    async fn cleanup(&self) -> anyhow::Result<()> {
        *self.state.lock().expect("passage graph mutex") = None;
        Ok(())
    }
}
