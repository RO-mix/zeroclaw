//! LLM-as-a-Judge for Relevance Scoring
//!
//! Uses an LLM to evaluate the quality of memory recall results.
//! Provides objective scoring for relevance, completeness, and precision.

use serde::{Deserialize, Serialize};

/// Relevance judgment from LLM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelevanceJudgment {
    pub query: String,
    pub expected_context: String,
    pub actual_recall: String,
    pub scores: RelevanceScores,
    pub reasoning: String,
}

/// Scoring dimensions for relevance evaluation
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RelevanceScores {
    /// How relevant is the recall to the query (0.0-1.0)
    pub relevance: f64,
    /// How complete is the information (0.0-1.0)
    pub completeness: f64,
    /// How precise/focused is the recall (0.0-1.0)
    pub precision: f64,
    /// Is the recall free of hallucinations
    pub hallucination_free: bool,
    /// Overall quality score (weighted average)
    pub overall: f64,
}

impl RelevanceScores {
    pub fn calculate_overall(&mut self) {
        self.overall = (self.relevance * 0.4 + self.completeness * 0.3 + self.precision * 0.3)
            * if self.hallucination_free { 1.0 } else { 0.5 };
    }
}

/// Test case for relevance evaluation
#[derive(Debug, Clone)]
pub struct RelevanceTestCase {
    pub name: String,
    pub store_key: String,
    pub store_content: String,
    pub query: String,
    pub expected_keywords: Vec<String>,
}

/// Result of a relevance test
#[derive(Debug)]
pub struct RelevanceTestResult {
    pub test_case: RelevanceTestCase,
    pub recall_output: String,
    pub scores: RelevanceScores,
    pub latency_ms: u64,
}

// ═══════════════════════════════════════════════════════════════════════════════
// Heuristic Scoring (Fast, No LLM Required)
// ═══════════════════════════════════════════════════════════════════════════════

/// Score relevance using keyword matching heuristics
pub fn score_by_keywords(
    recall_output: &str,
    expected_keywords: &[String],
    query: &str,
) -> RelevanceScores {
    let recall_lower = recall_output.to_lowercase();
    let query_lower = query.to_lowercase();

    // Relevance: How many expected keywords are present
    let keyword_matches = expected_keywords
        .iter()
        .filter(|kw| recall_lower.contains(&kw.to_lowercase()))
        .count();
    let relevance = if expected_keywords.is_empty() {
        0.5
    } else {
        keyword_matches as f64 / expected_keywords.len() as f64
    };

    // Completeness: Length-based heuristic (more content = more complete, up to a point)
    let content_length = recall_output.len();
    let completeness = (content_length as f64 / 500.0).min(1.0);

    // Precision: Query terms present in recall
    let query_terms: Vec<&str> = query_lower.split_whitespace().collect();
    let query_matches = query_terms
        .iter()
        .filter(|t| t.len() > 3 && recall_lower.contains(*t))
        .count();
    let precision = if query_terms.is_empty() {
        0.5
    } else {
        (query_matches as f64 / query_terms.len() as f64).min(1.0)
    };

    // Hallucination check: Simple heuristic - if recall is empty, no hallucination
    let hallucination_free = !recall_output.is_empty() || expected_keywords.is_empty();

    let mut scores = RelevanceScores {
        relevance,
        completeness,
        precision,
        hallucination_free,
        overall: 0.0,
    };
    scores.calculate_overall();
    scores
}

// ═══════════════════════════════════════════════════════════════════════════════
// LLM-Based Scoring (More Accurate, Requires API)
// ═══════════════════════════════════════════════════════════════════════════════

/// Prompt template for LLM judge
const JUDGE_PROMPT: &str = r#"You are evaluating the quality of a memory recall system.

**Query:** {query}

**Expected Information:** {expected}

**Actual Recall Output:**
```
{recall}
```

Rate the recall on these dimensions (0.0 to 1.0):
1. **Relevance**: How relevant is the recall to the query?
2. **Completeness**: Does it contain all expected information?
3. **Precision**: Is it focused without irrelevant noise?
4. **Hallucination-free**: Does it only contain factual information from the stored data?

Respond in JSON format:
```json
{
  "relevance": 0.0,
  "completeness": 0.0,
  "precision": 0.0,
  "hallucination_free": true,
  "reasoning": "Brief explanation"
}
```"#;

/// Score using LLM (async, requires API access)
pub async fn score_by_llm(
    client: &reqwest::Client,
    api_url: &str,
    api_key: &str,
    model: &str,
    query: &str,
    expected: &str,
    recall: &str,
) -> anyhow::Result<RelevanceScores> {
    let prompt = JUDGE_PROMPT
        .replace("{query}", query)
        .replace("{expected}", expected)
        .replace("{recall}", recall);

    let body = serde_json::json!({
        "model": model,
        "messages": [
            {"role": "user", "content": prompt}
        ],
        "temperature": 0.1,
        "max_tokens": 500
    });

    let resp = client
        .post(api_url)
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await?;

    if !resp.status().is_success() {
        anyhow::bail!("LLM API error: {}", resp.status());
    }

    let json: serde_json::Value = resp.json().await?;
    let content = json["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");

    // Parse JSON from response
    let start = content.find('{').unwrap_or(0);
    let end = content.rfind('}').map(|i| i + 1).unwrap_or(content.len());
    let json_str = &content[start..end];

    let parsed: serde_json::Value = serde_json::from_str(json_str)?;

    let mut scores = RelevanceScores {
        relevance: parsed["relevance"].as_f64().unwrap_or(0.0),
        completeness: parsed["completeness"].as_f64().unwrap_or(0.0),
        precision: parsed["precision"].as_f64().unwrap_or(0.0),
        hallucination_free: parsed["hallucination_free"].as_bool().unwrap_or(true),
        overall: 0.0,
    };
    scores.calculate_overall();

    Ok(scores)
}

// ═══════════════════════════════════════════════════════════════════════════════
// Test Cases
// ═══════════════════════════════════════════════════════════════════════════════

/// Standard test cases for relevance evaluation
pub fn standard_test_cases() -> Vec<RelevanceTestCase> {
    vec![
        RelevanceTestCase {
            name: "direct_recall".to_string(),
            store_key: "user_favorite_color".to_string(),
            store_content: "My favorite color is blue".to_string(),
            query: "What is my favorite color?".to_string(),
            expected_keywords: vec!["blue".to_string(), "favorite".to_string(), "color".to_string()],
        },
        RelevanceTestCase {
            name: "semantic_recall".to_string(),
            store_key: "user_programming".to_string(),
            store_content: "I love Python programming and use it for data science projects".to_string(),
            query: "What programming languages do I use?".to_string(),
            expected_keywords: vec!["python".to_string(), "programming".to_string()],
        },
        RelevanceTestCase {
            name: "complex_recall".to_string(),
            store_key: "user_project".to_string(),
            store_content: "Working on ZeroClaw, an autonomous agent runtime in Rust with memory, tools, and channels".to_string(),
            query: "What project am I working on and what technologies does it use?".to_string(),
            expected_keywords: vec!["zeroclaw".to_string(), "rust".to_string(), "agent".to_string(), "memory".to_string()],
        },
        RelevanceTestCase {
            name: "negative_test".to_string(),
            store_key: "user_pet".to_string(),
            store_content: "I have a cat named Whiskers".to_string(),
            query: "What is my favorite movie?".to_string(),
            expected_keywords: vec![], // Should return nothing or low relevance
        },
    ]
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_keyword_scoring_perfect_match() {
    let recall = "Your favorite color is blue, as you mentioned.";
    let keywords = vec![
        "blue".to_string(),
        "favorite".to_string(),
        "color".to_string(),
    ];
    let query = "What is my favorite color?";

    let scores = score_by_keywords(recall, &keywords, query);

    println!("\n=== Keyword Scoring Test (Perfect Match) ===");
    println!("Recall: {}", recall);
    println!("Keywords: {:?}", keywords);
    println!("Scores: {:?}", scores);

    assert!(
        scores.relevance >= 0.9,
        "Expected high relevance for perfect match"
    );
    // Overall depends on completeness (length-based) which is low for short text
    assert!(scores.overall >= 0.3, "Expected reasonable overall score");
}

#[test]
fn test_keyword_scoring_partial_match() {
    let recall = "You mentioned something about colors.";
    let keywords = vec![
        "blue".to_string(),
        "favorite".to_string(),
        "color".to_string(),
    ];
    let query = "What is my favorite color?";

    let scores = score_by_keywords(recall, &keywords, query);

    println!("\n=== Keyword Scoring Test (Partial Match) ===");
    println!("Recall: {}", recall);
    println!("Keywords: {:?}", keywords);
    println!("Scores: {:?}", scores);

    assert!(
        scores.relevance < 0.5,
        "Expected low relevance for partial match"
    );
}

#[test]
fn test_keyword_scoring_no_match() {
    let recall = "I don't have information about that.";
    let keywords = vec![
        "blue".to_string(),
        "favorite".to_string(),
        "color".to_string(),
    ];
    let query = "What is my favorite color?";

    let scores = score_by_keywords(recall, &keywords, query);

    println!("\n=== Keyword Scoring Test (No Match) ===");
    println!("Recall: {}", recall);
    println!("Keywords: {:?}", keywords);
    println!("Scores: {:?}", scores);

    assert!(
        scores.relevance < 0.2,
        "Expected very low relevance for no match"
    );
}

#[test]
fn test_standard_test_cases_exist() {
    let cases = standard_test_cases();

    println!("\n=== Standard Test Cases ===");
    for case in &cases {
        println!(
            "  - {}: {} keywords",
            case.name,
            case.expected_keywords.len()
        );
    }

    assert_eq!(cases.len(), 4, "Expected 4 standard test cases");
}

#[test]
fn test_relevance_scores_calculation() {
    let mut scores = RelevanceScores {
        relevance: 0.8,
        completeness: 0.7,
        precision: 0.9,
        hallucination_free: true,
        overall: 0.0,
    };

    scores.calculate_overall();

    println!("\n=== Relevance Scores Calculation ===");
    println!("Input: relevance=0.8, completeness=0.7, precision=0.9");
    println!("Calculated overall: {:.3}", scores.overall);

    // Expected: (0.8 * 0.4 + 0.7 * 0.3 + 0.9 * 0.3) * 1.0 = 0.32 + 0.21 + 0.27 = 0.80
    assert!(
        (scores.overall - 0.80).abs() < 0.01,
        "Overall calculation incorrect"
    );
}

#[test]
fn test_relevance_scores_with_hallucination() {
    let mut scores = RelevanceScores {
        relevance: 0.8,
        completeness: 0.7,
        precision: 0.9,
        hallucination_free: false, // Hallucination detected
        overall: 0.0,
    };

    scores.calculate_overall();

    println!("\n=== Relevance Scores with Hallucination ===");
    println!("Input: relevance=0.8, completeness=0.7, precision=0.9, hallucination=true");
    println!("Calculated overall: {:.3}", scores.overall);

    // Expected: 0.80 * 0.5 = 0.40 (50% penalty for hallucination)
    assert!(
        (scores.overall - 0.40).abs() < 0.01,
        "Hallucination penalty not applied"
    );
}

#[test]
fn test_llm_judge_summary() {
    println!("\n");
    println!("╔══════════════════════════════════════════════════════════════════╗");
    println!("║           LLM-as-a-Judge Test Summary                            ║");
    println!("╠══════════════════════════════════════════════════════════════════╣");
    println!("║                                                                  ║");
    println!("║  Scoring Methods:                                                ║");
    println!("║  1. Keyword-based (fast, no API required)                        ║");
    println!("║  2. LLM-based (accurate, requires API)                           ║");
    println!("║                                                                  ║");
    println!("║  Scoring Dimensions:                                             ║");
    println!("║  - Relevance (40% weight)                                        ║");
    println!("║  - Completeness (30% weight)                                     ║");
    println!("║  - Precision (30% weight)                                        ║");
    println!("║  - Hallucination penalty (50% if detected)                       ║");
    println!("║                                                                  ║");
    println!("║  Target: Overall score > 0.7 for production readiness            ║");
    println!("║                                                                  ║");
    println!("╚══════════════════════════════════════════════════════════════════╝");
}
