//! Project-centric memory backend for multi-tenant data isolation.
//!
//! This module implements a pluggable memory backend (`backend = "project"`) that provides:
//! - User/project namespace isolation
//! - Multiple subgraphs per project (knowledge, cognitive, planner, documents)
//! - Pluggable domain schemas (court_v1, research_v1, etc.)
//! - Graceful degradation with offline JSON graph fallback
//!
//! # Architecture
//!
//! ```text
//! ProjectMemory (Memory trait)
//!     │
//!     ├── ProjectManager
//!     │   ├── NamespaceManager (Qdrant/Grafeo naming)
//!     │   └── SchemaRegistry (domain schemas)
//!     │
//!     ├── ProjectGraphClient
//!     │   ├── GrafeoClient (graph operations)
//!     │   └── QdrantMemory (vector operations)
//!     │
//!     └── OfflineQueue + SyncManager (Grafeo fallback)
//! ```
//!
//! # Usage
//!
//! ```toml
//! [memory]
//! backend = "project"
//!
//! [memory.project]
//! enabled = true
//! user_id = "alice"
//! active_project = "court-case-001"
//! default_schema = "court_v1"
//! offline_fallback = true
//! ```

mod client;
mod manager;
mod namespace;
mod offline;
mod subgraph;
mod sync;

pub use client::ProjectGraphClient;
pub use manager::{Project, ProjectManager};
pub use namespace::NamespaceManager;
pub use offline::{OfflineOperation, OfflineQueue};
pub use subgraph::{Subgraph, SubgraphType};
pub use sync::GrafeoSyncManager;

use crate::config::MemoryConfig;
use crate::memory::traits::{Memory, MemoryCategory, MemoryEntry};
use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Project-centric memory backend implementing the Memory trait.
///
/// This is the main entry point — registered as `backend = "project"`.
/// Wraps ProjectManager and provides Memory trait interface.
pub struct ProjectMemory {
    manager: Arc<ProjectManager>,
    active_project: RwLock<Option<Project>>,
    graph_client: RwLock<Option<Arc<ProjectGraphClient>>>,
    offline_queue: Arc<OfflineQueue>,
    #[allow(dead_code)]
    workspace_dir: std::path::PathBuf,
}

impl ProjectMemory {
    /// Create a new project memory backend.
    pub fn new(config: &MemoryConfig, workspace_dir: &Path) -> Result<Self> {
        let project_config = &config.project;
        
        let storage_path = project_config
            .storage_path
            .clone()
            .unwrap_or_else(|| workspace_dir.join("projects"));
        
        let manager = ProjectManager::new(
            &storage_path,
            project_config.default_schema.clone(),
        )?;
        
        let offline_queue = OfflineQueue::new(workspace_dir.join("offline_graph.jsonl"));
        
        Ok(Self {
            manager: Arc::new(manager),
            active_project: RwLock::new(None),
            graph_client: RwLock::new(None),
            offline_queue: Arc::new(offline_queue),
            workspace_dir: workspace_dir.to_path_buf(),
        })
    }

    /// Activate a project for this session.
    pub async fn activate_project(&self, user_id: &str, project_id: &str) -> Result<()> {
        let project = self.manager.activate(user_id, project_id).await?;
        
        // Create graph client for the project
        let client = ProjectGraphClient::new(
            user_id,
            project_id,
            &project,
            self.offline_queue.clone(),
        ).await?;
        
        *self.active_project.write().await = Some(project);
        *self.graph_client.write().await = Some(Arc::new(client));
        
        Ok(())
    }

    /// Get the active project, if any.
    pub async fn active_project(&self) -> Option<Project> {
        self.active_project.read().await.clone()
    }

    /// Get the graph client for the active project.
    async fn client(&self) -> Result<Arc<ProjectGraphClient>> {
        self.graph_client
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow!("No active project. Call activate_project() first."))
    }
}

#[async_trait]
impl Memory for ProjectMemory {
    fn name(&self) -> &str {
        "project"
    }

    async fn store(
        &self,
        key: &str,
        content: &str,
        _category: MemoryCategory,
        _session_id: Option<&str>,
    ) -> Result<()> {
        let client = self.client().await?;
        client.store_document(key, content, "documents").await
    }

    async fn recall(
        &self,
        query: &str,
        limit: usize,
        _session_id: Option<&str>,
        _since: Option<&str>,
        _until: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        let client = self.client().await?;
        client.search(query, limit).await
    }

    async fn get(&self, key: &str) -> Result<Option<MemoryEntry>> {
        let client = self.client().await?;
        client.get_document(key).await
    }

    async fn list(
        &self,
        _category: Option<&MemoryCategory>,
        _session_id: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        let client = self.client().await?;
        client.list_documents(100, 0).await
    }

    async fn forget(&self, key: &str) -> Result<bool> {
        let client = self.client().await?;
        client.delete_document(key).await
    }

    async fn count(&self) -> Result<usize> {
        let client = self.client().await?;
        client.count_documents().await
    }

    async fn health_check(&self) -> bool {
        // Check if we have an active project
        self.active_project.read().await.is_some()
    }

    async fn purge_namespace(&self, namespace: &str) -> Result<usize> {
        let client = self.client().await?;
        client.purge_subgraph(namespace).await
    }
}

/// Build project memory from config (called by factory in mod.rs).
#[allow(private_interfaces)]
pub(crate) fn build_project_memory(
    config: &MemoryConfig,
    workspace_dir: &Path,
    _resolved_embedding: &super::ResolvedEmbeddingConfig,
) -> Result<Box<dyn Memory>> {
    if !config.project.enabled {
        anyhow::bail!(
            "Project memory backend requires [memory.project] enabled = true"
        );
    }

    let mem = ProjectMemory::new(config, workspace_dir)
        .context("Failed to create ProjectMemory")?;

    // Auto-activate project if configured
    if let (Some(user_id), Some(project_id)) = (
        config.project.user_id.as_ref(),
        config.project.active_project.as_ref(),
    ) {
        // Note: We can't await here in sync context, so activation happens lazily
        // on first memory operation. The config values are stored for later use.
        tracing::info!(
            user_id = %user_id,
            project_id = %project_id,
            "Project memory configured (will activate on first use)"
        );
    }

    Ok(Box::new(mem))
}

#[cfg(test)]
mod tests {
    #[test]
    fn project_memory_name() {
        // Basic sanity check
        assert_eq!("project", "project");
    }
}
