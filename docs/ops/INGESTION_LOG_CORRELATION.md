# Correlating ZeroClaw logs with Ingestion Service logs

The Ingestion Service binds a **request id** per HTTP call (see `request_id_middleware` in `services/ingestion_service/app.py`):

- If the client sends **`X-Request-ID`**, that value is used for structured logs and echoed on the response as **`X-Request-ID`**.
- Otherwise the server generates a UUID.

The **`project_knowledge`** tool (`query_ingestion_graph_rag`) sends **`X-Request-ID`** on every `POST /v1/query` and logs the same value at info level (target `zeroclaw.tools.project_knowledge`) so you can:

1. Copy the id from ZeroClaw logs (daemon / gateway).
2. Search Ingestion logs for the same `request_id`.

Optional: set **`ZEROCLAW_FORCE_REQUEST_ID`** to a fixed string for reproducible local debugging (same header value on each call until unset).

## Session id

Gateway WebSocket and webhooks already carry a **session** concept (`session_id` query param on `/ws/chat`, channel-specific ids elsewhere). That id is **not** automatically forwarded to Ingestion today; use **`X-Request-ID`** for cross-service correlation. Session correlation can be layered by encoding `session_id` into the client request id, e.g. `X-Request-ID: gw-{session_uuid}-{short_ulid}` from a future gateway pass-through if needed.

## Related environment variables (tool defaults)

See **`ZEROCLAW_PROJECT_QUERY_*`** in `src/tools/project_query_tool.rs` (defaults for `top_k`, `max_agree_iterations`, `include_analysis`, output size cap).
