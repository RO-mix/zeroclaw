//! Eventual projection of the in-memory AND/OR planner tree into Grafeo.
//!
//! SQLite (`TreeCheckpoint`) remains the source of truth; this module MERGEs
//! `:PlannerTask` nodes and `[:PLAN_CHILD]` edges for observability and graph-side queries.

use std::collections::VecDeque;

use indextree::NodeId;

use crate::graph::client::GrafeoClient;
use crate::graph::error::{GraphError, GraphResult};
use crate::graph::planner::PlannerTree;
use tracing::{debug, info};

const MERGE_NODES: &str = r#"
UNWIND $nodes AS row
MERGE (t:PlannerTask {id: row.id, tree_id: row.tree_id})
SET t.name = row.name,
    t.tree_name = row.tree_name,
    t.node_type = row.node_type,
    t.status = row.status,
    t.layer = row.layer,
    t.namespace = row.namespace
"#;

const MERGE_EDGES: &str = r#"
UNWIND $edges AS row
MATCH (p:PlannerTask {id: row.parent_id, tree_id: row.tree_id})
MATCH (c:PlannerTask {id: row.child_id, tree_id: row.tree_id})
MERGE (p)-[:PLAN_CHILD]->(c)
"#;

fn collect_node_ids_bfs(tree: &PlannerTree, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut q = VecDeque::new();
    q.push_back(root);
    while let Some(nid) = q.pop_front() {
        out.push(nid);
        for c in tree.children(nid) {
            q.push_back(c);
        }
    }
    out
}

fn build_projection_payload(
    tree: &PlannerTree,
    namespace: &str,
) -> GraphResult<(Vec<serde_json::Value>, Vec<serde_json::Value>)> {
    let Some(root) = tree.root() else {
        return Ok((Vec::new(), Vec::new()));
    };

    let order = collect_node_ids_bfs(tree, root);
    let mut node_rows = Vec::with_capacity(order.len());
    for nid in &order {
        let n = tree.get_node(*nid).ok_or_else(|| {
            GraphError::planner("planner tree node missing during Grafeo projection")
        })?;
        node_rows.push(serde_json::json!({
            "id": &n.id,
            "tree_id": &tree.id,
            "tree_name": &tree.name,
            "name": &n.name,
            "node_type": serde_json::to_value(n.node_type).unwrap_or(serde_json::Value::Null),
            "status": serde_json::to_value(n.status).unwrap_or(serde_json::Value::Null),
            "layer": "planner",
            "namespace": namespace,
        }));
    }

    let mut edge_rows = Vec::new();
    for nid in &order {
        let Some(pid) = tree.parent(*nid) else {
            continue;
        };
        let parent = tree
            .get_node(pid)
            .ok_or_else(|| GraphError::planner("parent node missing during Grafeo projection"))?;
        let child = tree
            .get_node(*nid)
            .ok_or_else(|| GraphError::planner("child node missing during Grafeo projection"))?;
        edge_rows.push(serde_json::json!({
            "parent_id": &parent.id,
            "child_id": &child.id,
            "tree_id": &tree.id,
        }));
    }

    Ok((node_rows, edge_rows))
}

/// MERGE planner nodes and parent/child edges into Grafeo (idempotent).
pub async fn project_planner_tree(
    client: &GrafeoClient,
    tree: &PlannerTree,
    namespace: &str,
) -> GraphResult<()> {
    let t0 = std::time::Instant::now();
    let (node_rows, edge_rows) = build_projection_payload(tree, namespace)?;
    debug!(
        target: "graph.planner_projection",
        tree_id = %tree.id,
        nodes = node_rows.len(),
        edges = edge_rows.len(),
        "planner tree Grafeo projection batch"
    );
    if !node_rows.is_empty() {
        client
            .execute_cypher(MERGE_NODES, Some(serde_json::json!({ "nodes": node_rows })))
            .await?;
    }
    if !edge_rows.is_empty() {
        client
            .execute_cypher(MERGE_EDGES, Some(serde_json::json!({ "edges": edge_rows })))
            .await?;
    }
    let duration_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    info!(
        target: "graph.planner_projection",
        layer = "planner",
        bridge_type = "PLAN_CHILD",
        grafeo_namespace = %namespace,
        tree_id = %tree.id,
        nodes_merged = node_rows.len(),
        edges_merged = edge_rows.len(),
        edges_dropped = 0_u64,
        trust_tier = "OPERATIONAL",
        projection_duration_ms = duration_ms,
        "grafeo planner projection complete"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::planner::TaskNode;

    #[test]
    fn projection_payload_root_only() {
        let mut tree = PlannerTree::new("my goal", 10, 3);
        tree.set_root(TaskNode::new_goal("root goal"));
        let (nodes, edges) = build_projection_payload(&tree, "ns-a").expect("payload");
        assert_eq!(nodes.len(), 1);
        assert!(edges.is_empty());
        assert_eq!(nodes[0]["namespace"], "ns-a");
        assert_eq!(nodes[0]["layer"], "planner");
        assert_eq!(nodes[0]["tree_id"], tree.id);
    }

    #[test]
    fn projection_payload_parent_child() {
        let mut tree = PlannerTree::new("g", 10, 3);
        let root = tree.set_root(TaskNode::new_goal("goal"));
        let andn = tree
            .add_child(root, TaskNode::new_and("steps"))
            .expect("and");
        tree.add_child(andn, TaskNode::new_action("act", "shell"))
            .expect("action");

        let (nodes, edges) = build_projection_payload(&tree, "default").expect("payload");
        assert_eq!(nodes.len(), 3);
        assert_eq!(edges.len(), 2);
        assert_eq!(nodes.len(), tree.stats().total_nodes);
        let types: Vec<_> = nodes
            .iter()
            .map(|v| v["node_type"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(types.iter().any(|t| t == "goal"));
        assert!(types.iter().any(|t| t == "and"));
        assert!(types.iter().any(|t| t == "action"));
    }

    #[test]
    fn projection_payload_empty_tree() {
        let tree = PlannerTree::new("noop", 10, 3);
        let (nodes, edges) = build_projection_payload(&tree, "x").expect("payload");
        assert!(nodes.is_empty());
        assert!(edges.is_empty());
    }
}
