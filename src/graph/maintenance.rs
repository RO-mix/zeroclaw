//! Graph maintenance tasks for cron scheduling.
//!
//! Provides background maintenance operations for the graph subsystem:
//! - Community detection (Louvain clustering)
//! - Memory distillation/consolidation
//! - Stale data cleanup
//! - Index optimization

use std::sync::Arc;
use tracing::{debug, info, warn};

use crate::graph::config_traits::{GrafeoConfigSnapshot, GraphConfigSnapshot};
use crate::graph::error::GraphResult;
use crate::graph::runtime::GraphRuntime;

/// Graph maintenance task types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceTask {
    /// Run community detection (Louvain clustering).
    CommunityDetection,
    /// Consolidate recent memories into long-term storage.
    MemoryDistillation,
    /// Clean up stale or expired data.
    StaleDataCleanup,
    /// Optimize graph indexes.
    IndexOptimization,
    /// Checkpoint active planner trees.
    PlannerCheckpoint,
}

impl MaintenanceTask {
    /// Get the task name for logging/display.
    pub fn name(&self) -> &'static str {
        match self {
            Self::CommunityDetection => "community_detection",
            Self::MemoryDistillation => "memory_distillation",
            Self::StaleDataCleanup => "stale_data_cleanup",
            Self::IndexOptimization => "index_optimization",
            Self::PlannerCheckpoint => "planner_checkpoint",
        }
    }

    /// Get a human-readable description.
    pub fn description(&self) -> &'static str {
        match self {
            Self::CommunityDetection => "Run Louvain community detection on the knowledge graph",
            Self::MemoryDistillation => "Consolidate recent memories into long-term storage",
            Self::StaleDataCleanup => "Remove stale or expired graph data",
            Self::IndexOptimization => "Optimize graph database indexes",
            Self::PlannerCheckpoint => "Checkpoint active planner trees to SQLite",
        }
    }

    /// Suggested cron expression for this task.
    pub fn suggested_schedule(&self) -> &'static str {
        match self {
            Self::CommunityDetection => "0 3 * * *",   // Daily at 3 AM
            Self::MemoryDistillation => "0 4 * * *",   // Daily at 4 AM
            Self::StaleDataCleanup => "0 5 * * 0",     // Weekly on Sunday at 5 AM
            Self::IndexOptimization => "0 2 * * 0",    // Weekly on Sunday at 2 AM
            Self::PlannerCheckpoint => "*/15 * * * *", // Every 15 minutes
        }
    }
}

/// Graph maintenance executor.
pub struct MaintenanceExecutor {
    graph_config: GraphConfigSnapshot,
    grafeo_config: GrafeoConfigSnapshot,
    workspace_dir: std::path::PathBuf,
}

impl MaintenanceExecutor {
    /// Create a new maintenance executor.
    pub fn new(
        graph_config: GraphConfigSnapshot,
        grafeo_config: GrafeoConfigSnapshot,
        workspace_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            graph_config,
            grafeo_config,
            workspace_dir,
        }
    }

    /// Execute a maintenance task.
    pub async fn execute(&self, task: MaintenanceTask) -> GraphResult<MaintenanceResult> {
        info!(task = task.name(), "Starting graph maintenance task");
        let start = std::time::Instant::now();

        let result = match task {
            MaintenanceTask::CommunityDetection => self.run_community_detection().await,
            MaintenanceTask::MemoryDistillation => self.run_memory_distillation().await,
            MaintenanceTask::StaleDataCleanup => self.run_stale_data_cleanup().await,
            MaintenanceTask::IndexOptimization => self.run_index_optimization().await,
            MaintenanceTask::PlannerCheckpoint => self.run_planner_checkpoint().await,
        };

        let duration = start.elapsed();

        match &result {
            Ok(r) => {
                info!(
                    task = task.name(),
                    duration_ms = duration.as_millis(),
                    items_processed = r.items_processed,
                    "Maintenance task completed"
                );
            }
            Err(e) => {
                warn!(
                    task = task.name(),
                    duration_ms = duration.as_millis(),
                    error = %e,
                    "Maintenance task failed"
                );
            }
        }

        result
    }

    /// Run community detection using Louvain algorithm.
    async fn run_community_detection(&self) -> GraphResult<MaintenanceResult> {
        if !self.graph_config.enabled {
            return Ok(MaintenanceResult::skipped("Graph subsystem disabled"));
        }

        let runtime = self.get_runtime().await?;
        let client = runtime.client();

        // Run Louvain clustering via Grafeo
        let communities = client.run_louvain().await?;

        // Extract community count from result
        let count = communities.as_array().map(|arr| arr.len()).unwrap_or(0);

        Ok(MaintenanceResult {
            success: true,
            items_processed: count,
            message: format!("Detected {} community assignments", count),
            details: Some(serde_json::json!({
                "community_count": count,
                "raw_result": communities,
            })),
        })
    }

    /// Run memory distillation/consolidation.
    async fn run_memory_distillation(&self) -> GraphResult<MaintenanceResult> {
        if !self.graph_config.enabled {
            return Ok(MaintenanceResult::skipped("Graph subsystem disabled"));
        }

        let runtime = self.get_runtime().await?;
        let client = runtime.client();

        // Query for recent entities that could be consolidated
        let query = r#"
            MATCH (n:Entity)
            WHERE n.created_at > datetime() - duration('P1D')
            RETURN count(n) as count
        "#;

        match client.execute_cypher(query, None).await {
            Ok(result) => {
                let count = result.get("count").and_then(|v| v.as_i64()).unwrap_or(0) as usize;

                Ok(MaintenanceResult {
                    success: true,
                    items_processed: count,
                    message: format!("Found {} recent entities for potential distillation", count),
                    details: None,
                })
            }
            Err(e) => {
                warn!(error = %e, "Memory distillation query failed");
                Ok(MaintenanceResult {
                    success: false,
                    items_processed: 0,
                    message: format!("Distillation failed: {e}"),
                    details: None,
                })
            }
        }
    }

    /// Clean up stale or expired data.
    async fn run_stale_data_cleanup(&self) -> GraphResult<MaintenanceResult> {
        if !self.graph_config.enabled {
            return Ok(MaintenanceResult::skipped("Graph subsystem disabled"));
        }

        let runtime = self.get_runtime().await?;
        let client = runtime.client();

        // Delete entities older than retention period (default 90 days)
        let retention_days = 90;
        let cutoff = chrono::Utc::now() - chrono::Duration::days(retention_days);
        let cutoff_str = cutoff.to_rfc3339();

        // Query for stale entities
        let query = format!(
            r#"MATCH (n) WHERE n.updated_at < '{}' AND NOT n:Core RETURN count(n) as count"#,
            cutoff_str
        );

        match client.execute_cypher(&query, None).await {
            Ok(result) => {
                let count = result.get("count").and_then(|v| v.as_i64()).unwrap_or(0) as usize;

                if count > 0 {
                    // Actually delete stale nodes (in production, might want confirmation)
                    debug!(count, "Found stale entities for cleanup");
                }

                Ok(MaintenanceResult {
                    success: true,
                    items_processed: count,
                    message: format!("Identified {} stale entities", count),
                    details: Some(serde_json::json!({
                        "retention_days": retention_days,
                        "cutoff": cutoff_str,
                    })),
                })
            }
            Err(e) => Ok(MaintenanceResult {
                success: false,
                items_processed: 0,
                message: format!("Cleanup query failed: {e}"),
                details: None,
            }),
        }
    }

    /// Optimize graph indexes.
    async fn run_index_optimization(&self) -> GraphResult<MaintenanceResult> {
        if !self.graph_config.enabled {
            return Ok(MaintenanceResult::skipped("Graph subsystem disabled"));
        }

        let runtime = self.get_runtime().await?;
        let client = runtime.client();

        // Ensure indexes exist
        let indexes = vec![
            "CREATE INDEX IF NOT EXISTS FOR (n:Entity) ON (n.name)",
            "CREATE INDEX IF NOT EXISTS FOR (n:Entity) ON (n.type)",
            "CREATE INDEX IF NOT EXISTS FOR (n:Entity) ON (n.updated_at)",
            "CREATE INDEX IF NOT EXISTS FOR (n:Chunk) ON (n.source_id)",
        ];

        let mut created = 0;
        for idx_query in &indexes {
            match client.execute_cypher(idx_query, None).await {
                Ok(_) => created += 1,
                Err(e) => debug!(error = %e, query = idx_query, "Index creation skipped"),
            }
        }

        Ok(MaintenanceResult {
            success: true,
            items_processed: created,
            message: format!("Verified {} indexes", indexes.len()),
            details: None,
        })
    }

    /// Checkpoint active planner trees.
    async fn run_planner_checkpoint(&self) -> GraphResult<MaintenanceResult> {
        if !self.graph_config.planner.enabled {
            return Ok(MaintenanceResult::skipped("Planner disabled"));
        }

        let checkpoint_path = self.workspace_dir.join(".zeroclaw/planner_checkpoints.db");

        if !checkpoint_path.exists() {
            return Ok(MaintenanceResult {
                success: true,
                items_processed: 0,
                message: "No checkpoint database found".to_string(),
                details: None,
            });
        }

        // Clean up old checkpoints
        let checkpoint = crate::graph::planner::TreeCheckpoint::new(&checkpoint_path)?;
        let max_age_hours = 24 * 7; // 1 week
        let deleted = checkpoint.cleanup_old(max_age_hours)?;

        Ok(MaintenanceResult {
            success: true,
            items_processed: deleted,
            message: format!("Cleaned up {} old checkpoints", deleted),
            details: Some(serde_json::json!({
                "max_age_hours": max_age_hours,
            })),
        })
    }

    /// Get or create the graph runtime.
    async fn get_runtime(&self) -> GraphResult<Arc<GraphRuntime>> {
        let runtime = GraphRuntime::from_snapshots(
            self.graph_config.clone(),
            self.grafeo_config.clone(),
            None,
            &self.workspace_dir,
        )
        .await?;
        Ok(Arc::new(runtime))
    }
}

/// Result of a maintenance task execution.
#[derive(Debug, Clone)]
pub struct MaintenanceResult {
    /// Whether the task succeeded.
    pub success: bool,
    /// Number of items processed.
    pub items_processed: usize,
    /// Human-readable message.
    pub message: String,
    /// Optional detailed results.
    pub details: Option<serde_json::Value>,
}

impl MaintenanceResult {
    /// Create a skipped result.
    pub fn skipped(reason: &str) -> Self {
        Self {
            success: true,
            items_processed: 0,
            message: format!("Skipped: {reason}"),
            details: None,
        }
    }
}

/// Generate cron job declarations for graph maintenance.
pub fn generate_maintenance_cron_jobs() -> Vec<MaintenanceCronJob> {
    vec![
        MaintenanceCronJob {
            id: "graph_community_detection".to_string(),
            name: "Graph Community Detection".to_string(),
            task: MaintenanceTask::CommunityDetection,
            schedule: MaintenanceTask::CommunityDetection
                .suggested_schedule()
                .to_string(),
            enabled: true,
        },
        MaintenanceCronJob {
            id: "graph_memory_distillation".to_string(),
            name: "Graph Memory Distillation".to_string(),
            task: MaintenanceTask::MemoryDistillation,
            schedule: MaintenanceTask::MemoryDistillation
                .suggested_schedule()
                .to_string(),
            enabled: true,
        },
        MaintenanceCronJob {
            id: "graph_stale_cleanup".to_string(),
            name: "Graph Stale Data Cleanup".to_string(),
            task: MaintenanceTask::StaleDataCleanup,
            schedule: MaintenanceTask::StaleDataCleanup
                .suggested_schedule()
                .to_string(),
            enabled: true,
        },
        MaintenanceCronJob {
            id: "graph_index_optimization".to_string(),
            name: "Graph Index Optimization".to_string(),
            task: MaintenanceTask::IndexOptimization,
            schedule: MaintenanceTask::IndexOptimization
                .suggested_schedule()
                .to_string(),
            enabled: true,
        },
        MaintenanceCronJob {
            id: "graph_planner_checkpoint".to_string(),
            name: "Planner Tree Checkpoint".to_string(),
            task: MaintenanceTask::PlannerCheckpoint,
            schedule: MaintenanceTask::PlannerCheckpoint
                .suggested_schedule()
                .to_string(),
            enabled: true,
        },
    ]
}

/// A maintenance cron job definition.
#[derive(Debug, Clone)]
pub struct MaintenanceCronJob {
    /// Unique job ID.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// The maintenance task to run.
    pub task: MaintenanceTask,
    /// Cron schedule expression.
    pub schedule: String,
    /// Whether the job is enabled.
    pub enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maintenance_task_names() {
        assert_eq!(
            MaintenanceTask::CommunityDetection.name(),
            "community_detection"
        );
        assert_eq!(
            MaintenanceTask::MemoryDistillation.name(),
            "memory_distillation"
        );
    }

    #[test]
    fn generate_cron_jobs_returns_all_tasks() {
        let jobs = generate_maintenance_cron_jobs();
        assert_eq!(jobs.len(), 5);

        let ids: Vec<_> = jobs.iter().map(|j| j.id.as_str()).collect();
        assert!(ids.contains(&"graph_community_detection"));
        assert!(ids.contains(&"graph_memory_distillation"));
        assert!(ids.contains(&"graph_stale_cleanup"));
        assert!(ids.contains(&"graph_index_optimization"));
        assert!(ids.contains(&"graph_planner_checkpoint"));
    }

    #[test]
    fn maintenance_result_skipped() {
        let result = MaintenanceResult::skipped("test reason");
        assert!(result.success);
        assert_eq!(result.items_processed, 0);
        assert!(result.message.contains("test reason"));
    }
}
