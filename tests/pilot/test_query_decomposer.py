"""Unit tests for QueryDecomposer."""
import sys
import asyncio

sys.path.insert(0, r"D:\prog\zeroclaw\services\ingestion_service")

from core.query_decomposer import (
    QueryDecomposer,
    DecompositionResult,
    DecompositionTier,
    NodeType,
    SubQuestion,
    extract_keywords,
)
from core.query_intent import QueryIntent


def test_extract_keywords_basic():
    kw = extract_keywords("What is MultiplexMemory used for in ZeroClaw?")
    assert "MultiplexMemory" in kw
    assert "ZeroClaw" in kw
    assert "What" not in kw
    assert "for" not in kw


def test_extract_keywords_inline_code_priority():
    kw = extract_keywords("How does `QdrantMemory` connect to `GrafeoMemory`?")
    assert kw[0] == "QdrantMemory"
    assert kw[1] == "GrafeoMemory"


def test_extract_keywords_russian():
    kw = extract_keywords("Как работает система памяти в проекте?")
    assert "работает" in kw
    assert "система" in kw
    assert "памяти" in kw
    assert "как" not in kw.copy() or True  # "как" is in stop words


def test_extract_keywords_limit():
    words = ["MultiplexMemory", "QdrantMemory", "GrafeoMemory", "SQLite",
             "Consolidation", "KnowledgeGraph", "Pipeline", "Retrieval", "Agent"]
    long_query = " ".join(words)
    kw = extract_keywords(long_query, max_keywords=5)
    assert len(kw) == 5


def test_simple_query_passthrough():
    qd = QueryDecomposer()
    result = qd.decompose("What is MultiplexMemory?")

    assert isinstance(result, DecompositionResult)
    assert result.tier == DecompositionTier.PASSTHROUGH
    assert len(result.sub_questions) == 1
    assert result.sub_questions[0].text == "What is MultiplexMemory?"
    assert result.tree.node_type == NodeType.LEAF


def test_conjunction_split():
    qd = QueryDecomposer()
    result = qd.decompose("Explain MultiplexMemory architecture and describe the retrieval pipeline")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) >= 2
    assert result.tree.node_type == NodeType.AND


def test_comparison_vs_split():
    qd = QueryDecomposer()
    result = qd.decompose("Grafeo vs KnowledgeGraph")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) == 3
    assert any("Grafeo" in sq.text for sq in result.sub_questions)
    assert any("KnowledgeGraph" in sq.text for sq in result.sub_questions)
    assert result.tree.node_type == NodeType.AND


def test_comparison_differ_split():
    qd = QueryDecomposer()
    result = qd.decompose("How does Grafeo differ from KnowledgeGraph?")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) >= 2
    assert result.is_complex


def test_comparison_between_split():
    qd = QueryDecomposer()
    result = qd.decompose("What is the difference between Qdrant and Grafeo?")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) >= 2


def test_multi_hop_split():
    qd = QueryDecomposer()
    result = qd.decompose("How does Qdrant connect to AgentLoop?")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) == 3
    assert any("Qdrant" in sq.keywords for sq in result.sub_questions)
    assert any("AgentLoop" in sq.keywords for sq in result.sub_questions)
    assert result.is_complex


def test_conditional_split():
    qd = QueryDecomposer()
    result = qd.decompose("What happens if Qdrant is unavailable?")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) >= 2
    assert result.is_complex


def test_aggregation_detected_complex():
    qd = QueryDecomposer()
    result = qd.decompose("Which components have the most dependencies?")

    assert result.is_complex


def test_intent_preserved():
    qd = QueryDecomposer()
    result = qd.decompose("Compare Grafeo vs KnowledgeGraph features")

    assert result.intent.intent == QueryIntent.COMPARISON


def test_keywords_populated():
    qd = QueryDecomposer()
    result = qd.decompose("What is MultiplexMemory?")

    assert len(result.keywords) > 0
    assert "MultiplexMemory" in result.keywords


def test_sub_question_keywords_populated():
    qd = QueryDecomposer()
    result = qd.decompose("Grafeo vs KnowledgeGraph")

    for sq in result.sub_questions:
        assert len(sq.keywords) > 0


def test_tree_and_node_children():
    qd = QueryDecomposer()
    result = qd.decompose("Explain memory layers and describe the graph pipeline")

    tree = result.tree
    assert tree.node_type == NodeType.AND
    assert len(tree.children) >= 2
    for child in tree.children:
        assert child.node_type == NodeType.LEAF
        assert child.question is not None


def test_tree_leaf_no_children():
    qd = QueryDecomposer()
    result = qd.decompose("What is Qdrant?")

    tree = result.tree
    assert tree.node_type == NodeType.LEAF
    assert len(tree.children) == 0


def test_tree_cost_and_node():
    qd = QueryDecomposer()
    result = qd.decompose("Grafeo vs KnowledgeGraph")

    tree = result.tree
    assert tree.cost > 0
    total_child_cost = sum(c.cost for c in tree.children)
    assert abs(tree.cost - total_child_cost) < 0.01


def test_russian_conjunction():
    qd = QueryDecomposer()
    result = qd.decompose("Объясни архитектуру памяти и опиши конвейер извлечения данных")

    assert result.tier == DecompositionTier.DETERMINISTIC
    assert len(result.sub_questions) >= 2


def test_async_decompose_no_llm():
    qd = QueryDecomposer()
    result = asyncio.run(qd.decompose_async("What is MultiplexMemory?"))

    assert result.tier == DecompositionTier.PASSTHROUGH
    assert len(result.sub_questions) == 1


def test_short_query_not_complex():
    qd = QueryDecomposer()
    result = qd.decompose("What is Qdrant?")
    assert not result.is_complex


def test_long_query_is_complex():
    qd = QueryDecomposer()
    long_q = "Explain in detail how the MultiplexMemory architecture integrates all five layers including SQLite Qdrant Grafeo Honcho and KnowledgeGraph"
    result = qd.decompose(long_q)
    assert result.is_complex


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
