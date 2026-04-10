//! LLM utilities for the Universal AI Stack (structured JSON, retries).
pub mod intent;
pub mod structured_output;

pub use intent::{
    IntentClassification, QueryIntent, classify_intent_heuristic, classify_intent_llm,
};
pub use structured_output::{complete_json, extract_json_object};
