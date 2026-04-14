//! LLM-driven memory consolidation.
//!
//! After each conversation turn, extracts structured information:
//! - `history_entry`: A timestamped summary for the daily conversation log.
//! - `memory_update`: New facts, preferences, or decisions worth remembering
//!   long-term (or `null` if nothing new was learned).
//!
//! This two-phase approach replaces the naive raw-message auto-save with
//! semantic extraction, similar to Nanobot's `save_memory` tool call pattern.

use crate::memory::importance;
use crate::memory::traits::{Memory, MemoryCategory};
use crate::observability::{log_error, log_graph_op, log_llm_call, log_memory_op};
use crate::providers::traits::Provider;

/// Output of consolidation extraction.
#[derive(Debug, serde::Deserialize)]
pub struct ConsolidationResult {
    /// Brief timestamped summary for the conversation history log.
    pub history_entry: String,
    /// New facts/preferences/decisions to store long-term, or None.
    pub memory_update: Option<String>,
    /// Atomic facts extracted from the turn.
    #[serde(default)]
    pub facts: Vec<String>,
    /// Observed trend or pattern.
    #[serde(default)]
    pub trend: Option<String>,
    /// Extracted entities for the knowledge graph.
    #[serde(default)]
    pub entities: Vec<ExtractedEntity>,
}

/// Entity extracted from conversation for knowledge graph ingestion.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ExtractedEntity {
    pub name: String,
    #[serde(rename = "type")]
    pub entity_type: String,
    #[serde(default)]
    pub relations: Vec<EntityRelation>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub source_chunk_ids: Vec<String>,
    #[serde(default)]
    pub source_doc_ids: Vec<String>,
    #[serde(default)]
    pub extraction_tier: Option<String>,
}

/// Relationship between entities.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct EntityRelation {
    pub target: String,
    #[serde(rename = "type")]
    pub relation_type: String,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub evidence_text: Option<String>,
    #[serde(default)]
    pub source_chunk_ids: Vec<String>,
}

const CONSOLIDATION_SYSTEM_PROMPT: &str = r#"You are a memory consolidation engine. Given a conversation turn, extract structured data.

Rules:
- Extract ONLY information explicitly stated by the user, never infer or hallucinate.
- Each fact must be a CURRENT-STATE atomic statement that can replace older versions.
  Good: "User lives in London" (replaces "User lives in Moscow")
  Bad: "User moved from Moscow to London" (narrative, not atomic)
- Entities should capture named things and their relationships.

Output fields:
1. "history_entry": Brief summary of the turn (1-2 sentences).
2. "memory_update": Consolidated summary of NEW long-term facts, or null.
3. "facts": Array of atomic current-state facts. Examples: "User's name is Alex", "User works at Google".
4. "entities": Array of {"name": "...", "type": "Person|Organization|Location|Animal|Technology|Preference", "relations": [{"target": "...", "type": "WORKS_AT|LIVES_IN|OWNS|PREFERS|USES|KNOWS"}]}

Respond ONLY with valid JSON. No text outside the JSON object."#;

/// Run two-phase LLM-driven consolidation on a conversation turn.
///
/// Phase 1: Write a history entry to the Daily memory category.
/// Phase 2: Write a memory update to the Core category (if the LLM identified new facts).
///
/// This function is designed to be called fire-and-forget via `tokio::spawn`.
/// Strip channel media markers (e.g. `[IMAGE:/local/path]`, `[DOCUMENT:...]`)
/// that contain local filesystem paths.  These must never be forwarded to
/// upstream provider APIs — they would leak local paths and cause API errors.
fn strip_media_markers(text: &str) -> String {
    // Matches [IMAGE:...], [DOCUMENT:...], [FILE:...], [VIDEO:...], [VOICE:...], [AUDIO:...]
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\[(?:IMAGE|DOCUMENT|FILE|VIDEO|VOICE|AUDIO):[^\]]*\]").unwrap()
    });
    RE.replace_all(text, "[media attachment]").into_owned()
}

/// Find and forget conflicting Core entries that the new content supersedes.
///
/// Searches for semantically similar Core memories; if found above threshold,
/// removes them so the new (updated) fact takes precedence.
async fn supersede_conflicts(
    memory: &dyn Memory,
    new_key: &str,
    new_content: &str,
    threshold: f64,
) {
    let candidates = match memory.recall(new_content, 10, None, None, None).await {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!("conflict recall skipped: {e}");
            return;
        }
    };

    for candidate in &candidates {
        if candidate.key == new_key {
            continue;
        }
        if !matches!(candidate.category, MemoryCategory::Core) {
            continue;
        }
        let score = candidate.score.unwrap_or(0.0);
        if score > threshold && candidate.content != new_content {
            match memory.forget(&candidate.key).await {
                Ok(true) => {
                    tracing::info!(
                        old_key = %candidate.key,
                        score,
                        "superseded conflicting memory"
                    );
                }
                Ok(false) => {}
                Err(e) => tracing::debug!("failed to supersede {}: {e}", candidate.key),
            }
        }
    }
}

pub async fn consolidate_turn(
    provider: &dyn Provider,
    model: &str,
    memory: &dyn Memory,
    user_message: &str,
    assistant_response: &str,
) -> anyhow::Result<()> {
    let turn_text = format!(
        "User: {}\nAssistant: {}",
        strip_media_markers(user_message),
        strip_media_markers(assistant_response),
    );

    // Truncate very long turns to avoid wasting tokens on consolidation.
    // Use char-boundary-safe slicing to prevent panic on multi-byte UTF-8 (e.g. CJK text).
    let truncated = if turn_text.len() > 4000 {
        let end = turn_text
            .char_indices()
            .map(|(i, _)| i)
            .take_while(|&i| i <= 4000)
            .last()
            .unwrap_or(0);
        format!("{}…", &turn_text[..end])
    } else {
        turn_text.clone()
    };

    let t_llm = std::time::Instant::now();
    let raw = provider
        .chat_with_system(Some(CONSOLIDATION_SYSTEM_PROMPT), &truncated, model, 0.1)
        .await?;
    log_llm_call(model, None, None, t_llm.elapsed().as_millis() as u64);

    let result: ConsolidationResult = parse_consolidation_response(&raw, &turn_text);

    // Phase 1: Write history entry to Daily category.
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let history_key = format!("daily_{date}_{}", uuid::Uuid::new_v4());
    let t_phase1 = std::time::Instant::now();
    memory
        .store(
            &history_key,
            &result.history_entry,
            MemoryCategory::Daily,
            None,
        )
        .await?;
    log_memory_op(
        "consolidation_history",
        &history_key,
        true,
        t_phase1.elapsed().as_millis() as u64,
    );

    // Phase 2: Write memory update to Core category (if present).
    if let Some(ref update) = result.memory_update {
        if !update.trim().is_empty() {
            let mem_key = format!("core_{}", uuid::Uuid::new_v4());
            let imp = importance::compute_importance(update, &MemoryCategory::Core);

            supersede_conflicts(memory, &mem_key, update, 0.80).await;

            let t_p2 = std::time::Instant::now();
            memory
                .store_with_metadata(
                    &mem_key,
                    update,
                    MemoryCategory::Core,
                    None,
                    None,
                    Some(imp),
                )
                .await?;
            log_memory_op(
                "consolidation_core",
                &mem_key,
                true,
                t_p2.elapsed().as_millis() as u64,
            );
        }
    }

    // Phase 3: Store atomic facts as individual Core entries.
    // Use a content-derived key so identical facts upsert instead of duplicating,
    // while semantically similar facts get superseded via conflict resolution.
    for fact in &result.facts {
        if fact.trim().is_empty() {
            continue;
        }
        let fact_key = fact_content_key(fact);
        let imp = importance::compute_importance(fact, &MemoryCategory::Core);

        supersede_conflicts(memory, &fact_key, fact, 0.70).await;

        memory
            .store_with_metadata(&fact_key, fact, MemoryCategory::Core, None, None, Some(imp))
            .await?;
    }

    // Phase 4: Ingest entities into knowledge graph via Grafeo-compatible JSON.
    // Stored as custom "graph" category so it doesn't pollute Core recall results.
    if !result.entities.is_empty() {
        let t_p4 = std::time::Instant::now();
        let graph_key = format!("graph_{}", uuid::Uuid::new_v4());
        let graph_json = build_graph_extraction_json(&result.entities);
        match memory
            .store(
                &graph_key,
                &graph_json,
                MemoryCategory::Custom("graph".into()),
                None,
            )
            .await
        {
            Ok(()) => {
                log_graph_op(
                    "entity_extraction",
                    result.entities.len(),
                    t_p4.elapsed().as_millis() as u64,
                );
            }
            Err(e) => {
                log_error(
                    "graph_ingestion",
                    &format!("{e}"),
                    Some("consolidation phase 4"),
                );
            }
        }
        tracing::info!(
            entities = result.entities.len(),
            facts = result.facts.len(),
            "consolidation complete"
        );
    }

    Ok(())
}

/// Generate a stable key for an atomic fact based on its semantic "slot".
///
/// Normalizes the fact to lowercase, strips punctuation, and takes the first
/// ~6 words as a slot identifier. Two facts about the same topic (e.g.
/// "User lives in London" and "User lives in Moscow") share the prefix
/// "user_lives_in" so the newer one upserts the older via key collision,
/// while truly different facts get unique keys.
fn fact_content_key(fact: &str) -> String {
    let normalized: String = fact
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let words: Vec<&str> = normalized.split_whitespace().take(6).collect();
    let slug = words.join("_");
    if slug.is_empty() {
        format!("fact_{}", uuid::Uuid::new_v4())
    } else {
        format!("fact_{slug}")
    }
}

/// Build a JSON string compatible with GrafeoMemory's enriched GraphExtraction format.
fn build_graph_extraction_json(entities: &[ExtractedEntity]) -> String {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    for entity in entities {
        let id = entity
            .name
            .to_lowercase()
            .replace(|c: char| !c.is_alphanumeric(), "_");
        nodes.push(serde_json::json!({
            "id": id,
            "name": entity.name,
            "label": entity.entity_type,
            "aliases": [],
            "source_chunk_ids": entity.source_chunk_ids,
            "source_doc_ids": entity.source_doc_ids,
            "description": entity.description.as_deref().unwrap_or(""),
            "confidence": entity.confidence.unwrap_or(0.5),
            "extraction_tier": entity.extraction_tier.as_deref().unwrap_or("consolidation"),
        }));

        for rel in &entity.relations {
            let target_id = rel
                .target
                .to_lowercase()
                .replace(|c: char| !c.is_alphanumeric(), "_");

            if !nodes.iter().any(|n| n["id"] == target_id) {
                nodes.push(serde_json::json!({
                    "id": target_id,
                    "name": rel.target,
                    "label": "Entity",
                    "aliases": [],
                    "source_chunk_ids": rel.source_chunk_ids,
                    "source_doc_ids": [],
                    "description": "",
                    "confidence": rel.confidence.unwrap_or(0.3),
                    "extraction_tier": "consolidation_inferred",
                }));
            }

            edges.push(serde_json::json!({
                "from": id,
                "to": target_id,
                "type": rel.relation_type,
                "weight": 1.0,
                "confidence": rel.confidence.unwrap_or(0.5),
                "source_chunk_ids": rel.source_chunk_ids,
                "evidence_text": rel.evidence_text.as_deref().unwrap_or(""),
                "extraction_tier": "consolidation",
            }));
        }
    }

    serde_json::json!({
        "nodes": nodes,
        "edges": edges
    })
    .to_string()
}

/// Parse the LLM's consolidation response, with fallback for malformed JSON.
fn parse_consolidation_response(raw: &str, fallback_text: &str) -> ConsolidationResult {
    // Try to extract JSON from the response (LLM may wrap in markdown code blocks).
    let cleaned = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    serde_json::from_str(cleaned).unwrap_or_else(|_| {
        // Fallback: use truncated turn text as history entry.
        // Use char-boundary-safe slicing to prevent panic on multi-byte UTF-8.
        let summary = if fallback_text.len() > 200 {
            let end = fallback_text
                .char_indices()
                .map(|(i, _)| i)
                .take_while(|&i| i <= 200)
                .last()
                .unwrap_or(0);
            format!("{}…", &fallback_text[..end])
        } else {
            fallback_text.to_string()
        };
        ConsolidationResult {
            history_entry: summary,
            memory_update: None,
            facts: Vec::new(),
            trend: None,
            entities: Vec::new(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_json_response() {
        let raw = r#"{"history_entry": "User asked about Rust.", "memory_update": "User prefers Rust over Go."}"#;
        let result = parse_consolidation_response(raw, "fallback");
        assert_eq!(result.history_entry, "User asked about Rust.");
        assert_eq!(
            result.memory_update.as_deref(),
            Some("User prefers Rust over Go.")
        );
    }

    #[test]
    fn parse_json_with_null_memory() {
        let raw = r#"{"history_entry": "Routine greeting.", "memory_update": null}"#;
        let result = parse_consolidation_response(raw, "fallback");
        assert_eq!(result.history_entry, "Routine greeting.");
        assert!(result.memory_update.is_none());
    }

    #[test]
    fn parse_json_wrapped_in_code_block() {
        let raw =
            "```json\n{\"history_entry\": \"Discussed deployment.\", \"memory_update\": null}\n```";
        let result = parse_consolidation_response(raw, "fallback");
        assert_eq!(result.history_entry, "Discussed deployment.");
    }

    #[test]
    fn fallback_on_malformed_response() {
        let raw = "I'm sorry, I can't do that.";
        let result = parse_consolidation_response(raw, "User: hello\nAssistant: hi");
        assert_eq!(result.history_entry, "User: hello\nAssistant: hi");
        assert!(result.memory_update.is_none());
    }

    #[test]
    fn fallback_truncates_long_text() {
        let long_text = "x".repeat(500);
        let result = parse_consolidation_response("invalid", &long_text);
        // 200 bytes + "…" (3 bytes in UTF-8) = 203
        assert!(result.history_entry.len() <= 203);
    }

    #[test]
    fn fallback_truncates_cjk_text_without_panic() {
        // Each CJK character is 3 bytes in UTF-8; byte index 200 may land
        // inside a character. This must not panic.
        let cjk_text = "二手书项目".repeat(50); // 250 chars = 750 bytes
        let result = parse_consolidation_response("invalid", &cjk_text);
        assert!(
            result
                .history_entry
                .is_char_boundary(result.history_entry.len())
        );
        assert!(result.history_entry.ends_with('…'));
    }
}
