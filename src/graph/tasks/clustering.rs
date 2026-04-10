//! Graph clustering using Louvain algorithm.

use std::sync::Arc;

use tracing::{debug, info};

use crate::graph::client::GrafeoClient;
use crate::graph::error::GraphResult;

/// Graph clusterer using Grafeo's built-in Louvain algorithm.
pub struct GraphClusterer {
    client: Arc<GrafeoClient>,
}

impl GraphClusterer {
    pub fn new(client: Arc<GrafeoClient>) -> Self {
        Self { client }
    }

    /// Run Louvain community detection.
    pub async fn run_clustering(&self) -> GraphResult<ClusteringResult> {
        info!("Starting Louvain clustering");

        let result = self.client.run_louvain().await?;

        // Parse results
        let mut communities: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();

        if let Some(data) = result
            .get("results")
            .and_then(|r| r.get(0))
            .and_then(|r| r.get("data"))
            .and_then(|d| d.as_array())
        {
            for item in data {
                if let Some(row) = item.get("row").and_then(|r| r.as_array()) {
                    let node_id = row.get(0).and_then(|v| v.as_str()).unwrap_or("");
                    let community_id = row
                        .get(1)
                        .and_then(|v| v.as_u64())
                        .map(|n| n.to_string())
                        .unwrap_or_default();

                    communities
                        .entry(community_id)
                        .or_default()
                        .push(node_id.to_string());
                }
            }
        }

        let community_count = communities.len();
        let total_nodes: usize = communities.values().map(|v| v.len()).sum();

        info!(
            community_count,
            total_nodes,
            "Louvain clustering completed"
        );

        Ok(ClusteringResult {
            community_count,
            total_nodes,
            communities,
        })
    }

    /// Create Community nodes for each detected cluster.
    pub async fn create_community_nodes(&self, result: &ClusteringResult) -> GraphResult<usize> {
        let mut created = 0;

        for (community_id, member_ids) in &result.communities {
            // Create Community node
            let query = r#"
                CREATE (c:Community {
                    id: $id,
                    name: $name,
                    member_count: $count
                })
                RETURN c.id
            "#;

            let params = serde_json::json!({
                "id": format!("community_{}", community_id),
                "name": format!("Community {}", community_id),
                "count": member_ids.len(),
            });

            if let Err(e) = self.client.execute_cypher(query, Some(params)).await {
                debug!(community_id, error = %e, "Failed to create community node");
                continue;
            }

            // Create MEMBER_OF relationships
            let query = r#"
                UNWIND $member_ids as memberId
                MATCH (n {id: memberId}), (c:Community {id: $community_id})
                MERGE (n)-[:MEMBER_OF]->(c)
            "#;

            let params = serde_json::json!({
                "member_ids": member_ids,
                "community_id": format!("community_{}", community_id),
            });

            if let Err(e) = self.client.execute_cypher(query, Some(params)).await {
                debug!(community_id, error = %e, "Failed to create membership relations");
                continue;
            }

            created += 1;
        }

        info!(created, "Community nodes created");
        Ok(created)
    }
}

/// Result of clustering operation.
#[derive(Debug, Clone)]
pub struct ClusteringResult {
    pub community_count: usize,
    pub total_nodes: usize,
    pub communities: std::collections::HashMap<String, Vec<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clustering_result_default() {
        let result = ClusteringResult {
            community_count: 0,
            total_nodes: 0,
            communities: std::collections::HashMap::new(),
        };

        assert_eq!(result.community_count, 0);
        assert!(result.communities.is_empty());
    }
}
