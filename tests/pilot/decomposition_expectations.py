# -*- coding: utf-8 -*-
"""Shared expectations for POST /v1/decompose (ASGI or live HTTP).

Grounded in ``QueryDecomposer`` deterministic behavior; run
``python -c "from core.query_decomposer import ..."`` if rules change.
"""
from __future__ import annotations

from dataclasses import dataclass
from typing import FrozenSet, Optional, Sequence, Tuple

# Steps appended to pipeline_log in graph_rag_query (order matters).
QUERY_PIPELINE_STEPS: Tuple[str, ...] = (
    "decompose",
    "vector_search",
    "graph_seeds",
    "hydrate_graph_seeds",
    "local_graph",
    "agree",
)


@dataclass(frozen=True)
class DecomposeCase:
    """Expected JSON fields from POST /v1/decompose."""

    case_id: str
    query: str
    tier: str
    min_subq: int
    tree_node_type: str  # AND | OR | LEAF
    max_subq: Optional[int] = None
    is_complex: Optional[bool] = None
    intent: Optional[str] = None
    substrings_in_subq: Tuple[str, ...] = ()
    exact_first_subq: Optional[str] = None


def assert_subquestion_contract(body: dict) -> None:
    assert "original_query" in body
    sqs = body["sub_questions"]
    assert isinstance(sqs, list) and len(sqs) >= 1
    for sq in sqs:
        assert isinstance(sq.get("text"), str) and sq["text"].strip()
        assert isinstance(sq.get("keywords"), list)
        assert isinstance(sq.get("weight"), (int, float))
    assert isinstance(body.get("keywords"), list)
    tr = body.get("tree") or {}
    assert tr.get("node_type") in ("AND", "OR", "LEAF")
    assert "cost" in tr
    assert "children_count" in tr


def assert_decompose_body(body: dict, case: DecomposeCase, request_query: Optional[str] = None) -> None:
    """Assert response body matches case; optional request_query for original_query check."""
    if request_query is not None:
        assert body["original_query"] == request_query
    assert body["tier"] == case.tier
    n = len(body["sub_questions"])
    assert n >= case.min_subq, (case.case_id, n, case.min_subq)
    if case.max_subq is not None:
        assert n <= case.max_subq
    assert body["tree"]["node_type"] == case.tree_node_type
    if case.is_complex is not None:
        assert body["is_complex"] is case.is_complex
    if case.intent is not None:
        assert body["intent"] == case.intent
    texts = " | ".join(sq["text"] for sq in body["sub_questions"])
    for s in case.substrings_in_subq:
        assert s in texts, f"{case.case_id}: missing {s!r} in {texts!r}"
    if case.exact_first_subq is not None:
        assert body["sub_questions"][0]["text"] == case.exact_first_subq


# All cases used by ASGI parametrized tests.
DECOMPOSE_CASES: Tuple[DecomposeCase, ...] = (
    DecomposeCase(
        case_id="passthrough_multiplex",
        query="What is MultiplexMemory?",
        tier="PASSTHROUGH",
        min_subq=1,
        max_subq=1,
        tree_node_type="LEAF",
        is_complex=False,
        exact_first_subq="What is MultiplexMemory?",
    ),
    DecomposeCase(
        case_id="conjunction_architecture",
        query=(
            "Explain MultiplexMemory architecture and describe the retrieval pipeline"
        ),
        tier="DETERMINISTIC",
        min_subq=2,
        tree_node_type="AND",
        is_complex=True,
    ),
    DecomposeCase(
        case_id="vs_shorthand",
        query="Grafeo vs KnowledgeGraph",
        tier="DETERMINISTIC",
        min_subq=3,
        max_subq=3,
        tree_node_type="AND",
        is_complex=True,
        intent="COMPARISON",
        substrings_in_subq=("Grafeo", "KnowledgeGraph"),
    ),
    DecomposeCase(
        case_id="differ_from",
        query="How does Grafeo differ from KnowledgeGraph?",
        tier="DETERMINISTIC",
        min_subq=3,
        tree_node_type="AND",
        is_complex=True,
        substrings_in_subq=("Grafeo", "KnowledgeGraph"),
    ),
    DecomposeCase(
        case_id="difference_between",
        query="What is the difference between Qdrant and Grafeo?",
        tier="DETERMINISTIC",
        min_subq=3,
        tree_node_type="AND",
        is_complex=True,
        substrings_in_subq=("Qdrant", "Grafeo"),
    ),
    DecomposeCase(
        case_id="multi_hop_connect",
        query="How does Qdrant connect to AgentLoop?",
        tier="DETERMINISTIC",
        min_subq=3,
        max_subq=3,
        tree_node_type="AND",
        is_complex=True,
        substrings_in_subq=("Qdrant", "AgentLoop"),
    ),
    DecomposeCase(
        case_id="conditional_if",
        query="What happens if Qdrant is unavailable?",
        tier="DETERMINISTIC",
        min_subq=2,
        tree_node_type="AND",
        is_complex=True,
    ),
    DecomposeCase(
        case_id="aggregation_most_deps",
        query="Which components have the most dependencies?",
        tier="PASSTHROUGH",
        min_subq=1,
        max_subq=1,
        tree_node_type="LEAF",
        is_complex=True,
    ),
    DecomposeCase(
        case_id="compare_features_intent",
        query="Compare Grafeo vs KnowledgeGraph features",
        tier="DETERMINISTIC",
        min_subq=3,
        tree_node_type="AND",
        is_complex=True,
        intent="COMPARISON",
        substrings_in_subq=("Grafeo", "KnowledgeGraph"),
    ),
    DecomposeCase(
        case_id="passthrough_qdrant",
        query="What is Qdrant?",
        tier="PASSTHROUGH",
        min_subq=1,
        tree_node_type="LEAF",
        is_complex=False,
        exact_first_subq="What is Qdrant?",
    ),
    DecomposeCase(
        case_id="long_detail_layers",
        query=(
            "Explain in detail how the MultiplexMemory architecture integrates the core "
            "SOTA hybrid layers SQLite Qdrant Grafeo and KnowledgeGraph"
        ),
        tier="DETERMINISTIC",
        min_subq=2,
        tree_node_type="AND",
        is_complex=True,
    ),
    DecomposeCase(
        case_id="passthrough_describe_layers",
        query="Describe memory layers",
        tier="PASSTHROUGH",
        min_subq=1,
        tree_node_type="LEAF",
        is_complex=False,
    ),
    DecomposeCase(
        case_id="conjunction_qdrant_grafeo",
        query="How does Qdrant work and what is Grafeo?",
        tier="DETERMINISTIC",
        min_subq=2,
        tree_node_type="AND",
        is_complex=True,
    ),
    DecomposeCase(
        case_id="russian_conjunction",
        query="Объясни архитектуру памяти и опиши конвейер извлечения данных",
        tier="DETERMINISTIC",
        min_subq=2,
        tree_node_type="AND",
        is_complex=True,
    ),
)


# Subset for Docker integration (short labels for logs).
INTEGRATION_DECOMPOSE_IDS: FrozenSet[str] = frozenset(
    {
        "passthrough_multiplex",
        "differ_from",
        "multi_hop_connect",
        "conjunction_architecture",
    }
)


def integration_decompose_cases() -> Sequence[DecomposeCase]:
    return [c for c in DECOMPOSE_CASES if c.case_id in INTEGRATION_DECOMPOSE_IDS]
