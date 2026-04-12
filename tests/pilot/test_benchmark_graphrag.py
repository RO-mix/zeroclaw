# -*- coding: utf-8 -*-
"""Unit tests for benchmark_graphrag.py (offline, no services needed)."""
import sys, os
sys.path.insert(0, os.path.dirname(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

import json, pytest
from unittest.mock import AsyncMock, patch, MagicMock
from benchmark_graphrag import (
    QUERIES, BenchmarkQuery, BenchmarkResult,
    run_query, print_report, save_report,
)


def test_queries_defined():
    assert len(QUERIES) == 8


def test_queries_levels():
    levels = {q.level for q in QUERIES}
    assert levels == {"L1", "L2", "L3", "L4"}


def test_queries_unique_ids():
    ids = [q.id for q in QUERIES]
    assert len(ids) == len(set(ids))


def test_queries_have_expected_entities():
    for q in QUERIES:
        assert len(q.expected_entities) >= 1, f"{q.id} has no expected_entities"


def test_benchmark_result_defaults():
    r = BenchmarkResult(query_id="test", level="L1", query="test query")
    assert r.total_ms == 0
    assert r.error is None
    assert r.expected_entity_hits == 0


@pytest.mark.asyncio
async def test_run_query_success():
    mock_response = MagicMock()
    mock_response.status_code = 200
    mock_response.raise_for_status = MagicMock()
    mock_response.json.return_value = {
        "total_ms": 42,
        "sub_questions": [{"text": "q1"}],
        "keywords": ["MultiplexMemory"],
        "passages": [{"chunk_id": "c1"}],
        "graph_seeds": ["c1"],
        "analysis": {
            "node_count": 5,
            "edge_count": 3,
            "connected_components": 1,
            "communities": 2,
        },
        "evidence_chains": [{"entity": "a"}],
        "agree": {
            "verdict": "SUFFICIENT",
            "iterations": 1,
            "coverage_score": 0.85,
            "gaps": [],
        },
    }

    mock_client = AsyncMock()
    mock_client.__aenter__ = AsyncMock(return_value=mock_client)
    mock_client.__aexit__ = AsyncMock(return_value=False)
    mock_client.post = AsyncMock(return_value=mock_response)

    q = BenchmarkQuery(
        id="test_01", level="L1",
        query="What is MultiplexMemory?",
        expected_entities=["MultiplexMemory"],
    )

    with patch("httpx.AsyncClient", return_value=mock_client):
        r = await run_query(q, "http://test:8888")

    assert r.query_id == "test_01"
    assert r.total_ms == 42
    assert r.decompose_count == 1
    assert r.passage_count == 1
    assert r.graph_node_count == 5
    assert r.agree_verdict == "SUFFICIENT"
    assert r.agree_coverage == 0.85
    assert r.error is None


@pytest.mark.asyncio
async def test_run_query_error():
    mock_client = AsyncMock()
    mock_client.__aenter__ = AsyncMock(return_value=mock_client)
    mock_client.__aexit__ = AsyncMock(return_value=False)
    mock_client.post = AsyncMock(side_effect=Exception("Connection refused"))

    q = BenchmarkQuery(id="fail_01", level="L1", query="test")

    with patch("httpx.AsyncClient", return_value=mock_client):
        r = await run_query(q, "http://test:8888")

    assert r.error is not None
    assert "Connection refused" in r.error


def test_print_report(capsys):
    results = [
        BenchmarkResult(
            query_id="L1_01", level="L1", query="test",
            total_ms=100, passage_count=5, graph_node_count=10,
            connected_components=1, agree_verdict="SUFFICIENT",
            agree_coverage=0.85, expected_entity_hits=3,
            expected_entity_total=5,
        ),
        BenchmarkResult(
            query_id="L2_01", level="L2", query="test2",
            total_ms=200, passage_count=8, graph_node_count=15,
            connected_components=2, agree_verdict="GAPS_FOUND",
            agree_coverage=0.6, expected_entity_hits=2,
            expected_entity_total=4, gap_count=1,
        ),
    ]
    print_report(results)
    captured = capsys.readouterr()
    assert "BENCHMARK REPORT" in captured.out
    assert "L1_01" in captured.out
    assert "L2_01" in captured.out
    assert "Per-level summary" in captured.out


def test_save_report(tmp_path):
    results = [
        BenchmarkResult(
            query_id="L1_01", level="L1", query="test",
            total_ms=100, passage_count=5,
        ),
    ]
    import benchmark_graphrag
    orig_dir = benchmark_graphrag.RESULTS_DIR
    benchmark_graphrag.RESULTS_DIR = tmp_path
    try:
        save_report(results)
        files = list(tmp_path.glob("benchmark_*.json"))
        assert len(files) == 1
        data = json.loads(files[0].read_text(encoding="utf-8"))
        assert data["query_count"] == 1
        assert data["results"][0]["query_id"] == "L1_01"
    finally:
        benchmark_graphrag.RESULTS_DIR = orig_dir


@pytest.mark.asyncio
async def test_run_query_entity_detection():
    mock_response = MagicMock()
    mock_response.status_code = 200
    mock_response.raise_for_status = MagicMock()
    mock_response.json.return_value = {
        "total_ms": 50,
        "sub_questions": [],
        "keywords": [],
        "passages": [{"chunk_id": "c1", "text": "SQLite and Qdrant are used"}],
        "graph_seeds": [],
        "analysis": {"node_count": 0, "edge_count": 0, "connected_components": 0, "communities": 0},
        "evidence_chains": [],
        "agree": {"verdict": "SUFFICIENT", "iterations": 1, "coverage_score": 0.7, "gaps": []},
    }

    mock_client = AsyncMock()
    mock_client.__aenter__ = AsyncMock(return_value=mock_client)
    mock_client.__aexit__ = AsyncMock(return_value=False)
    mock_client.post = AsyncMock(return_value=mock_response)

    q = BenchmarkQuery(
        id="ent_01", level="L1", query="What databases?",
        expected_entities=["SQLite", "Qdrant", "Grafeo"],
    )

    with patch("httpx.AsyncClient", return_value=mock_client):
        r = await run_query(q, "http://test:8888")

    assert r.expected_entity_hits == 2
    assert r.expected_entity_total == 3
