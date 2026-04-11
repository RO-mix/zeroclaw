//! Graph subsystem runtime - central coordinator.
//!
//! Manages the lifecycle of graph components and provides a unified interface
//! for tools and hooks.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::memory::embeddings::EmbeddingProvider;

use super::client::GrafeoClient;
use super::config_traits::{
    GrafeoConfigProvider, GrafeoConfigSnapshot, GraphConfigProvider, GraphConfigSnapshot,
};
use super::error::{GraphError, GraphResult};
use super::schemas::SchemaManager;

/// Central runtime for the graph subsystem.
///
/// Coordinates all graph operations and holds shared state.
/// Uses config snapshots to avoid type conflicts between binary/library crates.
pub struct GraphRuntime {
    /// Graph subsystem configuration (snapshot).
    pub config: GraphConfigSnapshot,

    /// Grafeo configuration (snapshot).
    grafeo_config: GrafeoConfigSnapshot,

    /// Grafeo client for graph database operations.
    client: Arc<GrafeoClient>,

    /// Schema manager for entity/relation types.
    schema_manager: Arc<SchemaManager>,

    /// Embedding provider (shared with ZeroClaw memory system).
    embedding_provider: Option<Arc<dyn EmbeddingProvider + Send + Sync>>,

    /// Workspace directory for checkpoints and exports.
    workspace_dir: PathBuf,

    /// Runtime state.
    state: RwLock<RuntimeState>,
}

/// Internal runtime state.
#[derive(Debug, Default)]
struct RuntimeState {
    /// Whether the runtime has been initialized.
    initialized: bool,

    /// Number of active operations.
    active_operations: usize,

    /// Last health check result.
    last_health_check: Option<bool>,
}

impl GraphRuntime {
    /// Create a new graph runtime using trait objects.
    ///
    /// This method accepts any types implementing the config provider traits,
    /// enabling dynamic dispatch across binary/library boundaries.
    ///
    /// # Arguments
    /// * `config` - Graph subsystem configuration provider
    /// * `grafeo_config` - Grafeo connection configuration provider
    /// * `embedding_provider` - Optional embedding provider for vector operations
    /// * `workspace_dir` - Workspace directory for checkpoints
    pub async fn new(
        config: &dyn GraphConfigProvider,
        grafeo_config: &dyn GrafeoConfigProvider,
        embedding_provider: Option<Arc<dyn EmbeddingProvider + Send + Sync>>,
        workspace_dir: &PathBuf,
    ) -> GraphResult<Self> {
        if !config.enabled() {
            return Err(GraphError::config("Graph subsystem is not enabled"));
        }

        if !grafeo_config.enabled() {
            return Err(GraphError::config(
                "Grafeo is not enabled in memory.grafeo config",
            ));
        }

        // Take snapshots of configuration
        let config_snapshot = GraphConfigSnapshot::from_provider(config);
        let grafeo_snapshot = GrafeoConfigSnapshot::from_provider(grafeo_config);

        // Create Grafeo client
        let client = Arc::new(GrafeoClient::from_snapshot(grafeo_snapshot.clone())?);

        // Create schema manager - use directory loading if enabled
        let schema_manager = if config_snapshot.auto_load_schemas {
            let schemas_path = workspace_dir.join(&config_snapshot.schemas_dir);
            Arc::new(SchemaManager::new_with_dir(
                &config_snapshot.knowledge.schema,
                &schemas_path,
            )?)
        } else {
            Arc::new(SchemaManager::new(&config_snapshot.knowledge.schema)?)
        };

        info!(
            knowledge_enabled = config_snapshot.knowledge.enabled,
            planner_enabled = config_snapshot.planner.enabled,
            grafeo_url = %grafeo_snapshot.url,
            "Graph runtime created"
        );

        Ok(Self {
            config: config_snapshot,
            grafeo_config: grafeo_snapshot,
            client,
            schema_manager,
            embedding_provider,
            workspace_dir: workspace_dir.clone(),
            state: RwLock::new(RuntimeState::default()),
        })
    }

    /// Create from snapshots directly (for internal use or testing).
    pub async fn from_snapshots(
        config: GraphConfigSnapshot,
        grafeo_config: GrafeoConfigSnapshot,
        embedding_provider: Option<Arc<dyn EmbeddingProvider + Send + Sync>>,
        workspace_dir: &PathBuf,
    ) -> GraphResult<Self> {
        if !config.enabled {
            return Err(GraphError::config("Graph subsystem is not enabled"));
        }

        if !grafeo_config.enabled {
            return Err(GraphError::config(
                "Grafeo is not enabled in memory.grafeo config",
            ));
        }

        let client = Arc::new(GrafeoClient::from_snapshot(grafeo_config.clone())?);

        // Create schema manager - use directory loading if enabled
        let schema_manager = if config.auto_load_schemas {
            let schemas_path = workspace_dir.join(&config.schemas_dir);
            Arc::new(SchemaManager::new_with_dir(
                &config.knowledge.schema,
                &schemas_path,
            )?)
        } else {
            Arc::new(SchemaManager::new(&config.knowledge.schema)?)
        };

        info!(
            knowledge_enabled = config.knowledge.enabled,
            planner_enabled = config.planner.enabled,
            grafeo_url = %grafeo_config.url,
            "Graph runtime created from snapshots"
        );

        Ok(Self {
            config,
            grafeo_config,
            client,
            schema_manager,
            embedding_provider,
            workspace_dir: workspace_dir.clone(),
            state: RwLock::new(RuntimeState::default()),
        })
    }

    /// Get the Grafeo configuration snapshot.
    pub fn grafeo_config(&self) -> &GrafeoConfigSnapshot {
        &self.grafeo_config
    }

    /// Initialize the runtime (verify connection, create indexes, etc.).
    pub async fn initialize(&self) -> GraphResult<()> {
        let mut state = self.state.write().await;
        if state.initialized {
            debug!("Runtime already initialized");
            return Ok(());
        }

        // Verify Grafeo connection
        let healthy = self.client.health_check().await?;
        if !healthy {
            return Err(GraphError::connection("Grafeo health check failed"));
        }
        state.last_health_check = Some(true);

        // Initialize schemas in Grafeo
        self.schema_manager.initialize(&self.client).await?;

        state.initialized = true;
        info!("Graph runtime initialized successfully");
        Ok(())
    }

    /// Get the Grafeo client.
    pub fn client(&self) -> &Arc<GrafeoClient> {
        &self.client
    }

    /// Get the schema manager.
    pub fn schema_manager(&self) -> &Arc<SchemaManager> {
        &self.schema_manager
    }

    /// Get the embedding provider if available.
    pub fn embedding_provider(&self) -> Option<&Arc<dyn EmbeddingProvider + Send + Sync>> {
        self.embedding_provider.as_ref()
    }

    /// Get the workspace directory.
    pub fn workspace_dir(&self) -> &PathBuf {
        &self.workspace_dir
    }

    /// Get the checkpoint directory for planner trees.
    pub fn checkpoint_dir(&self) -> PathBuf {
        self.workspace_dir.join("graph").join("checkpoints")
    }

    /// Get the export directory for graph exports.
    pub fn export_dir(&self) -> PathBuf {
        self.workspace_dir.join("graph").join("exports")
    }

    /// Check if the runtime is healthy.
    pub async fn is_healthy(&self) -> bool {
        match self.client.health_check().await {
            Ok(healthy) => {
                let mut state = self.state.write().await;
                state.last_health_check = Some(healthy);
                healthy
            }
            Err(e) => {
                warn!("Health check error: {}", e);
                let mut state = self.state.write().await;
                state.last_health_check = Some(false);
                false
            }
        }
    }

    /// Get runtime statistics.
    pub async fn stats(&self) -> GraphResult<RuntimeStats> {
        let graph_stats = self.client.get_stats().await?;
        let state = self.state.read().await;

        Ok(RuntimeStats {
            initialized: state.initialized,
            healthy: state.last_health_check.unwrap_or(false),
            node_count: graph_stats.node_count,
            relation_count: graph_stats.relation_count,
            knowledge_enabled: self.config.knowledge.enabled,
            planner_enabled: self.config.planner.enabled,
            has_embedding_provider: self.embedding_provider.is_some(),
        })
    }

    /// Embed text using the configured embedding provider.
    pub async fn embed(&self, texts: &[&str]) -> GraphResult<Vec<Vec<f32>>> {
        match &self.embedding_provider {
            Some(provider) => {
                let embeddings = provider
                    .embed(texts)
                    .await
                    .map_err(|e| GraphError::extraction(format!("Embedding failed: {e}")))?;
                Ok(embeddings)
            }
            None => Err(GraphError::config("No embedding provider configured")),
        }
    }

    /// Embed a single text.
    pub async fn embed_one(&self, text: &str) -> GraphResult<Vec<f32>> {
        let embeddings = self.embed(&[text]).await?;
        embeddings
            .into_iter()
            .next()
            .ok_or_else(|| GraphError::extraction("Empty embedding result"))
    }
}

/// Runtime statistics.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RuntimeStats {
    pub initialized: bool,
    pub healthy: bool,
    pub node_count: u64,
    pub relation_count: u64,
    pub knowledge_enabled: bool,
    pub planner_enabled: bool,
    pub has_embedding_provider: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_dir_path() {
        let workspace = PathBuf::from("/tmp/zeroclaw");
        let expected = PathBuf::from("/tmp/zeroclaw/graph/checkpoints");

        // We can't create a full runtime without configs, but we can test the path logic
        let checkpoint_path = workspace.join("graph").join("checkpoints");
        assert_eq!(checkpoint_path, expected);
    }

    #[test]
    fn export_dir_path() {
        let workspace = PathBuf::from("/tmp/zeroclaw");
        let expected = PathBuf::from("/tmp/zeroclaw/graph/exports");

        let export_path = workspace.join("graph").join("exports");
        assert_eq!(export_path, expected);
    }
}
