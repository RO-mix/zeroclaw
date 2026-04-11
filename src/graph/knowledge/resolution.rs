//! Entity resolution and deduplication (Universal AI Stack P3).
//!
//! Provides entity matching, merging, and batch deduplication for the knowledge graph.

use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use crate::graph::client::{GrafeoClient, GraphEntity};
use crate::graph::config_traits::{EntityResolutionView, MergeStrategyView};
use crate::graph::error::GraphResult;

/// Result of a merge operation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MergeResult {
    /// Number of entities merged.
    pub merged_count: usize,
    /// Number of entities skipped (duplicates found but not merged).
    pub skipped_count: usize,
    /// Number of relations transferred.
    pub relations_transferred: usize,
    /// Entity types processed.
    pub entity_types: Vec<String>,
}

/// Entity resolver for deduplication.
pub struct EntityResolver {
    config: EntityResolutionView,
}

impl EntityResolver {
    /// Create from a view struct.
    pub fn from_view(config: &EntityResolutionView) -> Self {
        Self {
            config: config.clone(),
        }
    }

    /// Create with default configuration.
    pub fn new() -> Self {
        Self {
            config: EntityResolutionView::default(),
        }
    }

    /// Find existing entity that matches the given name and type.
    pub async fn find_match(
        &self,
        client: &GrafeoClient,
        name: &str,
        entity_type: &str,
    ) -> GraphResult<Option<(GraphEntity, f32)>> {
        if !self.config.enabled {
            return Ok(None);
        }

        let matches = client
            .find_similar_entities(name, entity_type, self.config.similarity_threshold)
            .await?;

        Ok(matches.into_iter().next())
    }

    /// Check if entity should be merged based on config strategy.
    pub fn should_merge(&self) -> bool {
        self.config.enabled
            && matches!(
                self.config.strategy,
                MergeStrategyView::Update | MergeStrategyView::Skip
            )
    }

    /// Merge a new entity into an existing one based on strategy.
    ///
    /// Returns the ID of the resulting entity (existing or new).
    pub async fn merge_or_create(
        &self,
        client: &GrafeoClient,
        new_entity: &GraphEntity,
    ) -> GraphResult<String> {
        if !self.config.enabled {
            return client.create_entity(new_entity).await;
        }

        let existing = self
            .find_match(client, &new_entity.name, &new_entity.entity_type)
            .await?;

        match (existing, self.config.strategy) {
            (Some((existing_entity, score)), MergeStrategyView::Update) => {
                debug!(
                    existing_id = %existing_entity.id,
                    new_name = %new_entity.name,
                    score,
                    "Merging into existing entity (Update strategy)"
                );
                self.update_entity(client, &existing_entity, new_entity)
                    .await?;
                Ok(existing_entity.id)
            }
            (Some((existing_entity, score)), MergeStrategyView::Skip) => {
                debug!(
                    existing_id = %existing_entity.id,
                    new_name = %new_entity.name,
                    score,
                    "Skipping duplicate entity"
                );
                Ok(existing_entity.id)
            }
            (Some(_), MergeStrategyView::CreateNew) | (None, _) => {
                client.create_entity(new_entity).await
            }
        }
    }

    /// Update an existing entity with properties from a new one.
    async fn update_entity(
        &self,
        client: &GrafeoClient,
        existing: &GraphEntity,
        new: &GraphEntity,
    ) -> GraphResult<()> {
        let merged_props = merge_properties(&existing.properties, &new.properties);
        let merged_chunks = merge_chunks(&existing.source_chunk_ids, &new.source_chunk_ids);

        let query = r#"
            MATCH (n {id: $id})
            SET n.properties = $props,
                n.source_chunk_ids = $chunks
            RETURN n.id
        "#;

        let params = serde_json::json!({
            "id": existing.id,
            "props": serde_json::to_string(&merged_props)?,
            "chunks": serde_json::to_string(&merged_chunks)?,
        });

        client.execute_cypher(query, Some(params)).await?;
        info!(entity_id = %existing.id, "Entity updated via merge");
        Ok(())
    }

    /// Batch deduplicate entities of a given type.
    pub async fn deduplicate_batch(
        &self,
        client: &GrafeoClient,
        entity_type: &str,
        limit: usize,
    ) -> GraphResult<MergeResult> {
        if !self.config.enabled {
            return Ok(MergeResult::default());
        }

        let candidates = client
            .find_duplicate_candidates(entity_type, self.config.similarity_threshold, limit)
            .await?;

        let mut result = MergeResult {
            entity_types: vec![entity_type.to_string()],
            ..Default::default()
        };

        for (entity_a, entity_b, score) in candidates {
            if score >= self.config.similarity_threshold {
                match self.config.strategy {
                    MergeStrategyView::Update => {
                        let relations = self.merge_entities(client, &entity_a, &entity_b).await?;
                        result.merged_count += 1;
                        result.relations_transferred += relations;
                    }
                    MergeStrategyView::Skip => {
                        debug!(
                            a = %entity_a.id,
                            b = %entity_b.id,
                            score,
                            "Skipping duplicate pair"
                        );
                        result.skipped_count += 1;
                    }
                    MergeStrategyView::CreateNew => {}
                }
            }
        }

        info!(
            entity_type,
            merged = result.merged_count,
            skipped = result.skipped_count,
            relations = result.relations_transferred,
            "Batch deduplication complete"
        );
        Ok(result)
    }

    /// Deduplicate all entity types in the graph.
    pub async fn deduplicate_all(
        &self,
        client: &GrafeoClient,
        limit_per_type: usize,
    ) -> GraphResult<MergeResult> {
        if !self.config.enabled {
            return Ok(MergeResult::default());
        }

        let entity_types = self.get_entity_types(client).await?;
        let mut total_result = MergeResult::default();

        for entity_type in &entity_types {
            match self
                .deduplicate_batch(client, entity_type, limit_per_type)
                .await
            {
                Ok(batch_result) => {
                    total_result.merged_count += batch_result.merged_count;
                    total_result.skipped_count += batch_result.skipped_count;
                    total_result.relations_transferred += batch_result.relations_transferred;
                    total_result.entity_types.push(entity_type.clone());
                }
                Err(e) => {
                    warn!(entity_type, error = %e, "Failed to deduplicate entity type");
                }
            }
        }

        info!(
            types = total_result.entity_types.len(),
            merged = total_result.merged_count,
            skipped = total_result.skipped_count,
            "Full deduplication complete"
        );
        Ok(total_result)
    }

    /// Get all entity types (labels) in the graph.
    async fn get_entity_types(&self, client: &GrafeoClient) -> GraphResult<Vec<String>> {
        let query = r#"
            CALL db.labels()
            YIELD label
            WHERE label <> 'CommunitySummary' AND label <> 'Community'
            RETURN label
        "#;

        let result = client.execute_cypher(query, None).await?;

        let mut types = Vec::new();
        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(label) = item
                    .get("row")
                    .and_then(|r| r.get(0))
                    .and_then(|v| v.as_str())
                {
                    types.push(label.to_string());
                }
            }
        }

        debug!(count = types.len(), "Found entity types");
        Ok(types)
    }

    /// Merge entity B into entity A, transferring relations and deleting B.
    /// Returns the number of relations transferred.
    async fn merge_entities(
        &self,
        client: &GrafeoClient,
        target: &GraphEntity,
        source: &GraphEntity,
    ) -> GraphResult<usize> {
        let merged_props = merge_properties(&target.properties, &source.properties);
        let merged_chunks = merge_chunks(&target.source_chunk_ids, &source.source_chunk_ids);

        // Step 1: Update target properties
        let update_query = r#"
            MATCH (target {id: $target_id})
            SET target.properties = $merged_props,
                target.source_chunk_ids = $merged_chunks,
                target.merged_from = coalesce(target.merged_from, []) + [$source_id]
            RETURN target.id
        "#;

        let update_params = serde_json::json!({
            "target_id": target.id,
            "source_id": source.id,
            "merged_props": serde_json::to_string(&merged_props)?,
            "merged_chunks": serde_json::to_string(&merged_chunks)?,
        });

        client
            .execute_cypher(update_query, Some(update_params))
            .await?;

        // Step 2: Transfer incoming relations (create new, then delete old)
        let transfer_incoming = r#"
            MATCH (other)-[r]->(source {id: $source_id})
            WHERE other.id <> $target_id
            WITH other, source, type(r) as relType, properties(r) as relProps
            MATCH (target {id: $target_id})
            MERGE (other)-[new_r:RELATES_TO]->(target)
            SET new_r = relProps, new_r.original_type = relType
            RETURN count(new_r) as transferred
        "#;

        let transfer_in_params = serde_json::json!({
            "source_id": source.id,
            "target_id": target.id,
        });

        let in_result = client
            .execute_cypher(transfer_incoming, Some(transfer_in_params))
            .await?;
        let incoming = in_result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("row"))
            .and_then(|r| r.get(0))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        // Step 3: Transfer outgoing relations
        let transfer_outgoing = r#"
            MATCH (source {id: $source_id})-[r]->(other)
            WHERE other.id <> $target_id
            WITH source, other, type(r) as relType, properties(r) as relProps
            MATCH (target {id: $target_id})
            MERGE (target)-[new_r:RELATES_TO]->(other)
            SET new_r = relProps, new_r.original_type = relType
            RETURN count(new_r) as transferred
        "#;

        let transfer_out_params = serde_json::json!({
            "source_id": source.id,
            "target_id": target.id,
        });

        let out_result = client
            .execute_cypher(transfer_outgoing, Some(transfer_out_params))
            .await?;
        let outgoing = out_result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.get(0))
            .and_then(|d| d.get("row"))
            .and_then(|r| r.get(0))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        // Step 4: Delete source entity and its relations
        let delete_query = r#"
            MATCH (source {id: $source_id})
            DETACH DELETE source
        "#;

        let delete_params = serde_json::json!({
            "source_id": source.id,
        });

        client
            .execute_cypher(delete_query, Some(delete_params))
            .await?;

        let total = incoming + outgoing;
        debug!(
            target_id = %target.id,
            source_id = %source.id,
            incoming,
            outgoing,
            "Entities merged"
        );
        Ok(total)
    }

    /// Find and report potential duplicates without merging.
    pub async fn find_duplicates(
        &self,
        client: &GrafeoClient,
        entity_type: &str,
        limit: usize,
    ) -> GraphResult<Vec<DuplicateCandidate>> {
        let candidates = client
            .find_duplicate_candidates(entity_type, self.config.similarity_threshold, limit)
            .await?;

        Ok(candidates
            .into_iter()
            .map(|(a, b, score)| DuplicateCandidate {
                entity_a_id: a.id,
                entity_a_name: a.name,
                entity_b_id: b.id,
                entity_b_name: b.name,
                similarity: score,
                entity_type: entity_type.to_string(),
            })
            .collect())
    }
}

/// A candidate duplicate pair for review.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateCandidate {
    pub entity_a_id: String,
    pub entity_a_name: String,
    pub entity_b_id: String,
    pub entity_b_name: String,
    pub similarity: f32,
    pub entity_type: String,
}

impl Default for EntityResolver {
    fn default() -> Self {
        Self::new()
    }
}

/// Merge two JSON property objects with smart value handling.
///
/// - Arrays are concatenated and deduplicated
/// - Objects are recursively merged
/// - Scalars from `new` override `existing`
fn merge_properties(existing: &serde_json::Value, new: &serde_json::Value) -> serde_json::Value {
    match (existing, new) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            let mut merged = a.clone();
            for (k, v) in b {
                if let Some(existing_val) = a.get(k) {
                    merged.insert(k.clone(), merge_properties(existing_val, v));
                } else {
                    merged.insert(k.clone(), v.clone());
                }
            }
            serde_json::Value::Object(merged)
        }
        (serde_json::Value::Array(a), serde_json::Value::Array(b)) => {
            let mut merged = a.clone();
            for item in b {
                if !merged.contains(item) {
                    merged.push(item.clone());
                }
            }
            serde_json::Value::Array(merged)
        }
        _ => new.clone(),
    }
}

/// Merge chunk ID lists, deduplicating while preserving order.
fn merge_chunks(existing: &[String], new: &[String]) -> Vec<String> {
    let mut combined: Vec<String> = existing.to_vec();
    for chunk in new {
        if !combined.contains(chunk) {
            combined.push(chunk.clone());
        }
    }
    combined
}

/// Compute name similarity using Levenshtein distance (fallback for local use).
#[allow(dead_code)]
fn name_similarity(a: &str, b: &str) -> f32 {
    let a_lower = a.to_lowercase();
    let b_lower = b.to_lowercase();

    if a_lower == b_lower {
        return 1.0;
    }

    let len_a = a_lower.chars().count();
    let len_b = b_lower.chars().count();
    let max_len = len_a.max(len_b);

    if max_len == 0 {
        return 1.0;
    }

    let distance = levenshtein_distance(&a_lower, &b_lower);
    1.0 - (distance as f32 / max_len as f32)
}

/// Levenshtein distance between two strings.
#[allow(dead_code)]
fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let len_a = a_chars.len();
    let len_b = b_chars.len();

    if len_a == 0 {
        return len_b;
    }
    if len_b == 0 {
        return len_a;
    }

    let mut prev_row: Vec<usize> = (0..=len_b).collect();
    let mut curr_row: Vec<usize> = vec![0; len_b + 1];

    for (i, ca) in a_chars.iter().enumerate() {
        curr_row[0] = i + 1;
        for (j, cb) in b_chars.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            curr_row[j + 1] = (prev_row[j + 1] + 1)
                .min(curr_row[j] + 1)
                .min(prev_row[j] + cost);
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    prev_row[len_b]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_merge_with_update_strategy() {
        let config = EntityResolutionView {
            enabled: true,
            similarity_threshold: 0.85,
            strategy: MergeStrategyView::Update,
        };
        let resolver = EntityResolver::from_view(&config);
        assert!(resolver.should_merge());
    }

    #[test]
    fn should_not_merge_when_disabled() {
        let config = EntityResolutionView {
            enabled: false,
            similarity_threshold: 0.85,
            strategy: MergeStrategyView::Update,
        };
        let resolver = EntityResolver::from_view(&config);
        assert!(!resolver.should_merge());
    }

    #[test]
    fn should_not_merge_with_create_new_strategy() {
        let config = EntityResolutionView {
            enabled: true,
            similarity_threshold: 0.85,
            strategy: MergeStrategyView::CreateNew,
        };
        let resolver = EntityResolver::from_view(&config);
        assert!(!resolver.should_merge());
    }

    #[test]
    fn merge_properties_combines_objects() {
        let existing = serde_json::json!({
            "name": "Alice",
            "age": 30,
            "tags": ["developer"]
        });
        let new = serde_json::json!({
            "age": 31,
            "city": "NYC",
            "tags": ["engineer"]
        });

        let merged = merge_properties(&existing, &new);

        assert_eq!(merged["name"], "Alice");
        assert_eq!(merged["age"], 31);
        assert_eq!(merged["city"], "NYC");
        let tags = merged["tags"].as_array().unwrap();
        assert!(tags.contains(&serde_json::json!("developer")));
        assert!(tags.contains(&serde_json::json!("engineer")));
    }

    #[test]
    fn merge_chunks_deduplicates() {
        let existing = vec!["chunk1".to_string(), "chunk2".to_string()];
        let new = vec!["chunk2".to_string(), "chunk3".to_string()];

        let merged = merge_chunks(&existing, &new);

        assert_eq!(merged.len(), 3);
        assert!(merged.contains(&"chunk1".to_string()));
        assert!(merged.contains(&"chunk2".to_string()));
        assert!(merged.contains(&"chunk3".to_string()));
    }

    #[test]
    fn name_similarity_exact_match() {
        assert!((name_similarity("Alice", "alice") - 1.0).abs() < 0.001);
    }

    #[test]
    fn name_similarity_partial_match() {
        // "alice" vs "alicia": distance=2 (insert 'i', replace 'e'->'a'), max=6
        // similarity = 1 - 2/6 = 0.666...
        let sim = name_similarity("Alice", "Alicia");
        assert!(sim > 0.6);
        assert!(sim < 1.0);
    }

    #[test]
    fn name_similarity_no_match() {
        let sim = name_similarity("Alice", "Bob");
        assert!(sim < 0.5);
    }

    #[test]
    fn levenshtein_distance_basic() {
        assert_eq!(levenshtein_distance("kitten", "sitting"), 3);
        assert_eq!(levenshtein_distance("", "abc"), 3);
        assert_eq!(levenshtein_distance("abc", "abc"), 0);
    }

    #[test]
    fn merge_properties_nested_objects() {
        let existing = serde_json::json!({
            "address": {
                "city": "NYC",
                "zip": "10001"
            }
        });
        let new = serde_json::json!({
            "address": {
                "city": "LA",
                "state": "CA"
            }
        });

        let merged = merge_properties(&existing, &new);

        assert_eq!(merged["address"]["city"], "LA");
        assert_eq!(merged["address"]["zip"], "10001");
        assert_eq!(merged["address"]["state"], "CA");
    }

    #[test]
    fn merge_properties_empty_objects() {
        let existing = serde_json::json!({});
        let new = serde_json::json!({"key": "value"});

        let merged = merge_properties(&existing, &new);
        assert_eq!(merged["key"], "value");
    }

    #[test]
    fn merge_chunks_empty_lists() {
        let existing: Vec<String> = vec![];
        let new = vec!["chunk1".to_string()];

        let merged = merge_chunks(&existing, &new);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0], "chunk1");
    }

    #[test]
    fn merge_chunks_preserves_order() {
        let existing = vec!["a".to_string(), "b".to_string()];
        let new = vec!["c".to_string(), "a".to_string()];

        let merged = merge_chunks(&existing, &new);
        assert_eq!(merged, vec!["a", "b", "c"]);
    }

    #[test]
    fn name_similarity_empty_strings() {
        assert!((name_similarity("", "") - 1.0).abs() < 0.001);
    }

    #[test]
    fn name_similarity_one_empty() {
        let sim = name_similarity("test", "");
        assert!(sim < 0.1);
    }

    #[test]
    fn levenshtein_distance_unicode() {
        assert_eq!(levenshtein_distance("café", "cafe"), 1);
        assert_eq!(levenshtein_distance("日本", "日本語"), 1);
    }

    #[test]
    fn merge_result_default() {
        let result = MergeResult::default();
        assert_eq!(result.merged_count, 0);
        assert_eq!(result.skipped_count, 0);
        assert_eq!(result.relations_transferred, 0);
        assert!(result.entity_types.is_empty());
    }

    #[test]
    fn duplicate_candidate_serializes() {
        let candidate = DuplicateCandidate {
            entity_a_id: "id1".into(),
            entity_a_name: "Alice".into(),
            entity_b_id: "id2".into(),
            entity_b_name: "Alicia".into(),
            similarity: 0.92,
            entity_type: "Person".into(),
        };

        let json = serde_json::to_string(&candidate).unwrap();
        assert!(json.contains("\"similarity\":0.92"));
        assert!(json.contains("\"entity_type\":\"Person\""));
    }

    #[test]
    fn resolver_default_config() {
        let resolver = EntityResolver::new();
        // Default config has enabled=true and strategy=Update
        assert!(resolver.should_merge());
    }
}
