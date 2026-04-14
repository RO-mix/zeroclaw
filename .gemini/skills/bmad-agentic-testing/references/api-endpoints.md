# API Endpoints for Agentic Testing

## Ingestion Service
- **Base URL:** `http://localhost:8888`
- **Health:** `GET /health`
- **Query:** `POST /v1/query`
  - Payload: `{"query": "...", "namespace": "...", "top_k": 10}`
- **Ingest:** `POST /v1/ingest`
  - Payload: `{"file_path": "...", "namespace": "..."}`

## ZeroClaw Gateway
- **Base URL:** `http://localhost:3000`
- **Status:** `GET /status`

## Memory Management (CLI)
- `zeroclaw memory list`
- `zeroclaw memory get <key>`
- `zeroclaw memory store --key <key> --content <content>`

## Graph Management (CLI)
- `zeroclaw graph stats`
- `zeroclaw graph explain <entity_id>`
