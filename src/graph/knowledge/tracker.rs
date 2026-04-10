//! Ingest tracker for incremental indexing.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Tracks indexed documents for incremental updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedDocument {
    pub id: String,
    pub path: String,
    pub content_hash: String,
    pub chunk_ids: Vec<String>,
    pub entity_ids: Vec<String>,
    pub indexed_at: chrono::DateTime<chrono::Utc>,
}

/// Ingest tracker for change detection.
pub struct IngestTracker {
    /// In-memory cache of indexed documents.
    documents: HashMap<String, IndexedDocument>,
}

impl IngestTracker {
    pub fn new() -> Self {
        Self {
            documents: HashMap::new(),
        }
    }

    /// Compute content hash for change detection.
    pub fn compute_hash(content: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(content.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Check if document needs re-indexing.
    pub fn needs_reindex(&self, path: &str, content: &str) -> bool {
        let new_hash = Self::compute_hash(content);

        match self.documents.get(path) {
            Some(doc) => doc.content_hash != new_hash,
            None => true,
        }
    }

    /// Get document info if indexed.
    pub fn get_document(&self, path: &str) -> Option<&IndexedDocument> {
        self.documents.get(path)
    }

    /// Record a newly indexed document.
    pub fn record_indexed(
        &mut self,
        path: &str,
        content_hash: &str,
        chunk_ids: Vec<String>,
        entity_ids: Vec<String>,
    ) {
        let doc = IndexedDocument {
            id: uuid::Uuid::new_v4().to_string(),
            path: path.to_string(),
            content_hash: content_hash.to_string(),
            chunk_ids,
            entity_ids,
            indexed_at: chrono::Utc::now(),
        };
        self.documents.insert(path.to_string(), doc);
    }

    /// Get IDs to delete when re-indexing a document.
    pub fn get_ids_to_delete(&self, path: &str) -> (Vec<String>, Vec<String>) {
        match self.documents.get(path) {
            Some(doc) => (doc.chunk_ids.clone(), doc.entity_ids.clone()),
            None => (vec![], vec![]),
        }
    }

    /// Remove document from tracker.
    pub fn remove_document(&mut self, path: &str) {
        self.documents.remove(path);
    }

    /// Get all tracked document paths.
    pub fn all_paths(&self) -> Vec<&str> {
        self.documents.keys().map(|s| s.as_str()).collect()
    }

    /// Get count of tracked documents.
    pub fn document_count(&self) -> usize {
        self.documents.len()
    }
}

impl Default for IngestTracker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_hash_deterministic() {
        let hash1 = IngestTracker::compute_hash("hello world");
        let hash2 = IngestTracker::compute_hash("hello world");
        assert_eq!(hash1, hash2);
    }

    #[test]
    fn compute_hash_different_for_different_content() {
        let hash1 = IngestTracker::compute_hash("hello");
        let hash2 = IngestTracker::compute_hash("world");
        assert_ne!(hash1, hash2);
    }

    #[test]
    fn needs_reindex_for_new_document() {
        let tracker = IngestTracker::new();
        assert!(tracker.needs_reindex("/path/to/doc.md", "content"));
    }

    #[test]
    fn needs_reindex_for_changed_document() {
        let mut tracker = IngestTracker::new();
        let hash = IngestTracker::compute_hash("old content");
        tracker.record_indexed("/path/to/doc.md", &hash, vec![], vec![]);

        assert!(tracker.needs_reindex("/path/to/doc.md", "new content"));
    }

    #[test]
    fn no_reindex_for_unchanged_document() {
        let mut tracker = IngestTracker::new();
        let content = "same content";
        let hash = IngestTracker::compute_hash(content);
        tracker.record_indexed("/path/to/doc.md", &hash, vec![], vec![]);

        assert!(!tracker.needs_reindex("/path/to/doc.md", content));
    }

    #[test]
    fn get_ids_to_delete() {
        let mut tracker = IngestTracker::new();
        tracker.record_indexed(
            "/path/to/doc.md",
            "hash",
            vec!["chunk1".to_string(), "chunk2".to_string()],
            vec!["entity1".to_string()],
        );

        let (chunks, entities) = tracker.get_ids_to_delete("/path/to/doc.md");
        assert_eq!(chunks.len(), 2);
        assert_eq!(entities.len(), 1);
    }

    #[test]
    fn document_count() {
        let mut tracker = IngestTracker::new();
        assert_eq!(tracker.document_count(), 0);

        tracker.record_indexed("/doc1.md", "hash1", vec![], vec![]);
        assert_eq!(tracker.document_count(), 1);

        tracker.record_indexed("/doc2.md", "hash2", vec![], vec![]);
        assert_eq!(tracker.document_count(), 2);
    }
}
