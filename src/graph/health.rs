//! Health monitoring and graceful degradation for the graph subsystem.
//!
//! Provides service health checks and offline queue for operations
//! when Grafeo or other services are unavailable.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::graph::error::{GraphError, GraphResult};

/// Health status of a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceHealth {
    /// Service is healthy and responding.
    Healthy,
    /// Service is degraded (slow or partial failures).
    Degraded,
    /// Service is unhealthy/unavailable.
    Unhealthy,
    /// Health status is unknown (not yet checked).
    Unknown,
}

impl Default for ServiceHealth {
    fn default() -> Self {
        Self::Unknown
    }
}

impl std::fmt::Display for ServiceHealth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Healthy => write!(f, "healthy"),
            Self::Degraded => write!(f, "degraded"),
            Self::Unhealthy => write!(f, "unhealthy"),
            Self::Unknown => write!(f, "unknown"),
        }
    }
}

/// Service health check result.
#[derive(Debug, Clone)]
pub struct HealthCheckResult {
    /// Service name.
    pub service: String,
    /// Health status.
    pub status: ServiceHealth,
    /// Response time (if available).
    pub response_time: Option<Duration>,
    /// Error message (if unhealthy).
    pub error: Option<String>,
    /// Timestamp of the check.
    pub checked_at: chrono::DateTime<chrono::Utc>,
}

/// Health monitor for graph services.
pub struct HealthMonitor {
    /// Grafeo health status.
    grafeo_healthy: AtomicBool,
    /// Last Grafeo check time (unix millis).
    grafeo_last_check: AtomicU64,
    /// Consecutive failure count.
    consecutive_failures: AtomicU64,
    /// Health check interval.
    check_interval: Duration,
    /// Failure threshold before marking unhealthy.
    failure_threshold: u64,
    /// Recovery threshold before marking healthy again.
    recovery_threshold: u64,
}

impl Default for HealthMonitor {
    fn default() -> Self {
        Self::new(Duration::from_secs(30), 3, 2)
    }
}

impl HealthMonitor {
    /// Create a new health monitor.
    pub fn new(check_interval: Duration, failure_threshold: u64, recovery_threshold: u64) -> Self {
        Self {
            grafeo_healthy: AtomicBool::new(true),
            grafeo_last_check: AtomicU64::new(0),
            consecutive_failures: AtomicU64::new(0),
            check_interval,
            failure_threshold,
            recovery_threshold,
        }
    }

    /// Check if Grafeo is considered healthy.
    pub fn is_grafeo_healthy(&self) -> bool {
        self.grafeo_healthy.load(Ordering::Relaxed)
    }

    /// Record a successful Grafeo operation.
    pub fn record_success(&self) {
        let failures = self.consecutive_failures.load(Ordering::Relaxed);
        if failures > 0 {
            let new_failures = failures.saturating_sub(1);
            self.consecutive_failures
                .store(new_failures, Ordering::Relaxed);

            if new_failures == 0 && !self.grafeo_healthy.load(Ordering::Relaxed) {
                info!("Grafeo service recovered");
                self.grafeo_healthy.store(true, Ordering::Relaxed);
            }
        }

        self.grafeo_last_check.store(
            chrono::Utc::now().timestamp_millis() as u64,
            Ordering::Relaxed,
        );
    }

    /// Record a failed Grafeo operation.
    pub fn record_failure(&self, error: &str) {
        let failures = self.consecutive_failures.fetch_add(1, Ordering::Relaxed) + 1;

        if failures >= self.failure_threshold && self.grafeo_healthy.load(Ordering::Relaxed) {
            warn!(
                failures,
                threshold = self.failure_threshold,
                error,
                "Grafeo service marked unhealthy"
            );
            self.grafeo_healthy.store(false, Ordering::Relaxed);
        }

        self.grafeo_last_check.store(
            chrono::Utc::now().timestamp_millis() as u64,
            Ordering::Relaxed,
        );
    }

    /// Get the current health status.
    pub fn status(&self) -> HealthCheckResult {
        let healthy = self.grafeo_healthy.load(Ordering::Relaxed);
        let failures = self.consecutive_failures.load(Ordering::Relaxed);
        let last_check = self.grafeo_last_check.load(Ordering::Relaxed);

        let status = if last_check == 0 {
            ServiceHealth::Unknown
        } else if healthy {
            if failures > 0 {
                ServiceHealth::Degraded
            } else {
                ServiceHealth::Healthy
            }
        } else {
            ServiceHealth::Unhealthy
        };

        HealthCheckResult {
            service: "grafeo".to_string(),
            status,
            response_time: None,
            error: if !healthy {
                Some(format!("{} consecutive failures", failures))
            } else {
                None
            },
            checked_at: chrono::Utc::now(),
        }
    }

    /// Check if enough time has passed for a new health check.
    pub fn should_check(&self) -> bool {
        let last_check = self.grafeo_last_check.load(Ordering::Relaxed);
        if last_check == 0 {
            return true;
        }

        let now = chrono::Utc::now().timestamp_millis() as u64;
        now.saturating_sub(last_check) >= self.check_interval.as_millis() as u64
    }
}

/// Queued operation for offline processing.
#[derive(Debug, Clone)]
pub struct QueuedOperation {
    /// Unique operation ID.
    pub id: String,
    /// Operation type.
    pub operation: OperationType,
    /// Operation payload.
    pub payload: serde_json::Value,
    /// When the operation was queued.
    pub queued_at: chrono::DateTime<chrono::Utc>,
    /// Number of retry attempts.
    pub retry_count: u32,
}

/// Types of operations that can be queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationType {
    /// Store an entity.
    StoreEntity,
    /// Store a relation.
    StoreRelation,
    /// Execute a Cypher query.
    ExecuteCypher,
    /// Index a document.
    IndexDocument,
}

impl std::fmt::Display for OperationType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StoreEntity => write!(f, "store_entity"),
            Self::StoreRelation => write!(f, "store_relation"),
            Self::ExecuteCypher => write!(f, "execute_cypher"),
            Self::IndexDocument => write!(f, "index_document"),
        }
    }
}

/// Offline queue for operations when services are unavailable.
pub struct OfflineQueue {
    /// Queued operations.
    queue: RwLock<VecDeque<QueuedOperation>>,
    /// Maximum queue size.
    max_size: usize,
    /// Maximum retry attempts.
    max_retries: u32,
}

impl Default for OfflineQueue {
    fn default() -> Self {
        Self::new(1000, 3)
    }
}

impl OfflineQueue {
    /// Create a new offline queue.
    pub fn new(max_size: usize, max_retries: u32) -> Self {
        Self {
            queue: RwLock::new(VecDeque::new()),
            max_size,
            max_retries,
        }
    }

    /// Enqueue an operation for later processing.
    pub async fn enqueue(
        &self,
        operation: OperationType,
        payload: serde_json::Value,
    ) -> GraphResult<String> {
        let mut queue = self.queue.write().await;

        if queue.len() >= self.max_size {
            return Err(GraphError::offline("Offline queue is full"));
        }

        let id = uuid::Uuid::new_v4().to_string();
        let op = QueuedOperation {
            id: id.clone(),
            operation,
            payload,
            queued_at: chrono::Utc::now(),
            retry_count: 0,
        };

        queue.push_back(op);
        debug!(id = %id, queue_size = queue.len(), "Operation queued for offline processing");

        Ok(id)
    }

    /// Dequeue the next operation for processing.
    pub async fn dequeue(&self) -> Option<QueuedOperation> {
        let mut queue = self.queue.write().await;
        queue.pop_front()
    }

    /// Re-queue a failed operation (with incremented retry count).
    pub async fn requeue(&self, mut op: QueuedOperation) -> GraphResult<()> {
        op.retry_count += 1;

        if op.retry_count > self.max_retries {
            warn!(
                id = %op.id,
                retries = op.retry_count,
                "Operation exceeded max retries, dropping"
            );
            return Err(GraphError::offline("Max retries exceeded"));
        }

        let mut queue = self.queue.write().await;
        queue.push_back(op);
        Ok(())
    }

    /// Get the current queue size.
    pub async fn size(&self) -> usize {
        self.queue.read().await.len()
    }

    /// Check if the queue is empty.
    pub async fn is_empty(&self) -> bool {
        self.queue.read().await.is_empty()
    }

    /// Get queue statistics.
    pub async fn stats(&self) -> QueueStats {
        let queue = self.queue.read().await;
        let mut stats = QueueStats {
            total: queue.len(),
            by_type: std::collections::HashMap::new(),
            oldest_age: None,
        };

        for op in queue.iter() {
            *stats.by_type.entry(op.operation.to_string()).or_insert(0) += 1;
        }

        if let Some(oldest) = queue.front() {
            let age = chrono::Utc::now()
                .signed_duration_since(oldest.queued_at)
                .num_seconds();
            stats.oldest_age = Some(age as u64);
        }

        stats
    }
}

/// Queue statistics.
#[derive(Debug, Clone)]
pub struct QueueStats {
    /// Total operations in queue.
    pub total: usize,
    /// Operations by type.
    pub by_type: std::collections::HashMap<String, usize>,
    /// Age of oldest operation in seconds.
    pub oldest_age: Option<u64>,
}

/// Graceful degradation wrapper for graph operations.
pub struct GracefulDegradation {
    /// Health monitor.
    health: Arc<HealthMonitor>,
    /// Offline queue.
    queue: Arc<OfflineQueue>,
    /// Whether to queue operations when offline.
    queue_when_offline: bool,
}

impl GracefulDegradation {
    /// Create a new graceful degradation wrapper.
    pub fn new(
        health: Arc<HealthMonitor>,
        queue: Arc<OfflineQueue>,
        queue_when_offline: bool,
    ) -> Self {
        Self {
            health,
            queue,
            queue_when_offline,
        }
    }

    /// Execute an operation with graceful degradation.
    ///
    /// If the service is healthy, executes the operation directly.
    /// If unhealthy and queueing is enabled, queues the operation.
    /// Otherwise, returns an error.
    pub async fn execute<F, T>(
        &self,
        operation: OperationType,
        payload: serde_json::Value,
        f: F,
    ) -> GraphResult<T>
    where
        F: std::future::Future<Output = GraphResult<T>>,
    {
        if self.health.is_grafeo_healthy() {
            match f.await {
                Ok(result) => {
                    self.health.record_success();
                    Ok(result)
                }
                Err(e) => {
                    self.health.record_failure(&e.to_string());

                    // If we just became unhealthy and queueing is enabled, queue the operation
                    if self.queue_when_offline && !self.health.is_grafeo_healthy() {
                        let id = self.queue.enqueue(operation, payload).await?;
                        Err(GraphError::offline(format!(
                            "Operation queued for later processing (id: {id})"
                        )))
                    } else {
                        Err(e)
                    }
                }
            }
        } else if self.queue_when_offline {
            let id = self.queue.enqueue(operation, payload).await?;
            Err(GraphError::offline(format!(
                "Service unavailable, operation queued (id: {id})"
            )))
        } else {
            Err(GraphError::offline("Service unavailable"))
        }
    }

    /// Process queued operations.
    pub async fn process_queue<F, Fut>(&self, mut processor: F) -> usize
    where
        F: FnMut(QueuedOperation) -> Fut,
        Fut: std::future::Future<Output = GraphResult<()>>,
    {
        if !self.health.is_grafeo_healthy() {
            return 0;
        }

        let mut processed = 0;
        while let Some(op) = self.queue.dequeue().await {
            match processor(op.clone()).await {
                Ok(()) => {
                    processed += 1;
                    self.health.record_success();
                }
                Err(e) => {
                    self.health.record_failure(&e.to_string());

                    // Re-queue if service became unhealthy
                    if !self.health.is_grafeo_healthy() {
                        let _ = self.queue.requeue(op).await;
                        break;
                    }
                }
            }
        }

        if processed > 0 {
            info!(processed, "Processed queued operations");
        }

        processed
    }

    /// Get combined health and queue status.
    pub async fn status(&self) -> DegradationStatus {
        DegradationStatus {
            health: self.health.status(),
            queue_size: self.queue.size().await,
            queue_stats: self.queue.stats().await,
        }
    }
}

/// Combined degradation status.
#[derive(Debug, Clone)]
pub struct DegradationStatus {
    /// Service health.
    pub health: HealthCheckResult,
    /// Current queue size.
    pub queue_size: usize,
    /// Queue statistics.
    pub queue_stats: QueueStats,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_monitor_starts_healthy() {
        let monitor = HealthMonitor::default();
        assert!(monitor.is_grafeo_healthy());
    }

    #[test]
    fn health_monitor_tracks_failures() {
        let monitor = HealthMonitor::new(Duration::from_secs(30), 3, 2);

        // First two failures don't mark unhealthy
        monitor.record_failure("error 1");
        assert!(monitor.is_grafeo_healthy());

        monitor.record_failure("error 2");
        assert!(monitor.is_grafeo_healthy());

        // Third failure marks unhealthy
        monitor.record_failure("error 3");
        assert!(!monitor.is_grafeo_healthy());
    }

    #[test]
    fn health_monitor_recovers() {
        let monitor = HealthMonitor::new(Duration::from_secs(30), 2, 2);

        // Mark unhealthy
        monitor.record_failure("error 1");
        monitor.record_failure("error 2");
        assert!(!monitor.is_grafeo_healthy());

        // Recover
        monitor.record_success();
        assert!(!monitor.is_grafeo_healthy()); // Still unhealthy (1 failure left)

        monitor.record_success();
        assert!(monitor.is_grafeo_healthy()); // Now healthy
    }

    #[tokio::test]
    async fn offline_queue_basic_operations() {
        let queue = OfflineQueue::new(10, 3);

        // Enqueue
        let id = queue
            .enqueue(
                OperationType::StoreEntity,
                serde_json::json!({"test": true}),
            )
            .await
            .unwrap();
        assert!(!id.is_empty());
        assert_eq!(queue.size().await, 1);

        // Dequeue
        let op = queue.dequeue().await.unwrap();
        assert_eq!(op.id, id);
        assert_eq!(op.operation, OperationType::StoreEntity);
        assert!(queue.is_empty().await);
    }

    #[tokio::test]
    async fn offline_queue_respects_max_size() {
        let queue = OfflineQueue::new(2, 3);

        queue
            .enqueue(OperationType::StoreEntity, serde_json::json!({}))
            .await
            .unwrap();
        queue
            .enqueue(OperationType::StoreEntity, serde_json::json!({}))
            .await
            .unwrap();

        // Third should fail
        let result = queue
            .enqueue(OperationType::StoreEntity, serde_json::json!({}))
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn offline_queue_requeue_increments_retry() {
        let queue = OfflineQueue::new(10, 3);

        queue
            .enqueue(OperationType::StoreEntity, serde_json::json!({}))
            .await
            .unwrap();

        let op = queue.dequeue().await.unwrap();
        assert_eq!(op.retry_count, 0);

        queue.requeue(op).await.unwrap();

        let op2 = queue.dequeue().await.unwrap();
        assert_eq!(op2.retry_count, 1);
    }
}
