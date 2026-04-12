//! Metrics and observability for the graph subsystem.
//!
//! Provides Prometheus-compatible metrics and structured logging
//! for monitoring graph operations.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tracing::{Level, debug, info, span};

/// Graph subsystem metrics collector.
#[derive(Debug, Default)]
pub struct GraphMetrics {
    // Counters
    entities_created: AtomicU64,
    entities_updated: AtomicU64,
    entities_deleted: AtomicU64,
    relations_created: AtomicU64,
    relations_deleted: AtomicU64,
    queries_executed: AtomicU64,
    queries_failed: AtomicU64,
    extractions_performed: AtomicU64,
    extractions_failed: AtomicU64,
    graph_rag_queries: AtomicU64,
    graph_rag_seed_hits: AtomicU64,
    graph_rag_bfs_hits: AtomicU64,
    graph_rag_latency_sum_us: AtomicU64,

    plans_created: AtomicU64,
    plans_completed: AtomicU64,
    plans_failed: AtomicU64,
    actions_executed: AtomicU64,
    actions_failed: AtomicU64,

    // Latency tracking (sum of microseconds for averaging)
    query_latency_sum_us: AtomicU64,
    extraction_latency_sum_us: AtomicU64,
    action_latency_sum_us: AtomicU64,
}

impl GraphMetrics {
    /// Create a new metrics collector.
    pub fn new() -> Self {
        Self::default()
    }

    // ── Entity metrics ──

    /// Record an entity creation.
    pub fn record_entity_created(&self) {
        self.entities_created.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an entity update.
    pub fn record_entity_updated(&self) {
        self.entities_updated.fetch_add(1, Ordering::Relaxed);
    }

    /// Record an entity deletion.
    pub fn record_entity_deleted(&self) {
        self.entities_deleted.fetch_add(1, Ordering::Relaxed);
    }

    // ── Relation metrics ──

    /// Record a relation creation.
    pub fn record_relation_created(&self) {
        self.relations_created.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a relation deletion.
    pub fn record_relation_deleted(&self) {
        self.relations_deleted.fetch_add(1, Ordering::Relaxed);
    }

    // ── Query metrics ──

    /// Record a successful query.
    pub fn record_query_success(&self, latency: Duration) {
        self.queries_executed.fetch_add(1, Ordering::Relaxed);
        self.query_latency_sum_us
            .fetch_add(latency.as_micros() as u64, Ordering::Relaxed);
    }

    /// Record a failed query.
    pub fn record_query_failure(&self) {
        self.queries_failed.fetch_add(1, Ordering::Relaxed);
    }

    // ── Extraction metrics ──

    /// Record a successful extraction.
    pub fn record_extraction_success(&self, entity_count: usize, latency: Duration) {
        self.extractions_performed.fetch_add(1, Ordering::Relaxed);
        self.entities_created
            .fetch_add(entity_count as u64, Ordering::Relaxed);
        self.extraction_latency_sum_us
            .fetch_add(latency.as_micros() as u64, Ordering::Relaxed);
    }

    /// Record a failed extraction.
    pub fn record_extraction_failure(&self) {
        self.extractions_failed.fetch_add(1, Ordering::Relaxed);
    }

    // ── Graph-RAG metrics ──

    /// Record a graph-RAG query with seed and BFS entity counts.
    pub fn record_graph_rag_query(&self, seed_hits: u64, bfs_hits: u64, latency: Duration) {
        self.graph_rag_queries.fetch_add(1, Ordering::Relaxed);
        self.graph_rag_seed_hits
            .fetch_add(seed_hits, Ordering::Relaxed);
        self.graph_rag_bfs_hits
            .fetch_add(bfs_hits, Ordering::Relaxed);
        self.graph_rag_latency_sum_us
            .fetch_add(latency.as_micros() as u64, Ordering::Relaxed);
    }

    // ── Plan metrics ──

    /// Record a plan creation.
    pub fn record_plan_created(&self) {
        self.plans_created.fetch_add(1, Ordering::Relaxed);
    }

    /// Record a plan completion.
    pub fn record_plan_completed(&self, success: bool) {
        if success {
            self.plans_completed.fetch_add(1, Ordering::Relaxed);
        } else {
            self.plans_failed.fetch_add(1, Ordering::Relaxed);
        }
    }

    // ── Action metrics ──

    /// Record an action execution.
    pub fn record_action_executed(&self, success: bool, latency: Duration) {
        self.actions_executed.fetch_add(1, Ordering::Relaxed);
        self.action_latency_sum_us
            .fetch_add(latency.as_micros() as u64, Ordering::Relaxed);

        if !success {
            self.actions_failed.fetch_add(1, Ordering::Relaxed);
        }
    }

    // ── Snapshot ──

    /// Get a snapshot of all metrics.
    pub fn snapshot(&self) -> MetricsSnapshot {
        let queries = self.queries_executed.load(Ordering::Relaxed);
        let extractions = self.extractions_performed.load(Ordering::Relaxed);
        let actions = self.actions_executed.load(Ordering::Relaxed);
        let rag_queries = self.graph_rag_queries.load(Ordering::Relaxed);

        MetricsSnapshot {
            entities_created: self.entities_created.load(Ordering::Relaxed),
            entities_updated: self.entities_updated.load(Ordering::Relaxed),
            entities_deleted: self.entities_deleted.load(Ordering::Relaxed),
            relations_created: self.relations_created.load(Ordering::Relaxed),
            relations_deleted: self.relations_deleted.load(Ordering::Relaxed),
            queries_executed: queries,
            queries_failed: self.queries_failed.load(Ordering::Relaxed),
            avg_query_latency_ms: if queries > 0 {
                (self.query_latency_sum_us.load(Ordering::Relaxed) / queries / 1000) as f64
            } else {
                0.0
            },
            extractions_performed: extractions,
            extractions_failed: self.extractions_failed.load(Ordering::Relaxed),
            avg_extraction_latency_ms: if extractions > 0 {
                (self.extraction_latency_sum_us.load(Ordering::Relaxed) / extractions / 1000) as f64
            } else {
                0.0
            },
            graph_rag_queries: rag_queries,
            graph_rag_seed_hits: self.graph_rag_seed_hits.load(Ordering::Relaxed),
            graph_rag_bfs_hits: self.graph_rag_bfs_hits.load(Ordering::Relaxed),
            avg_graph_rag_latency_ms: if rag_queries > 0 {
                (self.graph_rag_latency_sum_us.load(Ordering::Relaxed) / rag_queries / 1000) as f64
            } else {
                0.0
            },
            plans_created: self.plans_created.load(Ordering::Relaxed),
            plans_completed: self.plans_completed.load(Ordering::Relaxed),
            plans_failed: self.plans_failed.load(Ordering::Relaxed),
            actions_executed: actions,
            actions_failed: self.actions_failed.load(Ordering::Relaxed),
            avg_action_latency_ms: if actions > 0 {
                (self.action_latency_sum_us.load(Ordering::Relaxed) / actions / 1000) as f64
            } else {
                0.0
            },
        }
    }

    /// Export metrics in Prometheus format.
    pub fn to_prometheus(&self) -> String {
        let snap = self.snapshot();
        let mut output = String::new();

        // Entity metrics
        output.push_str("# HELP zeroclaw_graph_entities_created_total Total entities created\n");
        output.push_str("# TYPE zeroclaw_graph_entities_created_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_entities_created_total {}\n",
            snap.entities_created
        ));

        output.push_str("# HELP zeroclaw_graph_entities_updated_total Total entities updated\n");
        output.push_str("# TYPE zeroclaw_graph_entities_updated_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_entities_updated_total {}\n",
            snap.entities_updated
        ));

        output.push_str("# HELP zeroclaw_graph_entities_deleted_total Total entities deleted\n");
        output.push_str("# TYPE zeroclaw_graph_entities_deleted_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_entities_deleted_total {}\n",
            snap.entities_deleted
        ));

        // Relation metrics
        output.push_str("# HELP zeroclaw_graph_relations_created_total Total relations created\n");
        output.push_str("# TYPE zeroclaw_graph_relations_created_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_relations_created_total {}\n",
            snap.relations_created
        ));

        // Query metrics
        output.push_str("# HELP zeroclaw_graph_queries_total Total queries executed\n");
        output.push_str("# TYPE zeroclaw_graph_queries_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_queries_total{{status=\"success\"}} {}\n",
            snap.queries_executed
        ));
        output.push_str(&format!(
            "zeroclaw_graph_queries_total{{status=\"failed\"}} {}\n",
            snap.queries_failed
        ));

        output.push_str(
            "# HELP zeroclaw_graph_query_latency_ms Average query latency in milliseconds\n",
        );
        output.push_str("# TYPE zeroclaw_graph_query_latency_ms gauge\n");
        output.push_str(&format!(
            "zeroclaw_graph_query_latency_ms {:.2}\n",
            snap.avg_query_latency_ms
        ));

        // Extraction metrics
        output.push_str("# HELP zeroclaw_graph_extractions_total Total extractions performed\n");
        output.push_str("# TYPE zeroclaw_graph_extractions_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_extractions_total{{status=\"success\"}} {}\n",
            snap.extractions_performed
        ));
        output.push_str(&format!(
            "zeroclaw_graph_extractions_total{{status=\"failed\"}} {}\n",
            snap.extractions_failed
        ));

        // Graph-RAG metrics
        output.push_str("# HELP zeroclaw_graph_rag_queries_total Total graph-RAG queries\n");
        output.push_str("# TYPE zeroclaw_graph_rag_queries_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_rag_queries_total {}\n",
            snap.graph_rag_queries
        ));

        output.push_str(
            "# HELP zeroclaw_graph_rag_seed_hits_total Total seed entities from graph-RAG\n",
        );
        output.push_str("# TYPE zeroclaw_graph_rag_seed_hits_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_rag_seed_hits_total {}\n",
            snap.graph_rag_seed_hits
        ));

        output.push_str(
            "# HELP zeroclaw_graph_rag_bfs_hits_total Total BFS-expanded entities from graph-RAG\n",
        );
        output.push_str("# TYPE zeroclaw_graph_rag_bfs_hits_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_rag_bfs_hits_total {}\n",
            snap.graph_rag_bfs_hits
        ));

        // Plan metrics
        output.push_str("# HELP zeroclaw_graph_plans_total Total plans created\n");
        output.push_str("# TYPE zeroclaw_graph_plans_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_plans_total {}\n",
            snap.plans_created
        ));

        output.push_str("# HELP zeroclaw_graph_plans_completed_total Total plans completed\n");
        output.push_str("# TYPE zeroclaw_graph_plans_completed_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_plans_completed_total{{status=\"success\"}} {}\n",
            snap.plans_completed
        ));
        output.push_str(&format!(
            "zeroclaw_graph_plans_completed_total{{status=\"failed\"}} {}\n",
            snap.plans_failed
        ));

        // Action metrics
        output.push_str("# HELP zeroclaw_graph_actions_total Total plan actions executed\n");
        output.push_str("# TYPE zeroclaw_graph_actions_total counter\n");
        output.push_str(&format!(
            "zeroclaw_graph_actions_total{{status=\"success\"}} {}\n",
            snap.actions_executed - snap.actions_failed
        ));
        output.push_str(&format!(
            "zeroclaw_graph_actions_total{{status=\"failed\"}} {}\n",
            snap.actions_failed
        ));

        output
    }
}

/// Snapshot of graph metrics.
#[derive(Debug, Clone, Default)]
pub struct MetricsSnapshot {
    pub entities_created: u64,
    pub entities_updated: u64,
    pub entities_deleted: u64,
    pub relations_created: u64,
    pub relations_deleted: u64,
    pub queries_executed: u64,
    pub queries_failed: u64,
    pub avg_query_latency_ms: f64,
    pub extractions_performed: u64,
    pub extractions_failed: u64,
    pub avg_extraction_latency_ms: f64,
    pub graph_rag_queries: u64,
    pub graph_rag_seed_hits: u64,
    pub graph_rag_bfs_hits: u64,
    pub avg_graph_rag_latency_ms: f64,
    pub plans_created: u64,
    pub plans_completed: u64,
    pub plans_failed: u64,
    pub actions_executed: u64,
    pub actions_failed: u64,
    pub avg_action_latency_ms: f64,
}

impl MetricsSnapshot {
    /// Convert to JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "entities": {
                "created": self.entities_created,
                "updated": self.entities_updated,
                "deleted": self.entities_deleted,
            },
            "relations": {
                "created": self.relations_created,
                "deleted": self.relations_deleted,
            },
            "queries": {
                "executed": self.queries_executed,
                "failed": self.queries_failed,
                "avg_latency_ms": self.avg_query_latency_ms,
            },
            "extractions": {
                "performed": self.extractions_performed,
                "failed": self.extractions_failed,
                "avg_latency_ms": self.avg_extraction_latency_ms,
            },
            "graph_rag": {
                "queries": self.graph_rag_queries,
                "seed_hits": self.graph_rag_seed_hits,
                "bfs_hits": self.graph_rag_bfs_hits,
                "avg_latency_ms": self.avg_graph_rag_latency_ms,
            },
            "plans": {
                "created": self.plans_created,
                "completed": self.plans_completed,
                "failed": self.plans_failed,
            },
            "actions": {
                "executed": self.actions_executed,
                "failed": self.actions_failed,
                "avg_latency_ms": self.avg_action_latency_ms,
            },
        })
    }
}

/// Tracing utilities for graph operations.
pub struct GraphTracing;

impl GraphTracing {
    /// Create a span for a graph query.
    #[inline]
    pub fn query_span(query_type: &str) -> tracing::Span {
        span!(Level::INFO, "graph_query", query_type = query_type)
    }

    /// Create a span for entity extraction.
    #[inline]
    pub fn extraction_span(source: &str) -> tracing::Span {
        span!(Level::INFO, "graph_extraction", source = source)
    }

    /// Create a span for plan execution.
    #[inline]
    pub fn plan_span(plan_id: &str, plan_name: &str) -> tracing::Span {
        span!(
            Level::INFO,
            "graph_plan",
            plan_id = plan_id,
            plan_name = plan_name
        )
    }

    /// Create a span for action execution.
    #[inline]
    pub fn action_span(action_id: &str, tool_name: &str) -> tracing::Span {
        span!(
            Level::DEBUG,
            "graph_action",
            action_id = action_id,
            tool_name = tool_name
        )
    }

    /// Log a query execution.
    pub fn log_query(query_type: &str, duration: Duration, success: bool) {
        if success {
            debug!(
                query_type = query_type,
                duration_ms = duration.as_millis(),
                "Graph query executed"
            );
        } else {
            tracing::warn!(
                query_type = query_type,
                duration_ms = duration.as_millis(),
                "Graph query failed"
            );
        }
    }

    /// Log an extraction.
    pub fn log_extraction(source: &str, entity_count: usize, duration: Duration) {
        info!(
            source = source,
            entity_count = entity_count,
            duration_ms = duration.as_millis(),
            "Entity extraction completed"
        );
    }

    /// Log plan progress.
    pub fn log_plan_progress(plan_id: &str, completed: usize, total: usize) {
        info!(
            plan_id = plan_id,
            completed = completed,
            total = total,
            progress_pct = (completed as f64 / total as f64 * 100.0) as u32,
            "Plan execution progress"
        );
    }
}

/// Timer for measuring operation duration.
pub struct OperationTimer {
    start: Instant,
    operation: String,
}

impl OperationTimer {
    /// Start a new timer.
    pub fn start(operation: impl Into<String>) -> Self {
        Self {
            start: Instant::now(),
            operation: operation.into(),
        }
    }

    /// Get elapsed duration.
    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    /// Finish and log the operation.
    pub fn finish(self) -> Duration {
        let duration = self.elapsed();
        debug!(
            operation = %self.operation,
            duration_ms = duration.as_millis(),
            "Operation completed"
        );
        duration
    }

    /// Finish with a custom message.
    pub fn finish_with_message(self, message: &str) -> Duration {
        let duration = self.elapsed();
        debug!(
            operation = %self.operation,
            duration_ms = duration.as_millis(),
            message = message,
            "Operation completed"
        );
        duration
    }
}

/// Global metrics instance for the graph subsystem.
static GRAPH_METRICS: std::sync::OnceLock<Arc<GraphMetrics>> = std::sync::OnceLock::new();

/// Get the global graph metrics instance.
pub fn global_metrics() -> Arc<GraphMetrics> {
    GRAPH_METRICS
        .get_or_init(|| Arc::new(GraphMetrics::new()))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_basic_operations() {
        let metrics = GraphMetrics::new();

        metrics.record_entity_created();
        metrics.record_entity_created();
        metrics.record_relation_created();

        let snap = metrics.snapshot();
        assert_eq!(snap.entities_created, 2);
        assert_eq!(snap.relations_created, 1);
    }

    #[test]
    fn metrics_query_latency() {
        let metrics = GraphMetrics::new();

        metrics.record_query_success(Duration::from_millis(100));
        metrics.record_query_success(Duration::from_millis(200));

        let snap = metrics.snapshot();
        assert_eq!(snap.queries_executed, 2);
        assert!(snap.avg_query_latency_ms > 0.0);
    }

    #[test]
    fn metrics_prometheus_format() {
        let metrics = GraphMetrics::new();
        metrics.record_entity_created();
        metrics.record_query_success(Duration::from_millis(50));

        let prom = metrics.to_prometheus();
        assert!(prom.contains("zeroclaw_graph_entities_created_total 1"));
        assert!(prom.contains("zeroclaw_graph_queries_total"));
    }

    #[test]
    fn metrics_snapshot_to_json() {
        let metrics = GraphMetrics::new();
        metrics.record_plan_created();
        metrics.record_plan_completed(true);

        let snap = metrics.snapshot();
        let json = snap.to_json();

        assert_eq!(json["plans"]["created"], 1);
        assert_eq!(json["plans"]["completed"], 1);
    }

    #[test]
    fn operation_timer() {
        let timer = OperationTimer::start("test_op");
        std::thread::sleep(Duration::from_millis(10));
        let duration = timer.finish();
        assert!(duration.as_millis() >= 10);
    }
}
