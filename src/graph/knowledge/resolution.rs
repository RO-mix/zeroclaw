//! Entity resolution and deduplication (Universal AI Stack P3).

use tracing::{debug, info};

use crate::graph::client::{GrafeoClient, GraphEntity};
use crate::graph::config_traits::{EntityResolutionView, MergeStrategyView};
use crate::graph::error::GraphResult;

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
    ) -> GraphResult<usize> {
        if !self.config.enabled {
            return Ok(0);
        }

        let candidates = client
            .find_duplicate_candidates(entity_type, self.config.similarity_threshold, limit)
            .await?;

        let mut merged_count = 0;
        for (entity_a, entity_b, score) in candidates {
            if score >= self.config.similarity_threshold {
                match self.config.strategy {
                    MergeStrategyView::Update => {
                        self.merge_entities(client, &entity_a, &entity_b).await?;
                        merged_count += 1;
                    }
                    MergeStrategyView::Skip => {
                        debug!(
                            a = %entity_a.id,
                            b = %entity_b.id,
                            "Skipping duplicate pair"
                        );
                    }
                    MergeStrategyView::CreateNew => {}
                }
            }
        }

        info!(entity_type, merged_count, "Batch deduplication complete");
        Ok(merged_count)
    }

    /// Merge entity B into entity A, transferring relations and deleting B.
    async fn merge_entities(
        &self,
        client: &GrafeoClient,
        target: &GraphEntity,
        source: &GraphEntity,
    ) -> GraphResult<()> {
        let query = r#"
            MATCH (source {id: $source_id})
            MATCH (target {id: $target_id})
            
            // Transfer incoming relations
            OPTIONAL MATCH (other)-[r_in]->(source)
            WHERE other.id <> target.id
            FOREACH (_ IN CASE WHEN r_in IS NOT NULL THEN [1] ELSE [] END |
                MERGE (other)-[new_r_in:MERGED_RELATION]->(target)
            )
            
            // Transfer outgoing relations
            OPTIONAL MATCH (source)-[r_out]->(other)
            WHERE other.id <> target.id
            FOREACH (_ IN CASE WHEN r_out IS NOT NULL THEN [1] ELSE [] END |
                MERGE (target)-[new_r_out:MERGED_RELATION]->(other)
            )
            
            // Delete source and its relations
            DETACH DELETE source
            
            RETURN target.id
        "#;

        let params = serde_json::json!({
            "source_id": source.id,
            "target_id": target.id,
        });

        client.execute_cypher(query, Some(params)).await?;
        debug!(
            target_id = %target.id,
            source_id = %source.id,
            "Entities merged"
        );
        Ok(())
    }
}

impl Default for EntityResolver {
    fn default() -> Self {
        Self::new()
    }
}

/// Merge two JSON property objects (new values override old).
fn merge_properties(existing: &serde_json::Value, new: &serde_json::Value) -> serde_json::Value {
    match (existing, new) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            let mut merged = a.clone();
            for (k, v) in b {
                merged.insert(k.clone(), v.clone());
            }
            serde_json::Value::Object(merged)
        }
        _ => new.clone(),
    }
}

/// Merge chunk ID lists, deduplicating.
fn merge_chunks(existing: &[String], new: &[String]) -> Vec<String> {
    let mut combined: Vec<String> = existing.to_vec();
    for chunk in new {
        if !combined.contains(chunk) {
            combined.push(chunk.clone());
        }
    }
    combined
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
}
