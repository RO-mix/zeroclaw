//! gRPC `QueryDecomposition` service (tonic server) — optional sidecar for Python ingestion to delegate decomposition to Rust.
//!
//! When `INGEST_API_KEY` or `ZEROCLAW_INGEST_API_KEY` is set in the environment, clients must send
//! the same value in gRPC metadata as `x-api-key` (same semantics as the Ingestion Service). If no
//! key is configured, requests are accepted without metadata (local development only).

use crate::ingest::proto::ingestion::query_decomposition_server::{
    QueryDecomposition, QueryDecompositionServer,
};
use crate::ingest::proto::ingestion::{DecomposeRequest, DecomposeResponse};
use crate::query::decompose::QueryDecomposer;
use crate::query::json::decompose_result_to_json_string;
use std::net::SocketAddr;
use tonic::async_trait;
use tonic::metadata::MetadataMap;
use tonic::transport::Server;

/// If set, [`check_ingest_api_key`] requires `x-api-key` metadata to match.
pub fn expected_ingest_api_key_from_env() -> Option<String> {
    std::env::var("INGEST_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("ZEROCLAW_INGEST_API_KEY")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
}

fn check_ingest_api_key_with_expected(
    metadata: &MetadataMap,
    expected: Option<&str>,
) -> Result<(), tonic::Status> {
    let Some(expected) = expected.filter(|s| !s.trim().is_empty()) else {
        return Ok(());
    };
    let expected = expected.trim();
    let provided = metadata
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    match provided {
        Some(p) if p == expected => Ok(()),
        Some(_) => Err(tonic::Status::unauthenticated(
            "invalid x-api-key for QueryDecomposition",
        )),
        None => Err(tonic::Status::unauthenticated(
            "missing x-api-key metadata (set INGEST_API_KEY on server and client)",
        )),
    }
}

/// Enforce the same API key policy as HTTP `X-API-Key` on the ingestion service.
pub fn check_ingest_api_key(metadata: &MetadataMap) -> Result<(), tonic::Status> {
    check_ingest_api_key_with_expected(metadata, expected_ingest_api_key_from_env().as_deref())
}

/// gRPC servicer: runs deterministic Rust decomposition and returns the same JSON as `POST /v1/decompose`.
#[derive(Debug, Default)]
pub struct QueryDecompositionService;

#[async_trait]
impl QueryDecomposition for QueryDecompositionService {
    async fn decompose(
        &self,
        request: tonic::Request<DecomposeRequest>,
    ) -> Result<tonic::Response<DecomposeResponse>, tonic::Status> {
        check_ingest_api_key(request.metadata())?;
        let query = request.into_inner().query;
        let dec = QueryDecomposer::new();
        let result = dec.decompose(&query);
        let json = decompose_result_to_json_string(&result);
        Ok(tonic::Response::new(DecomposeResponse {
            json_response: json,
        }))
    }
}

/// Listen on `addr` and serve only [`QueryDecomposition`].
pub async fn serve(addr: SocketAddr) -> anyhow::Result<()> {
    let svc = QueryDecompositionServer::new(QueryDecompositionService);
    Server::builder().serve(addr, svc).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonic::metadata::MetadataValue;

    #[test]
    fn api_key_skipped_when_expected_empty() {
        let mut m = MetadataMap::new();
        check_ingest_api_key_with_expected(&m, None).unwrap();
        m.insert("x-api-key", MetadataValue::try_from("any").unwrap());
        check_ingest_api_key_with_expected(&m, None).unwrap();
    }

    #[test]
    fn api_key_required_when_expected_set() {
        let empty = MetadataMap::new();
        let err = check_ingest_api_key_with_expected(&empty, Some("secret")).unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);

        let mut bad = MetadataMap::new();
        bad.insert("x-api-key", MetadataValue::try_from("wrong").unwrap());
        let err = check_ingest_api_key_with_expected(&bad, Some("secret")).unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);

        let mut ok = MetadataMap::new();
        ok.insert("x-api-key", MetadataValue::try_from("secret").unwrap());
        check_ingest_api_key_with_expected(&ok, Some("secret")).unwrap();
    }
}
