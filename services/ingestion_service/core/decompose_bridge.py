# -*- coding: utf-8 -*-
"""Decomposition bridge: optional gRPC to Rust `QueryDecomposition`, else local `QueryDecomposer`.

Environment:
- ``ZEROCLAW_QUERY_DECOMPOSITION_GRPC`` — gRPC target ``host:port`` (no ``http://``) for Rust sidecar
  (``zeroclaw-query-decomposition``). Same metadata as ingestion: ``INGEST_API_KEY`` → ``x-api-key``.
"""
from __future__ import annotations

import json
import logging
import os
from typing import Any, Dict, List, Optional, Tuple

_LOG = logging.getLogger("decompose_bridge")


def _http_dict_from_python_result(result: Any) -> Dict[str, Any]:
    """Same shape as ``POST /v1/decompose`` in ``app.py``."""
    return {
        "original_query": result.original_query,
        "tier": result.tier.name,
        "is_complex": result.is_complex,
        "intent": result.intent.intent.name,
        "keywords": result.keywords,
        "sub_questions": [
            {"text": sq.text, "keywords": sq.keywords, "weight": sq.weight}
            for sq in result.sub_questions
        ],
        "tree": {
            "node_type": result.tree.node_type.name,
            "cost": result.tree.cost,
            "children_count": len(result.tree.children),
        },
    }


def _grpc_metadata() -> List[Tuple[str, str]]:
    meta: List[Tuple[str, str]] = []
    key = os.environ.get("INGEST_API_KEY") or os.environ.get("ZEROCLAW_INGEST_API_KEY")
    if key:
        meta.append(("x-api-key", key))
    return meta


def decompose_http_dict(query: str) -> Dict[str, Any]:
    """Return decomposition as the same JSON object as ``POST /v1/decompose``."""
    target = os.environ.get("ZEROCLAW_QUERY_DECOMPOSITION_GRPC") or os.environ.get(
        "ZEROCLAW_DECOMPOSE_GRPC"
    )
    if target:
        try:
            import grpc
            from protos import ingestion_pb2, ingestion_pb2_grpc

            channel = grpc.insecure_channel(target.replace("http://", "").replace("https://", ""))
            stub = ingestion_pb2_grpc.QueryDecompositionStub(channel)
            req = ingestion_pb2.DecomposeRequest(query=query)
            resp = stub.Decompose(req, metadata=_grpc_metadata())
            return json.loads(resp.json_response)
        except Exception as e:
            _LOG.warning("Rust delegate decompose failed, falling back to Python: %s", e)

    from core.query_decomposer import QueryDecomposer

    qd = QueryDecomposer()
    r = qd.decompose(query)
    return _http_dict_from_python_result(r)
