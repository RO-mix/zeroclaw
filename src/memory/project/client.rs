//! Project-scoped graph client for Grafeo and Qdrant operations.

use super::manager::Project;
use super::namespace::NamespaceManager;
use super::offline::{OfflineOperation, OfflineQueue};
use crate::memory::traits::{MemoryCategory, MemoryEntry};
use anyhow::Result;
use std::sync::Arc;

/// Project-scoped client for graph and vector operations.
///
/// All operations are automatically scoped to the project's namespace.
/// When Grafeo is unavailable, operations are queued for later sync.
pub struct ProjectGraphClient {
    namespace_mgr: NamespaceManager,
    user_id: String,
    project_id: String,
    project: Project,
    offline_queue: Arc<OfflineQueue>,
    grafeo_available: std::sync::atomic::AtomicBool,
}

impl ProjectGraphClient {
    /// Create a new project graph client.
    pub async fn new(
        user_id: &str,
        project_id: &str,
        project: &Project,
        offline_queue: Arc<OfflineQueue>,
    ) -> Result<Self> {
        let client = Self {
            namespace_mgr: NamespaceManager::default(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            project: project.clone(),
            offline_queue,
            grafeo_available: std::sync::atomic::AtomicBool::new(true),
        };

        // Check Grafeo availability on creation
        client.check_grafeo_health().await;

        Ok(client)
    }

    /// Get the Qdrant collection name for a subgraph.
    pub fn qdrant_collection(&self, subgraph: &str) -> String {
        self.namespace_mgr.qdrant_collection(&self.user_id, &self.project_id, Some(subgraph))
    }

    /// Get the Grafeo namespace for this project.
    pub fn grafeo_namespace(&self) -> String {
        self.namespace_mgr.grafeo_namespace(&self.user_id, &self.project_id)
    }

    /// Get the Grafeo label for a subgraph.
    pub fn grafeo_label(&self, subgraph: &str) -> String {
        self.namespace_mgr.grafeo_subgraph_label(subgraph)
    }

    /// Check if Grafeo is available.
    async fn check_grafeo_health(&self) -> bool {
        // TODO: Implement actual health check using GrafeoClient
        // For now, assume available
        let available = true;
        self.grafeo_available.store(available, std::sync::atomic::Ordering::SeqCst);
        available
    }

    /// Check if Grafeo is currently marked as available.
    fn is_grafeo_available(&self) -> bool {
        self.grafeo_available.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Store a document in the documents subgraph.
    pub async fn store_document(&self, key: &str, content: &str, subgraph: &str) -> Result<()> {
        if !self.project.has_subgraph(subgraph) {
            anyhow::bail!("Unknown subgraph: {}", subgraph);
        }

        if self.is_grafeo_available() {
            // TODO: Store in Grafeo
            tracing::debug!(
                key = %key,
                subgraph = %subgraph,
                "Stored document in Grafeo"
            );
        } else {
            // Queue for later
            let op = OfflineOperation::store_document(key, content, subgraph);
            self.offline_queue.enqueue(op)?;
            tracing::debug!(
                key = %key,
                subgraph = %subgraph,
                "Queued document for offline sync"
            );
        }

        // TODO: Also store in Qdrant for vector search
        // let collection = self.qdrant_collection(subgraph);

        Ok(())
    }

    /// Search across project subgraphs.
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<MemoryEntry>> {
        // TODO: Implement hybrid search across Grafeo and Qdrant
        // For now, return empty results
        tracing::debug!(
            query = %query,
            limit = %limit,
            "Searching project"
        );
        
        Ok(Vec::new())
    }

    /// Get a specific document by key.
    pub async fn get_document(&self, key: &str) -> Result<Option<MemoryEntry>> {
        // TODO: Implement lookup from Grafeo
        tracing::debug!(key = %key, "Getting document");
        Ok(None)
    }

    /// Delete a document.
    pub async fn delete_document(&self, key: &str) -> Result<bool> {
        if self.is_grafeo_available() {
            // TODO: Delete from Grafeo
            tracing::debug!(key = %key, "Deleted document from Grafeo");
        } else {
            let op = OfflineOperation::delete_entity(key, "documents");
            self.offline_queue.enqueue(op)?;
        }

        Ok(true)
    }

    /// List documents in the project.
    pub async fn list_documents(&self, _limit: usize, _offset: usize) -> Result<Vec<MemoryEntry>> {
        // TODO: Implement listing from Grafeo
        Ok(Vec::new())
    }

    /// Clear all project data.
    pub async fn clear_project(&self) -> Result<usize> {
        // TODO: Clear all subgraphs
        tracing::warn!("clear_project not fully implemented");
        Ok(0)
    }

    /// Count documents in the project.
    pub async fn count_documents(&self) -> Result<usize> {
        // TODO: Count from Grafeo
        Ok(0)
    }

    /// Purge a specific subgraph.
    pub async fn purge_subgraph(&self, subgraph: &str) -> Result<usize> {
        if !self.project.has_subgraph(subgraph) {
            anyhow::bail!("Unknown subgraph: {}", subgraph);
        }
        
        // TODO: Purge from Grafeo and Qdrant
        tracing::warn!(subgraph = %subgraph, "purge_subgraph not fully implemented");
        Ok(0)
    }

    /// Export all project data.
    pub async fn export_all(&self) -> Result<Vec<MemoryEntry>> {
        // TODO: Export from all subgraphs
        Ok(Vec::new())
    }

    /// Store with metadata.
    pub async fn store_with_metadata(
        &self,
        key: &str,
        content: &str,
        _category: MemoryCategory,
        _session_id: Option<&str>,
        subgraph: &str,
        _importance: Option<f64>,
    ) -> Result<()> {
        // For now, delegate to simple store
        // TODO: Include metadata in storage
        self.store_document(key, content, subgraph).await
    }

    /// Create an entity in a subgraph.
    pub async fn create_entity(
        &self,
        entity_id: &str,
        entity_type: &str,
        name: &str,
        properties: serde_json::Value,
        subgraph: &str,
    ) -> Result<String> {
        if !self.project.has_subgraph(subgraph) {
            anyhow::bail!("Unknown subgraph: {}", subgraph);
        }

        if self.is_grafeo_available() {
            // TODO: Create in Grafeo with proper Cypher
            let label = self.grafeo_label(subgraph);
            tracing::debug!(
                entity_id = %entity_id,
                entity_type = %entity_type,
                label = %label,
                "Created entity in Grafeo"
            );
        } else {
            let op = OfflineOperation::create_entity(
                entity_id,
                entity_type,
                name,
                properties,
                subgraph,
            );
            self.offline_queue.enqueue(op)?;
        }

        Ok(entity_id.to_string())
    }

    /// Create a relation between entities.
    pub async fn create_relation(
        &self,
        relation_id: &str,
        source_id: &str,
        target_id: &str,
        relation_type: &str,
        properties: serde_json::Value,
        subgraph: &str,
    ) -> Result<String> {
        if self.is_grafeo_available() {
            // TODO: Create in Grafeo
            tracing::debug!(
                relation_id = %relation_id,
                source = %source_id,
                target = %target_id,
                rel_type = %relation_type,
                "Created relation in Grafeo"
            );
        } else {
            let op = OfflineOperation::create_relation(
                relation_id,
                source_id,
                target_id,
                relation_type,
                properties,
                subgraph,
            );
            self.offline_queue.enqueue(op)?;
        }

        Ok(relation_id.to_string())
    }

    /// Query a specific subgraph with Cypher.
    pub async fn query_subgraph(
        &self,
        subgraph: &str,
        _cypher: &str,
    ) -> Result<Vec<serde_json::Value>> {
        if !self.project.has_subgraph(subgraph) {
            anyhow::bail!("Unknown subgraph: {}", subgraph);
        }

        if !self.is_grafeo_available() {
            anyhow::bail!("Grafeo not available for queries");
        }

        // TODO: Execute Cypher with subgraph label filter
        let label = self.grafeo_label(subgraph);
        tracing::debug!(
            subgraph = %subgraph,
            label = %label,
            "Querying subgraph"
        );

        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_project() -> Project {
        Project::new("test_user", "Test Project", "open")
    }

    #[tokio::test]
    async fn test_client_creation() {
        let tmp = TempDir::new().unwrap();
        let queue = Arc::new(OfflineQueue::new(tmp.path().join("offline.jsonl")));
        let project = test_project();
        
        let client = ProjectGraphClient::new("user1", "proj1", &project, queue)
            .await
            .unwrap();
        
        assert_eq!(client.user_id, "user1");
        assert_eq!(client.project_id, "proj1");
    }

    #[tokio::test]
    async fn test_namespace_generation() {
        let tmp = TempDir::new().unwrap();
        let queue = Arc::new(OfflineQueue::new(tmp.path().join("offline.jsonl")));
        let project = test_project();
        
        let client = ProjectGraphClient::new("user1", "proj1", &project, queue)
            .await
            .unwrap();
        
        let coll = client.qdrant_collection("knowledge");
        assert!(coll.starts_with("zc_"));
        assert!(coll.contains("knowledge"));
        
        let ns = client.grafeo_namespace();
        assert!(ns.starts_with("zc_"));
        
        let label = client.grafeo_label("knowledge");
        assert_eq!(label, "sg_knowledge");
    }

    #[tokio::test]
    async fn test_unknown_subgraph_rejected() {
        let tmp = TempDir::new().unwrap();
        let queue = Arc::new(OfflineQueue::new(tmp.path().join("offline.jsonl")));
        let project = test_project();
        
        let client = ProjectGraphClient::new("user1", "proj1", &project, queue)
            .await
            .unwrap();
        
        let result = client.store_document("key", "content", "nonexistent").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Unknown subgraph"));
    }
}
