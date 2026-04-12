# -*- coding: utf-8 -*-
"""Unit tests for ingest_benchmark_doc.py -- chunker and graph extraction."""
import sys, os
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))
sys.path.insert(0, os.path.dirname(__file__))

import pytest
from ingest_benchmark_doc import (
    chunk_markdown, _chunk_id, extract_graph,
    build_entity_chunk_map, build_chunk_entity_map,
    Chunk, CHUNK_MAX_CHARS, DOC_PATH,
)


# ── Chunker tests ─────────────────────────────────────────────────────

SAMPLE_MD = """\
# Architecture

The system has multiple layers.

## Layer 1: SQLite

SQLite stores conversation history and structured facts.
It uses FTS5 for full-text search.

## Layer 2: Qdrant

Qdrant provides dense vector search via HNSW.
It also supports BM25 sparse search and RRF fusion.

### Hybrid Search

Hybrid search combines dense and sparse retrieval.
Results are fused using Reciprocal Rank Fusion (RRF).

## Layer 3: Grafeo

Grafeo is a graph database with built-in algorithms:
- PageRank
- Louvain community detection
- BFS/DFS traversal
"""


def test_chunk_basic():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    assert len(chunks) >= 3
    assert all(isinstance(c, Chunk) for c in chunks)


def test_chunk_ids_unique():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    ids = [c.chunk_id for c in chunks]
    assert len(ids) == len(set(ids))


def test_chunk_sections_preserved():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    sections = [c.section for c in chunks]
    assert "Architecture" in sections
    assert "Layer 1: SQLite" in sections
    assert "Layer 2: Qdrant" in sections


def test_chunk_headings_hierarchy():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    hybrid_chunks = [c for c in chunks if "Hybrid" in c.section]
    assert len(hybrid_chunks) >= 1
    hc = hybrid_chunks[0]
    assert "Layer 2: Qdrant" in hc.headings or "Hybrid Search" in hc.headings


def test_chunk_max_size():
    long_section = "# Big\n\n" + ("A" * 2000 + "\n\n") * 3
    chunks = chunk_markdown(long_section, "big_doc")
    for c in chunks:
        if len(c.text) > CHUNK_MAX_CHARS + 200:
            pytest.fail(f"Chunk too large: {len(c.text)} chars")


def test_chunk_no_heading():
    plain = "Just some text without any headings."
    chunks = chunk_markdown(plain, "plain_doc")
    assert len(chunks) == 1
    assert chunks[0].text == plain


def test_chunk_id_deterministic():
    a = _chunk_id("doc1", 5)
    b = _chunk_id("doc1", 5)
    c = _chunk_id("doc1", 6)
    assert a == b
    assert a != c


def test_chunk_preamble():
    md = "Preamble text.\n\n# Heading\n\nBody text."
    chunks = chunk_markdown(md, "pre_doc")
    assert chunks[0].section == "Preamble"
    assert "Preamble text" in chunks[0].text


# ── Graph extraction tests ────────────────────────────────────────────

def test_extract_graph_basic():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    graph = extract_graph(chunks)
    assert "nodes" in graph
    assert "edges" in graph
    assert len(graph["nodes"]) > 0


def test_extract_graph_entity_types():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    graph = extract_graph(chunks)
    labels = {n.get("label") for n in graph["nodes"]}
    assert len(labels) >= 1


def test_extract_graph_chunk_linkage():
    chunks = chunk_markdown(SAMPLE_MD, "test_doc")
    graph = extract_graph(chunks)
    linked = [n for n in graph["nodes"] if n.get("source_chunk_ids")]
    assert len(linked) > 0, "At least some entities should have source_chunk_ids"


# ── Entity-chunk mapping tests ────────────────────────────────────────

def test_entity_chunk_map():
    graph = {
        "nodes": [
            {"id": "e1", "source_chunk_ids": ["c1", "c2"]},
            {"id": "e2", "source_chunk_ids": ["c2"]},
            {"id": "e3", "source_chunk_ids": []},
        ],
        "edges": [],
    }
    m = build_entity_chunk_map(graph)
    assert m["e1"] == ["c1", "c2"]
    assert m["e2"] == ["c2"]
    assert "e3" not in m


def test_chunk_entity_map():
    entity_map = {"e1": ["c1", "c2"], "e2": ["c2", "c3"]}
    chunk_map = build_chunk_entity_map(entity_map)
    assert "e1" in chunk_map["c1"]
    assert sorted(chunk_map["c2"]) == ["e1", "e2"]
    assert chunk_map["c3"] == ["e2"]


# ── Real document tests ──────────────────────────────────────────────

def test_real_doc_chunks():
    """Chunk the actual benchmark document."""
    if not DOC_PATH.exists():
        pytest.skip("Benchmark doc not found")
    text = DOC_PATH.read_text(encoding="utf-8")
    chunks = chunk_markdown(text, "sota-hybrid-memory")
    assert len(chunks) >= 10, f"Expected at least 10 chunks, got {len(chunks)}"
    for c in chunks:
        assert c.doc_id == "sota-hybrid-memory"
        assert len(c.text) > 0


def test_real_doc_graph():
    """Extract graph from real benchmark document."""
    if not DOC_PATH.exists():
        pytest.skip("Benchmark doc not found")
    text = DOC_PATH.read_text(encoding="utf-8")
    chunks = chunk_markdown(text, "sota-hybrid-memory")
    graph = extract_graph(chunks)
    assert len(graph["nodes"]) >= 5, f"Expected at least 5 entities, got {len(graph['nodes'])}"
    assert len(graph["edges"]) >= 3, f"Expected at least 3 relations, got {len(graph['edges'])}"

    entity_map = build_entity_chunk_map(graph)
    chunk_map = build_chunk_entity_map(entity_map)
    assert len(entity_map) >= 3
    assert len(chunk_map) >= 3
