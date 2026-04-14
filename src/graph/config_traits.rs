//! Configuration provider traits for Graph subsystem.
//!
//! These traits enable dynamic dispatch for configuration types,
//! resolving binary/library type conflicts when the graph module
//! is used from both contexts.

use std::fmt::Debug;

/// Merge strategy for entity resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeStrategyView {
    #[default]
    Update,
    Skip,
    CreateNew,
}

/// View of entity resolution configuration (owned, no references).
#[derive(Debug, Clone)]
pub struct EntityResolutionView {
    pub enabled: bool,
    pub similarity_threshold: f32,
    pub strategy: MergeStrategyView,
}

impl Default for EntityResolutionView {
    fn default() -> Self {
        Self {
            enabled: true,
            similarity_threshold: 0.85,
            strategy: MergeStrategyView::Update,
        }
    }
}

/// View of retrieval pipeline configuration.
#[derive(Debug, Clone)]
pub struct RetrievalConfigView {
    pub vector_top_k: usize,
    pub score_cutoff: f32,
    pub graph_hops: usize,
    pub final_top_k: usize,
    pub topology_boost: f32,
}

impl Default for RetrievalConfigView {
    fn default() -> Self {
        Self {
            vector_top_k: 50,
            score_cutoff: 0.3,
            graph_hops: 2,
            final_top_k: 5,
            topology_boost: 0.8,
        }
    }
}

/// View of knowledge graph configuration.
#[derive(Debug, Clone)]
pub struct KnowledgeConfigView {
    pub enabled: bool,
    pub schema: String,
    pub resolution: EntityResolutionView,
    pub retrieval: RetrievalConfigView,
}

impl Default for KnowledgeConfigView {
    fn default() -> Self {
        Self {
            enabled: true,
            schema: "open".to_string(),
            resolution: EntityResolutionView::default(),
            retrieval: RetrievalConfigView::default(),
        }
    }
}

/// View of auto-trigger configuration.
#[derive(Debug, Clone)]
pub struct AutoTriggerConfigView {
    pub enabled: bool,
    pub suggested_threshold: f32,
    pub required_threshold: f32,
    pub confirm_suggested: bool,
    pub auto_invoke_required: bool,
}

impl Default for AutoTriggerConfigView {
    fn default() -> Self {
        Self {
            enabled: false,
            suggested_threshold: 0.3,
            required_threshold: 0.7,
            confirm_suggested: true,
            auto_invoke_required: true,
        }
    }
}

/// View of planner configuration.
#[derive(Debug, Clone)]
pub struct PlannerConfigView {
    pub enabled: bool,
    pub max_depth: usize,
    pub max_retries: usize,
    pub checkpoint_enabled: bool,
    pub checkpoint_interval_secs: u64,
    pub export_format: String,
    pub grafeo_projection_enabled: bool,
    /// Milliseconds to debounce Grafeo projection after planner mutations; `0` = immediate.
    pub grafeo_projection_debounce_ms: u64,
    pub auto_trigger: AutoTriggerConfigView,
}

impl Default for PlannerConfigView {
    fn default() -> Self {
        Self {
            enabled: false,
            max_depth: 10,
            max_retries: 3,
            checkpoint_enabled: true,
            checkpoint_interval_secs: 30,
            export_format: "json".to_string(),
            grafeo_projection_enabled: false,
            grafeo_projection_debounce_ms: 0,
            auto_trigger: AutoTriggerConfigView::default(),
        }
    }
}

/// View of background tasks configuration.
#[derive(Debug, Clone)]
pub struct TasksConfigView {
    pub clustering_enabled: bool,
    pub clustering_cron: String,
    pub distillation_enabled: bool,
    pub distillation_delay_secs: u64,
}

impl Default for TasksConfigView {
    fn default() -> Self {
        Self {
            clustering_enabled: false,
            clustering_cron: "0 3 * * 0".to_string(),
            distillation_enabled: false,
            distillation_delay_secs: 300,
        }
    }
}

/// Provider trait for Graph subsystem configuration.
///
/// Implement this trait for your configuration type to enable
/// dynamic dispatch across binary/library boundaries.
pub trait GraphConfigProvider: Send + Sync + Debug {
    /// Whether the graph subsystem is enabled.
    fn enabled(&self) -> bool;

    /// Directory containing schema YAML files.
    fn schemas_dir(&self) -> &str;

    /// Whether to auto-load schemas from schemas_dir.
    fn auto_load_schemas(&self) -> bool;

    /// Get knowledge graph configuration.
    fn knowledge_config(&self) -> KnowledgeConfigView;

    /// Get planner configuration.
    fn planner_config(&self) -> PlannerConfigView;

    /// Get background tasks configuration.
    fn tasks_config(&self) -> TasksConfigView;
}

/// Provider trait for Grafeo server configuration.
pub trait GrafeoConfigProvider: Send + Sync + Debug {
    /// Whether Grafeo integration is enabled.
    fn enabled(&self) -> bool;

    /// Grafeo server URL (grpc:// or http://).
    fn url(&self) -> &str;

    /// Namespace for graph operations.
    fn namespace(&self) -> &str;
}

/// Combined view of all graph configuration (for convenience).
#[derive(Debug, Clone)]
pub struct GraphConfigSnapshot {
    pub enabled: bool,
    pub schemas_dir: String,
    pub auto_load_schemas: bool,
    pub knowledge: KnowledgeConfigView,
    pub planner: PlannerConfigView,
    pub tasks: TasksConfigView,
}

impl Default for GraphConfigSnapshot {
    fn default() -> Self {
        Self {
            enabled: false,
            schemas_dir: "schemas".to_string(),
            auto_load_schemas: true,
            knowledge: KnowledgeConfigView::default(),
            planner: PlannerConfigView::default(),
            tasks: TasksConfigView::default(),
        }
    }
}

impl GraphConfigSnapshot {
    /// Create a snapshot from a provider.
    pub fn from_provider(provider: &dyn GraphConfigProvider) -> Self {
        Self {
            enabled: provider.enabled(),
            schemas_dir: provider.schemas_dir().to_string(),
            auto_load_schemas: provider.auto_load_schemas(),
            knowledge: provider.knowledge_config(),
            planner: provider.planner_config(),
            tasks: provider.tasks_config(),
        }
    }
}

/// Combined view of Grafeo configuration.
#[derive(Debug, Clone)]
pub struct GrafeoConfigSnapshot {
    pub enabled: bool,
    pub url: String,
    pub namespace: String,
}

impl Default for GrafeoConfigSnapshot {
    fn default() -> Self {
        Self {
            enabled: false,
            url: "grpc://localhost:7688".to_string(),
            namespace: "default".to_string(),
        }
    }
}

impl GrafeoConfigSnapshot {
    /// Create a snapshot from a provider.
    pub fn from_provider(provider: &dyn GrafeoConfigProvider) -> Self {
        Self {
            enabled: provider.enabled(),
            url: provider.url().to_string(),
            namespace: provider.namespace().to_string(),
        }
    }
}

// Implement the traits for the snapshot types themselves
// This allows snapshots to be used where providers are expected

impl GraphConfigProvider for GraphConfigSnapshot {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn schemas_dir(&self) -> &str {
        &self.schemas_dir
    }

    fn auto_load_schemas(&self) -> bool {
        self.auto_load_schemas
    }

    fn knowledge_config(&self) -> KnowledgeConfigView {
        self.knowledge.clone()
    }

    fn planner_config(&self) -> PlannerConfigView {
        self.planner.clone()
    }

    fn tasks_config(&self) -> TasksConfigView {
        self.tasks.clone()
    }
}

impl GrafeoConfigProvider for GrafeoConfigSnapshot {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn url(&self) -> &str {
        &self.url
    }

    fn namespace(&self) -> &str {
        &self.namespace
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_knowledge_config() {
        let config = KnowledgeConfigView::default();
        assert!(config.enabled);
        assert_eq!(config.schema, "open");
        assert!(config.resolution.enabled);
    }

    #[test]
    fn default_planner_config() {
        let config = PlannerConfigView::default();
        assert!(!config.enabled);
        assert_eq!(config.max_depth, 10);
        assert!(config.checkpoint_enabled);
    }

    #[test]
    fn snapshot_from_provider() {
        let snapshot = GraphConfigSnapshot::default();
        let from_provider = GraphConfigSnapshot::from_provider(&snapshot);
        assert_eq!(snapshot.enabled, from_provider.enabled);
    }

    #[test]
    fn grafeo_snapshot_default() {
        let config = GrafeoConfigSnapshot::default();
        assert!(!config.enabled);
        assert_eq!(config.url, "grpc://localhost:7688");
        assert_eq!(config.namespace, "default");
    }
}
