//! Entity resolution and deduplication.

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
}

impl Default for EntityResolver {
    fn default() -> Self {
        Self::new()
    }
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
