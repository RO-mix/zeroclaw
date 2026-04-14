//! gRPC client for Grafeo GWP protocol.
//!
//! This module provides a tonic-based gRPC client for communicating with
//! Grafeo servers using the GWP (Grafeo Wire Protocol).
//!
//! Enabled with the `graph-grpc` feature flag.

#[cfg(feature = "graph-grpc")]
use tonic::transport::Channel;

use super::config_traits::GrafeoConfigSnapshot;
use super::error::{GraphError, GraphResult};

/// gRPC client for Grafeo GWP protocol.
///
/// This client provides native gRPC communication with Grafeo servers,
/// offering better performance than the REST fallback.
#[cfg(feature = "graph-grpc")]
pub struct GrpcGrafeoClient {
    config: GrafeoConfigSnapshot,
    channel: Channel,
}

#[cfg(feature = "graph-grpc")]
impl GrpcGrafeoClient {
    /// Connect to a Grafeo server using gRPC.
    ///
    /// The URL should be in the format `grpc://host:port`.
    pub async fn connect(config: GrafeoConfigSnapshot) -> GraphResult<Self> {
        if !config.enabled {
            return Err(GraphError::NotEnabled);
        }

        // Convert grpc:// to http:// for tonic
        let url = config.url.replace("grpc://", "http://");

        let channel = Channel::from_shared(url.clone())
            .map_err(|e| GraphError::connection(format!("Invalid URL: {e}")))?
            .connect()
            .await
            .map_err(|e| GraphError::connection(format!("Failed to connect: {e}")))?;

        tracing::info!(url = %url, "Connected to Grafeo via gRPC");

        Ok(Self { config, channel })
    }

    /// Get the underlying channel for custom service calls.
    pub fn channel(&self) -> &Channel {
        &self.channel
    }

    /// Get the configuration snapshot.
    pub fn config(&self) -> &GrafeoConfigSnapshot {
        &self.config
    }

    /// Execute a Cypher query via gRPC.
    ///
    /// This method sends a Cypher query to the Grafeo server and returns
    /// the result as JSON. The actual implementation depends on the
    /// Grafeo GWP protocol specification.
    pub async fn execute_cypher(
        &self,
        query: &str,
        params: Option<serde_json::Value>,
    ) -> GraphResult<serde_json::Value> {
        // TODO: Implement actual GWP protocol when proto definitions are available.
        // For now, we use a simple HTTP/2 request format that Grafeo's gRPC gateway accepts.
        //
        // The GWP protocol typically uses:
        // - CypherRequest message with query string and parameters
        // - CypherResponse message with results array
        //
        // When proto files are available, generate the client with tonic-build.

        let params_json = super::grafeo_params::encode_cypher_params(params.as_ref());
        let request = GwpCypherRequest {
            query: query.to_string(),
            params: params_json,
            database: self.config.namespace.clone(),
        };

        // For now, fall back to HTTP/2 JSON-over-gRPC pattern
        // This is a common pattern for gRPC services that also support JSON
        let client = reqwest::Client::new();
        let url = format!(
            "{}/grafeo.v1.CypherService/Execute",
            self.config.url.replace("grpc://", "http://")
        );

        let resp = client
            .post(&url)
            .header("content-type", "application/json")
            .json(&request)
            .send()
            .await
            .map_err(|e| GraphError::query(format!("gRPC request failed: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(GraphError::query(format!("gRPC error {status}: {text}")));
        }

        let result: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| GraphError::query(format!("Failed to parse response: {e}")))?;

        Ok(result)
    }

    /// Health check via gRPC.
    pub async fn health_check(&self) -> GraphResult<bool> {
        match self.execute_cypher("RETURN 1 as health", None).await {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::warn!("gRPC health check failed: {}", e);
                Ok(false)
            }
        }
    }
}

/// Cypher request for GWP protocol.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct GwpCypherRequest {
    query: String,
    params: serde_json::Value,
    database: String,
}

/// Stub implementation when graph-grpc feature is disabled.
#[cfg(not(feature = "graph-grpc"))]
pub struct GrpcGrafeoClient {
    _private: (),
}

#[cfg(not(feature = "graph-grpc"))]
impl GrpcGrafeoClient {
    /// Stub: gRPC client requires the `graph-grpc` feature.
    pub async fn connect(_config: GrafeoConfigSnapshot) -> GraphResult<Self> {
        Err(GraphError::config(
            "gRPC client requires the 'graph-grpc' feature to be enabled",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gwp_request_serialization() {
        let request = GwpCypherRequest {
            query: "RETURN 1".to_string(),
            params: serde_json::json!({}),
            database: "default".to_string(),
        };

        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains("RETURN 1"));
        assert!(json.contains("default"));
    }

    #[cfg(not(feature = "graph-grpc"))]
    #[tokio::test]
    async fn connect_fails_without_feature() {
        let config = GrafeoConfigSnapshot {
            enabled: true,
            url: "grpc://localhost:7688".to_string(),
            namespace: "default".to_string(),
        };

        let result = GrpcGrafeoClient::connect(config).await;
        assert!(result.is_err());
    }
}
