//! Golden JSON parity for `zeroclaw::query::decompose` (see `tests/fixtures/decompose_golden.json`).

use serde::Deserialize;
use std::fs;
use zeroclaw::query::{DecompositionTier, QueryDecomposer, QueryIntent, QueryIntentClassifier};

#[derive(Debug, Deserialize)]
struct GoldenFile {
    cases: Vec<GoldenCase>,
}

#[derive(Debug, Deserialize)]
struct GoldenCase {
    id: String,
    query: String,
    expect: Expect,
}

#[derive(Debug, Deserialize)]
struct Expect {
    tier: String,
    intent: String,
    sub_question_texts: Vec<String>,
    #[serde(default)]
    keywords_contain: Vec<String>,
    #[serde(default)]
    sub_question_0_contains: Option<String>,
}

#[test]
fn golden_decompose_parity() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/decompose_golden.json"
    ))
    .expect("read golden");
    let file: GoldenFile = serde_json::from_str(&raw).expect("parse golden");

    let dec = QueryDecomposer::new();
    let mut matched = 0usize;
    let total = file.cases.len();

    for case in &file.cases {
        let r = dec.decompose(&case.query);
        let tier = match r.tier {
            DecompositionTier::Passthrough => "PASSTHROUGH",
            DecompositionTier::Deterministic => "DETERMINISTIC",
            DecompositionTier::LlmRefined => "LLM_REFINED",
        };
        let intent = match r.intent.intent {
            QueryIntent::Factual => "FACTUAL",
            QueryIntent::LegalBasis => "LEGAL_BASIS",
            QueryIntent::Exploratory => "EXPLORATORY",
            QueryIntent::Comparison => "COMPARISON",
            QueryIntent::Timeline => "TIMELINE",
            QueryIntent::EntityLookup => "ENTITY_LOOKUP",
            QueryIntent::Summary => "SUMMARY",
        };

        assert_eq!(tier, case.expect.tier, "case {} tier", case.id);
        assert_eq!(intent, case.expect.intent, "case {} intent", case.id);

        let texts: Vec<String> = r.sub_questions.iter().map(|s| s.text.clone()).collect();
        assert_eq!(
            texts, case.expect.sub_question_texts,
            "case {} sub_questions",
            case.id
        );

        for kw in &case.expect.keywords_contain {
            assert!(
                r.keywords.iter().any(|k| k == kw),
                "case {} missing keyword {}",
                case.id,
                kw
            );
        }

        if let Some(ref needle) = case.expect.sub_question_0_contains {
            assert!(
                r.sub_questions
                    .first()
                    .map(|s| s.text.contains(needle.as_str()))
                    .unwrap_or(false),
                "case {} sub_question[0] should contain {}",
                case.id,
                needle
            );
        }

        matched += 1;
    }

    assert_eq!(matched, total);
    assert!(
        (matched * 100) / total >= 95,
        "golden coverage sanity: {matched}/{total}"
    );
}

#[test]
fn intent_classifier_known_queries() {
    let c = QueryIntentClassifier::new();
    let factual = c.classify("What is the capital of France?");
    assert_eq!(factual.intent, QueryIntent::Factual);
}
