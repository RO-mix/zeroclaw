//! SQLite checkpointing for planner trees.

use std::path::Path;

use rusqlite::{Connection, params};
use tracing::debug;

use crate::graph::error::GraphResult;

use super::tree::PlannerTree;

/// Tree checkpoint manager using SQLite.
pub struct TreeCheckpoint {
    conn: Connection,
}

impl TreeCheckpoint {
    /// Create a new checkpoint manager.
    pub fn new(db_path: &Path) -> GraphResult<Self> {
        // Ensure parent directory exists
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(db_path)?;

        // Create tables
        conn.execute(
            r#"
            CREATE TABLE IF NOT EXISTS tree_checkpoints (
                tree_id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                tree_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            "#,
            [],
        )?;

        conn.execute(
            r#"
            CREATE INDEX IF NOT EXISTS idx_tree_updated
            ON tree_checkpoints(updated_at)
            "#,
            [],
        )?;

        debug!(path = ?db_path, "Checkpoint database initialized");

        Ok(Self { conn })
    }

    /// Save a tree checkpoint.
    pub fn save(&self, tree: &PlannerTree) -> GraphResult<()> {
        let tree_json = tree.to_json()?;
        let json_str = serde_json::to_string(&tree_json)?;
        let now = chrono::Utc::now().to_rfc3339();

        self.conn.execute(
            r#"
            INSERT INTO tree_checkpoints (tree_id, name, tree_json, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?4)
            ON CONFLICT(tree_id) DO UPDATE SET
                tree_json = excluded.tree_json,
                updated_at = excluded.updated_at
            "#,
            params![tree.id, tree.name, json_str, now],
        )?;

        debug!(tree_id = %tree.id, "Tree checkpoint saved");
        Ok(())
    }

    /// Load a tree checkpoint by ID.
    pub fn load(&self, tree_id: &str) -> GraphResult<Option<serde_json::Value>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tree_json FROM tree_checkpoints WHERE tree_id = ?1")?;

        let result: Option<String> = stmt.query_row(params![tree_id], |row| row.get(0)).ok();

        match result {
            Some(json_str) => {
                let tree_json: serde_json::Value = serde_json::from_str(&json_str)?;
                debug!(tree_id, "Tree checkpoint loaded");
                Ok(Some(tree_json))
            }
            None => {
                debug!(tree_id, "No checkpoint found");
                Ok(None)
            }
        }
    }

    /// Delete a tree checkpoint.
    pub fn delete(&self, tree_id: &str) -> GraphResult<()> {
        self.conn.execute(
            "DELETE FROM tree_checkpoints WHERE tree_id = ?1",
            params![tree_id],
        )?;

        debug!(tree_id, "Tree checkpoint deleted");
        Ok(())
    }

    /// List all checkpointed tree IDs.
    pub fn list_trees(&self) -> GraphResult<Vec<TreeInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT tree_id, name, updated_at FROM tree_checkpoints ORDER BY updated_at DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(TreeInfo {
                tree_id: row.get(0)?,
                name: row.get(1)?,
                updated_at: row.get(2)?,
            })
        })?;

        let mut trees = Vec::new();
        for row in rows {
            trees.push(row?);
        }

        Ok(trees)
    }

    /// Delete old checkpoints (older than given duration).
    pub fn cleanup_old(&self, max_age_hours: u32) -> GraphResult<usize> {
        let cutoff = chrono::Utc::now() - chrono::Duration::hours(max_age_hours as i64);
        let cutoff_str = cutoff.to_rfc3339();

        let deleted = self.conn.execute(
            "DELETE FROM tree_checkpoints WHERE updated_at < ?1",
            params![cutoff_str],
        )?;

        debug!(deleted, max_age_hours, "Old checkpoints cleaned up");
        Ok(deleted)
    }
}

/// Basic info about a checkpointed tree.
#[derive(Debug, Clone)]
pub struct TreeInfo {
    pub tree_id: String,
    pub name: String,
    pub updated_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    use super::super::tree::{PlannerTree, TaskNode};

    fn create_test_tree() -> PlannerTree {
        let mut tree = PlannerTree::new("Test Goal", 10, 3);
        let root = tree.set_root(TaskNode::new_goal("Complete task"));
        tree.add_child(root, TaskNode::new_action("Step 1", "tool1"))
            .unwrap();
        tree
    }

    #[test]
    fn save_and_load_checkpoint() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("checkpoints.db");

        let checkpoint = TreeCheckpoint::new(&db_path).unwrap();
        let tree = create_test_tree();

        // Save
        checkpoint.save(&tree).unwrap();

        // Load
        let loaded = checkpoint.load(&tree.id).unwrap();
        assert!(loaded.is_some());

        let json = loaded.unwrap();
        assert_eq!(
            json.get("name").and_then(|v| v.as_str()),
            Some("Complete task")
        );
    }

    #[test]
    fn load_nonexistent_returns_none() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("checkpoints.db");

        let checkpoint = TreeCheckpoint::new(&db_path).unwrap();
        let loaded = checkpoint.load("nonexistent").unwrap();
        assert!(loaded.is_none());
    }

    #[test]
    fn delete_checkpoint() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("checkpoints.db");

        let checkpoint = TreeCheckpoint::new(&db_path).unwrap();
        let tree = create_test_tree();

        checkpoint.save(&tree).unwrap();
        assert!(checkpoint.load(&tree.id).unwrap().is_some());

        checkpoint.delete(&tree.id).unwrap();
        assert!(checkpoint.load(&tree.id).unwrap().is_none());
    }

    #[test]
    fn list_trees() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("checkpoints.db");

        let checkpoint = TreeCheckpoint::new(&db_path).unwrap();

        let tree1 = create_test_tree();
        let tree2 = create_test_tree();

        checkpoint.save(&tree1).unwrap();
        checkpoint.save(&tree2).unwrap();

        let trees = checkpoint.list_trees().unwrap();
        assert_eq!(trees.len(), 2);
    }

    #[test]
    fn update_existing_checkpoint() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("checkpoints.db");

        let checkpoint = TreeCheckpoint::new(&db_path).unwrap();
        let mut tree = create_test_tree();

        // Save initial
        checkpoint.save(&tree).unwrap();

        // Modify and save again
        if let Some(root) = tree.root() {
            tree.set_status(root, super::super::tree::TaskStatus::Running);
        }
        checkpoint.save(&tree).unwrap();

        // Should still have only one entry
        let trees = checkpoint.list_trees().unwrap();
        assert_eq!(trees.len(), 1);
    }
}
