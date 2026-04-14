# -*- coding: utf-8 -*-
"""Host-side gRPC Inference Hub defaults for pilot scripts.

Run pilot benchmarks on the **host** (Windows/Linux/macOS) with the embedding
service bound to loopback — use ``localhost:50051`` (same as ``127.0.0.1`` for
TCP, but matches typical Windows service docs).

**Docker ingestion** must reach the hub on the host via ``host.docker.internal:50051``
(see ``docker-compose.prod.yml``); ``127.0.0.1`` inside a container is wrong.
"""

from __future__ import annotations

import os

# Default when EMBEDDING_HUB_URL is unset (avoid :7777 HTTP mistake).
DEFAULT_HOST_EMBEDDING_HUB = "localhost:50051"


def apply_host_default_embedding_env() -> str:
    """Set ``EMBEDDING_HUB_URL`` for host-run pilots if missing or clearly wrong.

    Returns the effective ``host:port`` string (no scheme).
    """
    raw = (os.environ.get("EMBEDDING_HUB_URL") or "").strip()
    if raw.endswith(":7777"):
        raw = ""
    if not raw:
        os.environ["EMBEDDING_HUB_URL"] = DEFAULT_HOST_EMBEDDING_HUB
        return DEFAULT_HOST_EMBEDDING_HUB
    return raw
