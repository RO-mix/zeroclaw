//! Project management for multi-tenant cognitive workspaces.

use super::namespace::NamespaceManager;
use super::subgraph::Subgraph;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// A project is a self-contained workspace with isolated data storage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    /// Unique project identifier.
    pub id: String,
    
    /// Owner user identifier.
    pub user_id: String,
    
    /// Human-readable project name.
    pub name: String,
    
    /// Domain schema identifier (e.g., "court_v1", "research_v1").
    pub schema_id: String,
    
    /// Subgraphs in this project.
    pub subgraphs: Vec<Subgraph>,
    
    /// Project creation timestamp.
    pub created_at: DateTime<Utc>,
    
    /// Last modified timestamp.
    pub updated_at: DateTime<Utc>,
    
    /// Local storage path for project data.
    #[serde(skip)]
    pub storage_path: PathBuf,
}

impl Project {
    /// Create a new project with default subgraphs.
    pub fn new(user_id: impl Into<String>, name: impl Into<String>, schema_id: impl Into<String>) -> Self {
        let name = name.into();
        let id = Self::generate_id(&name);
        let now = Utc::now();
        
        Self {
            id,
            user_id: user_id.into(),
            name,
            schema_id: schema_id.into(),
            subgraphs: Subgraph::default_set(),
            created_at: now,
            updated_at: now,
            storage_path: PathBuf::new(),
        }
    }

    /// Generate a project ID from the name.
    fn generate_id(name: &str) -> String {
        let sanitized: String = name
            .chars()
            .filter_map(|c| {
                if c.is_ascii_alphanumeric() {
                    Some(c.to_ascii_lowercase())
                } else if c == ' ' || c == '-' || c == '_' {
                    Some('_')
                } else {
                    None
                }
            })
            .collect();
        
        let timestamp = Utc::now().timestamp_millis() % 100_000;
        format!("{}_{}", sanitized.trim_matches('_'), timestamp)
    }

    /// Save project configuration to disk.
    pub fn save(&self, storage_root: &Path) -> Result<()> {
        let project_dir = storage_root.join(&self.user_id).join(&self.id);
        std::fs::create_dir_all(&project_dir)
            .context("Failed to create project directory")?;
        
        let config_path = project_dir.join("project.json");
        let json = serde_json::to_string_pretty(self)
            .context("Failed to serialize project")?;
        
        std::fs::write(&config_path, json)
            .context("Failed to write project config")?;
        
        Ok(())
    }

    /// Load project configuration from disk.
    pub fn load(storage_root: &Path, user_id: &str, project_id: &str) -> Result<Self> {
        let project_dir = storage_root.join(user_id).join(project_id);
        let config_path = project_dir.join("project.json");
        
        let json = std::fs::read_to_string(&config_path)
            .context("Failed to read project config")?;
        
        let mut project: Self = serde_json::from_str(&json)
            .context("Failed to parse project config")?;
        
        project.storage_path = project_dir;
        Ok(project)
    }

    /// Get a subgraph by ID.
    pub fn get_subgraph(&self, id: &str) -> Option<&Subgraph> {
        self.subgraphs.iter().find(|s| s.id == id)
    }

    /// Check if a subgraph exists.
    pub fn has_subgraph(&self, id: &str) -> bool {
        self.subgraphs.iter().any(|s| s.id == id)
    }
}

/// Summary information about a project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: String,
    pub name: String,
    pub schema_id: String,
    pub created_at: DateTime<Utc>,
    pub subgraph_count: usize,
}

impl From<&Project> for ProjectInfo {
    fn from(p: &Project) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            schema_id: p.schema_id.clone(),
            created_at: p.created_at,
            subgraph_count: p.subgraphs.len(),
        }
    }
}

/// Manages project lifecycle and storage.
pub struct ProjectManager {
    namespace_mgr: NamespaceManager,
    storage_root: PathBuf,
    default_schema: String,
    projects_cache: RwLock<HashMap<String, Project>>,
}

impl ProjectManager {
    /// Create a new project manager.
    pub fn new(storage_root: &Path, default_schema: String) -> Result<Self> {
        std::fs::create_dir_all(storage_root)
            .context("Failed to create projects storage directory")?;
        
        Ok(Self {
            namespace_mgr: NamespaceManager::default(),
            storage_root: storage_root.to_path_buf(),
            default_schema,
            projects_cache: RwLock::new(HashMap::new()),
        })
    }

    /// Create a new project manager for testing (in-memory only).
    #[cfg(test)]
    pub fn new_in_memory() -> Self {
        Self {
            namespace_mgr: NamespaceManager::default(),
            storage_root: PathBuf::from("/tmp/test_projects"),
            default_schema: "open".into(),
            projects_cache: RwLock::new(HashMap::new()),
        }
    }

    /// Get the namespace manager.
    pub fn namespace_manager(&self) -> &NamespaceManager {
        &self.namespace_mgr
    }

    /// Activate (load or create) a project for the session.
    pub async fn activate(&self, user_id: &str, project_id: &str) -> Result<Project> {
        // Check cache first
        {
            let cache = self.projects_cache.read().unwrap();
            if let Some(project) = cache.get(project_id) {
                if project.user_id == user_id {
                    return Ok(project.clone());
                }
            }
        }

        // Try to load from disk
        match Project::load(&self.storage_root, user_id, project_id) {
            Ok(project) => {
                let mut cache = self.projects_cache.write().unwrap();
                cache.insert(project_id.to_string(), project.clone());
                Ok(project)
            }
            Err(_) => {
                // Project doesn't exist, create it
                self.create(user_id, project_id, &self.default_schema).await
            }
        }
    }

    /// Create a new project.
    pub async fn create(&self, user_id: &str, name: &str, schema_id: &str) -> Result<Project> {
        let mut project = Project::new(user_id, name, schema_id);
        
        // Set storage path
        let project_dir = self.storage_root.join(user_id).join(&project.id);
        project.storage_path = project_dir.clone();
        
        // Save to disk
        project.save(&self.storage_root)?;
        
        // Update cache
        {
            let mut cache = self.projects_cache.write().unwrap();
            cache.insert(project.id.clone(), project.clone());
        }
        
        tracing::info!(
            project_id = %project.id,
            user_id = %user_id,
            schema = %schema_id,
            "Created new project"
        );
        
        Ok(project)
    }

    /// List all projects for a user.
    pub fn list_by_user(&self, user_id: &str) -> Vec<ProjectInfo> {
        let user_dir = self.storage_root.join(user_id);
        
        if !user_dir.exists() {
            return Vec::new();
        }
        
        let mut projects = Vec::new();
        
        if let Ok(entries) = std::fs::read_dir(&user_dir) {
            for entry in entries.flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    let project_id = entry.file_name().to_string_lossy().to_string();
                    if let Ok(project) = Project::load(&self.storage_root, user_id, &project_id) {
                        projects.push(ProjectInfo::from(&project));
                    }
                }
            }
        }
        
        projects.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        projects
    }

    /// Delete a project and all associated data.
    pub async fn delete(&self, user_id: &str, project_id: &str) -> Result<()> {
        let project_dir = self.storage_root.join(user_id).join(project_id);
        
        if project_dir.exists() {
            std::fs::remove_dir_all(&project_dir)
                .context("Failed to delete project directory")?;
        }
        
        // Remove from cache
        {
            let mut cache = self.projects_cache.write().unwrap();
            cache.remove(project_id);
        }
        
        tracing::info!(
            project_id = %project_id,
            user_id = %user_id,
            "Deleted project"
        );
        
        Ok(())
    }

    /// Get a project by ID (from cache or disk).
    pub fn get(&self, user_id: &str, project_id: &str) -> Result<Project> {
        // Check cache
        {
            let cache = self.projects_cache.read().unwrap();
            if let Some(project) = cache.get(project_id) {
                if project.user_id == user_id {
                    return Ok(project.clone());
                }
            }
        }

        // Load from disk
        Project::load(&self.storage_root, user_id, project_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_project_creation() {
        let project = Project::new("user1", "Test Project", "court_v1");
        
        assert!(!project.id.is_empty());
        assert_eq!(project.user_id, "user1");
        assert_eq!(project.name, "Test Project");
        assert_eq!(project.schema_id, "court_v1");
        assert_eq!(project.subgraphs.len(), 4);
    }

    #[test]
    fn test_project_id_generation() {
        let p1 = Project::new("user", "My Project", "open");
        
        // ID should have the expected format
        assert!(p1.id.starts_with("my_project_"));
        
        // Wait a bit to ensure different timestamp
        std::thread::sleep(std::time::Duration::from_millis(2));
        let p2 = Project::new("user", "My Project", "open");
        
        // IDs should be different due to timestamp
        assert_ne!(p1.id, p2.id);
    }

    #[test]
    fn test_project_persistence() {
        let tmp = TempDir::new().unwrap();
        let project = Project::new("user1", "Test Project", "court_v1");
        
        project.save(tmp.path()).unwrap();
        
        let loaded = Project::load(tmp.path(), "user1", &project.id).unwrap();
        
        assert_eq!(loaded.id, project.id);
        assert_eq!(loaded.name, project.name);
        assert_eq!(loaded.schema_id, project.schema_id);
    }

    #[test]
    fn test_project_subgraph_access() {
        let project = Project::new("user", "Test", "open");
        
        assert!(project.has_subgraph("knowledge"));
        assert!(project.has_subgraph("cognitive"));
        assert!(!project.has_subgraph("nonexistent"));
        
        let knowledge = project.get_subgraph("knowledge").unwrap();
        assert!(knowledge.has_vectors);
    }

    #[tokio::test]
    async fn test_project_manager_create() {
        let tmp = TempDir::new().unwrap();
        let mgr = ProjectManager::new(tmp.path(), "open".into()).unwrap();
        
        let project = mgr.create("user1", "Test Project", "court_v1").await.unwrap();
        
        assert_eq!(project.user_id, "user1");
        assert_eq!(project.schema_id, "court_v1");
    }

    #[tokio::test]
    async fn test_project_manager_list_by_user() {
        let tmp = TempDir::new().unwrap();
        let mgr = ProjectManager::new(tmp.path(), "open".into()).unwrap();
        
        mgr.create("user1", "Project A", "open").await.unwrap();
        mgr.create("user1", "Project B", "open").await.unwrap();
        mgr.create("user2", "Project C", "open").await.unwrap();
        
        let user1_projects = mgr.list_by_user("user1");
        assert_eq!(user1_projects.len(), 2);
        
        let user2_projects = mgr.list_by_user("user2");
        assert_eq!(user2_projects.len(), 1);
    }

    #[tokio::test]
    async fn test_project_manager_delete() {
        let tmp = TempDir::new().unwrap();
        let mgr = ProjectManager::new(tmp.path(), "open".into()).unwrap();
        
        let project = mgr.create("user1", "To Delete", "open").await.unwrap();
        let project_id = project.id.clone();
        
        assert!(mgr.get("user1", &project_id).is_ok());
        
        mgr.delete("user1", &project_id).await.unwrap();
        
        assert!(mgr.get("user1", &project_id).is_err());
    }

    #[tokio::test]
    async fn test_project_manager_activate() {
        let tmp = TempDir::new().unwrap();
        let mgr = ProjectManager::new(tmp.path(), "open".into()).unwrap();
        
        // First activation creates the project
        let project1 = mgr.activate("user1", "new-project").await.unwrap();
        
        // Second activation returns the same project
        let project2 = mgr.activate("user1", &project1.id).await.unwrap();
        
        assert_eq!(project1.id, project2.id);
    }
}
