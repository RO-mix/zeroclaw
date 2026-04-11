//! Ingestion service client for document processing.
//!
//! Provides gRPC client for the external ingestion service that handles:
//! - Document parsing (PDF, DOCX, etc.)
//! - Text chunking
//! - Embedding generation
//!
//! # External Service
//!
//! The ingestion service runs as a separate Docker container:
//! - Location: `d:\prog\ingestion_service`
//! - Default port: 50051 (gRPC)
//! - Start: `docker-compose up -d`
//!
//! # Usage
//!
//! ```rust,ignore
//! use zeroclaw::ingest::IngestionClient;
//!
//! let client = IngestionClient::connect("http://localhost:50051").await?;
//! let result = client.process_document("document.pdf", Default::default()).await?;
//! ```

mod client;

pub use client::{
    DocumentChunk, DocumentInfo, DocumentResult, IngestOptions, IngestProgress, IngestResponse,
    IngestionClient, IngestionConfig, JobStatus, NamespaceInfo, ProjectIngestOptions,
};

// Include generated proto code when graph-grpc feature is enabled
#[cfg(feature = "graph-grpc")]
#[allow(clippy::all)]
#[allow(unused_imports)]
pub mod proto {
    pub mod ingestion {
        tonic::include_proto!("ingestion");
    }
    pub mod inference {
        tonic::include_proto!("inference");
    }
}
