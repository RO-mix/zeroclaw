//! Structured JSON logging helpers (Universal AI Stack P4).
//!
//! Provides utilities for machine-parseable log output that agents
//! can use for self-debugging and observability.

use serde::Serialize;
use tracing::{info, warn};

/// A structured log event for agent observability.
#[derive(Debug, Clone, Serialize)]
pub struct AgentLogEvent {
    /// Event type (e.g., "retrieval", "tool_call", "error").
    pub event_type: String,
    /// Human-readable message.
    pub message: String,
    /// Structured metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    /// Duration in milliseconds (if applicable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Timestamp.
    pub timestamp: String,
}

impl AgentLogEvent {
    /// Create a new log event.
    pub fn new(event_type: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            event_type: event_type.into(),
            message: message.into(),
            metadata: None,
            duration_ms: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Add metadata.
    #[must_use]
    pub fn with_metadata(mut self, metadata: serde_json::Value) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Add duration.
    #[must_use]
    pub fn with_duration(mut self, ms: u64) -> Self {
        self.duration_ms = Some(ms);
        self
    }

    /// Emit as JSON to tracing.
    pub fn emit(&self) {
        if let Ok(json) = serde_json::to_string(self) {
            info!(target: "agent_json", "{}", json);
        }
    }

    /// Emit as JSON warning.
    pub fn emit_warn(&self) {
        if let Ok(json) = serde_json::to_string(self) {
            warn!(target: "agent_json", "{}", json);
        }
    }
}

/// Log a retrieval operation.
pub fn log_retrieval(query: &str, results_count: usize, duration_ms: u64) {
    AgentLogEvent::new("retrieval", format!("Retrieved {} results", results_count))
        .with_metadata(serde_json::json!({
            "query": query,
            "results_count": results_count,
        }))
        .with_duration(duration_ms)
        .emit();
}

/// Log a tool call.
pub fn log_tool_call(tool_name: &str, success: bool, duration_ms: u64) {
    let msg = if success {
        format!("Tool '{}' succeeded", tool_name)
    } else {
        format!("Tool '{}' failed", tool_name)
    };

    let event = AgentLogEvent::new("tool_call", msg)
        .with_metadata(serde_json::json!({
            "tool": tool_name,
            "success": success,
        }))
        .with_duration(duration_ms);

    if success {
        event.emit();
    } else {
        event.emit_warn();
    }
}

/// Log an LLM call.
pub fn log_llm_call(
    model: &str,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    duration_ms: u64,
) {
    AgentLogEvent::new("llm_call", format!("LLM call to {}", model))
        .with_metadata(serde_json::json!({
            "model": model,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
        }))
        .with_duration(duration_ms)
        .emit();
}

/// Log an error with context.
pub fn log_error(error_type: &str, message: &str, context: Option<&str>) {
    AgentLogEvent::new("error", message)
        .with_metadata(serde_json::json!({
            "error_type": error_type,
            "context": context,
        }))
        .emit_warn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_log_event_serializes() {
        let event = AgentLogEvent::new("test", "Test message")
            .with_metadata(serde_json::json!({"key": "value"}))
            .with_duration(100);

        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("\"event_type\":\"test\""));
        assert!(json.contains("\"duration_ms\":100"));
    }
}
