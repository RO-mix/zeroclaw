//! Deterministic query decomposition (parity with `core/query_decomposer.py`).

use crate::query::intent::{IntentResult, QueryIntent, QueryIntentClassifier};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

static CONJUNCTION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:and|и|а также|а еще|плюс)\b").expect("conj regex"));
static COMPARISON_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:(?:how|чем|как)\s+(?:does|do|is|are)?\s*(?:\w+\s+){0,3}(?:differ|отличается|compare|сравни|vs\.?|versus|против))\b\
         |\b(?:difference|различие|разница)\s+(?:between|между)\b\
         |\b(\w+)\s+(?:vs\.?|versus|против|или)\s+(\w+)\b",
    )
    .expect("comparison hint")
});
static MULTI_HOP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:how does|как)\s+(\w+)\s+(?:connect|relate|link|связан|соединен)\s+(?:to|with|с|к)\s+(\w+)",
    )
    .expect("multi hop")
});
static CONDITIONAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:what happens|что будет|что произойдет)\s+(?:if|when|если|когда)\b")
        .expect("conditional")
});
static AGGREGATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:which|какой|какие|how many|сколько)\s+\w+\s+(?:have|has|имеют?|most|больше всего|least|меньше всего)\b",
    )
    .expect("aggregation")
});

static STOP_WORDS_EN: &[&str] = &[
    "the", "a", "an", "is", "are", "was", "were", "be", "been", "being", "have", "has", "had",
    "do", "does", "did", "will", "would", "could", "should", "may", "might", "shall", "can",
    "must", "need", "in", "on", "at", "to", "for", "of", "with", "by", "from", "as", "into",
    "through", "during", "before", "after", "above", "below", "between", "under", "over", "about",
    "against", "along", "and", "but", "or", "not", "no", "if", "when", "where", "how", "what",
    "which", "who", "whom", "this", "that", "these", "those", "it", "its", "i", "me", "my", "we",
    "our", "you", "your", "he", "she", "they", "them", "their",
];
static STOP_WORDS_RU: &[&str] = &[
    "и",
    "в",
    "на",
    "с",
    "по",
    "не",
    "что",
    "как",
    "это",
    "для",
    "из",
    "к",
    "от",
    "за",
    "до",
    "при",
    "без",
    "но",
    "да",
    "же",
    "ли",
    "бы",
    "все",
    "его",
    "её",
    "их",
    "мы",
    "вы",
    "он",
    "она",
    "они",
    "мне",
    "нас",
    "вам",
    "тот",
    "этот",
    "так",
    "уже",
    "ещё",
    "или",
    "если",
    "когда",
    "где",
    "чем",
    "кто",
    "чего",
    "тем",
];

/// Tier of decomposition (matches Python `DecompositionTier` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DecompositionTier {
    Passthrough,
    Deterministic,
    LlmRefined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NodeType {
    And,
    Or,
    Leaf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubQuestion {
    pub text: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default = "default_weight")]
    pub weight: f64,
    #[serde(default = "default_parent_relation")]
    pub parent_relation: String,
}

fn default_weight() -> f64 {
    1.0
}

fn default_parent_relation() -> String {
    "AND".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecompositionNode {
    pub node_type: NodeType,
    #[serde(default)]
    pub question: Option<String>,
    #[serde(default)]
    pub children: Vec<DecompositionNode>,
    #[serde(default)]
    pub sub_questions: Vec<SubQuestion>,
    #[serde(default = "default_cost")]
    pub cost: f64,
}

fn default_cost() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecompositionResult {
    pub original_query: String,
    pub tier: DecompositionTier,
    pub intent: IntentResult,
    pub tree: DecompositionNode,
    pub sub_questions: Vec<SubQuestion>,
    pub keywords: Vec<String>,
    pub is_complex: bool,
}

/// Extract keywords (parity with Python `extract_keywords`).
#[must_use]
pub fn extract_keywords(text: &str, max_keywords: usize) -> Vec<String> {
    let mut keywords = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let backtick = Regex::new(r"`([^`\n]+)`").expect("backtick");
    for m in backtick.captures_iter(text) {
        let kw = m
            .get(1)
            .map(|g| g.as_str().trim())
            .unwrap_or("")
            .to_string();
        let low = kw.to_lowercase();
        if !low.is_empty() && !seen.contains(&low) && kw.len() >= 2 {
            seen.insert(low);
            keywords.push(kw);
        }
    }

    let word = Regex::new(r"\b[a-zA-Zа-яА-ЯёЁ_]{3,}\b").expect("word");
    for m in word.find_iter(text) {
        let token = m.as_str();
        let low = token.to_lowercase();
        if STOP_WORDS_EN.contains(&low.as_str()) || STOP_WORDS_RU.contains(&low.as_str()) {
            continue;
        }
        if seen.contains(&low) {
            continue;
        }
        seen.insert(low);
        keywords.push(token.to_string());
        if keywords.len() >= max_keywords {
            break;
        }
    }

    keywords
}

pub struct QueryDecomposer {
    classifier: QueryIntentClassifier,
}

impl Default for QueryDecomposer {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryDecomposer {
    pub const COMPLEXITY_THRESHOLD: usize = 80;

    #[must_use]
    pub fn new() -> Self {
        Self {
            classifier: QueryIntentClassifier::new(),
        }
    }

    /// Deterministic decomposition only (no LLM).
    #[must_use]
    pub fn decompose(&self, query: &str) -> DecompositionResult {
        let intent = self.classifier.classify(query);
        let keywords = extract_keywords(query, 10);

        let (mut sub_questions, node_type, mut tier) = self.deterministic_split(query, &intent);

        if sub_questions.is_empty() {
            sub_questions = vec![SubQuestion {
                text: query.to_string(),
                keywords: keywords.clone(),
                weight: 1.0,
                parent_relation: "AND".into(),
            }];
            tier = DecompositionTier::Passthrough;
        }

        let is_complex = self.is_complex(query, &intent) || sub_questions.len() >= 2;

        for sq in &mut sub_questions {
            if sq.keywords.is_empty() {
                sq.keywords = extract_keywords(&sq.text, 10);
            }
        }

        let tree = build_tree(&sub_questions, &node_type, query);

        DecompositionResult {
            original_query: query.to_string(),
            tier,
            intent,
            tree,
            sub_questions,
            keywords,
            is_complex,
        }
    }

    fn is_complex(&self, query: &str, intent: &IntentResult) -> bool {
        if query.len() > Self::COMPLEXITY_THRESHOLD {
            return true;
        }
        if matches!(
            intent.intent,
            QueryIntent::Comparison | QueryIntent::Timeline
        ) {
            return true;
        }
        if MULTI_HOP_RE.is_match(query) || CONDITIONAL_RE.is_match(query) {
            return true;
        }
        AGGREGATION_RE.is_match(query)
    }

    fn deterministic_split(
        &self,
        query: &str,
        intent: &IntentResult,
    ) -> (Vec<SubQuestion>, NodeType, DecompositionTier) {
        let cmp = COMPARISON_HINT_RE.is_match(query);
        if cmp || intent.intent == QueryIntent::Comparison {
            if let Some(subs) = split_comparison(query) {
                return (subs, NodeType::And, DecompositionTier::Deterministic);
            }
        }

        if let Some(m) = MULTI_HOP_RE.captures(query) {
            let entity_a = m.get(1).map(|g| g.as_str()).unwrap_or("").to_string();
            let entity_b = m.get(2).map(|g| g.as_str()).unwrap_or("").to_string();
            return (
                vec![
                    SubQuestion {
                        text: format!("What is {entity_a}?"),
                        keywords: vec![entity_a.clone()],
                        weight: 0.8,
                        parent_relation: "AND".into(),
                    },
                    SubQuestion {
                        text: format!("What is {entity_b}?"),
                        keywords: vec![entity_b.clone()],
                        weight: 0.8,
                        parent_relation: "AND".into(),
                    },
                    SubQuestion {
                        text: query.to_string(),
                        keywords: extract_keywords(query, 10),
                        weight: 1.0,
                        parent_relation: "AND".into(),
                    },
                ],
                NodeType::And,
                DecompositionTier::Deterministic,
            );
        }

        if CONDITIONAL_RE.is_match(query) {
            let parts: Vec<&str> = Regex::new(r"(?i)\b(?:if|when|если|когда)\b")
                .expect("split cond")
                .split(query)
                .collect();
            if parts.len() == 2 {
                let condition = parts[1].trim().trim_end_matches('?').to_string();
                return (
                    vec![
                        SubQuestion {
                            text: format!("What is {condition}?"),
                            keywords: extract_keywords(&condition, 10),
                            weight: 1.0,
                            parent_relation: "AND".into(),
                        },
                        SubQuestion {
                            text: query.to_string(),
                            keywords: extract_keywords(query, 10),
                            weight: 1.0,
                            parent_relation: "AND".into(),
                        },
                    ],
                    NodeType::And,
                    DecompositionTier::Deterministic,
                );
            }
        }

        let parts: Vec<String> = CONJUNCTION_RE
            .split(query)
            .map(str::trim)
            .filter(|p| !p.is_empty() && p.len() > 10)
            .map(std::string::ToString::to_string)
            .collect();
        if parts.len() >= 2 {
            let subs: Vec<SubQuestion> = parts
                .into_iter()
                .map(|p| SubQuestion {
                    text: p.clone(),
                    keywords: extract_keywords(&p, 10),
                    weight: 1.0,
                    parent_relation: "AND".into(),
                })
                .collect();
            return (subs, NodeType::And, DecompositionTier::Deterministic);
        }

        (Vec::new(), NodeType::Leaf, DecompositionTier::Passthrough)
    }
}

fn strip_leading_compare_word(s: &str) -> &str {
    const PREFIX: &str = "compare ";
    let b = s.as_bytes();
    if b.len() >= PREFIX.len() && s[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        s[PREFIX.len()..].trim_start()
    } else {
        s
    }
}

fn split_comparison(query: &str) -> Option<Vec<SubQuestion>> {
    let vs = Regex::new(r"(?i)(\w[\w\s]{1,30}?)\s+(?:vs\.?|versus|против|или)\s+(\w[\w\s]{1,30})")
        .ok()?;
    if let Some(c) = vs.captures(query) {
        let a = strip_leading_compare_word(c.get(1)?.as_str().trim());
        let b = strip_leading_compare_word(c.get(2)?.as_str().trim());
        return Some(vec![
            SubQuestion {
                text: format!("What is {a}?"),
                keywords: extract_keywords(a, 10),
                weight: 0.8,
                parent_relation: "AND".into(),
            },
            SubQuestion {
                text: format!("What is {b}?"),
                keywords: extract_keywords(b, 10),
                weight: 0.8,
                parent_relation: "AND".into(),
            },
            SubQuestion {
                text: query.to_string(),
                keywords: extract_keywords(query, 10),
                weight: 1.0,
                parent_relation: "AND".into(),
            },
        ]);
    }

    let between =
        Regex::new(r"(?i)(?:between|между)\s+(\w[\w\s]{1,30}?)\s+(?:and|и)\s+(\w[\w\s]{1,30})")
            .ok()?;
    if let Some(c) = between.captures(query) {
        let a = c.get(1)?.as_str().trim();
        let b = c.get(2)?.as_str().trim();
        return Some(vec![
            SubQuestion {
                text: format!("What is {a}?"),
                keywords: extract_keywords(a, 10),
                weight: 0.8,
                parent_relation: "AND".into(),
            },
            SubQuestion {
                text: format!("What is {b}?"),
                keywords: extract_keywords(b, 10),
                weight: 0.8,
                parent_relation: "AND".into(),
            },
            SubQuestion {
                text: query.to_string(),
                keywords: extract_keywords(query, 10),
                weight: 1.0,
                parent_relation: "AND".into(),
            },
        ]);
    }

    let differ = Regex::new(
        r"(?i)(?:how does|чем)\s+(\w[\w\s]{1,30}?)\s+(?:differ|отличается)\s+(?:from|от)\s+(\w[\w\s]{1,30})",
    )
    .ok()?;
    if let Some(c) = differ.captures(query) {
        let a = c.get(1)?.as_str().trim();
        let b = c.get(2)?.as_str().trim();
        return Some(vec![
            SubQuestion {
                text: format!("What is {a}?"),
                keywords: extract_keywords(a, 10),
                weight: 0.8,
                parent_relation: "AND".into(),
            },
            SubQuestion {
                text: format!("What is {b}?"),
                keywords: extract_keywords(b, 10),
                weight: 0.8,
                parent_relation: "AND".into(),
            },
            SubQuestion {
                text: query.to_string(),
                keywords: extract_keywords(query, 10),
                weight: 1.0,
                parent_relation: "AND".into(),
            },
        ]);
    }

    None
}

pub(crate) fn build_tree(
    sub_questions: &[SubQuestion],
    node_type: &NodeType,
    original: &str,
) -> DecompositionNode {
    if sub_questions.len() <= 1 {
        return DecompositionNode {
            node_type: NodeType::Leaf,
            question: Some(original.to_string()),
            children: vec![],
            sub_questions: sub_questions.to_vec(),
            cost: 1.0,
        };
    }
    let children: Vec<DecompositionNode> = sub_questions
        .iter()
        .map(|sq| DecompositionNode {
            node_type: NodeType::Leaf,
            question: Some(sq.text.clone()),
            children: vec![],
            sub_questions: vec![sq.clone()],
            cost: sq.weight,
        })
        .collect();

    let total_cost = match node_type {
        NodeType::And => children.iter().map(|c| c.cost).sum(),
        NodeType::Or => children
            .iter()
            .map(|c| c.cost)
            .fold(f64::INFINITY, f64::min),
        NodeType::Leaf => 1.0,
    };
    let total_cost = if total_cost.is_infinite() {
        1.0
    } else {
        total_cost
    };

    DecompositionNode {
        node_type: node_type.clone(),
        question: Some(original.to_string()),
        children,
        sub_questions: sub_questions.to_vec(),
        cost: total_cost,
    }
}

#[cfg(test)]
mod perf_tests {
    use super::QueryDecomposer;
    use std::time::{Duration, Instant};

    /// Regression gate: deterministic decompose must stay fast (no network). Release builds use more samples + stricter bound; debug stays fast to run.
    #[test]
    fn deterministic_decompose_p95_within_budget() {
        let dec = QueryDecomposer::new();
        let query = "Compare A vs B and how does X connect to Y with aggregation?";
        // Debug + parallel `cargo test` can starve this thread; keep a loose bound. Release CI uses a tight budget.
        let (iterations, budget_ms) = if cfg!(debug_assertions) {
            (200u32, 2000u64)
        } else {
            (1500u32, 8u64)
        };
        let mut samples: Vec<Duration> = Vec::with_capacity(iterations as usize);
        for _ in 0..iterations {
            let t0 = Instant::now();
            let _ = dec.decompose(query);
            samples.push(t0.elapsed());
        }
        samples.sort();
        let idx = (samples.len() * 95 / 100).min(samples.len().saturating_sub(1));
        let p95 = samples[idx];
        assert!(
            p95 < Duration::from_millis(budget_ms),
            "p95 decompose latency {:?} exceeds {budget_ms}ms budget (see benches/agent_benchmarks.rs)",
            p95
        );
    }
}
