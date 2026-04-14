//! P4c: operational Grafeo namespace vs corpus / KG-RAG ingest boundary (ADR-005, query-pipeline §Phase 4).
//!
//! Proves that a node written only under the **corpus** `namespace` is invisible to queries scoped to the
//! **operational** `namespace` (same mechanism as `project_knowledge` / `Entity` + `namespace` in Cypher).
//!
//! **Run against live Grafeo** (optional): `GRAFEO_URL=http://host:7474 cargo test -p zeroclawlabs --test integration ingest_graph_isolation -- --nocapture`
//!
//! When Grafeo is down, the main test **returns early** (same pattern as [`super::graph_e2e`] `skip_if_grafeo_unavailable`).
//!
//! **Note:** Some Grafeo HTTP builds reject plain JSON strings in parameterized Cypher (`$id`, etc.). This test uses
//! **single-quoted literals** with escaping for controlled test strings (UUID id + fixed namespace tokens) so it
//! matches what `project_query_tool` does (namespace in the query text, not in Bolt param encoding).

use serde_json::json;
use zeroclaw::config::GrafeoConfig;
use zeroclaw::graph::client::GrafeoClient;

fn grafeo_url() -> String {
    std::env::var("GRAFEO_URL").unwrap_or_else(|_| "http://localhost:7474".to_string())
}

/// Operational graph namespace (agent / `memory.grafeo.namespace` analogue in tests).
fn operational_namespace() -> String {
    std::env::var("ZEROCLAW_E2E_OPERATIONAL_NAMESPACE")
        .unwrap_or_else(|_| "zeroclaw_e2e_operational".to_string())
}

/// Corpus / bulk ingest namespace (must stay distinct from operational in assertions).
fn corpus_namespace() -> String {
    std::env::var("ZEROCLAW_E2E_CORPUS_NAMESPACE")
        .unwrap_or_else(|_| "zeroclaw_e2e_corpus_ingest".to_string())
}

/// Escape a value for use inside a **single-quoted** Cypher string literal.
fn cypher_quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

async fn grafeo_available() -> bool {
    let client = reqwest::Client::new();
    let url = format!("{}/", grafeo_url().trim_end_matches('/'));
    match client
        .get(&url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success() || resp.status().as_u16() == 404,
        Err(_) => false,
    }
}

macro_rules! skip_if_grafeo_unavailable {
    () => {
        if !grafeo_available().await {
            eprintln!("SKIPPED: Grafeo not available at {}", grafeo_url());
            return;
        }
    };
}

fn e2e_grafeo_config() -> GrafeoConfig {
    GrafeoConfig {
        enabled: true,
        url: grafeo_url(),
        namespace: operational_namespace(),
    }
}

fn cypher_row_count(value: &serde_json::Value) -> usize {
    value
        .get("rows")
        .and_then(|r| r.as_array())
        .map(std::vec::Vec::len)
        .unwrap_or(0)
}

#[tokio::test]
async fn corpus_marker_not_visible_in_operational_cypher_scope() {
    skip_if_grafeo_unavailable!();

    let op_ns = operational_namespace();
    let corpus_ns = corpus_namespace();
    assert_ne!(
        op_ns, corpus_ns,
        "set distinct ZEROCLAW_E2E_OPERATIONAL_NAMESPACE / ZEROCLAW_E2E_CORPUS_NAMESPACE"
    );

    let marker_id = format!("p4c_iso_{}", uuid::Uuid::new_v4());
    let config = e2e_grafeo_config();
    let client = match GrafeoClient::new(&config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("SKIPPED: GrafeoClient::new failed: {e}");
            return;
        }
    };

    let props_json =
        serde_json::to_string(&json!({ "p4c": "isolation_marker" })).expect("props json");
    let create_q = format!(
        "CREATE (n:Entity {{ id: '{id}', name: 'p4c_isolation_marker', namespace: '{ns}', properties: '{props}', source_chunk_ids: 'p4c_chunk' }}) RETURN n.id as id",
        id = cypher_quote(&marker_id),
        ns = cypher_quote(&corpus_ns),
        props = cypher_quote(&props_json),
    );

    let create_res = client.execute_cypher(&create_q, None).await;
    if let Err(e) = &create_res {
        eprintln!("CREATE failed: {e}");
    }
    assert!(
        create_res.is_ok(),
        "seed Entity in corpus namespace: {:?}",
        create_res.err()
    );

    let match_op = format!(
        "MATCH (n:Entity {{ namespace: '{ns}', id: '{id}' }}) RETURN n.id as id",
        ns = cypher_quote(&op_ns),
        id = cypher_quote(&marker_id),
    );
    let op_res = client
        .execute_cypher(&match_op, None)
        .await
        .expect("operational MATCH");
    assert_eq!(
        cypher_row_count(&op_res),
        0,
        "marker must not appear when querying operational namespace"
    );

    let match_corpus = format!(
        "MATCH (n:Entity {{ namespace: '{ns}', id: '{id}' }}) RETURN n.id as id",
        ns = cypher_quote(&corpus_ns),
        id = cypher_quote(&marker_id),
    );
    let corpus_res = client
        .execute_cypher(&match_corpus, None)
        .await
        .expect("corpus MATCH");
    assert_eq!(
        cypher_row_count(&corpus_res),
        1,
        "marker must exist in corpus namespace after CREATE"
    );

    let del_q = format!(
        "MATCH (n:Entity {{ namespace: '{ns}', id: '{id}' }}) DELETE n",
        ns = cypher_quote(&corpus_ns),
        id = cypher_quote(&marker_id),
    );
    let _ = client.execute_cypher(&del_q, None).await;
}

#[test]
fn corpus_and_operational_namespaces_default_to_distinct_strings() {
    assert_ne!(
        operational_namespace(),
        corpus_namespace(),
        "e2e harness must use two different namespace strings"
    );
}
