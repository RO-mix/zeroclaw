# -*- coding: utf-8 -*-
import time
import httpx
import json
from typing import List
from dataclasses import asdict
from orchestrator import PhaseResult, AlgorithmBenchmark

SERVICES = {
    "grafeo": "http://localhost:7474",
}

async def run(phase_num: int = 9) -> PhaseResult:
    """Phase 9: Algorithm-specific micro-benchmarks."""
    t = time.monotonic()
    all_benchmarks: List[AlgorithmBenchmark] = []
    errors: List[str] = []

    for runner_name, runner_fn in [
        ("decomposer", _bench_decomposer),
        ("grafeo_algos", _bench_grafeo_algos),
        ("agree_loop", _bench_agree_loop),
        ("qdrant_modes", _bench_qdrant_modes),
    ]:
        try:
            results = await runner_fn()
            all_benchmarks.extend(results)
        except Exception as e:
            errors.append(f"{runner_name}: {e}")

    duration = (time.monotonic() - t) * 1000
    return PhaseResult(
        phase=phase_num, name="Algorithm Micro-Benchmarks",
        status="passed" if not errors else "failed",
        duration_ms=duration,
        details={"benchmarks": [asdict(b) for b in all_benchmarks]},
        errors=errors,
    )

async def _bench_decomposer() -> List[AlgorithmBenchmark]:
    from core.query_decomposer import QueryDecomposer
    qd = QueryDecomposer()
    queries = [
        "What is MultiplexMemory?",
        "How does Qdrant differ from Grafeo?",
        "Compare Static Schema Graph and Dynamic Local Graph",
        "What are the 5 memory layers?",
        "Explain RRF fusion",
    ]
    results: List[AlgorithmBenchmark] = []
    for q in queries:
        t = time.monotonic()
        try:
            decomp = qd.decompose(q)
            lat = (time.monotonic() - t) * 1000
            results.append(AlgorithmBenchmark(
                name=f"decompose: {q[:30]}", category="decomposer",
                latency_ms=lat, success=True,
                details={"sub_questions": len(decomp.sub_questions)},
            ))
        except Exception as e:
            results.append(AlgorithmBenchmark(
                name=f"decompose: {q[:30]}", category="decomposer",
                latency_ms=(time.monotonic() - t) * 1000, success=False,
                details={"error": str(e)},
            ))
    return results

async def _bench_grafeo_algos() -> List[AlgorithmBenchmark]:
    results: List[AlgorithmBenchmark] = []
    async with httpx.AsyncClient(timeout=10.0) as client:
        algos = [
            ("PageRank", "CALL algo.pagerank() YIELD nodeId, score RETURN nodeId, score LIMIT 5"),
            ("BFS", "MATCH (n) RETURN n LIMIT 5"),
        ]
        for algo_name, cypher in algos:
            t = time.monotonic()
            try:
                r = await client.post(f"{SERVICES['grafeo']}/cypher", json={"query": cypher})
                lat = (time.monotonic() - t) * 1000
                results.append(AlgorithmBenchmark(
                    name=algo_name, category="grafeo",
                    latency_ms=lat, success=r.status_code == 200,
                    details={"status": r.status_code},
                ))
            except Exception as e:
                results.append(AlgorithmBenchmark(
                    name=algo_name, category="grafeo",
                    latency_ms=(time.monotonic() - t) * 1000, success=False,
                    details={"error": str(e)},
                ))
    return results

async def _bench_agree_loop() -> List[AlgorithmBenchmark]:
    from core.agree_loop import AgREELoop, AgREEConfig
    from core.local_graph_builder import LocalGraphAnalysis
    from core.query_decomposer import SubQuestion
    results: List[AlgorithmBenchmark] = []
    agree = AgREELoop(AgREEConfig())
    analysis = LocalGraphAnalysis(
        namespace="bench", node_count=10, edge_count=20,
        connected_components=1, communities=[], pagerank_top=[],
        evidence_chains=[],
    )
    sub_qs = [SubQuestion(text="test", keywords=["test"])]
    t = time.monotonic()
    try:
        res = agree.evaluate(analysis, sub_qs, ["test"])
        lat = (time.monotonic() - t) * 1000
        results.append(AlgorithmBenchmark(
            name="agree_eval", category="agree",
            latency_ms=lat, success=True,
            details={"verdict": res.verdict.name},
        ))
    except Exception as e:
        results.append(AlgorithmBenchmark(
            name="agree_eval", category="agree",
            latency_ms=(time.monotonic() - t) * 1000, success=False,
            details={"error": str(e)},
        ))
    return results

async def _bench_qdrant_modes() -> List[AlgorithmBenchmark]:
    results: List[AlgorithmBenchmark] = []
    try:
        from core.embedding_client import EmbeddingClient
        from core.qdrant_client import QdrantClientWrapper
        emb = EmbeddingClient()
        qdrant = QdrantClientWrapper()
        t = time.monotonic()
        embs = await emb.get_embeddings(["test"])
        if embs:
            await qdrant.search(namespace="sota_benchmark", query_vector=embs[0], limit=1)
        lat = (time.monotonic() - t) * 1000
        results.append(AlgorithmBenchmark(
            name="qdrant_search", category="qdrant",
            latency_ms=lat, success=True,
        ))
        await emb.close()
    except Exception as e:
        results.append(AlgorithmBenchmark(
            name="qdrant_search", category="qdrant",
            latency_ms=0, success=False,
            details={"error": str(e)},
        ))
    return results
