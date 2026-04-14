#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Probe gRPC Inference Hub (Embed RPC). Exit 0 on success, 1 on failure.

Usage (repo root):
    py -3 tests/pilot/check_embedding_hub.py

Uses EMBEDDING_HUB_URL if set; otherwise localhost:50051 (see pilot_embedding_hub).
"""
from __future__ import annotations

import asyncio
import os
import sys
import time

_HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, _HERE)
sys.path.insert(0, os.path.join(_HERE, "..", "..", "services", "ingestion_service"))

from pilot_embedding_hub import apply_host_default_embedding_env


async def main() -> int:
    addr = apply_host_default_embedding_env()
    print(f"EMBEDDING_HUB_URL={addr!r}")

    from core.embedding_client import EmbeddingClient

    t0 = time.monotonic()
    client = EmbeddingClient()
    try:
        vecs = await client.get_embeddings(["zeroclaw embedding hub probe"], request_id="check_embedding_hub")
    except Exception as e:
        print(f"FAIL: gRPC Embed error: {e}", file=sys.stderr)
        return 1
    finally:
        await client.close()

    ms = (time.monotonic() - t0) * 1000
    if not vecs or not vecs[0]:
        print("FAIL: empty embedding response", file=sys.stderr)
        return 1

    dim = len(vecs[0])
    print(f"OK: dim={dim} latency_ms={ms:.1f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main()))
