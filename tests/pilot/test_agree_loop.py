"""Unit tests for AgREE self-reflection loop."""
import sys

sys.path.insert(0, r"D:\prog\zeroclaw\services\ingestion_service")

from core.agree_loop import (
    AgREELoop,
    AgREEConfig,
    Verdict,
    EvaluationResult,
    GapInfo,
)
from core.local_graph_builder import LocalGraphAnalysis
from core.query_decomposer import SubQuestion


_DEFAULT_COMMUNITIES = [
    {"community_id": 0, "members": ["multiplex_memory", "qdrant_memory", "grafeo"], "size": 3},
]
_DEFAULT_PAGERANK = [
    {"node_id": "multiplex_memory", "score": 0.9},
    {"node_id": "qdrant_memory", "score": 0.7},
]
_DEFAULT_CHAINS = [
    [{"entity_id": "multiplex_memory", "chunk_ids": ["c1", "c2"], "is_bridge": True}],
    [{"entity_id": "qdrant_memory", "chunk_ids": ["c1", "c3"], "is_bridge": True}],
]


def _make_analysis(
    node_count=10,
    edge_count=15,
    cc=1,
    communities=None,
    pagerank_top=None,
    evidence_chains=None,
) -> LocalGraphAnalysis:
    return LocalGraphAnalysis(
        namespace="_query_test",
        node_count=node_count,
        edge_count=edge_count,
        connected_components=cc,
        communities=_DEFAULT_COMMUNITIES if communities is None else communities,
        pagerank_top=_DEFAULT_PAGERANK if pagerank_top is None else pagerank_top,
        evidence_chains=_DEFAULT_CHAINS if evidence_chains is None else evidence_chains,
    )


def test_sufficient_connected_graph():
    agree = AgREELoop()
    analysis = _make_analysis(cc=1)
    sqs = [SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"])]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory", "Qdrant"])

    assert result.verdict == Verdict.SUFFICIENT
    assert result.coverage_score > 0.5
    assert len(result.gaps) == 0
    assert result.iteration == 1


def test_gaps_disconnected_components():
    config = AgREEConfig(max_cc_components=2)
    agree = AgREELoop(config)
    analysis = _make_analysis(cc=5)
    sqs = [SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"])]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory"])

    assert any(g.gap_type == "disconnected_components" for g in result.gaps)
    assert result.cc_count == 5


def test_gaps_missing_keywords():
    agree = AgREELoop()
    analysis = _make_analysis()
    sqs = [SubQuestion(text="What is the agent loop?", keywords=["agent", "loop"])]

    result = agree.evaluate(analysis, sqs, ["agent", "loop", "pipeline"])

    kw_gaps = [g for g in result.gaps if g.gap_type == "missing_keywords"]
    assert len(kw_gaps) >= 1
    assert "agent" in kw_gaps[0].missing_keywords or "loop" in kw_gaps[0].missing_keywords


def test_gaps_uncovered_subquestion():
    agree = AgREELoop()
    analysis = _make_analysis()
    sqs = [
        SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"]),
        SubQuestion(text="What is the security policy?", keywords=["security", "policy"]),
    ]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory", "security"])

    sq_gaps = [g for g in result.gaps if g.gap_type == "uncovered_subquestion"]
    assert len(sq_gaps) >= 1
    assert "security" in sq_gaps[0].description.lower() or "security" in (sq_gaps[0].missing_keywords or [])


def test_gaps_no_bridges():
    agree = AgREELoop()
    analysis = _make_analysis(evidence_chains=[])
    sqs = [SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"])]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory"])

    bridge_gaps = [g for g in result.gaps if g.gap_type == "no_bridges"]
    assert len(bridge_gaps) == 1


def test_refined_sub_questions_generated():
    agree = AgREELoop()
    analysis = _make_analysis(cc=5, evidence_chains=[])
    sqs = [
        SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"]),
        SubQuestion(text="Explain security model", keywords=["security", "model"]),
    ]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory", "security", "model"])

    assert result.verdict == Verdict.GAPS_FOUND
    assert len(result.refined_sub_questions) > 0


def test_max_iterations_enforced():
    config = AgREEConfig(max_iterations=2)
    agree = AgREELoop(config)
    analysis = _make_analysis(cc=5, evidence_chains=[])
    sqs = [SubQuestion(text="test", keywords=["test"])]
    kws = ["test"]

    r1 = agree.evaluate(analysis, sqs, kws)
    assert r1.iteration == 1

    r2 = agree.evaluate(analysis, sqs, kws)
    assert r2.iteration == 2

    r3 = agree.evaluate(analysis, sqs, kws)
    assert r3.verdict == Verdict.MAX_ITERATIONS
    assert r3.iteration == 3


def test_reset_clears_iteration():
    agree = AgREELoop()
    analysis = _make_analysis()
    sqs = [SubQuestion(text="test", keywords=["test"])]

    agree.evaluate(analysis, sqs, ["test"])
    assert agree.iteration == 1

    agree.reset()
    assert agree.iteration == 0


def test_too_few_nodes_passes():
    config = AgREEConfig(min_nodes_for_eval=5)
    agree = AgREELoop(config)
    analysis = _make_analysis(node_count=2, cc=3, evidence_chains=[])
    sqs = [SubQuestion(text="test", keywords=["nonexistent"])]

    result = agree.evaluate(analysis, sqs, ["nonexistent"])

    assert result.verdict == Verdict.SUFFICIENT
    assert result.details.get("reason") == "too few nodes for meaningful evaluation"


def test_coverage_score_components():
    agree = AgREELoop()
    analysis = _make_analysis(cc=1)
    sqs = [SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"])]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory"])

    assert "cc_score" in result.details
    assert "kw_coverage" in result.details
    assert "sq_coverage" in result.details
    assert "bridge_score" in result.details
    assert 0.0 <= result.coverage_score <= 1.0


def test_keyword_coverage_partial():
    agree = AgREELoop()
    analysis = _make_analysis(
        pagerank_top=[
            {"node_id": "multiplex_memory", "score": 0.9},
        ],
        communities=[
            {"community_id": 0, "members": ["multiplex_memory", "qdrant_memory"], "size": 2},
        ],
    )
    sqs = [SubQuestion(text="test", keywords=["test"])]
    result = agree.evaluate(analysis, sqs, ["MultiplexMemory", "Grafeo", "Qdrant"])

    assert result.keyword_coverage > 0.0
    assert result.keyword_coverage < 1.0


def test_bridge_ratio_partial():
    agree = AgREELoop(AgREEConfig(min_bridge_ratio=0.3))
    analysis = _make_analysis(
        node_count=20,
        evidence_chains=[
            [{"entity_id": "a", "chunk_ids": ["c1", "c2"], "is_bridge": True}],
        ],
    )
    sqs = [SubQuestion(text="test", keywords=["multiplex_memory"])]

    result = agree.evaluate(analysis, sqs, ["multiplex_memory"])

    bridge_score = result.details.get("bridge_score", 0)
    assert 0.0 < bridge_score < 1.0


def test_refinement_limit():
    agree = AgREELoop()
    analysis = _make_analysis(cc=10, evidence_chains=[])
    sqs = [SubQuestion(text="test", keywords=["missing1", "missing2", "missing3"])]
    kws = ["missing1", "missing2", "missing3", "missing4", "missing5", "missing6"]

    result = agree.evaluate(analysis, sqs, kws)

    assert len(result.refined_sub_questions) <= 4


def test_custom_config():
    config = AgREEConfig(
        max_iterations=5,
        min_coverage_score=0.9,
        max_cc_components=1,
        min_bridge_ratio=0.3,
        min_keyword_coverage=0.8,
    )
    agree = AgREELoop(config)

    analysis = _make_analysis(cc=2)
    sqs = [SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"])]

    result = agree.evaluate(analysis, sqs, ["MultiplexMemory"])

    assert any(g.gap_type == "disconnected_components" for g in result.gaps)


if __name__ == "__main__":
    tests = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    passed = 0
    failed = 0
    for test in tests:
        try:
            test()
            print(f"  [OK] {test.__name__}")
            passed += 1
        except Exception as ex:
            print(f"  [FAIL] {test.__name__}: {ex}")
            failed += 1

    print(f"\n{passed} passed, {failed} failed")
    sys.exit(1 if failed else 0)
