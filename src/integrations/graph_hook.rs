//! Graph subsystem hook for agent lifecycle events.
//!
//! Provides automatic planner triggering, content indexing, and session distillation
//! through the HookHandler interface.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::OnceCell;
use tracing::{debug, info, warn};

use crate::channels::traits::ChannelMessage;
use crate::graph::config_traits::{
    GrafeoConfigProvider, GrafeoConfigSnapshot, GraphConfigProvider, GraphConfigSnapshot,
};
use crate::graph::planner::{PlannerAutoTrigger, TriggerRecommendation};
use crate::graph::runtime::GraphRuntime;
use crate::hooks::{HookHandler, HookResult};
use crate::tools::traits::ToolResult;

/// Graph subsystem hook handler.
///
/// Integrates the graph subsystem with the agent lifecycle:
/// - Analyzes task complexity and suggests/invokes planner
/// - Indexes tool results into the knowledge graph
/// - Consolidates session experiences (distillation)
///
/// Note: This hook does not use embedding providers to avoid binary/library
/// type conflicts. The GraphRuntime is initialized without embeddings.
/// For full embedding support, use the GraphRagTool directly.
pub struct GraphHook {
    graph_config: GraphConfigSnapshot,
    grafeo_config: GrafeoConfigSnapshot,
    workspace_dir: PathBuf,
    runtime: OnceCell<Arc<GraphRuntime>>,
    auto_trigger: PlannerAutoTrigger,
    current_session_id: std::sync::Mutex<Option<String>>,
}

impl GraphHook {
    /// Create a new GraphHook from config providers.
    ///
    /// Uses trait objects to avoid binary/library type conflicts.
    /// Note: Embedding provider is not supported in hooks due to type conflicts.
    pub fn new(
        graph_config: &dyn GraphConfigProvider,
        grafeo_config: &dyn GrafeoConfigProvider,
        workspace_dir: PathBuf,
    ) -> Self {
        let graph_snapshot = GraphConfigSnapshot::from_provider(graph_config);
        let grafeo_snapshot = GrafeoConfigSnapshot::from_provider(grafeo_config);

        let auto_trigger = PlannerAutoTrigger::from_view(&graph_snapshot.planner.auto_trigger);

        Self {
            graph_config: graph_snapshot,
            grafeo_config: grafeo_snapshot,
            workspace_dir,
            runtime: OnceCell::new(),
            auto_trigger,
            current_session_id: std::sync::Mutex::new(None),
        }
    }

    /// Create from snapshots directly.
    pub fn from_snapshots(
        graph_config: GraphConfigSnapshot,
        grafeo_config: GrafeoConfigSnapshot,
        workspace_dir: PathBuf,
    ) -> Self {
        let auto_trigger = PlannerAutoTrigger::from_view(&graph_config.planner.auto_trigger);

        Self {
            graph_config,
            grafeo_config,
            workspace_dir,
            runtime: OnceCell::new(),
            auto_trigger,
            current_session_id: std::sync::Mutex::new(None),
        }
    }

    /// Get or initialize the runtime.
    async fn get_runtime(&self) -> anyhow::Result<&Arc<GraphRuntime>> {
        self.runtime
            .get_or_try_init(|| async {
                let runtime = GraphRuntime::from_snapshots(
                    self.graph_config.clone(),
                    self.grafeo_config.clone(),
                    None, // No embedding provider in hooks to avoid type conflicts
                    &self.workspace_dir,
                )
                .await
                .map_err(|e| anyhow::anyhow!("Failed to initialize GraphRuntime: {}", e))?;

                // Initialize the runtime
                runtime
                    .initialize()
                    .await
                    .map_err(|e| anyhow::anyhow!("Failed to initialize runtime: {}", e))?;

                Ok(Arc::new(runtime))
            })
            .await
    }

    /// Set the current session ID for distillation.
    pub fn set_current_session(&self, session_id: &str) {
        let mut guard = self.current_session_id.lock().unwrap();
        *guard = Some(session_id.to_string());
    }

    /// Analyze task complexity and return planner recommendation.
    pub fn analyze_complexity(&self, task: &str) -> Option<String> {
        if !self.graph_config.planner.enabled {
            return None;
        }

        match self.auto_trigger.analyze(task) {
            Ok(result) => {
                if result.recommendation != TriggerRecommendation::NotNeeded {
                    Some(result.message)
                } else {
                    None
                }
            }
            Err(e) => {
                warn!("Complexity analysis failed: {}", e);
                None
            }
        }
    }

    /// Index a tool result into the knowledge graph.
    async fn index_tool_result(&self, tool_name: &str, result: &ToolResult) {
        if !self.graph_config.enabled || !self.graph_config.knowledge.enabled {
            return;
        }

        // Index significant tool results into the knowledge graph
        let indexable_tools = ["read_file", "search", "browser", "shell"];
        if !indexable_tools.contains(&tool_name) {
            return;
        }

        // Skip empty or error results
        if result.output.is_empty() || result.error.is_some() {
            return;
        }

        // Only index substantial content
        if result.output.len() < 100 {
            return;
        }

        debug!(
            tool = tool_name,
            result_len = result.output.len(),
            "Indexing tool result"
        );

        if let Ok(runtime) = self.get_runtime().await {
            let client = runtime.client();
            let session_id = self
                .current_session_id
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| "default".to_string());

            // Create a simple fact node for the tool result
            let query = r#"
                CREATE (f:Fact {
                    id: $id,
                    source: $source,
                    content_preview: $preview,
                    timestamp: datetime()
                })
                RETURN f.id
            "#;

            let params = serde_json::json!({
                "id": format!("fact-{}-{}", tool_name, uuid::Uuid::new_v4()),
                "source": format!("tool:{}", tool_name),
                "preview": result.output.chars().take(200).collect::<String>(),
            });

            if let Err(e) = client.execute_cypher(query, Some(params)).await {
                warn!("Failed to index tool result: {}", e);
            } else {
                info!(
                    tool = tool_name,
                    session = session_id,
                    "Indexed tool result"
                );
            }
        }
    }
}

#[async_trait]
impl HookHandler for GraphHook {
    fn name(&self) -> &str {
        "graph"
    }

    async fn on_message_received(&self, message: ChannelMessage) -> HookResult<ChannelMessage> {
        if !self.graph_config.enabled || !self.graph_config.planner.enabled {
            return HookResult::Continue(message);
        }

        // Analyze message complexity for planner hints
        if let Some(hint) = self.analyze_complexity(&message.content) {
            debug!(hint = %hint, "Planner recommendation for message");
            // The hint is logged for observability; actual planner invocation happens
            // through the PlannerTool when the agent decides to use it.
        }

        HookResult::Continue(message)
    }

    async fn on_after_tool_call(&self, tool: &str, result: &ToolResult, _duration: Duration) {
        self.index_tool_result(tool, result).await;
    }

    async fn on_session_end(&self, session_id: &str, _channel: &str) {
        if !self.graph_config.enabled || !self.graph_config.tasks.distillation_enabled {
            return;
        }

        info!(session_id, "Session ended, scheduling distillation");

        // Create a session summary node in the graph
        if let Ok(runtime) = self.get_runtime().await {
            let client = runtime.client();

            let query = r#"
                CREATE (s:SessionSummary {
                    id: $id,
                    session_id: $session_id,
                    ended_at: datetime(),
                    status: 'pending_distillation'
                })
                RETURN s.id
            "#;

            let params = serde_json::json!({
                "id": format!("session-{}", session_id),
                "session_id": session_id,
            });

            if let Err(e) = client.execute_cypher(query, Some(params)).await {
                warn!("Failed to create session summary: {}", e);
            } else {
                info!(session_id, "Created session summary for distillation");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_name() {
        let config = GraphConfigSnapshot::default();
        let grafeo = GrafeoConfigSnapshot::default();
        let hook = GraphHook::from_snapshots(config, grafeo, PathBuf::from("/tmp"));
        assert_eq!(hook.name(), "graph");
    }

    #[test]
    fn analyze_complexity_disabled_returns_none() {
        let mut config = GraphConfigSnapshot::default();
        config.planner.enabled = false;
        let grafeo = GrafeoConfigSnapshot::default();
        let hook = GraphHook::from_snapshots(config, grafeo, PathBuf::from("/tmp"));

        let result = hook.analyze_complexity("Do something complex");
        assert!(result.is_none());
    }
}
