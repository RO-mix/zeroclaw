//! Error types for the graph subsystem.

use thiserror::Error;

/// Result type for graph operations.
pub type GraphResult<T> = Result<T, GraphError>;

/// Errors that can occur in the graph subsystem.
#[derive(Error, Debug)]
pub enum GraphError {
    #[error("Grafeo connection error: {0}")]
    Connection(String),

    #[error("Grafeo query error: {0}")]
    Query(String),

    #[error("Schema error: {0}")]
    Schema(String),

    #[error("Entity extraction error: {0}")]
    Extraction(String),

    #[error("Planner error: {0}")]
    Planner(String),

    #[error("Checkpoint error: {0}")]
    Checkpoint(String),

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Graph subsystem not enabled")]
    NotEnabled,

    #[error("Entity not found: {0}")]
    NotFound(String),

    #[error("Invalid operation: {0}")]
    InvalidOperation(String),

    #[error("Service offline: {0}")]
    Offline(String),
}

impl GraphError {
    pub fn connection(msg: impl Into<String>) -> Self {
        Self::Connection(msg.into())
    }

    pub fn query(msg: impl Into<String>) -> Self {
        Self::Query(msg.into())
    }

    pub fn schema(msg: impl Into<String>) -> Self {
        Self::Schema(msg.into())
    }

    pub fn extraction(msg: impl Into<String>) -> Self {
        Self::Extraction(msg.into())
    }

    pub fn planner(msg: impl Into<String>) -> Self {
        Self::Planner(msg.into())
    }

    pub fn checkpoint(msg: impl Into<String>) -> Self {
        Self::Checkpoint(msg.into())
    }

    pub fn config(msg: impl Into<String>) -> Self {
        Self::Config(msg.into())
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    pub fn invalid_operation(msg: impl Into<String>) -> Self {
        Self::InvalidOperation(msg.into())
    }

    pub fn offline(msg: impl Into<String>) -> Self {
        Self::Offline(msg.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display() {
        let err = GraphError::connection("failed to connect");
        assert_eq!(
            err.to_string(),
            "Grafeo connection error: failed to connect"
        );

        let err = GraphError::query("invalid cypher");
        assert_eq!(err.to_string(), "Grafeo query error: invalid cypher");

        let err = GraphError::NotEnabled;
        assert_eq!(err.to_string(), "Graph subsystem not enabled");
    }

    #[test]
    fn error_constructors() {
        let err = GraphError::schema("missing field");
        assert!(matches!(err, GraphError::Schema(_)));

        let err = GraphError::planner("max depth exceeded");
        assert!(matches!(err, GraphError::Planner(_)));
    }
}
