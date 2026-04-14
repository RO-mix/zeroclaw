# -*- coding: utf-8 -*-
"""Shared HTTP helpers for ingestion benchmark runners (URL, API key, health, logging)."""
from __future__ import annotations

import logging
import os
from typing import Any, Dict, Optional

import httpx


def ingestion_base_url() -> str:
    """Base URL for ingestion HTTP API (no trailing slash)."""
    return os.environ.get("INGESTION_URL", "http://localhost:8888").rstrip("/")


def ingestion_api_key() -> str:
    return os.environ.get("INGEST_API_KEY", "textnet-secret-key")


def ingestion_headers() -> Dict[str, str]:
    k = ingestion_api_key()
    if k:
        return {"X-API-Key": k}
    return {}


async def probe_ingestion_health(
    client: httpx.AsyncClient,
    base: Optional[str] = None,
    timeout: float = 5.0,
) -> bool:
    """Return True if GET /v1/health responds with status < 500."""
    base = base or ingestion_base_url()
    try:
        r = await client.get(f"{base}/v1/health", timeout=timeout)
        return r.status_code < 500
    except Exception:
        return False


async def post_ingestion_json(
    client: httpx.AsyncClient,
    path: str,
    body: Any,
    *,
    base: Optional[str] = None,
) -> httpx.Response:
    """POST JSON to ingestion (path starts with /, e.g. /v1/decompose)."""
    base = base or ingestion_base_url()
    return await client.post(
        f"{base}{path}",
        json=body,
        headers=ingestion_headers(),
    )


def configure_bench_logging(
    *,
    quiet: bool = False,
    verbose: bool = False,
    log_file: Optional[str] = None,
) -> None:
    """Configure root logging for benchmark scripts.

    Env ``SOTA_BENCH_LOG_LEVEL`` overrides when set (DEBUG, INFO, WARNING, ERROR).
    ``--quiet`` defaults to WARNING; ``--verbose`` to DEBUG for root; httpx/httpcore
    are toned down unless verbose.
    """
    env = os.environ.get("SOTA_BENCH_LOG_LEVEL", "").strip().upper()
    if env in ("DEBUG", "INFO", "WARNING", "ERROR"):
        level = getattr(logging, env)
    elif verbose:
        level = logging.DEBUG
    elif quiet:
        level = logging.WARNING
    else:
        level = logging.INFO

    fmt = "%(asctime)s %(levelname)s %(name)s: %(message)s"
    logging.basicConfig(level=level, format=fmt, force=True)
    if log_file:
        fh = logging.FileHandler(log_file, encoding="utf-8")
        fh.setFormatter(logging.Formatter(fmt))
        logging.getLogger().addHandler(fh)

    hx_level = logging.DEBUG if verbose else logging.WARNING
    logging.getLogger("httpx").setLevel(hx_level)
    logging.getLogger("httpcore").setLevel(hx_level)
