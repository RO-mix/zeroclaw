# Ingestion Service API Reference

The Ingestion Service provides document processing for project knowledge bases. It exposes both REST and gRPC APIs.

## Endpoints

### REST API (Port 8888)

#### Health Check

```http
GET /v1/health
```

**Response:**
```json
{
  "status": "ok",
  "redis_connected": true,
  "version": "1.8.0"
}
```

#### Readiness Check

```http
GET /v1/ready
```

**Response:**
```json
{
  "ready": true,
  "checks": {
    "redis": true,
    "qdrant": true,
    "grafeo": true
  }
}
```

#### Ingest Document

```http
POST /v1/ingest
Content-Type: multipart/form-data
X-Api-Key: <api-key>
```

**Parameters:**
| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| file | File | No* | Document file to ingest |
| url | string | No* | URL to fetch and ingest |
| use_gpu | bool | No | Use GPU for processing (default: true) |
| do_ocr | bool | No | Enable OCR (default: true) |
| vectorize | bool | No | Generate embeddings (default: false) |
| use_browser | bool | No | Use headless browser for URL (default: false) |

*Either `file` or `url` must be provided.

**Response:**
```json
{
  "job_id": "uuid",
  "status": "queued",
  "cached": false
}
```

#### Get Job Status

```http
GET /v1/jobs/{job_id}
X-Api-Key: <api-key>
```

**Response:**
```json
{
  "job_id": "uuid",
  "status": "completed",
  "result_url": "/v1/download/uuid"
}
```

**Status values:** `PENDING`, `STARTED`, `PROGRESS`, `SUCCESS`, `FAILURE`

#### Download Result

```http
GET /v1/download/{job_id}
X-Api-Key: <api-key>
```

**Response:** MsgPack or JSON file containing:
```json
{
  "job_id": "uuid",
  "status": "completed",
  "title": "Document Title",
  "markdown": "# Converted markdown...",
  "chunks": [
    {
      "text": "Chunk text",
      "level": 1,
      "type": "paragraph",
      "page_no": 1,
      "embedding": [0.1, 0.2, ...]
    }
  ],
  "metadata": {
    "timings": {"total_sec": 2.5},
    "source_url": "https://...",
    "content_hash": "abc123"
  }
}
```

#### Metrics

```http
GET /v1/metrics
```

**Response:** Collected metrics (latency histograms, counters).

### gRPC API (Port 50052)

#### Service Definition

```protobuf
service IngestionService {
  // Job management
  rpc GetJobStatus (JobRequest) returns (JobResponse);
  rpc GetResult (JobRequest) returns (ResultResponse);
  rpc CancelJob (JobRequest) returns (CancelResponse);
  
  // Document ingestion
  rpc IngestFile (stream FileUploadChunk) returns (IngestResponse);
  rpc IngestUrl (IngestUrlRequest) returns (IngestResponse);
  rpc IngestDirectory (IngestDirectoryRequest) returns (stream IngestProgress);
  
  // Document management
  rpc ListDocuments (ListDocumentsRequest) returns (DocumentList);
  rpc GetDocument (DocumentRequest) returns (DocumentInfo);
  rpc DeleteDocument (DocumentRequest) returns (DeleteResponse);
  rpc ReindexDocument (DocumentRequest) returns (IngestResponse);
  
  // Namespace management
  rpc ListNamespaces (Empty) returns (NamespaceList);
  rpc GetNamespace (NamespaceRequest) returns (NamespaceInfo);
  rpc DeleteNamespace (NamespaceRequest) returns (DeleteResponse);
  
  // Graph operations
  rpc GetGraphStats (NamespaceRequest) returns (GraphStats);
  rpc BuildGraph (BuildGraphRequest) returns (stream BuildProgress);
  rpc ExportGraph (NamespaceRequest) returns (stream GraphChunk);
  
  // Health
  rpc Health (Empty) returns (HealthResponse);
}
```

#### Example: Python Client

```python
import grpc
from protos import ingestion_pb2, ingestion_pb2_grpc

channel = grpc.insecure_channel('localhost:50052')
stub = ingestion_pb2_grpc.IngestionServiceStub(channel)

# Health check
resp = stub.Health(ingestion_pb2.Empty())
print(f"Status: {resp.status}, Redis: {resp.redis_connected}")

# Ingest URL
resp = stub.IngestUrl(ingestion_pb2.IngestUrlRequest(
    url="https://example.com/doc.md",
    options=ingestion_pb2.IngestOptions(
        namespace="my_project",
        build_graph=True,
        vectorize=True
    )
))
print(f"Job ID: {resp.job_id}")

# Check status
status = stub.GetJobStatus(ingestion_pb2.JobRequest(job_id=resp.job_id))
print(f"Status: {status.status}, Ready: {status.is_ready}")
```

#### Example: Rust Client

```rust
use zeroclaw::ingest::{IngestionClient, ProjectIngestOptions};

let mut client = IngestionClient::connect("http://localhost:50052").await?;

// Ingest URL
let options = ProjectIngestOptions {
    namespace: "my_project".to_string(),
    build_graph: true,
    vectorize: true,
    ..Default::default()
};

let response = client.ingest_url("https://example.com/doc.md", options).await?;
println!("Job ID: {}", response.job_id);
```

## Authentication

REST API uses `X-Api-Key` header. Default key is set via `INGEST_API_KEY` environment variable.

gRPC API currently does not require authentication (internal use only).

## Error Codes

| HTTP | gRPC | Description |
|------|------|-------------|
| 400 | INVALID_ARGUMENT | Invalid request parameters |
| 403 | PERMISSION_DENIED | Invalid API key |
| 404 | NOT_FOUND | Job or document not found |
| 500 | INTERNAL | Server error |

## Configuration

Environment variables:
- `REDIS_URL`: Redis connection URL (default: `redis://redis:6379/0`)
- `QDRANT_URL`: Qdrant server URL (default: `http://qdrant_zero:6333`)
- `GRAFEO_URL`: Grafeo server URL (default: `http://grafeo:7474`)
- `EMBEDDING_HUB_URL`: Inference Hub for embeddings
- `INGEST_API_KEY`: API key for REST authentication
- `INGEST_PORT`: REST API port (default: 8888)
- `INGEST_GRPC_PORT`: gRPC port (default: 50052)
