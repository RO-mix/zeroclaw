# -*- coding: utf-8 -*-
"""Graph-RAG query pipeline and chunk fetch — shared by FastAPI and gRPC."""

from __future__ import annotations

import logging
import time
from typing import List

from pydantic import BaseModel

_LOG = logging.getLogger("graph_rag_pipeline")


class QueryRequest(BaseModel):
    query: str
    namespace: str = "default"
    top_k: int = 10
    max_agree_iterations: int = 2
    include_analysis: bool = True
    include_pipeline_debug: bool = False


class ChunksRequest(BaseModel):
    chunk_ids: List[str]
    namespace: str = "default"


async def execute_get_chunks(req: ChunksRequest) -> dict:
    """Fetch specific chunks by ID from Qdrant (same behavior as POST /v1/chunks)."""
    from core.qdrant_client import QdrantClientWrapper

    qdrant = QdrantClientWrapper()
    collection = qdrant.collection_name(req.namespace)

    try:
        results = qdrant.client.scroll(
            collection_name=collection,
            scroll_filter=None,
            limit=len(req.chunk_ids),
            with_payload=True,
            with_vectors=False,
        )
        points = results[0] if results else []
        chunks = []
        requested = set(req.chunk_ids)
        for point in points:
            cid = point.payload.get("chunk_id", "")
            if cid in requested:
                chunks.append(
                    {
                        "chunk_id": cid,
                        "text": point.payload.get("text", ""),
                        "doc_id": point.payload.get("doc_id", ""),
                        "section": point.payload.get("section", ""),
                        "entity_ids": point.payload.get("entity_ids", []),
                    }
                )
        return {"chunks": chunks, "found": len(chunks), "requested": len(req.chunk_ids)}
    except Exception as e:
        _LOG.error("Chunk fetch failed: %s", e)
        raise


async def execute_graph_rag_query(req: QueryRequest) -> dict:
    """Full Graph-RAG pipeline (same behavior as POST /v1/query)."""
    from types import SimpleNamespace

    from core.decompose_bridge import decompose_http_dict
    from core.local_graph_builder import LocalGraphBuilder, Passage
    from core.agree_loop import AgREELoop, AgREEConfig, Verdict
    from core.grafeo_client import GrafeoClient
    from core.qdrant_client import QdrantClientWrapper
    from core.embedding_client import EmbeddingClient

    t_start = time.monotonic()
    pipeline_log = []

    d = decompose_http_dict(req.query)
    decomp = SimpleNamespace(
        sub_questions=[
            SimpleNamespace(text=s["text"], keywords=s.get("keywords", []))
            for s in d["sub_questions"]
        ],
        keywords=d["keywords"],
        tier=SimpleNamespace(name=d["tier"]),
    )
    pipeline_log.append(
        {"step": "decompose", "tier": decomp.tier.name, "sub_questions": len(decomp.sub_questions)}
    )

    embedding_client = EmbeddingClient()
    qdrant = QdrantClientWrapper()
    all_passages: List[dict] = []
    seen_chunk_ids: set = set()

    t_search = time.monotonic()
    vector_debug: List[dict] = []
    for sq in decomp.sub_questions:
        before = len(seen_chunk_ids)
        q_hits = 0
        try:
            embeddings = await embedding_client.get_embeddings([sq.text])
            if embeddings:
                results = await qdrant.search(
                    namespace=req.namespace,
                    query_vector=embeddings[0],
                    limit=req.top_k,
                )
                q_hits = len(results)
                for r in results:
                    cid = r.get("chunk_id", "")
                    if cid and cid not in seen_chunk_ids:
                        seen_chunk_ids.add(cid)
                        all_passages.append(r)
        except Exception as e:
            _LOG.warning(
                "Search failed for sub-question %s: %s", sq.text[:80], e
            )
        if req.include_pipeline_debug:
            vector_debug.append(
                {
                    "sub_question_preview": sq.text[:160],
                    "qdrant_hits": q_hits,
                    "new_unique_chunks": len(seen_chunk_ids) - before,
                }
            )

    pipeline_log.append(
        {
            "step": "vector_search",
            "passages": len(all_passages),
            "ms": int((time.monotonic() - t_search) * 1000),
        }
    )

    t_graph_seed = time.monotonic()
    grafeo = GrafeoClient()
    graph_seed_chunks: List[str] = []
    graph_seed_debug: List[dict] = []
    try:
        for kw in decomp.keywords[:5]:
            kw_esc = kw.replace("'", "\\'")
            cypher = (
                f"MATCH (n) WHERE n.name =~ '(?i).*{kw_esc}.*' "
                f"AND (n.namespace = '{req.namespace}' OR n.namespace IS NULL) "
                f"RETURN n.source_chunk_ids LIMIT 5"
            )
            result = await grafeo._execute_cypher(cypher)
            rows = result.get("rows", [])
            added_here = 0
            for row in rows:
                if row and isinstance(row[0], list):
                    graph_seed_chunks.extend(row[0])
                    added_here += len(row[0])
                elif row and isinstance(row[0], str):
                    parts = row[0].split("|")
                    graph_seed_chunks.extend(parts)
                    added_here += len(parts)
            if req.include_pipeline_debug:
                graph_seed_debug.append(
                    {
                        "keyword": kw,
                        "cypher_rows": len(rows),
                        "chunk_refs_added": added_here,
                    }
                )
    except Exception as e:
        _LOG.warning("Grafeo seed lookup failed (non-fatal): %s", e)

    pipeline_log.append(
        {
            "step": "graph_seeds",
            "seed_chunks": len(graph_seed_chunks),
            "ms": int((time.monotonic() - t_graph_seed) * 1000),
        }
    )

    passages = [
        Passage(
            chunk_id=p.get("chunk_id", ""),
            text=p.get("text", ""),
            doc_id=p.get("doc_id", ""),
            score=p.get("score", 0.0),
        )
        for p in all_passages
    ]

    t_local_graph = time.monotonic()
    builder = LocalGraphBuilder(grafeo)
    await builder.build(passages)
    analysis = await builder.analyze()
    pipeline_log.append(
        {
            "step": "local_graph",
            "nodes": analysis.node_count,
            "edges": analysis.edge_count,
            "ms": int((time.monotonic() - t_local_graph) * 1000),
        }
    )

    t_agree = time.monotonic()
    agree_config = AgREEConfig(max_iterations=req.max_agree_iterations)
    agree = AgREELoop(agree_config)
    eval_result = agree.evaluate(analysis, decomp.sub_questions, decomp.keywords)

    agree_iterations = 1
    while eval_result.verdict == Verdict.GAPS_FOUND and agree_iterations < req.max_agree_iterations:
        agree_iterations += 1
        for rsq in eval_result.refined_sub_questions:
            try:
                embeddings = await embedding_client.get_embeddings([rsq.text])
                if embeddings:
                    results = await qdrant.search(
                        namespace=req.namespace,
                        query_vector=embeddings[0],
                        limit=5,
                    )
                    for r in results:
                        cid = r.get("chunk_id", "")
                        if cid and cid not in seen_chunk_ids:
                            seen_chunk_ids.add(cid)
                            passages.append(
                                Passage(
                                    chunk_id=cid,
                                    text=r.get("text", ""),
                                    doc_id=r.get("doc_id", ""),
                                    score=r.get("score", 0.0),
                                )
                            )
            except Exception:
                pass

        await builder.cleanup()
        builder = LocalGraphBuilder(grafeo)
        await builder.build(passages)
        analysis = await builder.analyze()
        eval_result = agree.evaluate(analysis, decomp.sub_questions, decomp.keywords)

    pipeline_log.append(
        {
            "step": "agree",
            "verdict": eval_result.verdict.name,
            "iterations": agree_iterations,
            "coverage": round(eval_result.coverage_score, 3),
            "ms": int((time.monotonic() - t_agree) * 1000),
        }
    )

    def _gap_dict(g):
        return {
            "type": g.gap_type,
            "description": g.description,
            "missing_keywords": list(g.missing_keywords),
            "suggested_refinement": g.suggested_refinement,
            "severity": round(g.severity, 4),
        }

    response = {
        "query": req.query,
        "sub_questions": [{"text": sq.text, "keywords": sq.keywords} for sq in decomp.sub_questions],
        "passages": [
            {"chunk_id": p.chunk_id, "doc_id": p.doc_id, "score": p.score} for p in passages[:20]
        ],
        "evidence_chains": analysis.evidence_chains[:10],
        "agree": {
            "verdict": eval_result.verdict.name,
            "iterations": agree_iterations,
            "coverage_score": round(eval_result.coverage_score, 3),
            "gaps": [{"type": g.gap_type, "description": g.description} for g in eval_result.gaps],
        },
        "graph_seeds": graph_seed_chunks[:20],
        "keywords": decomp.keywords,
        "total_ms": int((time.monotonic() - t_start) * 1000),
    }

    if req.include_analysis:
        response["analysis"] = {
            "node_count": analysis.node_count,
            "edge_count": analysis.edge_count,
            "connected_components": analysis.connected_components,
            "communities": len(analysis.communities),
            "pagerank_top": analysis.pagerank_top[:5],
            "bridges": analysis.bridges[:5],
        }

    response["pipeline_log"] = pipeline_log

    if req.include_pipeline_debug:
        response["pipeline_debug"] = {
            "vector_per_subquestion": vector_debug,
            "graph_seed_keywords": graph_seed_debug,
            "local_graph_namespace": analysis.namespace,
            "agree_signals": {
                "cc_count": eval_result.cc_count,
                "community_count": eval_result.community_count,
                "bridge_metric": eval_result.bridge_count,
                "keyword_coverage": round(eval_result.keyword_coverage, 4),
                "score_components": eval_result.details,
            },
            "agree_gaps_full": [_gap_dict(g) for g in eval_result.gaps],
            "refined_sub_questions_last": [
                {"text": rq.text, "keywords": rq.keywords} for rq in eval_result.refined_sub_questions
            ],
        }

    from core.metrics import record_latency, increment as metrics_increment

    for step in pipeline_log:
        ms = step.get("ms")
        if ms is not None:
            record_latency(f"pipeline_{step['step']}", float(ms))
    record_latency("pipeline_total", float(response["total_ms"]))
    metrics_increment("pipeline_queries")

    await builder.cleanup()

    return response
