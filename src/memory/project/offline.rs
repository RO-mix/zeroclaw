//! Offline graph storage when Grafeo is unavailable.
//!
//! Operations are queued to a JSONL file and replayed when Grafeo becomes available.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Mutex;

/// An operation queued for later sync to Grafeo.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum OfflineOperation {
    /// Create an entity in a subgraph.
    CreateEntity {
        entity_id: String,
        entity_type: String,
        name: String,
        properties: serde_json::Value,
        subgraph: String,
        timestamp: DateTime<Utc>,
    },
    
    /// Create a relation between entities.
    CreateRelation {
        relation_id: String,
        source_id: String,
        target_id: String,
        relation_type: String,
        properties: serde_json::Value,
        subgraph: String,
        timestamp: DateTime<Utc>,
    },
    
    /// Delete an entity.
    DeleteEntity {
        entity_id: String,
        subgraph: String,
        timestamp: DateTime<Utc>,
    },
    
    /// Store a document chunk.
    StoreDocument {
        key: String,
        content: String,
        subgraph: String,
        timestamp: DateTime<Utc>,
    },
}

impl OfflineOperation {
    /// Create a new entity operation.
    pub fn create_entity(
        entity_id: impl Into<String>,
        entity_type: impl Into<String>,
        name: impl Into<String>,
        properties: serde_json::Value,
        subgraph: impl Into<String>,
    ) -> Self {
        Self::CreateEntity {
            entity_id: entity_id.into(),
            entity_type: entity_type.into(),
            name: name.into(),
            properties,
            subgraph: subgraph.into(),
            timestamp: Utc::now(),
        }
    }

    /// Create a new relation operation.
    pub fn create_relation(
        relation_id: impl Into<String>,
        source_id: impl Into<String>,
        target_id: impl Into<String>,
        relation_type: impl Into<String>,
        properties: serde_json::Value,
        subgraph: impl Into<String>,
    ) -> Self {
        Self::CreateRelation {
            relation_id: relation_id.into(),
            source_id: source_id.into(),
            target_id: target_id.into(),
            relation_type: relation_type.into(),
            properties,
            subgraph: subgraph.into(),
            timestamp: Utc::now(),
        }
    }

    /// Create a delete entity operation.
    pub fn delete_entity(entity_id: impl Into<String>, subgraph: impl Into<String>) -> Self {
        Self::DeleteEntity {
            entity_id: entity_id.into(),
            subgraph: subgraph.into(),
            timestamp: Utc::now(),
        }
    }

    /// Create a store document operation.
    pub fn store_document(
        key: impl Into<String>,
        content: impl Into<String>,
        subgraph: impl Into<String>,
    ) -> Self {
        Self::StoreDocument {
            key: key.into(),
            content: content.into(),
            subgraph: subgraph.into(),
            timestamp: Utc::now(),
        }
    }

    /// Get the timestamp of this operation.
    pub fn timestamp(&self) -> DateTime<Utc> {
        match self {
            Self::CreateEntity { timestamp, .. } => *timestamp,
            Self::CreateRelation { timestamp, .. } => *timestamp,
            Self::DeleteEntity { timestamp, .. } => *timestamp,
            Self::StoreDocument { timestamp, .. } => *timestamp,
        }
    }
}

/// Result of syncing offline operations to Grafeo.
#[derive(Debug, Default)]
pub struct SyncReport {
    /// Number of operations successfully synced.
    pub synced_count: usize,
    /// Number of operations that failed.
    pub failed_count: usize,
    /// Error messages for failed operations.
    pub errors: Vec<String>,
}

/// Queue for offline graph operations.
///
/// Appends operations to a JSONL file for later replay.
pub struct OfflineQueue {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

impl OfflineQueue {
    /// Create a new offline queue.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: Mutex::new(None),
        }
    }

    /// Ensure the file is open for appending.
    fn ensure_open(&self) -> Result<()> {
        let mut file_guard = self.file.lock().unwrap();
        if file_guard.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            *file_guard = Some(file);
        }
        Ok(())
    }

    /// Enqueue an operation for later sync.
    pub fn enqueue(&self, op: OfflineOperation) -> Result<()> {
        self.ensure_open()?;
        
        let json = serde_json::to_string(&op)
            .context("Failed to serialize operation")?;
        
        let mut file_guard = self.file.lock().unwrap();
        if let Some(file) = file_guard.as_mut() {
            writeln!(file, "{}", json)
                .context("Failed to write to offline queue")?;
            file.flush()?;
        }
        
        tracing::debug!(op = ?op, "Queued offline operation");
        Ok(())
    }

    /// Check if the queue has pending operations.
    pub fn has_pending(&self) -> bool {
        if !self.path.exists() {
            return false;
        }
        
        match std::fs::metadata(&self.path) {
            Ok(meta) => meta.len() > 0,
            Err(_) => false,
        }
    }

    /// Count pending operations.
    pub fn pending_count(&self) -> usize {
        if !self.path.exists() {
            return 0;
        }
        
        match File::open(&self.path) {
            Ok(file) => BufReader::new(file).lines().count(),
            Err(_) => 0,
        }
    }

    /// Read all pending operations.
    pub fn read_all(&self) -> Result<Vec<OfflineOperation>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        
        let file = File::open(&self.path)
            .context("Failed to open offline queue")?;
        
        let reader = BufReader::new(file);
        let mut operations = Vec::new();
        
        for (line_num, line) in reader.lines().enumerate() {
            let line = line.context("Failed to read line")?;
            if line.trim().is_empty() {
                continue;
            }
            
            match serde_json::from_str::<OfflineOperation>(&line) {
                Ok(op) => operations.push(op),
                Err(e) => {
                    tracing::warn!(
                        line = line_num + 1,
                        error = %e,
                        "Failed to parse offline operation, skipping"
                    );
                }
            }
        }
        
        Ok(operations)
    }

    /// Clear the queue after successful sync.
    pub fn clear(&self) -> Result<()> {
        // Close the file handle first
        {
            let mut file_guard = self.file.lock().unwrap();
            *file_guard = None;
        }
        
        if self.path.exists() {
            std::fs::remove_file(&self.path)
                .context("Failed to remove offline queue file")?;
        }
        
        Ok(())
    }

    /// Get the queue file path.
    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_offline_operation_serialization() {
        let op = OfflineOperation::create_entity(
            "e1",
            "Person",
            "John Doe",
            serde_json::json!({"role": "plaintiff"}),
            "knowledge",
        );
        
        let json = serde_json::to_string(&op).unwrap();
        let parsed: OfflineOperation = serde_json::from_str(&json).unwrap();
        
        match parsed {
            OfflineOperation::CreateEntity { entity_id, name, .. } => {
                assert_eq!(entity_id, "e1");
                assert_eq!(name, "John Doe");
            }
            _ => panic!("Wrong operation type"),
        }
    }

    #[test]
    fn test_offline_queue_enqueue() {
        let tmp = TempDir::new().unwrap();
        let queue_path = tmp.path().join("offline.jsonl");
        let queue = OfflineQueue::new(queue_path);
        
        assert!(!queue.has_pending());
        
        let op = OfflineOperation::store_document("doc1", "content", "documents");
        queue.enqueue(op).unwrap();
        
        assert!(queue.has_pending());
        assert_eq!(queue.pending_count(), 1);
    }

    #[test]
    fn test_offline_queue_read_all() {
        let tmp = TempDir::new().unwrap();
        let queue_path = tmp.path().join("offline.jsonl");
        let queue = OfflineQueue::new(queue_path);
        
        queue.enqueue(OfflineOperation::store_document("doc1", "c1", "documents")).unwrap();
        queue.enqueue(OfflineOperation::store_document("doc2", "c2", "documents")).unwrap();
        queue.enqueue(OfflineOperation::create_entity("e1", "Person", "John", serde_json::json!({}), "knowledge")).unwrap();
        
        let ops = queue.read_all().unwrap();
        assert_eq!(ops.len(), 3);
    }

    #[test]
    fn test_offline_queue_clear() {
        let tmp = TempDir::new().unwrap();
        let queue_path = tmp.path().join("offline.jsonl");
        let queue = OfflineQueue::new(queue_path.clone());
        
        queue.enqueue(OfflineOperation::store_document("doc1", "c1", "documents")).unwrap();
        assert!(queue.has_pending());
        
        queue.clear().unwrap();
        
        assert!(!queue.has_pending());
        assert!(!queue_path.exists());
    }

    #[test]
    fn test_operation_timestamp() {
        let before = Utc::now();
        let op = OfflineOperation::delete_entity("e1", "knowledge");
        let after = Utc::now();
        
        let ts = op.timestamp();
        assert!(ts >= before && ts <= after);
    }
}
