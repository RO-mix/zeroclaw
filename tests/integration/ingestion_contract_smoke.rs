//! Phase 4 (Grafeo plan): lightweight guard that contract docs for ingestion ↔ agent stay in tree.

#[test]
fn query_pipeline_and_adr_ingest_docs_exist() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(
        root.join("docs/architecture/query-pipeline-agent-contract.md")
            .is_file(),
        "query-pipeline-agent-contract.md must exist"
    );
    assert!(
        root.join("docs/architecture/adr-005-grafeo-layers-bridges-trust-ingest.md")
            .is_file(),
        "adr-005 must exist"
    );
}
