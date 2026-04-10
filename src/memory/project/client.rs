//! Project-scoped graph client for Grafeo and Qdrant operations.

use super::manager::Project;
use super::namespace::NamespaceManager;
use super::offline::{OfflineOperation, OfflineQueue};
use crate::memory::traits::{MemoryCategory, MemoryEntry};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalDocument {
    key: String,
    content: String,
    subgraph: String,
}

fn key_to_filename(key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    format!("{}.json", hex::encode(hasher.finalize()))
}

fn local_docs_root(project: &Project) -> PathBuf {
    project.storage_path.join("local_documents")
}

fn document_path(project: &Project, subgraph: &str, key: &str) -> PathBuf {
    local_docs_root(project)
        .join(subgraph)
        .join(key_to_filename(key))
}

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

    async fn write_local_document(
        &self,
        key: &str,
        content: &str,
        subgraph: &str,
    ) -> Result<()> {
        let path = document_path(&self.project, subgraph, key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let doc = LocalDocument {
            key: key.to_string(),
            content: content.to_string(),
            subgraph: subgraph.to_string(),
        };
        let json = serde_json::to_string_pretty(&doc)?;
        tokio::fs::write(&path, json).await?;
        Ok(())
    }

    async fn entry_from_file(path: &Path, subgraph: &str) -> Result<MemoryEntry> {
        let raw = tokio::fs::read_to_string(path).await?;
        let doc: LocalDocument = serde_json::from_str(&raw)?;
        let meta = tokio::fs::metadata(path).await?;
        let ts = meta
            .modified()
            .map(|t| DateTime::<Utc>::from(t).to_rfc3339())
            .unwrap_or_else(|_| Utc::now().to_rfc3339());

        Ok(MemoryEntry {
            id: doc.key.clone(),
            key: doc.key.clone(),
            content: doc.content.clone(),
            category: MemoryCategory::Core,
            timestamp: ts,
            session_id: None,
            score: None,
            namespace: subgraph.to_string(),
            importance: None,
            superseded_by: None,
        })
    }

    /// Store a document in the documents subgraph.
    pub async fn store_document(&self, key: &str, content: &str, subgraph: &str) -> Result<()> {
        if !self.project.has_subgraph(subgraph) {
            anyhow::bail!("Unknown subgraph: {}", subgraph);
        }

        self.write_local_document(key, content, subgraph).await?;

        if self.is_grafeo_available() {
            // TODO: Store in Grafeo
            tracing::debug!(
                key = %key,
                subgraph = %subgraph,
                "Stored document in Grafeo"
            );
        } else {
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
        tracing::debug!(query = %query, limit = %limit, "Searching project (local documents)");

        let q = query.to_lowercase();
        let root = local_docs_root(&self.project).join("documents");
        if !root.exists() {
            return Ok(Vec::new());
        }

        let mut entries: Vec<MemoryEntry> = Vec::new();
        let mut rd = tokio::fs::read_dir(&root).await?;
        while let Some(entry) = rd.next_entry().await? {
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                let e = Self::entry_from_file(&path, "documents").await?;
                let hay = format!("{} {}", e.key.to_lowercase(), e.content.to_lowercase());
                if hay.contains(&q) {
                    let mut scored = e;
                    scored.score = Some(1.0);
                    entries.push(scored);
                }
            }
        }

        entries.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        entries.truncate(limit);
        Ok(entries)
    }

    /// Get a specific document by key.
    pub async fn get_document(&self, key: &str) -> Result<Option<MemoryEntry>> {
        tracing::debug!(key = %key, "Getting document");

        for sg in &self.project.subgraphs {
            let path = document_path(&self.project, &sg.id, key);
            if tokio::fs::metadata(&path).await.is_ok() {
                return Ok(Some(Self::entry_from_file(&path, &sg.id).await?));
            }
        }

        Ok(None)
    }

    /// Delete a document.
    pub async fn delete_document(&self, key: &str) -> Result<bool> {
        let mut removed = false;
        for sg in &self.project.subgraphs {
            let path = document_path(&self.project, &sg.id, key);
            if tokio::fs::metadata(&path).await.is_ok() {
                tokio::fs::remove_file(&path).await?;
                removed = true;
            }
        }

        if self.is_grafeo_available() {
            tracing::debug!(key = %key, "Deleted document from Grafeo (TODO: remote delete)");
        } else {
            let op = OfflineOperation::delete_entity(key, "documents");
            self.offline_queue.enqueue(op)?;
        }

        Ok(removed)
    }

    /// List documents in the project.
    pub async fn list_documents(&self, limit: usize, offset: usize) -> Result<Vec<MemoryEntry>> {
        let root = local_docs_root(&self.project).join("documents");
        if !root.exists() {
            return Ok(Vec::new());
        }

        let mut paths: Vec<PathBuf> = Vec::new();
        let mut rd = tokio::fs::read_dir(&root).await?;
        while let Some(entry) = rd.next_entry().await? {
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                paths.push(path);
            }
        }

        let mut items: Vec<(String, PathBuf)> = Vec::new();
        for path in paths {
            let meta = tokio::fs::metadata(&path).await?;
            let ts = meta
                .modified()
                .map(|t| DateTime::<Utc>::from(t).to_rfc3339())
                .unwrap_or_default();
            items.push((ts, path));
        }
        items.sort_by(|a, b| b.0.cmp(&a.0));

        let mut out = Vec::new();
        for (_, path) in items.into_iter().skip(offset).take(limit) {
            out.push(Self::entry_from_file(&path, "documents").await?);
        }
        Ok(out)
    }

    /// Clear all project data.
    pub async fn clear_project(&self) -> Result<usize> {
        let root = local_docs_root(&self.project);
        if !root.exists() {
            return Ok(0);
        }

        let mut count = 0usize;
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let mut rd = tokio::fs::read_dir(&dir).await?;
            while let Some(entry) = rd.next_entry().await? {
                let path = entry.path();
                if entry.file_type().await?.is_dir() {
                    stack.push(path);
                } else if path.extension().map(|e| e == "json").unwrap_or(false) {
                    tokio::fs::remove_file(&path).await?;
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// Count documents in the project.
    pub async fn count_documents(&self) -> Result<usize> {
        let root = local_docs_root(&self.project).join("documents");
        if !root.exists() {
            return Ok(0);
        }

        let mut n = 0usize;
        let mut rd = tokio::fs::read_dir(&root).await?;
        while let Some(entry) = rd.next_entry().await? {
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                n += 1;
            }
        }
        Ok(n)
    }

    /// Purge a specific subgraph.
    pub async fn purge_subgraph(&self, subgraph: &str) -> Result<usize> {
        if !self.project.has_subgraph(subgraph) {
            anyhow::bail!("Unknown subgraph: {}", subgraph);
        }

        let dir = local_docs_root(&self.project).join(subgraph);
        if !dir.exists() {
            return Ok(0);
        }

        let mut count = 0usize;
        let mut rd = tokio::fs::read_dir(&dir).await?;
        while let Some(entry) = rd.next_entry().await? {
            let path = entry.path();
            if path.extension().map(|e| e == "json").unwrap_or(false) {
                tokio::fs::remove_file(&path).await?;
                count += 1;
            }
        }
        tracing::warn!(subgraph = %subgraph, removed = count, "purge_subgraph (local); Grafeo/Qdrant TODO");
        Ok(count)
    }

    /// Export all project data.
    pub async fn export_all(&self) -> Result<Vec<MemoryEntry>> {
        let root = local_docs_root(&self.project);
        if !root.exists() {
            return Ok(Vec::new());
        }

        let mut out = Vec::new();
        let mut rd = tokio::fs::read_dir(&root).await?;
        while let Some(sg_entry) = rd.next_entry().await? {
            if !sg_entry.file_type().await?.is_dir() {
                continue;
            }
            let subgraph = sg_entry.file_name().to_string_lossy().to_string();
            let mut inner = tokio::fs::read_dir(sg_entry.path()).await?;
            while let Some(f) = inner.next_entry().await? {
                let path = f.path();
                if path.extension().map(|e| e == "json").unwrap_or(false) {
                    out.push(Self::entry_from_file(&path, &subgraph).await?);
                }
            }
        }
        Ok(out)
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

    #[tokio::test]
    async fn test_local_document_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let mut project = test_project();
        project.storage_path = tmp.path().to_path_buf();
        let queue = Arc::new(OfflineQueue::new(tmp.path().join("offline.jsonl")));

        let client = ProjectGraphClient::new("user1", "proj1", &project, queue)
            .await
            .unwrap();

        client
            .store_document("k1", "hello world", "documents")
            .await
            .unwrap();

        let got = client.get_document("k1").await.unwrap();
        assert!(got.is_some());
        assert_eq!(got.unwrap().content, "hello world");

        let listed = client.list_documents(10, 0).await.unwrap();
        assert_eq!(listed.len(), 1);

        let hits = client.search("world", 5).await.unwrap();
        assert_eq!(hits.len(), 1);

        assert_eq!(client.count_documents().await.unwrap(), 1);

        assert!(client.delete_document("k1").await.unwrap());
        assert!(client.get_document("k1").await.unwrap().is_none());
    }
}
