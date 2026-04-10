//! Entity resolution and deduplication.

use crate::config::schema::EntityResolutionConfig;
use crate::graph::client::{GrafeoClient, GraphEntity};
use crate::graph::error::GraphResult;

/// Entity resolver for deduplication.
pub struct EntityResolver {
    config: EntityResolutionConfig,
}

impl EntityResolver {
    pub fn new(config: &EntityResolutionConfig) -> Self {
        Self {
            config: config.clone(),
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
                crate::config::MergeStrategy::Update | crate::config::MergeStrategy::Skip
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema::MergeStrategy;

    #[test]
    fn should_merge_with_update_strategy() {
        let config = EntityResolutionConfig {
            enabled: true,
            similarity_threshold: 0.85,
            strategy: MergeStrategy::Update,
        };
        let resolver = EntityResolver::new(&config);
        assert!(resolver.should_merge());
    }

    #[test]
    fn should_not_merge_when_disabled() {
        let config = EntityResolutionConfig {
            enabled: false,
            similarity_threshold: 0.85,
            strategy: MergeStrategy::Update,
        };
        let resolver = EntityResolver::new(&config);
        assert!(!resolver.should_merge());
    }

    #[test]
    fn should_not_merge_with_create_new_strategy() {
        let config = EntityResolutionConfig {
            enabled: true,
            similarity_threshold: 0.85,
            strategy: MergeStrategy::CreateNew,
        };
        let resolver = EntityResolver::new(&config);
        assert!(!resolver.should_merge());
    }
}
