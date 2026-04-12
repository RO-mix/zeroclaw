"""Unit tests for LocalGraphBuilder (mocked Grafeo)."""
import sys
import asyncio
from typing import Dict, Any, List
from unittest.mock import AsyncMock

sys.path.insert(0, r"D:\prog\zeroclaw\services\ingestion_service")

from core.local_graph_builder import (
    LocalGraphBuilder,
    Passage,
    LocalGraphAnalysis,
    _PassageEntityExtractor,
    _CooccurrenceEdge,
)
from core.schema_graph_builder import stable_id


class MockGrafeoClient:
    """Mock Grafeo client that records Cypher queries."""

    def __init__(self):
        self.queries: List[str] = []
        self._algorithm_responses: Dict[str, Any] = {}

    def set_algorithm_response(self, keyword: str, response: Dict):
        self._algorithm_responses[keyword] = response

    async def _execute_cypher(self, query: str, params: Dict = None) -> Dict:
        self.queries.append(query)
        for keyword, response in self._algorithm_responses.items():
            if keyword in query:
                return response
        return {"columns": [], "rows": []}


def test_passage_extractor_inline_code():
    ext = _PassageEntityExtractor()
    text = "The `MultiplexMemory` module uses `QdrantMemory` for vectors."
    ents, edges = ext.extract(text, "c1", "ns")

    names = {e.name for e in ents}
    assert "MultiplexMemory" in names
    assert "QdrantMemory" in names

    assert any(e.label == "Component" for e in ents)
    assert len(edges) > 0


def test_passage_extractor_tech_terms():
    ext = _PassageEntityExtractor()
    text = "We use gRPC and BFS for the retrieval pipeline with PageRank scoring."
    ents, _ = ext.extract(text, "c1", "ns")

    names = {e.name.lower() for e in ents}
    assert "grpc" in names
    assert "bfs" in names
    assert "pagerank" in names


def test_passage_extractor_capitalized():
    ext = _PassageEntityExtractor()
    text = "The Grafeo Server connects to Qdrant for hybrid search."
    ents, _ = ext.extract(text, "c1", "ns")

    names = {e.name for e in ents}
    assert "Grafeo Server" in names or "Grafeo" in names
    assert "Qdrant" in names


def test_passage_extractor_filters_stopwords():
    ext = _PassageEntityExtractor()
    text = "The system processes These records. However this fails."
    ents, _ = ext.extract(text, "c1", "ns")

    names = {e.name for e in ents}
    assert "The" not in names
    assert "These" not in names
    assert "However" not in names


def test_passage_extractor_cooccurrence_edges():
    ext = _PassageEntityExtractor()
    text = "`MultiplexMemory` uses `QdrantMemory` and `GrafeoMemory`."
    ents, edges = ext.extract(text, "c1", "ns")

    assert len(ents) == 3
    assert len(edges) == 3  # 3 choose 2 = 3 pairs


def test_cross_passage_bridges():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="test123")

    passages = [
        Passage(chunk_id="c1", text="`MultiplexMemory` aggregates layers."),
        Passage(chunk_id="c2", text="`MultiplexMemory` uses `QdrantMemory`."),
        Passage(chunk_id="c3", text="`GrafeoMemory` stores graph data."),
    ]

    asyncio.run(builder.build(passages))

    bridges = builder.get_cross_passage_bridges()
    mm_id = stable_id("Component", "MultiplexMemory")
    assert mm_id in bridges
    assert len(bridges[mm_id]) >= 2


def test_namespace_format():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="abc123")

    assert builder.namespace == "_query_abc123"


def test_auto_namespace():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client)

    assert builder.namespace.startswith("_query_")
    assert len(builder.namespace) > len("_query_")


def test_build_writes_to_grafeo():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="test")

    passages = [
        Passage(chunk_id="c1", text="`MultiplexMemory` uses `QdrantMemory`."),
    ]

    asyncio.run(builder.build(passages))

    assert len(client.queries) > 0
    merge_queries = [q for q in client.queries if "MERGE" in q]
    assert len(merge_queries) >= 2  # at least 2 nodes

    ns_queries = [q for q in client.queries if "_query_test" in q]
    assert len(ns_queries) > 0


def test_build_deduplicates_edges():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="dedup")

    passages = [
        Passage(chunk_id="c1", text="`Foo` and `Bar` together."),
        Passage(chunk_id="c2", text="`Foo` and `Bar` again."),
    ]

    asyncio.run(builder.build(passages))

    cooccur_queries = [q for q in client.queries if "CO_OCCURS" in q]
    foo_id = stable_id("Component", "Foo")
    bar_id = stable_id("Component", "Bar")
    pair_key = (min(foo_id, bar_id), max(foo_id, bar_id))
    assert len(cooccur_queries) == 1


def test_analyze_runs_algorithms():
    client = MockGrafeoClient()
    client.set_algorithm_response("pagerank", {
        "columns": ["nodeId", "score"],
        "rows": [["node1", 0.9], ["node2", 0.5]],
    })
    client.set_algorithm_response("louvain", {
        "columns": ["communityId", "members"],
        "rows": [[0, ["node1", "node2"]], [1, ["node3"]]],
    })
    client.set_algorithm_response("connected_components", {
        "columns": ["cc_count"],
        "rows": [[2]],
    })
    client.set_algorithm_response("betweenness_centrality", {
        "columns": ["nodeId", "score"],
        "rows": [["node1", 0.8]],
    })

    builder = LocalGraphBuilder(client, query_id="analyze_test")

    passages = [
        Passage(chunk_id="c1", text="`Alpha` connects to `Beta`."),
        Passage(chunk_id="c2", text="`Alpha` also links `Gamma`."),
    ]

    asyncio.run(builder.build(passages))
    analysis = asyncio.run(builder.analyze())

    assert isinstance(analysis, LocalGraphAnalysis)
    assert analysis.namespace == "_query_analyze_test"
    assert analysis.node_count > 0
    assert len(analysis.pagerank_top) == 2
    assert len(analysis.communities) == 2
    assert analysis.connected_components == 2
    assert len(analysis.bridges) == 1


def test_analyze_empty_graph():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="empty")

    analysis = asyncio.run(builder.analyze())
    assert analysis.node_count == 0
    assert analysis.edge_count == 0


def test_evidence_chains_from_bridges():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="chains")

    passages = [
        Passage(chunk_id="c1", text="`SharedEntity` and `Local1`."),
        Passage(chunk_id="c2", text="`SharedEntity` and `Local2`."),
        Passage(chunk_id="c3", text="`SharedEntity` and `Local3`."),
    ]

    asyncio.run(builder.build(passages))
    analysis = asyncio.run(builder.analyze())

    assert len(analysis.evidence_chains) >= 1
    top_chain = analysis.evidence_chains[0]
    assert top_chain[0]["is_bridge"] is True
    assert len(top_chain[0]["chunk_ids"]) >= 2


def test_cleanup_deletes_namespace():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="cleanup_test")

    passages = [Passage(chunk_id="c1", text="`SomeEntity` exists.")]
    asyncio.run(builder.build(passages))
    assert builder.node_count > 0

    asyncio.run(builder.cleanup())
    assert builder.node_count == 0

    delete_queries = [q for q in client.queries if "DETACH DELETE" in q]
    assert len(delete_queries) == 1
    assert "_query_cleanup_test" in delete_queries[0]


def test_get_chunk_ids_for_entity():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="chunks")

    passages = [
        Passage(chunk_id="c1", text="`MultiplexMemory` does stuff."),
        Passage(chunk_id="c2", text="`MultiplexMemory` more stuff."),
    ]

    asyncio.run(builder.build(passages))

    mm_id = stable_id("Component", "MultiplexMemory")
    chunk_ids = builder.get_chunk_ids_for_entity(mm_id)
    assert "c1" in chunk_ids
    assert "c2" in chunk_ids


def test_get_chunk_ids_missing_entity():
    client = MockGrafeoClient()
    builder = LocalGraphBuilder(client, query_id="missing")

    assert builder.get_chunk_ids_for_entity("nonexistent") == []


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
