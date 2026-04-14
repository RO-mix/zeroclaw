//! Query intent classification (parity with `services/ingestion_service/core/query_intent.py`).

use serde::{Deserialize, Serialize};

/// High-level query intent for retrieval strategy selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QueryIntent {
    Factual,
    LegalBasis,
    Exploratory,
    Comparison,
    Timeline,
    EntityLookup,
    Summary,
}

/// Result of intent classification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentResult {
    pub intent: QueryIntent,
    pub confidence: f64,
    #[serde(default)]
    pub entities_mentioned: Vec<String>,
    pub suggested_strategy: String,
}

pub struct QueryIntentClassifier {
    factual: Vec<regex::Regex>,
    legal: Vec<regex::Regex>,
    comparison: Vec<regex::Regex>,
    timeline: Vec<regex::Regex>,
    summary: Vec<regex::Regex>,
    entity: Vec<regex::Regex>,
    /// Hypothetical / conditional phrasing ("what if", "what happens if") — beats bare `what` (factual).
    hypothetical: regex::Regex,
}

impl Default for QueryIntentClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryIntentClassifier {
    #[must_use]
    pub fn new() -> Self {
        const FACTUAL: &[&str] = &[
            r"\bкто\b",
            r"\bчто\b",
            r"\bкогда\b",
            r"\bгде\b",
            r"\bсколько\b",
            r"\bкакой\b",
            r"\bwho\b",
            r"\bwhat\b",
            r"\bwhen\b",
            r"\bwhere\b",
            r"\bhow much\b",
        ];
        const LEGAL: &[&str] = &[
            r"\bстатья\b",
            r"\bзакон\b",
            r"\bкодекс\b",
            r"\bправо\b",
            r"\bобязанност",
            r"\bнорм",
            r"\bрегулир",
            r"\barticle\b",
            r"\blaw\b",
            r"\bregulation\b",
        ];
        const COMPARISON: &[&str] = &[
            r"\bсравни",
            r"\bразниц",
            r"\bотлича",
            r"\bпротив\b",
            r"\bvs\b",
            r"\bcompare\b",
            r"\bdifference\b",
        ];
        const TIMELINE: &[&str] = &[
            r"\bхроноло",
            r"\bпоследовательност",
            r"\bистори",
            r"\bэтап",
            r"\btimeline\b",
            r"\bsequence\b",
            r"\bhistory\b",
        ];
        const SUMMARY: &[&str] = &[
            r"\bитог",
            r"\bрезюм",
            r"\bкратко",
            r"\bосновн",
            r"\bsummar",
            r"\bbrief",
            r"\boverview\b",
        ];
        const ENTITY: &[&str] = &[
            r"\bрасскажи о\b",
            r"\bинформаци[яю] о\b",
            r"\bкто такой\b",
            r"\bчто такое\b",
            r"\btell me about\b",
            r"\bwho is\b",
            r"\bwhat is\b",
        ];

        fn compile_all(patterns: &[&str]) -> Vec<regex::Regex> {
            patterns
                .iter()
                .filter_map(|p| regex::Regex::new(p).ok())
                .collect()
        }

        Self {
            factual: compile_all(FACTUAL),
            legal: compile_all(LEGAL),
            comparison: compile_all(COMPARISON),
            timeline: compile_all(TIMELINE),
            summary: compile_all(SUMMARY),
            entity: compile_all(ENTITY),
            hypothetical: regex::Regex::new(
                r"(?i)(?:\bwhat (?:happens )?if\b|\bчто если\b|\bчто будет если\b)",
            )
            .expect("valid hypothetical regex"),
        }
    }

    fn count_matches(text: &str, patterns: &[regex::Regex]) -> u32 {
        patterns.iter().filter(|p| p.is_match(text)).count() as u32
    }

    fn extract_entities(text: &str) -> Vec<String> {
        let mut entities = Vec::new();
        let person =
            regex::Regex::new(r"\b([А-ЯЁ][а-яё]+\s+[А-ЯЁ]\.\s*[А-ЯЁ]\.)").expect("valid regex");
        for m in person.find_iter(text) {
            entities.push(m.as_str().to_string());
        }
        let org = regex::Regex::new(r##"\b(ООО|ОАО|ЗАО|ПАО|АО)\s*[«"]?([^»"]+)[»"]?"##)
            .expect("valid regex");
        for m in org.captures_iter(text) {
            if let Some(full) = m.get(0) {
                entities.push(full.as_str().to_string());
            }
        }
        entities
    }

    /// Classify query intent (same scoring as Python `QueryIntentClassifier.classify`).
    #[must_use]
    pub fn classify(&self, query: &str) -> IntentResult {
        // English keyword patterns are lowercase; match case-insensitively so
        // "What is…" and "what is…" score the same.
        let q = query.to_lowercase();
        let mut scores: std::collections::HashMap<QueryIntent, u32> =
            std::collections::HashMap::new();
        scores.insert(QueryIntent::Factual, Self::count_matches(&q, &self.factual));
        scores.insert(
            QueryIntent::LegalBasis,
            Self::count_matches(&q, &self.legal),
        );
        scores.insert(
            QueryIntent::Comparison,
            Self::count_matches(&q, &self.comparison),
        );
        scores.insert(
            QueryIntent::Timeline,
            Self::count_matches(&q, &self.timeline),
        );
        scores.insert(QueryIntent::Summary, Self::count_matches(&q, &self.summary));
        scores.insert(
            QueryIntent::EntityLookup,
            Self::count_matches(&q, &self.entity),
        );
        // Score above a lone `\bwhat\b` match so conditionals stay exploratory.
        let hypo = u32::from(self.hypothetical.is_match(&q));
        scores.insert(QueryIntent::Exploratory, hypo.saturating_mul(2));

        let any = scores.values().any(|&v| v > 0);
        if !any {
            scores.insert(QueryIntent::Exploratory, 1);
        }

        let max_score = scores.values().copied().max().unwrap_or(0);
        // When multiple intents share the top score, pick deterministically (stable tests / UX).
        const TIEBREAK_ORDER: &[QueryIntent] = &[
            QueryIntent::Exploratory,
            QueryIntent::Factual,
            QueryIntent::LegalBasis,
            QueryIntent::EntityLookup,
            QueryIntent::Comparison,
            QueryIntent::Timeline,
            QueryIntent::Summary,
        ];
        let mut top: Vec<QueryIntent> = scores
            .iter()
            .filter(|&(_, &v)| v == max_score)
            .map(|(k, _)| *k)
            .collect();
        top.sort_by_key(|intent| {
            TIEBREAK_ORDER
                .iter()
                .position(|i| i == intent)
                .unwrap_or(999)
        });
        let max_intent = top.first().copied().unwrap_or(QueryIntent::Exploratory);
        let total_score: u32 = scores.values().sum();
        let total_score = total_score.max(1);
        let confidence = f64::from(max_score) / f64::from(total_score);

        let strategy_map: std::collections::HashMap<QueryIntent, &str> = [
            (QueryIntent::Factual, "graph_primary"),
            (QueryIntent::LegalBasis, "graph_primary"),
            (QueryIntent::Comparison, "graph_weighted"),
            (QueryIntent::Timeline, "graph_primary"),
            (QueryIntent::Summary, "vector_expand"),
            (QueryIntent::EntityLookup, "graph_primary"),
            (QueryIntent::Exploratory, "graph_weighted"),
        ]
        .into_iter()
        .collect();

        IntentResult {
            intent: max_intent,
            confidence,
            entities_mentioned: Self::extract_entities(query),
            suggested_strategy: strategy_map
                .get(&max_intent)
                .copied()
                .unwrap_or("graph_weighted")
                .to_string(),
        }
    }
}
