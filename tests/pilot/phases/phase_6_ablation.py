# -*- coding: utf-8 -*-
import time
import json
from typing import List, Dict, Any
from dataclasses import asdict
from orchestrator import PhaseResult

SERVICES = {
    "ingestion": "http://localhost:8888",
}

async def run(phase_num: int = 6) -> PhaseResult:
    """Phase 6: Ablation study (vector-only baseline vs full pipeline)."""
    t = time.monotonic()
    try:
        from benchmark_graphrag import QUERIES, run_query

        full_results: List[Dict[str, Any]] = []
        vec_results: List[Dict[str, Any]] = []

        for q in QUERIES[:4]:
            r_full = await run_query(q, SERVICES["ingestion"])
            full_results.append(asdict(r_full))

            r_vec: Dict[str, Any] = {
                "query_id": q.id + "_vec", "level": q.level,
                "query": q.query, "total_ms": 0, "passage_count": 0,
                "expected_entity_hits": 0, "expected_entity_total": len(q.expected_entities),
                "error": None,
            }
            t_vec = time.monotonic()
            try:
                from core.embedding_client import EmbeddingClient
                from core.qdrant_client import QdrantClientWrapper

                emb = EmbeddingClient()
                qdrant = QdrantClientWrapper()
                embeddings = await emb.get_embeddings([q.query])
                if embeddings:
                    search_results = await qdrant.search(
                        namespace="sota_benchmark", query_vector=embeddings[0], limit=10)
                    r_vec["passage_count"] = len(search_results)
                    all_text = json.dumps(search_results).lower()
                    r_vec["expected_entity_hits"] = sum(
                        1 for e in q.expected_entities if e.lower() in all_text)
                r_vec["total_ms"] = int((time.monotonic() - t_vec) * 1000)
                await emb.close()
            except Exception as e:
                r_vec["total_ms"] = int((time.monotonic() - t_vec) * 1000)
                r_vec["error"] = str(e)

            vec_results.append(r_vec)

        comparisons = []
        for rf, rv in zip(full_results, vec_results):
            comparisons.append({
                "query_id": rf.get("query_id"),
                "full_ms": rf.get("total_ms", 0),
                "vec_ms": rv.get("total_ms", 0),
                "full_hits": rf.get("expected_entity_hits", 0),
                "vec_hits": rv.get("expected_entity_hits", 0),
                "graph_lift": rf.get("expected_entity_hits", 0) - rv.get("expected_entity_hits", 0),
            })

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=phase_num, name="Ablation Study (Vector-Only)", status="passed",
            duration_ms=duration,
            details={"ablation": {"comparisons": comparisons}},
        )
    except Exception as e:
        return PhaseResult(
            phase=phase_num, name="Ablation Study (Vector-Only)", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])
