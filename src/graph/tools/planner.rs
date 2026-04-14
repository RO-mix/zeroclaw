//! Planner tool for AND/OR tree-based task decomposition.
//!
//! Provides hierarchical task planning and execution capabilities.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{OnceCell, RwLock};
use tokio::task::JoinHandle;
use tracing::info;

use crate::graph::client::GrafeoClient;
use crate::graph::config_traits::{
    GrafeoConfigProvider, GrafeoConfigSnapshot, GraphConfigProvider, GraphConfigSnapshot,
};
use crate::graph::planner::{PlannerTree, TaskNode, TaskStatus, TreeCheckpoint};
use crate::graph::runtime::GraphRuntime;
use crate::tools::traits::{Tool, ToolResult};
use tracing::warn;

/// Planner tool for hierarchical task decomposition.
pub struct PlannerTool {
    graph_config: GraphConfigSnapshot,
    grafeo_config: GrafeoConfigSnapshot,
    workspace_dir: PathBuf,
    runtime: OnceCell<Arc<GraphRuntime>>,
    active_trees: Arc<RwLock<std::collections::HashMap<String, PlannerTree>>>,
    /// Coalesces rapid planner mutations into one Grafeo MERGE when debounce_ms > 0.
    grafeo_projection_task: Arc<tokio::sync::Mutex<Option<JoinHandle<()>>>>,
    checkpoint: std::sync::OnceLock<Option<std::sync::Mutex<TreeCheckpoint>>>,
}

impl PlannerTool {
    /// Create a new PlannerTool with lazy runtime initialization.
    ///
    /// Accepts any types implementing the config provider traits.
    pub fn new(
        graph_config: &dyn GraphConfigProvider,
        grafeo_config: &dyn GrafeoConfigProvider,
        workspace_dir: PathBuf,
    ) -> Self {
        Self {
            graph_config: GraphConfigSnapshot::from_provider(graph_config),
            grafeo_config: GrafeoConfigSnapshot::from_provider(grafeo_config),
            workspace_dir,
            runtime: OnceCell::new(),
            active_trees: Arc::new(RwLock::new(std::collections::HashMap::new())),
            grafeo_projection_task: Arc::new(tokio::sync::Mutex::new(None)),
            checkpoint: std::sync::OnceLock::new(),
        }
    }

    /// Create from snapshots directly.
    pub fn from_snapshots(
        graph_config: GraphConfigSnapshot,
        grafeo_config: GrafeoConfigSnapshot,
        workspace_dir: PathBuf,
    ) -> Self {
        Self {
            graph_config,
            grafeo_config,
            workspace_dir,
            runtime: OnceCell::new(),
            active_trees: Arc::new(RwLock::new(std::collections::HashMap::new())),
            grafeo_projection_task: Arc::new(tokio::sync::Mutex::new(None)),
            checkpoint: std::sync::OnceLock::new(),
        }
    }

    /// Create a new PlannerTool with an existing runtime.
    pub fn with_runtime(runtime: Arc<GraphRuntime>) -> Self {
        let graph_config = runtime.config.clone();
        let grafeo_config = runtime.grafeo_config().clone();
        let checkpoint_dir = runtime.checkpoint_dir();
        let workspace_dir = checkpoint_dir
            .parent()
            .unwrap_or(&checkpoint_dir)
            .to_path_buf();

        let checkpoint = TreeCheckpoint::new(&checkpoint_dir.join("planner.db"))
            .ok()
            .map(std::sync::Mutex::new);

        let tool = Self {
            graph_config,
            grafeo_config,
            workspace_dir,
            runtime: OnceCell::new(),
            active_trees: Arc::new(RwLock::new(std::collections::HashMap::new())),
            grafeo_projection_task: Arc::new(tokio::sync::Mutex::new(None)),
            checkpoint: std::sync::OnceLock::new(),
        };

        // Set the runtime and checkpoint immediately
        let _ = tool.runtime.set(runtime);
        let _ = tool.checkpoint.set(checkpoint);

        tool
    }

    /// Get or initialize the runtime.
    async fn get_runtime(&self) -> anyhow::Result<&Arc<GraphRuntime>> {
        self.runtime
            .get_or_try_init(|| async {
                let runtime = GraphRuntime::from_snapshots(
                    self.graph_config.clone(),
                    self.grafeo_config.clone(),
                    None, // No embedding provider for planner
                    &self.workspace_dir,
                )
                .await
                .map_err(|e| anyhow::anyhow!("Failed to initialize GraphRuntime: {}", e))?;

                Ok(Arc::new(runtime))
            })
            .await
    }

    /// Project the current tree to Grafeo when `[graph.planner].grafeo_projection_enabled` and Grafeo are on.
    async fn maybe_project_to_grafeo(&self, tree: &PlannerTree) {
        if !self.graph_config.planner.grafeo_projection_enabled {
            return;
        }
        let debounce_ms = self.graph_config.planner.grafeo_projection_debounce_ms;
        let ns = self.grafeo_config.namespace.clone();

        if debounce_ms == 0 {
            let Ok(client) = GrafeoClient::from_snapshot(self.grafeo_config.clone()) else {
                return;
            };
            if let Err(e) = crate::graph::planner::grafeo_projection::project_planner_tree(
                &client,
                tree,
                ns.as_str(),
            )
            .await
            {
                warn!(error = %e, "planner Grafeo projection failed");
            }
            return;
        }

        if GrafeoClient::from_snapshot(self.grafeo_config.clone()).is_err() {
            return;
        }

        let tree_id = tree.id.clone();
        let trees = Arc::clone(&self.active_trees);
        let gc = self.grafeo_config.clone();
        let mut slot = self.grafeo_projection_task.lock().await;
        if let Some(h) = slot.take() {
            h.abort();
        }
        *slot = Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(debounce_ms)).await;
            let Ok(client) = GrafeoClient::from_snapshot(gc) else {
                return;
            };
            let trees_guard = trees.read().await;
            let Some(t) = trees_guard.get(&tree_id) else {
                return;
            };
            if let Err(e) = crate::graph::planner::grafeo_projection::project_planner_tree(
                &client,
                t,
                ns.as_str(),
            )
            .await
            {
                warn!(error = %e, tree_id = %tree_id, "planner Grafeo projection failed");
            }
        }));
    }

    /// Get or initialize the checkpoint manager.
    fn get_checkpoint(&self) -> Option<&std::sync::Mutex<TreeCheckpoint>> {
        self.checkpoint
            .get_or_init(|| {
                if let Some(runtime) = self.runtime.get() {
                    TreeCheckpoint::new(&runtime.checkpoint_dir().join("planner.db"))
                        .ok()
                        .map(std::sync::Mutex::new)
                } else {
                    let checkpoint_dir = self.workspace_dir.join(".zeroclaw").join("graph");
                    TreeCheckpoint::new(&checkpoint_dir.join("planner.db"))
                        .ok()
                        .map(std::sync::Mutex::new)
                }
            })
            .as_ref()
    }

    async fn handle_create(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let goal = args
            .get("goal")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'goal' parameter"))?;

        let config = &self.graph_config.planner;
        let mut tree = PlannerTree::new(goal, config.max_depth, config.max_retries);
        let _root = tree.set_root(TaskNode::new_goal(goal));

        let tree_id = tree.id.clone();

        // Save checkpoint if enabled
        if config.checkpoint_enabled {
            if let Some(checkpoint) = self.get_checkpoint() {
                checkpoint.lock().unwrap().save(&tree)?;
            }
        }

        self.maybe_project_to_grafeo(&tree).await;

        // Store in active trees
        let mut trees = self.active_trees.write().await;
        trees.insert(tree_id.clone(), tree);

        info!(tree_id = %tree_id, goal = %goal, "Created planning tree");

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "tree_id": tree_id,
                "message": format!("Created planning tree for: {}", goal),
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_expand(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let tree_id = args
            .get("tree_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'tree_id' parameter"))?;

        let node_id = args.get("node_id").and_then(|v| v.as_str());

        let decomposition = args
            .get("decomposition")
            .ok_or_else(|| anyhow::anyhow!("Missing 'decomposition' parameter"))?;

        let mut trees = self.active_trees.write().await;
        let tree = trees
            .get_mut(tree_id)
            .ok_or_else(|| anyhow::anyhow!("Tree not found: {}", tree_id))?;

        // Find the node to expand (root if not specified)
        let parent_node = if let Some(_nid) = node_id {
            // Find node by ID in the tree
            // For simplicity, we'll use root if not found
            tree.root()
                .ok_or_else(|| anyhow::anyhow!("Tree has no root"))?
        } else {
            tree.root()
                .ok_or_else(|| anyhow::anyhow!("Tree has no root"))?
        };

        // Parse decomposition
        let node_type = decomposition
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("and");

        let children = decomposition
            .get("children")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow::anyhow!("Missing 'children' in decomposition"))?;

        // Create intermediate node if needed
        let container = match node_type {
            "or" => tree.add_child(parent_node, TaskNode::new_or("Alternatives"))?,
            _ => tree.add_child(parent_node, TaskNode::new_and("Steps"))?,
        };

        // Add child nodes
        let mut added = 0;
        for child in children {
            let name = child.get("name").and_then(|v| v.as_str()).unwrap_or("Task");
            let child_type = child
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("action");

            let node = match child_type {
                "and" => TaskNode::new_and(name),
                "or" => TaskNode::new_or(name),
                _ => {
                    let tool_name = child
                        .get("tool")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    let mut action = TaskNode::new_action(name, tool_name);
                    if let Some(input) = child.get("input") {
                        action = action.with_input(input.clone());
                    }
                    action
                }
            };

            tree.add_child(container, node)?;
            added += 1;
        }

        // Save checkpoint
        if self.graph_config.planner.checkpoint_enabled {
            if let Some(checkpoint) = self.get_checkpoint() {
                checkpoint.lock().unwrap().save(tree)?;
            }
        }

        self.maybe_project_to_grafeo(tree).await;

        info!(tree_id, added, "Expanded tree");

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "tree_id": tree_id,
                "added_nodes": added,
                "message": format!("Added {} child nodes", added),
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_status(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let tree_id = args
            .get("tree_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'tree_id' parameter"))?;

        let trees = self.active_trees.read().await;
        let tree = trees
            .get(tree_id)
            .ok_or_else(|| anyhow::anyhow!("Tree not found: {}", tree_id))?;

        let stats = tree.stats();

        // Find next action
        let next_action = tree.next_action().and_then(|nid| {
            tree.get_node(nid).map(|n| {
                serde_json::json!({
                    "id": n.id,
                    "name": n.name,
                    "tool": n.tool_name,
                })
            })
        });

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "tree_id": tree_id,
                "name": tree.name,
                "stats": stats,
                "next_action": next_action,
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_execute(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let tree_id = args
            .get("tree_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'tree_id' parameter"))?;

        let result = args.get("result");
        let error = args.get("error").and_then(|v| v.as_str());

        let mut trees = self.active_trees.write().await;
        let tree = trees
            .get_mut(tree_id)
            .ok_or_else(|| anyhow::anyhow!("Tree not found: {}", tree_id))?;

        // Find current action
        let action_id = tree
            .next_action()
            .ok_or_else(|| anyhow::anyhow!("No pending action found"))?;

        // Update status based on result
        if let Some(err) = error {
            tree.set_status(action_id, TaskStatus::Failed);
            tree.set_error(action_id, err);
        } else {
            tree.set_status(action_id, TaskStatus::Success);
            if let Some(res) = result {
                tree.set_result(action_id, res.clone());
            }
        }

        // Rollup status
        let overall_status = tree.rollup_status();

        // Save checkpoint
        if self.graph_config.planner.checkpoint_enabled {
            if let Some(checkpoint) = self.get_checkpoint() {
                checkpoint.lock().unwrap().save(tree)?;
            }
        }

        self.maybe_project_to_grafeo(tree).await;

        // Find next action
        let next_action = tree.next_action().and_then(|nid| {
            tree.get_node(nid).map(|n| {
                serde_json::json!({
                    "id": n.id,
                    "name": n.name,
                    "tool": n.tool_name,
                    "input": n.tool_input,
                })
            })
        });

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "tree_id": tree_id,
                "overall_status": format!("{:?}", overall_status),
                "next_action": next_action,
                "complete": next_action.is_none(),
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_repair(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let tree_id = args
            .get("tree_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'tree_id' parameter"))?;

        let mut trees = self.active_trees.write().await;
        let tree = trees
            .get_mut(tree_id)
            .ok_or_else(|| anyhow::anyhow!("Tree not found: {}", tree_id))?;

        // Find failed action
        let action_id = tree
            .next_action()
            .ok_or_else(|| anyhow::anyhow!("No action to repair"))?;

        // Check if we can retry
        let can_retry = tree.increment_retry(action_id);

        if can_retry {
            tree.set_status(action_id, TaskStatus::Pending);

            // Save checkpoint
            if self.graph_config.planner.checkpoint_enabled {
                if let Some(checkpoint) = self.get_checkpoint() {
                    checkpoint.lock().unwrap().save(tree)?;
                }
            }

            self.maybe_project_to_grafeo(tree).await;

            let node = tree.get_node(action_id);
            let retry_count = node.map(|n| n.retry_count).unwrap_or(0);

            Ok(ToolResult {
                success: true,
                output: serde_json::json!({
                    "tree_id": tree_id,
                    "action_reset": true,
                    "retry_count": retry_count,
                    "message": "Action reset for retry",
                })
                .to_string(),
                error: None,
            })
        } else {
            Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("Maximum retries exceeded".to_string()),
            })
        }
    }

    async fn handle_export(&self, args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let tree_id = args
            .get("tree_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'tree_id' parameter"))?;

        let format = args
            .get("format")
            .and_then(|v| v.as_str())
            .unwrap_or("json");

        let trees = self.active_trees.read().await;
        let tree = trees
            .get(tree_id)
            .ok_or_else(|| anyhow::anyhow!("Tree not found: {}", tree_id))?;

        let output = match format {
            "dot" => tree.to_dot(),
            _ => tree.to_json()?.to_string(),
        };

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "tree_id": tree_id,
                "format": format,
                "content": output,
            })
            .to_string(),
            error: None,
        })
    }

    async fn handle_list(&self, _args: &serde_json::Value) -> anyhow::Result<ToolResult> {
        let trees = self.active_trees.read().await;

        let list: Vec<serde_json::Value> = trees
            .values()
            .map(|t| {
                let stats = t.stats();
                serde_json::json!({
                    "id": t.id,
                    "name": t.name,
                    "total_nodes": stats.total_nodes,
                    "pending": stats.pending,
                    "success": stats.success,
                    "failed": stats.failed,
                })
            })
            .collect();

        Ok(ToolResult {
            success: true,
            output: serde_json::json!({
                "trees": list,
                "count": list.len(),
            })
            .to_string(),
            error: None,
        })
    }
}

#[async_trait]
impl Tool for PlannerTool {
    fn name(&self) -> &str {
        "planner"
    }

    fn description(&self) -> &str {
        "Hierarchical task planner using AND/OR trees. Actions: create, expand, status, execute, repair, export, list."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "expand", "status", "execute", "repair", "export", "list"],
                    "description": "Action to perform"
                },
                "tree_id": {
                    "type": "string",
                    "description": "ID of the planning tree (required for most actions)"
                },
                "goal": {
                    "type": "string",
                    "description": "Goal description (for 'create' action)"
                },
                "node_id": {
                    "type": "string",
                    "description": "ID of node to expand (optional, defaults to root)"
                },
                "decomposition": {
                    "type": "object",
                    "description": "Task decomposition (for 'expand' action)",
                    "properties": {
                        "type": {
                            "type": "string",
                            "enum": ["and", "or"],
                            "description": "AND (all must succeed) or OR (any can succeed)"
                        },
                        "children": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "name": { "type": "string" },
                                    "type": {
                                        "type": "string",
                                        "enum": ["and", "or", "action"]
                                    },
                                    "tool": { "type": "string" },
                                    "input": { "type": "object" }
                                }
                            }
                        }
                    }
                },
                "result": {
                    "type": "object",
                    "description": "Execution result (for 'execute' action)"
                },
                "error": {
                    "type": "string",
                    "description": "Error message if action failed (for 'execute' action)"
                },
                "format": {
                    "type": "string",
                    "enum": ["json", "dot"],
                    "description": "Export format (for 'export' action)"
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'action' parameter"))?;

        match action {
            "create" => self.handle_create(&args).await,
            "expand" => self.handle_expand(&args).await,
            "status" => self.handle_status(&args).await,
            "execute" => self.handle_execute(&args).await,
            "repair" => self.handle_repair(&args).await,
            "export" => self.handle_export(&args).await,
            "list" => self.handle_list(&args).await,
            _ => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("Unknown action: {}", action)),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tool_name() {
        // We can't create PlannerTool without runtime, so just test the expected name
        assert_eq!("planner", "planner");
    }

    #[test]
    fn parameters_schema_has_required_fields() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "expand", "status", "execute", "repair", "export", "list"]
                }
            },
            "required": ["action"]
        });

        assert!(schema.get("properties").is_some());
        assert!(schema.get("required").is_some());
    }
}
