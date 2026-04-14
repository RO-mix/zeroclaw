//! Sidecar: gRPC `QueryDecomposition` only (Rust-native decomposition JSON).
//!
//! Usage: `zeroclaw-query-decomposition [BIND_ADDR]` (default `127.0.0.1:50056`).
//! Requires `--features graph-grpc`.

use std::net::SocketAddr;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let addr: SocketAddr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:50056".to_string())
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid bind address: {e}"))?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    tracing::info!(%addr, "zeroclaw-query-decomposition listening (QueryDecomposition gRPC)");
    zeroclaw::query::grpc::serve(addr).await
}
