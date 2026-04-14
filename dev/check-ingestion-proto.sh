#!/usr/bin/env bash
# Fail if root proto and ingestion service copy diverge (see query-pipeline-agent-contract.md).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
diff -q "$ROOT/proto/ingestion.proto" "$ROOT/services/ingestion_service/protos/ingestion.proto"
echo "ingestion.proto: OK (in sync)"
