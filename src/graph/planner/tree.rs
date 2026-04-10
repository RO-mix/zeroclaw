//! AND/OR tree implementation using indextree Arena.

use indextree::{Arena, NodeId};
use serde::{Deserialize, Serialize};

use crate::graph::error::{GraphError, GraphResult};

/// Type of task node in the AND/OR tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNodeType {
    /// Root goal node.
    Goal,
    /// AND node - all children must succeed.
    And,
    /// OR node - any child can succeed.
    Or,
    /// Leaf action node - executes a tool.
    Action,
}

/// Status of a task node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Success,
    Failed,
    Skipped,
}

impl Default for TaskStatus {
    fn default() -> Self {
        Self::Pending
    }
}

/// A task node in the AND/OR tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskNode {
    pub id: String,
    pub name: String,
    pub node_type: TaskNodeType,
    pub status: TaskStatus,
    pub tool_name: Option<String>,
    pub tool_input: Option<serde_json::Value>,
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
    pub retry_count: u32,
}

impl TaskNode {
    pub fn new_goal(name: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            node_type: TaskNodeType::Goal,
            status: TaskStatus::Pending,
            tool_name: None,
            tool_input: None,
            result: None,
            error: None,
            retry_count: 0,
        }
    }

    pub fn new_and(name: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            node_type: TaskNodeType::And,
            status: TaskStatus::Pending,
            tool_name: None,
            tool_input: None,
            result: None,
            error: None,
            retry_count: 0,
        }
    }

    pub fn new_or(name: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            node_type: TaskNodeType::Or,
            status: TaskStatus::Pending,
            tool_name: None,
            tool_input: None,
            result: None,
            error: None,
            retry_count: 0,
        }
    }

    pub fn new_action(name: impl Into<String>, tool_name: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            node_type: TaskNodeType::Action,
            status: TaskStatus::Pending,
            tool_name: Some(tool_name.into()),
            tool_input: None,
            result: None,
            error: None,
            retry_count: 0,
        }
    }

    pub fn with_input(mut self, input: serde_json::Value) -> Self {
        self.tool_input = Some(input);
        self
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status,
            TaskStatus::Success | TaskStatus::Failed | TaskStatus::Skipped
        )
    }

    pub fn is_success(&self) -> bool {
        self.status == TaskStatus::Success
    }

    pub fn is_failed(&self) -> bool {
        self.status == TaskStatus::Failed
    }
}

/// AND/OR planning tree.
#[derive(Debug)]
pub struct PlannerTree {
    /// Tree ID.
    pub id: String,

    /// Tree name/goal description.
    pub name: String,

    /// Arena for node storage.
    arena: Arena<TaskNode>,

    /// Root node ID.
    root: Option<NodeId>,

    /// Maximum tree depth.
    max_depth: usize,

    /// Maximum retries per action.
    max_retries: usize,
}

impl PlannerTree {
    /// Create a new planning tree.
    pub fn new(name: impl Into<String>, max_depth: usize, max_retries: usize) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            arena: Arena::new(),
            root: None,
            max_depth,
            max_retries,
        }
    }

    /// Set the root goal node.
    pub fn set_root(&mut self, goal: TaskNode) -> NodeId {
        let node_id = self.arena.new_node(goal);
        self.root = Some(node_id);
        node_id
    }

    /// Get the root node ID.
    pub fn root(&self) -> Option<NodeId> {
        self.root
    }

    /// Add a child node to a parent.
    pub fn add_child(&mut self, parent: NodeId, child: TaskNode) -> GraphResult<NodeId> {
        // Check depth limit
        let depth = self.node_depth(parent);
        if depth >= self.max_depth {
            return Err(GraphError::planner(format!(
                "Maximum tree depth ({}) exceeded",
                self.max_depth
            )));
        }

        let child_id = self.arena.new_node(child);
        parent.append(child_id, &mut self.arena);
        Ok(child_id)
    }

    /// Get a node by ID.
    pub fn get_node(&self, node_id: NodeId) -> Option<&TaskNode> {
        self.arena.get(node_id).map(|n| n.get())
    }

    /// Get a mutable node by ID.
    pub fn get_node_mut(&mut self, node_id: NodeId) -> Option<&mut TaskNode> {
        self.arena.get_mut(node_id).map(|n| n.get_mut())
    }

    /// Get depth of a node.
    pub fn node_depth(&self, node_id: NodeId) -> usize {
        node_id.ancestors(&self.arena).count() - 1
    }

    /// Get children of a node.
    pub fn children(&self, node_id: NodeId) -> Vec<NodeId> {
        node_id.children(&self.arena).collect()
    }

    /// Get parent of a node.
    pub fn parent(&self, node_id: NodeId) -> Option<NodeId> {
        self.arena.get(node_id).and_then(|n| n.parent())
    }

    /// Update node status.
    pub fn set_status(&mut self, node_id: NodeId, status: TaskStatus) {
        if let Some(node) = self.get_node_mut(node_id) {
            node.status = status;
        }
    }

    /// Set node result.
    pub fn set_result(&mut self, node_id: NodeId, result: serde_json::Value) {
        if let Some(node) = self.get_node_mut(node_id) {
            node.result = Some(result);
        }
    }

    /// Set node error.
    pub fn set_error(&mut self, node_id: NodeId, error: impl Into<String>) {
        if let Some(node) = self.get_node_mut(node_id) {
            node.error = Some(error.into());
        }
    }

    /// Increment retry count and check if more retries allowed.
    pub fn increment_retry(&mut self, node_id: NodeId) -> bool {
        if let Some(node) = self.get_node_mut(node_id) {
            node.retry_count += 1;
            return node.retry_count as usize <= self.max_retries;
        }
        false
    }

    /// Perform DFS traversal and status rollup.
    ///
    /// Returns the computed status of the root node.
    pub fn rollup_status(&mut self) -> Option<TaskStatus> {
        let root = self.root?;
        Some(self.rollup_node(root))
    }

    fn rollup_node(&mut self, node_id: NodeId) -> TaskStatus {
        let children: Vec<NodeId> = self.children(node_id);

        // Leaf node - return its status
        if children.is_empty() {
            return self
                .get_node(node_id)
                .map(|n| n.status)
                .unwrap_or(TaskStatus::Pending);
        }

        // Recursively rollup children
        let child_statuses: Vec<TaskStatus> =
            children.iter().map(|&c| self.rollup_node(c)).collect();

        let node_type = self.get_node(node_id).map(|n| n.node_type);

        let new_status = match node_type {
            Some(TaskNodeType::And) => {
                // AND: all must succeed
                if child_statuses.iter().all(|s| *s == TaskStatus::Success) {
                    TaskStatus::Success
                } else if child_statuses.iter().any(|s| *s == TaskStatus::Failed) {
                    TaskStatus::Failed
                } else if child_statuses.iter().any(|s| *s == TaskStatus::Running) {
                    TaskStatus::Running
                } else {
                    TaskStatus::Pending
                }
            }
            Some(TaskNodeType::Or) => {
                // OR: any can succeed
                if child_statuses.iter().any(|s| *s == TaskStatus::Success) {
                    TaskStatus::Success
                } else if child_statuses.iter().all(|s| *s == TaskStatus::Failed) {
                    TaskStatus::Failed
                } else if child_statuses.iter().any(|s| *s == TaskStatus::Running) {
                    TaskStatus::Running
                } else {
                    TaskStatus::Pending
                }
            }
            Some(TaskNodeType::Goal) => {
                // Goal behaves like AND
                if child_statuses.iter().all(|s| *s == TaskStatus::Success) {
                    TaskStatus::Success
                } else if child_statuses.iter().any(|s| *s == TaskStatus::Failed) {
                    TaskStatus::Failed
                } else if child_statuses.iter().any(|s| *s == TaskStatus::Running) {
                    TaskStatus::Running
                } else {
                    TaskStatus::Pending
                }
            }
            _ => TaskStatus::Pending,
        };

        self.set_status(node_id, new_status);
        new_status
    }

    /// Find the next action node to execute (DFS).
    pub fn next_action(&self) -> Option<NodeId> {
        let root = self.root?;
        self.find_next_action(root)
    }

    fn find_next_action(&self, node_id: NodeId) -> Option<NodeId> {
        let node = self.get_node(node_id)?;

        // Skip terminal nodes
        if node.is_terminal() {
            return None;
        }

        // If this is a pending action, return it
        if node.node_type == TaskNodeType::Action && node.status == TaskStatus::Pending {
            return Some(node_id);
        }

        // For OR nodes, only explore first non-failed child
        // For AND nodes, explore all children in order
        let children = self.children(node_id);

        match node.node_type {
            TaskNodeType::Or => {
                for child in children {
                    let child_node = self.get_node(child)?;
                    if !child_node.is_failed() {
                        if let Some(action) = self.find_next_action(child) {
                            return Some(action);
                        }
                    }
                }
            }
            TaskNodeType::And | TaskNodeType::Goal => {
                for child in children {
                    if let Some(action) = self.find_next_action(child) {
                        return Some(action);
                    }
                }
            }
            TaskNodeType::Action => {
                // Already handled above
            }
        }

        None
    }

    /// Get tree statistics.
    pub fn stats(&self) -> TreeStats {
        let mut stats = TreeStats::default();

        for node in self.arena.iter() {
            stats.total_nodes += 1;
            match node.get().status {
                TaskStatus::Pending => stats.pending += 1,
                TaskStatus::Running => stats.running += 1,
                TaskStatus::Success => stats.success += 1,
                TaskStatus::Failed => stats.failed += 1,
                TaskStatus::Skipped => stats.skipped += 1,
            }
            if node.get().node_type == TaskNodeType::Action {
                stats.actions += 1;
            }
        }

        stats
    }

    /// Export tree to JSON.
    pub fn to_json(&self) -> GraphResult<serde_json::Value> {
        let root = self
            .root
            .ok_or_else(|| GraphError::planner("No root node"))?;
        Ok(self.node_to_json(root))
    }

    fn node_to_json(&self, node_id: NodeId) -> serde_json::Value {
        let node = match self.get_node(node_id) {
            Some(n) => n,
            None => return serde_json::json!(null),
        };

        let children: Vec<serde_json::Value> = self
            .children(node_id)
            .iter()
            .map(|&c| self.node_to_json(c))
            .collect();

        serde_json::json!({
            "id": node.id,
            "name": node.name,
            "node_type": node.node_type,
            "status": node.status,
            "tool_name": node.tool_name,
            "tool_input": node.tool_input,
            "result": node.result,
            "error": node.error,
            "retry_count": node.retry_count,
            "children": children,
        })
    }

    /// Export tree to DOT format for Graphviz.
    pub fn to_dot(&self) -> String {
        let mut dot = String::from("digraph PlanTree {\n");
        dot.push_str("  rankdir=TB;\n");
        dot.push_str("  node [shape=box];\n\n");

        if let Some(root) = self.root {
            self.node_to_dot(root, &mut dot);
        }

        dot.push_str("}\n");
        dot
    }

    fn node_to_dot(&self, node_id: NodeId, dot: &mut String) {
        let node = match self.get_node(node_id) {
            Some(n) => n,
            None => return,
        };

        let color = match node.status {
            TaskStatus::Pending => "white",
            TaskStatus::Running => "yellow",
            TaskStatus::Success => "green",
            TaskStatus::Failed => "red",
            TaskStatus::Skipped => "gray",
        };

        let shape = match node.node_type {
            TaskNodeType::Goal => "ellipse",
            TaskNodeType::And => "box",
            TaskNodeType::Or => "diamond",
            TaskNodeType::Action => "box",
        };

        let label = format!("{}\\n[{:?}]\\n{:?}", node.name, node.node_type, node.status);

        dot.push_str(&format!(
            "  \"{}\" [label=\"{}\", shape={}, style=filled, fillcolor={}];\n",
            node.id, label, shape, color
        ));

        for child in self.children(node_id) {
            if let Some(child_node) = self.get_node(child) {
                dot.push_str(&format!("  \"{}\" -> \"{}\";\n", node.id, child_node.id));
                self.node_to_dot(child, dot);
            }
        }
    }
}

/// Tree statistics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TreeStats {
    pub total_nodes: usize,
    pub actions: usize,
    pub pending: usize,
    pub running: usize,
    pub success: usize,
    pub failed: usize,
    pub skipped: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_simple_tree() {
        let mut tree = PlannerTree::new("Test Goal", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Complete task"));
        let and_node = tree.add_child(root, TaskNode::new_and("Steps")).unwrap();
        let action1 = tree
            .add_child(and_node, TaskNode::new_action("Step 1", "tool1"))
            .unwrap();
        let _action2 = tree
            .add_child(and_node, TaskNode::new_action("Step 2", "tool2"))
            .unwrap();

        assert_eq!(tree.children(root).len(), 1);
        assert_eq!(tree.children(and_node).len(), 2);
        assert_eq!(tree.node_depth(action1), 2);
    }

    #[test]
    fn and_node_rollup() {
        let mut tree = PlannerTree::new("Test", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        let and_node = tree.add_child(root, TaskNode::new_and("AND")).unwrap();
        let a1 = tree
            .add_child(and_node, TaskNode::new_action("A1", "t1"))
            .unwrap();
        let a2 = tree
            .add_child(and_node, TaskNode::new_action("A2", "t2"))
            .unwrap();

        // Both pending -> AND is pending
        assert_eq!(tree.rollup_status(), Some(TaskStatus::Pending));

        // One success, one pending -> AND is pending
        tree.set_status(a1, TaskStatus::Success);
        assert_eq!(tree.rollup_status(), Some(TaskStatus::Pending));

        // Both success -> AND is success
        tree.set_status(a2, TaskStatus::Success);
        assert_eq!(tree.rollup_status(), Some(TaskStatus::Success));
    }

    #[test]
    fn or_node_rollup() {
        let mut tree = PlannerTree::new("Test", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        let or_node = tree.add_child(root, TaskNode::new_or("OR")).unwrap();
        let a1 = tree
            .add_child(or_node, TaskNode::new_action("A1", "t1"))
            .unwrap();
        let a2 = tree
            .add_child(or_node, TaskNode::new_action("A2", "t2"))
            .unwrap();

        // Both pending -> OR is pending
        assert_eq!(tree.rollup_status(), Some(TaskStatus::Pending));

        // One success -> OR is success
        tree.set_status(a1, TaskStatus::Success);
        assert_eq!(tree.rollup_status(), Some(TaskStatus::Success));

        // Reset and test failure
        tree.set_status(a1, TaskStatus::Failed);
        tree.set_status(a2, TaskStatus::Failed);
        assert_eq!(tree.rollup_status(), Some(TaskStatus::Failed));
    }

    #[test]
    fn next_action_dfs() {
        let mut tree = PlannerTree::new("Test", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        let and_node = tree.add_child(root, TaskNode::new_and("AND")).unwrap();
        let a1 = tree
            .add_child(and_node, TaskNode::new_action("A1", "t1"))
            .unwrap();
        let _a2 = tree
            .add_child(and_node, TaskNode::new_action("A2", "t2"))
            .unwrap();

        // First action should be a1
        assert_eq!(tree.next_action(), Some(a1));

        // After completing a1, next should be a2
        tree.set_status(a1, TaskStatus::Success);
        let next = tree.next_action();
        assert!(next.is_some());
        assert_ne!(next, Some(a1));
    }

    #[test]
    fn max_depth_enforced() {
        let mut tree = PlannerTree::new("Test", 2, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        let child1 = tree.add_child(root, TaskNode::new_and("L1")).unwrap();
        let child2 = tree.add_child(child1, TaskNode::new_and("L2")).unwrap();

        // This should fail - depth 3 exceeds max_depth 2
        let result = tree.add_child(child2, TaskNode::new_action("L3", "t"));
        assert!(result.is_err());
    }

    #[test]
    fn tree_stats() {
        let mut tree = PlannerTree::new("Test", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        let and_node = tree.add_child(root, TaskNode::new_and("AND")).unwrap();
        let a1 = tree
            .add_child(and_node, TaskNode::new_action("A1", "t1"))
            .unwrap();
        let _a2 = tree
            .add_child(and_node, TaskNode::new_action("A2", "t2"))
            .unwrap();

        tree.set_status(a1, TaskStatus::Success);

        let stats = tree.stats();
        assert_eq!(stats.total_nodes, 4);
        assert_eq!(stats.actions, 2);
        assert_eq!(stats.success, 1);
        assert_eq!(stats.pending, 3);
    }

    #[test]
    fn export_to_json() {
        let mut tree = PlannerTree::new("Test", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        tree.add_child(root, TaskNode::new_action("Action", "tool"))
            .unwrap();

        let json = tree.to_json().unwrap();
        assert!(json.get("name").is_some());
        assert!(json.get("children").is_some());
    }

    #[test]
    fn export_to_dot() {
        let mut tree = PlannerTree::new("Test", 10, 3);

        let root = tree.set_root(TaskNode::new_goal("Goal"));
        tree.add_child(root, TaskNode::new_action("Action", "tool"))
            .unwrap();

        let dot = tree.to_dot();
        assert!(dot.contains("digraph"));
        assert!(dot.contains("Goal"));
        assert!(dot.contains("Action"));
    }
}
