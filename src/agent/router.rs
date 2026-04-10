//! Re-exports intent routing from the `llm` stack (Universal AI Stack P0).
pub use crate::llm::intent::{
    IntentClassification, QueryIntent, classify_intent_heuristic, classify_intent_llm,
};
