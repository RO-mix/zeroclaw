//! Background sync manager for Grafeo.
//!
//! Periodically checks Grafeo availability and replays queued operations.

use super::offline::{OfflineOperation, OfflineQueue, SyncReport};
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Background sync manager for Grafeo.
///
/// Periodically checks if Grafeo is available and syncs pending operations.
pub struct GrafeoSyncManager {
    offline_queue: Arc<OfflineQueue>,
    grafeo_url: String,
    check_interval: Duration,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

impl GrafeoSyncManager {
    /// Create a new sync manager.
    pub fn new(
        offline_queue: Arc<OfflineQueue>,
        grafeo_url: impl Into<String>,
        check_interval: Duration,
    ) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        Self {
            offline_queue,
            grafeo_url: grafeo_url.into(),
            check_interval,
            shutdown_tx,
            shutdown_rx,
        }
    }

    /// Start the background sync task.
    pub fn spawn(self) -> (JoinHandle<()>, SyncHandle) {
        let _shutdown_rx = self.shutdown_rx.clone();
        let shutdown_tx = self.shutdown_tx.clone();

        let handle = tokio::spawn(async move {
            self.run_loop().await;
        });

        (handle, SyncHandle { shutdown_tx })
    }

    /// Run the sync loop.
    async fn run_loop(mut self) {
        tracing::info!(
            interval_secs = self.check_interval.as_secs(),
            "Starting Grafeo sync manager"
        );

        loop {
            tokio::select! {
                _ = tokio::time::sleep(self.check_interval) => {
                    if self.offline_queue.has_pending() {
                        if let Err(e) = self.try_sync().await {
                            tracing::warn!(error = %e, "Grafeo sync failed, will retry");
                        }
                    }
                }
                _ = self.shutdown_rx.changed() => {
                    if *self.shutdown_rx.borrow() {
                        tracing::info!("Grafeo sync manager shutting down");
                        break;
                    }
                }
            }
        }
    }

    /// Attempt to sync pending operations.
    async fn try_sync(&self) -> Result<()> {
        // Check Grafeo health
        if !self.check_grafeo_health().await {
            tracing::debug!("Grafeo not available, skipping sync");
            return Ok(());
        }

        let operations = self.offline_queue.read_all()?;
        if operations.is_empty() {
            return Ok(());
        }

        tracing::info!(
            count = operations.len(),
            "Syncing offline operations to Grafeo"
        );

        let report = self.replay_operations(&operations).await;

        if report.failed_count == 0 {
            self.offline_queue.clear()?;
            tracing::info!(
                synced = report.synced_count,
                "Grafeo sync completed successfully"
            );
        } else {
            tracing::warn!(
                synced = report.synced_count,
                failed = report.failed_count,
                "Grafeo sync partially failed"
            );
            // Don't clear queue if there were failures
        }

        Ok(())
    }

    /// Check if Grafeo is healthy.
    async fn check_grafeo_health(&self) -> bool {
        let client = reqwest::Client::new();
        let health_url = format!("{}/", self.grafeo_url.trim_end_matches('/'));

        match tokio::time::timeout(Duration::from_secs(5), client.get(&health_url).send()).await {
            Ok(Ok(resp)) => resp.status().is_success() || resp.status().as_u16() == 404,
            _ => false,
        }
    }

    /// Replay operations to Grafeo.
    async fn replay_operations(&self, operations: &[OfflineOperation]) -> SyncReport {
        let mut report = SyncReport::default();
        let client = reqwest::Client::new();

        for op in operations {
            match self.replay_single(&client, op).await {
                Ok(()) => report.synced_count += 1,
                Err(e) => {
                    report.failed_count += 1;
                    report.errors.push(e.to_string());
                }
            }
        }

        report
    }

    /// Replay a single operation.
    async fn replay_single(&self, client: &reqwest::Client, op: &OfflineOperation) -> Result<()> {
        let endpoint = format!("{}/db/data/cypher", self.grafeo_url.trim_end_matches('/'));

        let cypher = match op {
            OfflineOperation::CreateEntity {
                entity_id: _,
                entity_type,
                name: _,
                properties: _,
                subgraph,
                ..
            } => {
                let label = format!("sg_{}", subgraph);
                format!(
                    "MERGE (n:{}:{} {{id: $id}}) SET n.name = $name, n.properties = $props, n._subgraph = $subgraph",
                    entity_type, label
                )
            }
            OfflineOperation::CreateRelation {
                source_id: _,
                target_id: _,
                relation_type,
                properties: _,
                subgraph: _,
                ..
            } => {
                format!(
                    "MATCH (a {{id: $source}}), (b {{id: $target}}) MERGE (a)-[r:{} {{properties: $props}}]->(b)",
                    relation_type
                )
            }
            OfflineOperation::DeleteEntity { .. } => {
                "MATCH (n {id: $id}) DETACH DELETE n".to_string()
            }
            OfflineOperation::StoreDocument { subgraph, .. } => {
                let label = format!("sg_{}", subgraph);
                format!(
                    "MERGE (n:Document:{} {{key: $key}}) SET n.content = $content",
                    label
                )
            }
        };

        let params = match op {
            OfflineOperation::CreateEntity {
                entity_id,
                name,
                properties,
                subgraph,
                ..
            } => {
                serde_json::json!({
                    "id": entity_id,
                    "name": name,
                    "props": properties,
                    "subgraph": subgraph,
                })
            }
            OfflineOperation::CreateRelation {
                source_id,
                target_id,
                properties,
                ..
            } => {
                serde_json::json!({
                    "source": source_id,
                    "target": target_id,
                    "props": properties,
                })
            }
            OfflineOperation::DeleteEntity { entity_id, .. } => {
                serde_json::json!({ "id": entity_id })
            }
            OfflineOperation::StoreDocument { key, content, .. } => {
                serde_json::json!({
                    "key": key,
                    "content": content,
                })
            }
        };

        let body = serde_json::json!({
            "query": cypher,
            "params": params,
        });

        let resp = client
            .post(&endpoint)
            .json(&body)
            .timeout(Duration::from_secs(30))
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Grafeo returned {}: {}", status, text);
        }

        Ok(())
    }
}

/// Handle to control the sync manager.
pub struct SyncHandle {
    shutdown_tx: watch::Sender<bool>,
}

impl SyncHandle {
    /// Signal the sync manager to shut down.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_sync_manager_creation() {
        let tmp = TempDir::new().unwrap();
        let queue = Arc::new(OfflineQueue::new(tmp.path().join("offline.jsonl")));

        let mgr = GrafeoSyncManager::new(queue, "http://localhost:7474", Duration::from_secs(30));

        assert_eq!(mgr.grafeo_url, "http://localhost:7474");
        assert_eq!(mgr.check_interval, Duration::from_secs(30));
    }

    #[tokio::test]
    async fn test_sync_handle_shutdown() {
        let tmp = TempDir::new().unwrap();
        let queue = Arc::new(OfflineQueue::new(tmp.path().join("offline.jsonl")));

        let mgr =
            GrafeoSyncManager::new(queue, "http://localhost:7474", Duration::from_millis(100));

        let (handle, sync_handle) = mgr.spawn();

        // Give it a moment to start
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Shutdown
        sync_handle.shutdown();

        // Should complete quickly
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("Sync manager should shut down")
            .expect("Task should complete without panic");
    }
}
