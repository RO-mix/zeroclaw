//! Namespace management for multi-tenant data isolation.
//!
//! Generates unique, URL-safe names for Qdrant collections and Grafeo namespaces
//! based on user and project identifiers.
//!
//! # Naming Conventions
//!
//! | Component | Format | Example |
//! |-----------|--------|---------|
//! | Qdrant Collection | `{prefix}_{user_hash}_{project}_{subgraph}` | `zc_a1b2c3d4_myproj_knowledge` |
//! | Grafeo Namespace | `{prefix}_{user_hash}_{project}` | `zc_a1b2c3d4_myproj` |
//! | Subgraph Label | `sg_{subgraph}` | `sg_knowledge` |

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Manages namespace generation for multi-tenant data isolation.
///
/// Ensures unique, collision-free names for:
/// - Qdrant vector collections (per user/project/subgraph)
/// - Grafeo graph namespaces (per user/project)
/// - Grafeo node labels (per subgraph)
#[derive(Debug, Clone)]
pub struct NamespaceManager {
    prefix: String,
}

impl Default for NamespaceManager {
    fn default() -> Self {
        Self::new("zc")
    }
}

impl NamespaceManager {
    /// Create a new namespace manager with the given prefix.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Short prefix for all generated names (e.g., "zc")
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Generate a Qdrant collection name for the given user, project, and subgraph.
    ///
    /// # Arguments
    ///
    /// * `user_id` - User identifier (will be hashed)
    /// * `project_id` - Project identifier (sanitized)
    /// * `subgraph` - Optional subgraph name (e.g., "knowledge", "cognitive")
    ///
    /// # Returns
    ///
    /// URL-safe collection name, max 240 characters.
    pub fn qdrant_collection(
        &self,
        user_id: &str,
        project_id: &str,
        subgraph: Option<&str>,
    ) -> String {
        let user_hash = self.hash_user_id(user_id);
        let project_safe = Self::sanitize(project_id, 64);
        
        let name = match subgraph {
            Some(sg) => {
                let sg_safe = Self::sanitize(sg, 32);
                format!("{}_{}_{}_{}",self.prefix, user_hash, project_safe, sg_safe)
            }
            None => {
                format!("{}_{}_{}",self.prefix, user_hash, project_safe)
            }
        };
        
        Self::truncate(&name, 240)
    }

    /// Generate a Grafeo namespace for the given user and project.
    ///
    /// # Returns
    ///
    /// URL-safe namespace name.
    pub fn grafeo_namespace(&self, user_id: &str, project_id: &str) -> String {
        let user_hash = self.hash_user_id(user_id);
        let project_safe = Self::sanitize(project_id, 64);
        
        format!("{}_{}_{}",self.prefix, user_hash, project_safe)
    }

    /// Generate a Grafeo node label for a subgraph.
    ///
    /// # Returns
    ///
    /// Label in format `sg_{subgraph}`.
    pub fn grafeo_subgraph_label(&self, subgraph: &str) -> String {
        let sg_safe = Self::sanitize(subgraph, 32);
        format!("sg_{}", sg_safe)
    }

    /// Hash a user ID to a short, deterministic string.
    ///
    /// Uses first 8 hex characters of hash for brevity while maintaining
    /// reasonable collision resistance for typical user counts.
    pub fn hash_user_id(&self, user_id: &str) -> String {
        let mut hasher = DefaultHasher::new();
        user_id.hash(&mut hasher);
        format!("{:08x}", hasher.finish() & 0xFFFF_FFFF)
    }

    /// Sanitize a string for use in collection/namespace names.
    ///
    /// - Replaces non-alphanumeric characters with underscores
    /// - Converts to lowercase
    /// - Removes leading/trailing underscores
    /// - Truncates to max_len
    fn sanitize(input: &str, max_len: usize) -> String {
        let sanitized: String = input
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        
        let trimmed = sanitized.trim_matches('_');
        Self::truncate(trimmed, max_len)
    }

    /// Truncate a string to max_len characters.
    fn truncate(s: &str, max_len: usize) -> String {
        if s.len() <= max_len {
            s.to_string()
        } else {
            s[..max_len].to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qdrant_collection_name_format() {
        let mgr = NamespaceManager::new("zc");
        let name = mgr.qdrant_collection("user123", "project-abc", Some("knowledge"));
        
        assert!(name.starts_with("zc_"));
        assert!(name.contains("knowledge"));
        assert!(name.len() <= 240);
    }

    #[test]
    fn test_qdrant_collection_without_subgraph() {
        let mgr = NamespaceManager::new("zc");
        let name = mgr.qdrant_collection("user123", "project-abc", None);
        
        assert!(name.starts_with("zc_"));
        assert!(!name.contains("knowledge"));
    }

    #[test]
    fn test_grafeo_namespace_sanitization() {
        let mgr = NamespaceManager::new("zc");
        let ns = mgr.grafeo_namespace("user@email.com", "Project With Spaces!");
        
        assert!(!ns.contains('@'));
        assert!(!ns.contains(' '));
        assert!(!ns.contains('!'));
        assert!(ns.starts_with("zc_"));
    }

    #[test]
    fn test_user_id_hashing_deterministic() {
        let mgr = NamespaceManager::new("zc");
        let h1 = mgr.hash_user_id("user123");
        let h2 = mgr.hash_user_id("user123");
        
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 8);
    }

    #[test]
    fn test_different_users_different_hashes() {
        let mgr = NamespaceManager::new("zc");
        let h1 = mgr.hash_user_id("alice");
        let h2 = mgr.hash_user_id("bob");
        
        assert_ne!(h1, h2);
    }

    #[test]
    fn test_subgraph_label_format() {
        let mgr = NamespaceManager::new("zc");
        let label = mgr.grafeo_subgraph_label("knowledge");
        
        assert_eq!(label, "sg_knowledge");
    }

    #[test]
    fn test_subgraph_label_sanitization() {
        let mgr = NamespaceManager::new("zc");
        let label = mgr.grafeo_subgraph_label("My-Subgraph!");
        
        // sanitize removes trailing underscores
        assert_eq!(label, "sg_my_subgraph");
    }

    #[test]
    fn test_sanitize_special_characters() {
        let result = NamespaceManager::sanitize("Hello@World#123", 50);
        assert_eq!(result, "hello_world_123");
    }

    #[test]
    fn test_sanitize_unicode() {
        let result = NamespaceManager::sanitize("проект_тест", 50);
        // Non-ASCII becomes underscores
        assert!(!result.contains('п'));
    }

    #[test]
    fn test_truncate_long_names() {
        let mgr = NamespaceManager::new("zc");
        let long_project = "a".repeat(300);
        let name = mgr.qdrant_collection("user", &long_project, Some("knowledge"));
        
        assert!(name.len() <= 240);
    }

    #[test]
    fn test_default_prefix() {
        let mgr = NamespaceManager::default();
        let name = mgr.qdrant_collection("user", "proj", None);
        
        assert!(name.starts_with("zc_"));
    }
}
