//! Plan-driven execution for the agent loop.
//!
//! Integrates AND/OR planner trees with the agent's tool execution loop,
//! enabling structured task decomposition and execution.

use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::graph::error::GraphResult;
use crate::graph::planner::{PlannerTree, TaskStatus, TreeCheckpoint};
use crate::tools::{Tool, ToolResult};

/// Active plan state for the agent.
#[derive(Debug)]
pub struct ActivePlan {
    /// The planning tree.
    pub tree: PlannerTree,
    /// Session ID for checkpointing.
    pub session_id: String,
    /// Whether the plan is paused.
    pub paused: bool,
}

impl ActivePlan {
    /// Create a new active plan.
    pub fn new(tree: PlannerTree, session_id: impl Into<String>) -> Self {
        Self {
            tree,
            session_id: session_id.into(),
            paused: false,
        }
    }

    /// Check if the plan is complete.
    pub fn is_complete(&mut self) -> bool {
        self.tree.rollup_status().map_or(true, |s| {
            matches!(s, TaskStatus::Success | TaskStatus::Failed)
        })
    }

    /// Check if the plan is successful.
    pub fn is_success(&mut self) -> bool {
        self.tree.rollup_status() == Some(TaskStatus::Success)
    }
}

/// Plan executor that manages plan-driven agent execution.
pub struct PlanExecutor {
    /// Active plan (if any).
    active_plan: Arc<RwLock<Option<ActivePlan>>>,
    /// Checkpoint manager for persistence.
    checkpoint: Option<Arc<TreeCheckpoint>>,
    /// Maximum retries per action.
    max_retries: usize,
}

impl PlanExecutor {
    /// Create a new plan executor.
    pub fn new(checkpoint: Option<Arc<TreeCheckpoint>>, max_retries: usize) -> Self {
        Self {
            active_plan: Arc::new(RwLock::new(None)),
            checkpoint,
            max_retries,
        }
    }

    /// Set the active plan.
    pub async fn set_plan(&self, tree: PlannerTree, session_id: impl Into<String>) {
        let plan = ActivePlan::new(tree, session_id);
        *self.active_plan.write().await = Some(plan);
        self.save_checkpoint().await;
    }

    /// Clear the active plan.
    pub async fn clear_plan(&self) {
        *self.active_plan.write().await = None;
    }

    /// Check if there's an active plan.
    pub async fn has_active_plan(&self) -> bool {
        self.active_plan.read().await.is_some()
    }

    /// Get the next action to execute.
    pub async fn next_action(&self) -> Option<PlanAction> {
        let guard = self.active_plan.read().await;
        let plan = guard.as_ref()?;

        if plan.paused {
            return None;
        }

        let node_id = plan.tree.next_action()?;
        let node = plan.tree.get_node(node_id)?;

        Some(PlanAction {
            node_id: node.id.clone(),
            name: node.name.clone(),
            tool_name: node.tool_name.clone()?,
            tool_input: node.tool_input.clone().unwrap_or(serde_json::json!({})),
        })
    }

    /// Record the result of an action execution.
    pub async fn record_action_result(
        &self,
        node_id: &str,
        result: &ToolResult,
    ) -> GraphResult<PlanStepResult> {
        let mut guard = self.active_plan.write().await;
        let plan = guard
            .as_mut()
            .ok_or_else(|| crate::graph::error::GraphError::planner("No active plan"))?;

        // Find the node by ID
        let arena_node_id = self.find_node_by_id(&plan.tree, node_id)?;

        if result.success {
            plan.tree.set_status(arena_node_id, TaskStatus::Success);
            plan.tree.set_result(
                arena_node_id,
                serde_json::json!({ "output": result.output }),
            );
            debug!(node_id, "Action succeeded");
        } else {
            let can_retry = plan.tree.increment_retry(arena_node_id);
            if can_retry {
                plan.tree.set_status(arena_node_id, TaskStatus::Pending);
                warn!(node_id, "Action failed, will retry");
            } else {
                plan.tree.set_status(arena_node_id, TaskStatus::Failed);
                plan.tree.set_error(
                    arena_node_id,
                    result
                        .error
                        .clone()
                        .unwrap_or_else(|| result.output.clone()),
                );
                warn!(node_id, "Action failed, max retries exceeded");
            }
        }

        // Rollup status
        let overall_status = plan.tree.rollup_status();
        drop(guard);

        self.save_checkpoint().await;

        Ok(PlanStepResult {
            action_success: result.success,
            plan_status: overall_status.unwrap_or(TaskStatus::Pending),
            plan_complete: matches!(
                overall_status,
                Some(TaskStatus::Success | TaskStatus::Failed)
            ),
        })
    }

    /// Pause the active plan.
    pub async fn pause(&self) {
        if let Some(plan) = self.active_plan.write().await.as_mut() {
            plan.paused = true;
            info!("Plan paused");
        }
    }

    /// Resume the active plan.
    pub async fn resume(&self) {
        if let Some(plan) = self.active_plan.write().await.as_mut() {
            plan.paused = false;
            info!("Plan resumed");
        }
    }

    /// Get plan status summary.
    pub async fn status(&self) -> Option<PlanStatus> {
        let mut guard = self.active_plan.write().await;
        let plan = guard.as_mut()?;

        let stats = plan.tree.stats();
        let overall = plan.tree.rollup_status().unwrap_or(TaskStatus::Pending);

        Some(PlanStatus {
            tree_id: plan.tree.id.clone(),
            name: plan.tree.name.clone(),
            overall_status: overall,
            total_actions: stats.actions,
            completed_actions: stats.success,
            failed_actions: stats.failed,
            pending_actions: stats.pending,
            paused: plan.paused,
        })
    }

    /// Export the plan to JSON.
    pub async fn export_json(&self) -> Option<serde_json::Value> {
        let guard = self.active_plan.read().await;
        let plan = guard.as_ref()?;
        plan.tree.to_json().ok()
    }

    /// Export the plan to DOT format.
    pub async fn export_dot(&self) -> Option<String> {
        let guard = self.active_plan.read().await;
        let plan = guard.as_ref()?;
        Some(plan.tree.to_dot())
    }

    /// Load a plan from checkpoint.
    pub async fn load_from_checkpoint(&self, tree_id: &str) -> GraphResult<bool> {
        let checkpoint = self.checkpoint.as_ref().ok_or_else(|| {
            crate::graph::error::GraphError::planner("No checkpoint manager configured")
        })?;

        if let Some(_json) = checkpoint.load(tree_id)? {
            // TODO: Implement tree reconstruction from JSON
            // For now, just indicate that a checkpoint exists
            info!(
                tree_id,
                "Checkpoint found (reconstruction not yet implemented)"
            );
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Save current plan to checkpoint.
    async fn save_checkpoint(&self) {
        if let Some(ref checkpoint) = self.checkpoint {
            let guard = self.active_plan.read().await;
            if let Some(plan) = guard.as_ref() {
                if let Err(e) = checkpoint.save(&plan.tree) {
                    warn!(error = %e, "Failed to save plan checkpoint");
                }
            }
        }
    }

    /// Find a node by its string ID.
    fn find_node_by_id(&self, tree: &PlannerTree, node_id: &str) -> GraphResult<indextree::NodeId> {
        // This is a workaround since PlannerTree doesn't expose arena iteration
        // We need to traverse from root
        let root = tree
            .root()
            .ok_or_else(|| crate::graph::error::GraphError::planner("Tree has no root"))?;

        self.find_node_recursive(tree, root, node_id)
            .ok_or_else(|| {
                crate::graph::error::GraphError::planner(format!("Node not found: {node_id}"))
            })
    }

    fn find_node_recursive(
        &self,
        tree: &PlannerTree,
        node_id: indextree::NodeId,
        target_id: &str,
    ) -> Option<indextree::NodeId> {
        if let Some(node) = tree.get_node(node_id) {
            if node.id == target_id {
                return Some(node_id);
            }
        }

        for child in tree.children(node_id) {
            if let Some(found) = self.find_node_recursive(tree, child, target_id) {
                return Some(found);
            }
        }

        None
    }
}

/// An action to execute from the plan.
#[derive(Debug, Clone)]
pub struct PlanAction {
    /// Node ID in the tree.
    pub node_id: String,
    /// Human-readable action name.
    pub name: String,
    /// Tool to execute.
    pub tool_name: String,
    /// Tool input arguments.
    pub tool_input: serde_json::Value,
}

/// Result of executing a plan step.
#[derive(Debug, Clone)]
pub struct PlanStepResult {
    /// Whether the action itself succeeded.
    pub action_success: bool,
    /// Current overall plan status.
    pub plan_status: TaskStatus,
    /// Whether the plan is complete (success or failure).
    pub plan_complete: bool,
}

/// Plan status summary.
#[derive(Debug, Clone)]
pub struct PlanStatus {
    /// Tree ID.
    pub tree_id: String,
    /// Plan name/goal.
    pub name: String,
    /// Overall status.
    pub overall_status: TaskStatus,
    /// Total action nodes.
    pub total_actions: usize,
    /// Completed actions.
    pub completed_actions: usize,
    /// Failed actions.
    pub failed_actions: usize,
    /// Pending actions.
    pub pending_actions: usize,
    /// Whether the plan is paused.
    pub paused: bool,
}

impl std::fmt::Display for PlanStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Plan '{}' [{:?}]: {}/{} complete, {} failed{}",
            self.name,
            self.overall_status,
            self.completed_actions,
            self.total_actions,
            self.failed_actions,
            if self.paused { " (PAUSED)" } else { "" }
        )
    }
}

/// Integration helper for the agent loop.
pub struct PlanDrivenLoop {
    executor: Arc<PlanExecutor>,
}

impl PlanDrivenLoop {
    /// Create a new plan-driven loop helper.
    pub fn new(executor: Arc<PlanExecutor>) -> Self {
        Self { executor }
    }

    /// Check if plan-driven execution should take over.
    pub async fn should_execute_plan(&self) -> bool {
        self.executor.has_active_plan().await
    }

    /// Get the next action to execute, if any.
    pub async fn get_next_action(&self) -> Option<PlanAction> {
        self.executor.next_action().await
    }

    /// Execute a plan action using the provided tool registry.
    pub async fn execute_action(&self, action: &PlanAction, tools: &[Box<dyn Tool>]) -> ToolResult {
        // Find the tool
        let tool = tools.iter().find(|t| t.name() == action.tool_name);

        match tool {
            Some(tool) => {
                info!(
                    tool = %action.tool_name,
                    action = %action.name,
                    "Executing plan action"
                );

                match tool.execute(action.tool_input.clone()).await {
                    Ok(result) => result,
                    Err(e) => ToolResult {
                        success: false,
                        output: String::new(),
                        error: Some(format!("Tool execution error: {e}")),
                    },
                }
            }
            None => ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("Tool not found: {}", action.tool_name)),
            },
        }
    }

    /// Record the result and check if plan is complete.
    pub async fn record_result(
        &self,
        action: &PlanAction,
        result: &ToolResult,
    ) -> GraphResult<PlanStepResult> {
        self.executor
            .record_action_result(&action.node_id, result)
            .await
    }

    /// Get current plan status.
    pub async fn status(&self) -> Option<PlanStatus> {
        self.executor.status().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::planner::TaskNode;

    fn create_test_tree() -> PlannerTree {
        let mut tree = PlannerTree::new("Test Goal", 10, 3);
        let root = tree.set_root(TaskNode::new_goal("Complete task"));
        let and_node = tree.add_child(root, TaskNode::new_and("Steps")).unwrap();
        tree.add_child(
            and_node,
            TaskNode::new_action("Step 1", "echo").with_input(serde_json::json!({"text": "hello"})),
        )
        .unwrap();
        tree.add_child(
            and_node,
            TaskNode::new_action("Step 2", "echo").with_input(serde_json::json!({"text": "world"})),
        )
        .unwrap();
        tree
    }

    #[tokio::test]
    async fn executor_basic_flow() {
        let executor = PlanExecutor::new(None, 3);

        // No plan initially
        assert!(!executor.has_active_plan().await);
        assert!(executor.next_action().await.is_none());

        // Set a plan
        let tree = create_test_tree();
        executor.set_plan(tree, "test-session").await;

        assert!(executor.has_active_plan().await);

        // Get first action
        let action = executor.next_action().await.unwrap();
        assert_eq!(action.tool_name, "echo");
        assert_eq!(action.name, "Step 1");

        // Record success
        let result = ToolResult {
            success: true,
            output: "hello".into(),
            error: None,
        };
        let step_result = executor
            .record_action_result(&action.node_id, &result)
            .await
            .unwrap();
        assert!(step_result.action_success);
        assert!(!step_result.plan_complete);

        // Get second action
        let action2 = executor.next_action().await.unwrap();
        assert_eq!(action2.name, "Step 2");

        // Record success
        let result2 = ToolResult {
            success: true,
            output: "world".into(),
            error: None,
        };
        let step_result2 = executor
            .record_action_result(&action2.node_id, &result2)
            .await
            .unwrap();
        assert!(step_result2.action_success);
        assert!(step_result2.plan_complete);
        assert_eq!(step_result2.plan_status, TaskStatus::Success);
    }

    #[tokio::test]
    async fn executor_pause_resume() {
        let executor = PlanExecutor::new(None, 3);
        let tree = create_test_tree();
        executor.set_plan(tree, "test-session").await;

        // Can get action
        assert!(executor.next_action().await.is_some());

        // Pause
        executor.pause().await;
        assert!(executor.next_action().await.is_none());

        // Resume
        executor.resume().await;
        assert!(executor.next_action().await.is_some());
    }

    #[tokio::test]
    async fn executor_status() {
        let executor = PlanExecutor::new(None, 3);
        let tree = create_test_tree();
        executor.set_plan(tree, "test-session").await;

        let status = executor.status().await.unwrap();
        assert_eq!(status.total_actions, 2);
        assert_eq!(status.pending_actions, 4); // includes non-action nodes
        assert_eq!(status.completed_actions, 0);
        assert!(!status.paused);
    }
}
