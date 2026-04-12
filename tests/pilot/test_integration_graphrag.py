# -*- coding: utf-8 -*-
"""Integration tests against a live Docker stack (ingestion, Qdrant, Grafeo, embedding hub).

Run from repo root or ``tests/pilot``. Requires published ports:
  Ingestion 8888, Qdrant 6444, Grafeo 7474, Embedding gRPC 7777.

Set ``INGESTION_API_KEY`` if the ingestion service enforces an API key (see ``services/ingestion_service/config.yaml``).
"""
from __future__ import annotations

import asyncio
import os
import sys
import uuid

import httpx
import pytest

pytestmark = pytest.mark.integration

_HERE = os.path.dirname(os.path.abspath(__file__))
_INGEST_SVC = os.path.join(_HERE, "..", "..", "services", "ingestion_service")
sys.path.insert(0, os.path.abspath(_INGEST_SVC))
sys.path.insert(0, _HERE)

INGESTION_URL = "http://localhost:8888"
GRAFEO_URL = "http://localhost:7474"
QDRANT_URL = "http://localhost:6444"
EMBEDDING_GRPC = "localhost:7777"


async def _service_up(url: str, timeout: float = 3.0) -> bool:
    try:
        async with httpx.AsyncClient(timeout=timeout) as c:
            r = await c.get(url)
            return r.status_code < 500
    except Exception:
        return False


async def _grafeo_up() -> bool:
    return await _service_up(f"{GRAFEO_URL}/")


async def _qdrant_up() -> bool:
    return await _service_up(f"{QDRANT_URL}/collections")


async def _ingestion_up() -> bool:
    return await _service_up(f"{INGESTION_URL}/v1/health")


def _apply_stack_settings() -> None:
    """Point core clients at host-published Docker ports (test process, not the container)."""
    from core.config import settings

    settings.qdrant.url = QDRANT_URL
    settings.grafeo.url = GRAFEO_URL
    settings.inference_hub.url = EMBEDDING_GRPC


def _ingestion_headers() -> dict:
    from core.config import settings

    key = os.environ.get("INGESTION_API_KEY", settings.server.api_key)
    if key:
        return {"X-API-Key": key}
    return {}


async def _ingest_entities_and_edges(grafeo, graph_json: dict, namespace: str) -> None:
    """Persist extracted graph using GrafeoEntity / GrafeoRelation field names."""
    from core.grafeo_client import GrafeoEntity, GrafeoRelation

    for node in graph_json.get("nodes", []):
        entity = GrafeoEntity(
            id=node["id"],
            name=node["name"],
            type=node.get("label", "Entity"),
            namespace=namespace,
            source_chunk_ids=node.get("source_chunk_ids", []),
            source_doc_ids=node.get("source_doc_ids", []),
            properties={
                "description": node.get("description", ""),
                "confidence": node.get("confidence", 0.5),
                "extraction_tier": node.get("extraction_tier", "schema_builder"),
                "aliases": node.get("aliases", []),
            },
        )
        await grafeo.create_entity(entity)

    for i, edge in enumerate(graph_json.get("edges", [])):
        relation = GrafeoRelation(
            id=edge.get("id") or f"rel_{namespace}_{i}",
            source_id=edge["from"],
            target_id=edge["to"],
            relation_type=edge.get("type", "RELATED_TO"),
            source_chunk_ids=edge.get("source_chunk_ids", []),
            properties={
                "confidence": edge.get("confidence", 0.5),
                "evidence_text": edge.get("evidence_text", ""),
                "source_chunk_ids": edge.get("source_chunk_ids", []),
                "extraction_tier": edge.get("extraction_tier", "schema_builder"),
            },
        )
        await grafeo.create_relation(relation)


@pytest.mark.asyncio
async def test_ingest_and_query_e2e():
    import ingest_benchmark_doc as ibd
    from core.grafeo_client import GrafeoClient
    from core.qdrant_client import QdrantClientWrapper

    if not await _ingestion_up():
        pytest.skip("Service unavailable")
    if not await _grafeo_up():
        pytest.skip("Service unavailable")
    if not await _qdrant_up():
        pytest.skip("Service unavailable")

    _apply_stack_settings()

    ns = f"integ_e2e_{uuid.uuid4().hex[:10]}"
    doc_id = f"integ-doc-{ns}"
    old_ns = ibd.NAMESPACE
    ibd.NAMESPACE = ns

    md = f"""# MultiplexMemory overview

## Storage
MultiplexMemory uses **Qdrant** for dense vector retrieval and **Grafeo** for graph-native analytics.
The integration test namespace is `{ns}`.
"""
    try:
        chunks = ibd.chunk_markdown(md, doc_id)
        graph_json = ibd.extract_graph(chunks)
        chunk_entity_map = ibd.build_chunk_entity_map(ibd.build_entity_chunk_map(graph_json))

        await ibd.embed_and_upsert(chunks, chunk_entity_map)

        grafeo = GrafeoClient()
        try:
            await _ingest_entities_and_edges(grafeo, graph_json, ns)
        finally:
            await grafeo.close()

        async with httpx.AsyncClient(timeout=120.0) as client:
            resp = await client.post(
                f"{INGESTION_URL}/v1/query",
                json={
                    "query": "How does MultiplexMemory use Qdrant and Grafeo?",
                    "namespace": ns,
                    "top_k": 8,
                    "max_agree_iterations": 2,
                },
                headers=_ingestion_headers(),
            )
        if resp.status_code == 403:
            pytest.skip("Service unavailable")
        resp.raise_for_status()
        body = resp.json()

        assert "passages" in body and len(body["passages"]) >= 1
        assert "sub_questions" in body and isinstance(body["sub_questions"], list)
        assert "keywords" in body and isinstance(body["keywords"], list)
        assert "agree" in body and "verdict" in body["agree"]
        assert "total_ms" in body
    finally:
        ibd.NAMESPACE = old_ns
        g2 = GrafeoClient()
        try:
            await g2.delete_namespace(ns)
        finally:
            await g2.close()
        q2 = QdrantClientWrapper()
        try:
            await q2.delete_collection(ns)
        finally:
            q2.close()


@pytest.mark.asyncio
async def test_decompose_real_queries():
    if not await _ingestion_up():
        pytest.skip("Service unavailable")

    queries = {
        "L1": "What is MultiplexMemory?",
        "L2": "How does Qdrant differ from Grafeo?",
        "L3": "How does MultiplexMemory connect to Grafeo?",
        "L4": (
            "What memory layers does ZeroClaw support and how do they interact?"
        ),
    }

    async with httpx.AsyncClient(timeout=30.0) as client:
        for tier, qtext in queries.items():
            resp = await client.post(
                f"{INGESTION_URL}/v1/decompose",
                json={"query": qtext},
                headers=_ingestion_headers(),
            )
            if resp.status_code == 403:
                pytest.skip("Service unavailable")
            resp.raise_for_status()
            body = resp.json()

            assert body.get("original_query") == qtext
            assert "tier" in body
            assert "sub_questions" in body and isinstance(body["sub_questions"], list)
            assert "keywords" in body and isinstance(body["keywords"], list)

            if tier != "L1":
                assert body.get("is_complex") is True
                assert len(body["sub_questions"]) >= 2


@pytest.mark.asyncio
async def test_agree_loop_real_grafeo():
    from core.grafeo_client import GrafeoClient, GrafeoEntity, GrafeoRelation
    from core.local_graph_builder import LocalGraphBuilder, Passage

    if not await _grafeo_up():
        pytest.skip("Service unavailable")

    _apply_stack_settings()

    ns = "test_agree_real"
    grafeo = GrafeoClient()
    try:
        await grafeo.delete_namespace(ns)

        n1, n2, n3 = f"{ns}_a", f"{ns}_b", f"{ns}_c"
        await grafeo.create_entity(
            GrafeoEntity(
                id=n1,
                name="AlphaNode",
                type="Test",
                namespace=ns,
                source_chunk_ids=[],
                properties={},
            )
        )
        await grafeo.create_entity(
            GrafeoEntity(
                id=n2,
                name="BetaNode",
                type="Test",
                namespace=ns,
                source_chunk_ids=[],
                properties={},
            )
        )
        await grafeo.create_entity(
            GrafeoEntity(
                id=n3,
                name="GammaNode",
                type="Test",
                namespace=ns,
                source_chunk_ids=[],
                properties={},
            )
        )
        await grafeo.create_relation(
            GrafeoRelation(
                id=f"{ns}_r1",
                source_id=n1,
                target_id=n2,
                relation_type="LINKS",
                properties={},
            )
        )
        await grafeo.create_relation(
            GrafeoRelation(
                id=f"{ns}_r2",
                source_id=n2,
                target_id=n3,
                relation_type="LINKS",
                properties={},
            )
        )

        passages = [
            Passage(
                chunk_id="c1",
                text="MultiplexMemory integrates Qdrant for vector search.",
                doc_id="d1",
            ),
            Passage(
                chunk_id="c2",
                text="Qdrant works alongside Grafeo for hybrid GraphRAG.",
                doc_id="d1",
            ),
        ]

        builder = LocalGraphBuilder(grafeo)
        try:
            await builder.build(passages)
            analysis = await builder.analyze()
            assert analysis.node_count > 0
            assert analysis.connected_components >= 1
        finally:
            await builder.cleanup()
    finally:
        await grafeo.delete_namespace(ns)
        await grafeo.close()


@pytest.mark.asyncio
async def test_graph_seeds_resolve_to_chunks():
    from core.embedding_client import EmbeddingClient
    from core.grafeo_client import GrafeoClient, GrafeoEntity
    from core.qdrant_client import QdrantClientWrapper
    from qdrant_client.models import FieldCondition, Filter, MatchValue

    if not await _grafeo_up() or not await _qdrant_up():
        pytest.skip("Service unavailable")

    _apply_stack_settings()

    ns = f"integ_seed_{uuid.uuid4().hex[:10]}"
    chunk_id = f"chk_{uuid.uuid4().hex[:12]}"
    marker = "SEED_RESOLVE_MARKER_X7K9"
    doc_id = "seed-doc"
    entity_id = f"ent_{uuid.uuid4().hex[:12]}"
    text = f"Entity content with {marker} for chunk resolution."

    grafeo = GrafeoClient()
    qdrant = QdrantClientWrapper()
    emb = EmbeddingClient()

    try:
        await qdrant.ensure_collection(ns, vector_size=1024)
        vectors = await emb.get_embeddings([text], request_id="integ_seed")
        assert vectors and len(vectors[0]) == 1024

        await qdrant.upsert_chunks(
            ns,
            [
                {
                    "chunk_id": chunk_id,
                    "doc_id": doc_id,
                    "text": text,
                    "section": "test",
                    "char_start": 0,
                    "char_end": len(text),
                    "level": 1,
                    "entity_ids": [entity_id],
                }
            ],
            vectors,
            embedding_model="bge-m3",
            embedding_version="integ",
        )

        await grafeo.create_entity(
            GrafeoEntity(
                id=entity_id,
                name="SeedEntity",
                type="Integration",
                namespace=ns,
                source_chunk_ids=[chunk_id],
                source_doc_ids=[doc_id],
                properties={"role": "seed"},
            )
        )

        loaded = await grafeo.get_entity(entity_id)
        assert loaded is not None
        cids = loaded.source_chunk_ids
        assert chunk_id in cids

        collection = qdrant.collection_name(ns)
        found_text = ""
        for cid in cids:
            results, _ = qdrant.client.scroll(
                collection_name=collection,
                scroll_filter=Filter(
                    must=[FieldCondition(key="chunk_id", match=MatchValue(value=cid))]
                ),
                limit=5,
                with_payload=True,
                with_vectors=False,
            )
            for pt in results:
                found_text = pt.payload.get("text") or ""
                if marker in found_text:
                    break
            if marker in found_text:
                break

        assert marker in found_text
    finally:
        await grafeo.delete_entity(entity_id)
        await grafeo.close()
        await qdrant.delete_collection(ns)
        qdrant.close()
        await emb.close()


@pytest.mark.asyncio
async def test_metrics_endpoint_populated():
    if not await _ingestion_up():
        pytest.skip("Service unavailable")

    headers = _ingestion_headers()

    async with httpx.AsyncClient(timeout=120.0) as client:
        q_resp = await client.post(
            f"{INGESTION_URL}/v1/query",
            json={
                "query": "What is MultiplexMemory?",
                "namespace": "default",
                "top_k": 3,
                "max_agree_iterations": 1,
            },
            headers=headers,
        )
        if q_resp.status_code != 200:
            pytest.skip("Service unavailable")

        m_resp = await client.get(f"{INGESTION_URL}/v1/metrics", headers=headers)
        if m_resp.status_code == 403:
            pytest.skip("Service unavailable")
        m_resp.raise_for_status()
        stats = m_resp.json()

    latencies = stats.get("latencies") or {}
    assert (
        "pipeline_total" in latencies
        or any(k.startswith("pipeline_") for k in latencies)
    ), f"expected pipeline latency keys, got {list(latencies.keys())}"

    if "pipeline_total" in latencies:
        assert latencies["pipeline_total"].get("count", 0) >= 1

    counters = stats.get("counters") or {}
    assert counters.get("pipeline_queries", 0) >= 1


@pytest.mark.asyncio
async def test_reranker_bge_available():
    try:
        import grpc
        from protos import inference_pb2, inference_pb2_grpc
    except ImportError:
        pytest.skip("grpc or protos not available")

    def _call_rerank():
        channel = grpc.insecure_channel(EMBEDDING_GRPC)
        try:
            stub = inference_pb2_grpc.InferenceHubStub(channel)
            return stub.Rerank(
                inference_pb2.RerankRequest(
                    query="What is GraphRAG?",
                    documents=[
                        "GraphRAG combines knowledge graphs with retrieval.",
                        "Cats sleep an average of twelve hours per day.",
                    ],
                    model="BAAI/bge-reranker-v2-m3",
                )
            )
        finally:
            channel.close()

    try:
        response = await asyncio.to_thread(_call_rerank)
    except Exception:
        pytest.skip("Service unavailable")

    assert response.results, "expected rerank results"
    scores = [r.relevance_score for r in response.results]
    assert len(scores) == len(response.results)
    assert all(isinstance(s, float) for s in scores)
