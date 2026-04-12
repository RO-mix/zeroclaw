# -*- coding: utf-8 -*-
"""Tests for /v1/query, /v1/decompose, /v1/chunks endpoints."""
import sys, os
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

import pytest
import asyncio
from unittest.mock import AsyncMock, MagicMock, patch
from pydantic import BaseModel

# ── Minimal stubs so we can import app.py without redis/celery ──────────

_fake_redis = MagicMock()
_fake_redis.ping = MagicMock(return_value=True)
_fake_redis.from_url = MagicMock(return_value=_fake_redis)

sys.modules.setdefault("redis", MagicMock(from_url=MagicMock(return_value=_fake_redis)))
sys.modules.setdefault("celery", MagicMock())

_fake_celery_app = MagicMock()
_fake_parse = MagicMock()
_tasks_mod = MagicMock(celery_app=_fake_celery_app, parse_document=_fake_parse)
sys.modules.setdefault("tasks", _tasks_mod)

sys.modules.setdefault("ingestion_grpc_server", MagicMock(serve_ingestion_grpc=MagicMock()))

from types import SimpleNamespace

_settings = SimpleNamespace(
    redis=SimpleNamespace(url="redis://localhost:6379/0"),
    server=SimpleNamespace(api_key="", grpc_port=50052),
    storage=SimpleNamespace(upload_dir="/tmp/test_up", results_dir="/tmp/test_res"),
    qdrant=SimpleNamespace(url="http://localhost:6333"),
    grafeo=SimpleNamespace(url="http://localhost:7687"),
    inference_hub=SimpleNamespace(url="localhost:50051"),
    cache=SimpleNamespace(entity_cache_path="/tmp/ec", embedding_cache_path="/tmp/emc"),
)
_config_mod = MagicMock(settings=_settings)
sys.modules["core.config"] = _config_mod

sys.modules.setdefault("dotenv", MagicMock(load_dotenv=MagicMock()))
sys.modules.setdefault("aiohttp", MagicMock())

# Stub gRPC protos to avoid version check
sys.modules.setdefault("grpc", MagicMock(__version__="1.80.0"))
sys.modules.setdefault("protos", MagicMock())
sys.modules.setdefault("protos.inference_pb2", MagicMock())
sys.modules.setdefault("protos.inference_pb2_grpc", MagicMock())
sys.modules.setdefault("protos.ingestion_pb2", MagicMock())
sys.modules.setdefault("protos.ingestion_pb2_grpc", MagicMock())
sys.modules.setdefault("qdrant_client", MagicMock())
sys.modules.setdefault("qdrant_client.http.models", MagicMock())
sys.modules.setdefault("qdrant_client.models", MagicMock())

_structlog = MagicMock()
_structlog.get_logger = MagicMock(return_value=MagicMock())
_structlog.configure = MagicMock()
_structlog.contextvars = MagicMock()
_structlog.contextvars.merge_contextvars = MagicMock()
_structlog.contextvars.bind_contextvars = MagicMock()
_structlog.processors = MagicMock()
_structlog.PrintLoggerFactory = MagicMock()
sys.modules["structlog"] = _structlog

from httpx import AsyncClient, ASGITransport
from app import app


# ── Helpers ────────────────────────────────────────────────────────────

def _make_analysis(**overrides):
    """Build a LocalGraphAnalysis with sensible defaults."""
    from core.local_graph_builder import LocalGraphAnalysis
    defaults = dict(
        namespace="_query_test",
        node_count=5, edge_count=4, connected_components=1,
        communities=[{"id": 0, "members": ["a", "b", "c"]}],
        pagerank_top=[{"entity": "a", "score": 0.3}],
        bridges=[{"from": "a", "to": "b"}],
        evidence_chains=[[{"entity": "a", "chunks": ["c0"]}]],
    )
    defaults.update(overrides)
    return LocalGraphAnalysis(**defaults)


def _make_search_results(n=3):
    return [
        {
            "chunk_id": f"c{i}",
            "text": f"Test passage {i} about MultiplexMemory and Qdrant.",
            "doc_id": "doc1",
            "score": 0.9 - i * 0.1,
        }
        for i in range(n)
    ]


# ── /v1/decompose ──────────────────────────────────────────────────────

@pytest.mark.asyncio
async def test_decompose_simple():
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        resp = await ac.post("/v1/decompose", json={"query": "What is Qdrant?"})
    assert resp.status_code == 200
    body = resp.json()
    assert body["original_query"] == "What is Qdrant?"
    assert "sub_questions" in body
    assert "keywords" in body
    assert isinstance(body["sub_questions"], list)
    assert len(body["sub_questions"]) >= 1


@pytest.mark.asyncio
async def test_decompose_conjunction():
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        resp = await ac.post(
            "/v1/decompose",
            json={"query": "How does Qdrant work and what is Grafeo?"},
        )
    assert resp.status_code == 200
    body = resp.json()
    assert len(body["sub_questions"]) >= 2


@pytest.mark.asyncio
async def test_decompose_returns_tree():
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        resp = await ac.post("/v1/decompose", json={"query": "Describe memory layers"})
    body = resp.json()
    assert "tree" in body
    assert body["tree"]["node_type"] in ("AND", "OR", "LEAF")
    assert "cost" in body["tree"]


# ── /v1/chunks ─────────────────────────────────────────────────────────

@pytest.mark.asyncio
async def test_chunks_empty_ids():
    mock_qdrant_cls = MagicMock()
    instance = mock_qdrant_cls.return_value
    instance.collection_name.return_value = "project_default"
    instance.client.scroll.return_value = ([], None)

    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        with patch("core.qdrant_client.QdrantClientWrapper", mock_qdrant_cls):
            resp = await ac.post("/v1/chunks", json={"chunk_ids": [], "namespace": "default"})
    assert resp.status_code == 200
    body = resp.json()
    assert body["found"] == 0


# ── /v1/query (full pipeline, mocked backends) ────────────────────────

@pytest.mark.asyncio
async def test_query_full_pipeline():
    mock_embedding = AsyncMock()
    mock_embedding.get_embeddings = AsyncMock(return_value=[[0.1] * 384])

    mock_qdrant = MagicMock()
    mock_qdrant.search = AsyncMock(return_value=_make_search_results(3))
    mock_qdrant.collection_name = MagicMock(return_value="project_default")

    mock_grafeo = MagicMock()
    mock_grafeo._execute_cypher = AsyncMock(return_value={"rows": []})

    mock_builder = AsyncMock()
    mock_builder.build = AsyncMock()
    mock_builder.analyze = AsyncMock(return_value=_make_analysis())
    mock_builder.cleanup = AsyncMock()

    from core.agree_loop import Verdict, EvaluationResult
    mock_agree = MagicMock()
    mock_agree.evaluate = MagicMock(return_value=EvaluationResult(
        verdict=Verdict.SUFFICIENT, iteration=1, coverage_score=0.85,
        gaps=[], refined_sub_questions=[],
    ))

    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        with patch("core.embedding_client.EmbeddingClient", return_value=mock_embedding), \
             patch("core.qdrant_client.QdrantClientWrapper", return_value=mock_qdrant), \
             patch("core.grafeo_client.GrafeoClient", return_value=mock_grafeo), \
             patch("core.local_graph_builder.LocalGraphBuilder", return_value=mock_builder), \
             patch("core.agree_loop.AgREELoop", return_value=mock_agree):
            resp = await ac.post("/v1/query", json={
                "query": "How does MultiplexMemory integrate Qdrant?",
                "namespace": "default",
                "top_k": 5,
            })

    assert resp.status_code == 200
    body = resp.json()
    assert body["query"] == "How does MultiplexMemory integrate Qdrant?"
    assert "sub_questions" in body
    assert "passages" in body
    assert "evidence_chains" in body
    assert "agree" in body
    assert body["agree"]["verdict"] == "SUFFICIENT"
    assert "analysis" in body
    assert body["analysis"]["node_count"] == 5
    assert "pipeline_log" in body
    assert body["total_ms"] >= 0


@pytest.mark.asyncio
async def test_query_agree_gap_triggers_requery():
    mock_embedding = AsyncMock()
    mock_embedding.get_embeddings = AsyncMock(return_value=[[0.1] * 384])

    mock_qdrant = MagicMock()
    call_count = 0
    async def _search_side_effect(**kwargs):
        nonlocal call_count
        call_count += 1
        return _make_search_results(2 if call_count == 1 else 1)
    mock_qdrant.search = _search_side_effect
    mock_qdrant.collection_name = MagicMock(return_value="project_default")

    mock_grafeo = MagicMock()
    mock_grafeo._execute_cypher = AsyncMock(return_value={"rows": []})

    from core.agree_loop import Verdict, EvaluationResult, GapInfo
    from core.query_decomposer import SubQuestion as SQ

    mock_builder_1 = AsyncMock()
    mock_builder_1.build = AsyncMock()
    mock_builder_1.analyze = AsyncMock(return_value=_make_analysis(
        node_count=3, edge_count=2, connected_components=2,
        communities=[{"id": 0, "members": ["a"]}, {"id": 1, "members": ["b"]}],
        pagerank_top=[{"entity": "a", "score": 0.5}],
        bridges=[], evidence_chains=[],
    ))
    mock_builder_1.cleanup = AsyncMock()

    mock_builder_2 = AsyncMock()
    mock_builder_2.build = AsyncMock()
    mock_builder_2.analyze = AsyncMock(return_value=_make_analysis(
        node_count=6, edge_count=5, connected_components=1,
    ))
    mock_builder_2.cleanup = AsyncMock()

    builders = [mock_builder_1, mock_builder_2]
    builder_idx = [0]
    def _make_builder(*args, **kwargs):
        b = builders[min(builder_idx[0], len(builders) - 1)]
        builder_idx[0] += 1
        return b

    gap_eval = EvaluationResult(
        verdict=Verdict.GAPS_FOUND, iteration=1, coverage_score=0.4,
        gaps=[GapInfo(gap_type="disconnected_components", description="2 components")],
        refined_sub_questions=[SQ(text="What connects A and B?", keywords=["connect"], weight=1.0)],
    )
    sufficient_eval = EvaluationResult(
        verdict=Verdict.SUFFICIENT, iteration=2, coverage_score=0.85,
        gaps=[], refined_sub_questions=[],
    )

    eval_calls = [0]
    def _agree_evaluate(*args, **kwargs):
        eval_calls[0] += 1
        return gap_eval if eval_calls[0] == 1 else sufficient_eval

    mock_agree = MagicMock()
    mock_agree.evaluate = _agree_evaluate

    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        with patch("core.embedding_client.EmbeddingClient", return_value=mock_embedding), \
             patch("core.qdrant_client.QdrantClientWrapper", return_value=mock_qdrant), \
             patch("core.grafeo_client.GrafeoClient", return_value=mock_grafeo), \
             patch("core.local_graph_builder.LocalGraphBuilder", side_effect=_make_builder), \
             patch("core.agree_loop.AgREELoop", return_value=mock_agree):
            resp = await ac.post("/v1/query", json={
                "query": "How are A and B connected?",
                "namespace": "default",
                "max_agree_iterations": 3,
            })

    assert resp.status_code == 200
    body = resp.json()
    assert body["agree"]["verdict"] == "SUFFICIENT"
    assert body["agree"]["iterations"] >= 2


@pytest.mark.asyncio
async def test_query_no_analysis():
    mock_embedding = AsyncMock()
    mock_embedding.get_embeddings = AsyncMock(return_value=[[0.1] * 384])

    mock_qdrant = MagicMock()
    mock_qdrant.search = AsyncMock(return_value=_make_search_results(1))
    mock_qdrant.collection_name = MagicMock(return_value="project_default")

    mock_grafeo = MagicMock()
    mock_grafeo._execute_cypher = AsyncMock(return_value={"rows": []})

    from core.agree_loop import Verdict, EvaluationResult

    mock_builder = AsyncMock()
    mock_builder.build = AsyncMock()
    mock_builder.analyze = AsyncMock(return_value=_make_analysis(
        node_count=1, edge_count=0, connected_components=1,
        communities=[], pagerank_top=[], bridges=[], evidence_chains=[],
    ))
    mock_builder.cleanup = AsyncMock()

    mock_agree = MagicMock()
    mock_agree.evaluate = MagicMock(return_value=EvaluationResult(
        verdict=Verdict.SUFFICIENT, iteration=1, coverage_score=0.8,
        gaps=[], refined_sub_questions=[],
    ))

    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        with patch("core.embedding_client.EmbeddingClient", return_value=mock_embedding), \
             patch("core.qdrant_client.QdrantClientWrapper", return_value=mock_qdrant), \
             patch("core.grafeo_client.GrafeoClient", return_value=mock_grafeo), \
             patch("core.local_graph_builder.LocalGraphBuilder", return_value=mock_builder), \
             patch("core.agree_loop.AgREELoop", return_value=mock_agree):
            resp = await ac.post("/v1/query", json={
                "query": "Simple question",
                "namespace": "default",
                "include_analysis": False,
            })

    assert resp.status_code == 200
    body = resp.json()
    assert "analysis" not in body
    assert "pipeline_log" in body
