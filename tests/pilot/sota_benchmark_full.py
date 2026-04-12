#!/usr/bin/env python3
"""
SOTA Benchmark Full Orchestrator.

10-phase master runner combining all Graph-RAG benchmarks, algorithm
micro-benchmarks, LLM-as-a-Judge multi-turn dialogues, Prometheus metrics,
and a unified JSON+console report.

Usage:
    python sota_benchmark_full.py [--phases 1,2,3] [--output report.json] [--llm-judge]
"""
import asyncio
import json
import time
import sys
import os
import logging
from dataclasses import dataclass, field, asdict
from datetime import datetime
from pathlib import Path
from typing import Dict, List, Any, Optional

sys.path.insert(0, os.path.dirname(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

import httpx

_LOG = logging.getLogger("sota_benchmark")

SERVICES = {
    "qdrant": "http://localhost:6444",
    "grafeo": "http://localhost:7474",
    "honcho": "http://localhost:8000",
    "embedding": "localhost:7777",
    "ingestion": "http://localhost:8888",
    "gateway": "http://localhost:3000",
    "redis": "localhost:6379",
}


# ---------------------------------------------------------------------------
# Dataclasses
# ---------------------------------------------------------------------------

@dataclass
class ServiceHealth:
    name: str
    url: str
    available: bool
    latency_ms: float = 0.0
    error: str = ""


@dataclass
class PhaseResult:
    phase: int
    name: str
    status: str  # "passed", "failed", "skipped"
    duration_ms: float
    details: Dict[str, Any] = field(default_factory=dict)
    errors: List[str] = field(default_factory=list)


@dataclass
class AlgorithmBenchmark:
    name: str
    category: str  # "decomposer", "local_graph", "agree", "grafeo", "qdrant"
    latency_ms: float
    success: bool
    details: Dict[str, Any] = field(default_factory=dict)


@dataclass
class FullBenchmarkReport:
    timestamp: str
    total_duration_ms: float
    phases: List[PhaseResult]
    service_health: List[ServiceHealth]
    algorithm_benchmarks: List[AlgorithmBenchmark]
    graph_rag_results: List[Dict[str, Any]]
    multi_turn_results: Optional[Dict[str, Any]]
    prometheus_deltas: Optional[Dict[str, Any]]
    ingestion_metrics: Optional[Dict[str, Any]]
    ablation_results: Optional[Dict[str, Any]]
    summary: Dict[str, Any] = field(default_factory=dict)


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

async def _check_tcp(host_port: str) -> bool:
    """Check TCP connectivity to host:port."""
    try:
        host, port = host_port.rsplit(":", 1)
        host = host.replace("http://", "").replace("https://", "")
        _, writer = await asyncio.wait_for(
            asyncio.open_connection(host, int(port)), timeout=3.0)
        writer.close()
        await writer.wait_closed()
        return True
    except Exception:
        return False


async def check_service_health() -> List[ServiceHealth]:
    """Probe every backend service for availability."""
    results: List[ServiceHealth] = []
    async with httpx.AsyncClient(timeout=5.0) as client:
        for name, url in SERVICES.items():
            if name in ("redis", "embedding"):
                available = await _check_tcp(url)
                results.append(ServiceHealth(name=name, url=url, available=available))
                continue
            try:
                t = time.monotonic()
                health_url = {
                    "qdrant": f"{url}/collections",
                    "grafeo": f"{url}/",
                    "honcho": f"{url}/",
                    "ingestion": f"{url}/health",
                    "gateway": f"{url}/health",
                }.get(name, f"{url}/")
                r = await client.get(health_url)
                latency = (time.monotonic() - t) * 1000
                results.append(ServiceHealth(
                    name=name, url=url,
                    available=r.status_code < 500,
                    latency_ms=latency,
                ))
            except Exception as e:
                results.append(ServiceHealth(
                    name=name, url=url, available=False, error=str(e)))
    return results


# ---------------------------------------------------------------------------
# Phase implementations
# ---------------------------------------------------------------------------

async def run_phase_1() -> PhaseResult:
    """Phase 1: Service health check."""
    t = time.monotonic()
    try:
        health = await check_service_health()
        duration = (time.monotonic() - t) * 1000
        all_ok = all(s.available for s in health)
        errors = [f"{s.name}: {s.error or 'unavailable'}" for s in health if not s.available]
        return PhaseResult(
            phase=1, name="Service Health Check",
            status="passed" if all_ok else "failed",
            duration_ms=duration,
            details={"services": [asdict(s) for s in health]},
            errors=errors,
        )
    except Exception as e:
        return PhaseResult(
            phase=1, name="Service Health Check", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_2() -> PhaseResult:
    """Phase 2: Ingest benchmark document."""
    t = time.monotonic()
    try:
        from ingest_benchmark_doc import (
            chunk_markdown, extract_graph, build_entity_chunk_map,
            build_chunk_entity_map, embed_and_upsert, ingest_graph,
            DOC_PATH, DOC_ID,
        )

        if not DOC_PATH.exists():
            return PhaseResult(
                phase=2, name="Ingest Benchmark Document", status="failed",
                duration_ms=(time.monotonic() - t) * 1000,
                errors=[f"Document not found: {DOC_PATH}"])

        text = DOC_PATH.read_text(encoding="utf-8")
        chunks = chunk_markdown(text, DOC_ID)
        graph_json = extract_graph(chunks)
        entity_chunk_map = build_entity_chunk_map(graph_json)
        chunk_entity_map = build_chunk_entity_map(entity_chunk_map)

        upserted = 0
        try:
            ids = await embed_and_upsert(chunks, chunk_entity_map)
            upserted = len(ids)
        except Exception as e:
            _LOG.warning("Qdrant upsert failed (continuing): %s", e)

        try:
            await ingest_graph(graph_json)
        except Exception as e:
            _LOG.warning("Grafeo ingestion failed (continuing): %s", e)

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=2, name="Ingest Benchmark Document", status="passed",
            duration_ms=duration,
            details={
                "chunks": len(chunks),
                "entities": len(graph_json.get("nodes", [])),
                "relations": len(graph_json.get("edges", [])),
                "upserted_to_qdrant": upserted,
            },
        )
    except Exception as e:
        return PhaseResult(
            phase=2, name="Ingest Benchmark Document", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_3(collector: Any) -> PhaseResult:
    """Phase 3: Scrape Prometheus baseline."""
    t = time.monotonic()
    try:
        snapshots = await collector.scrape_all()
        duration = (time.monotonic() - t) * 1000
        captured = {k: v is not None for k, v in snapshots.items()}
        return PhaseResult(
            phase=3, name="Prometheus Baseline Scrape", status="passed",
            duration_ms=duration,
            details={"sources_captured": captured},
        )
    except Exception as e:
        return PhaseResult(
            phase=3, name="Prometheus Baseline Scrape", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_4() -> PhaseResult:
    """Phase 4: Run Graph-RAG queries (8 queries L1-L4)."""
    t = time.monotonic()
    try:
        from benchmark_graphrag import QUERIES, run_query

        results_list: List[Dict[str, Any]] = []
        errors: List[str] = []
        for q in QUERIES:
            r = await run_query(q, SERVICES["ingestion"])
            rd = asdict(r)
            results_list.append(rd)
            if r.error:
                errors.append(f"{r.query_id}: {r.error}")

        duration = (time.monotonic() - t) * 1000
        avg_ms = (sum(r.get("total_ms", 0) for r in results_list) / len(results_list)
                  if results_list else 0)
        return PhaseResult(
            phase=4, name="Graph-RAG Queries", status="passed" if not errors else "failed",
            duration_ms=duration,
            details={
                "results": results_list,
                "query_count": len(results_list),
                "avg_latency_ms": round(avg_ms, 1),
            },
            errors=errors,
        )
    except Exception as e:
        return PhaseResult(
            phase=4, name="Graph-RAG Queries", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_5(use_llm_judge: bool) -> PhaseResult:
    """Phase 5: Run multi-turn LLM-as-Judge dialogues."""
    t = time.monotonic()
    try:
        from multi_turn_judge import run_all_scenarios, BenchmarkReport

        report: BenchmarkReport = await run_all_scenarios(use_llm_judge=use_llm_judge)

        scenarios_data = []
        for sc in report.scenarios:
            scenarios_data.append({
                "scenario_id": sc.scenario_id,
                "scenario_name": sc.scenario_name,
                "aggregate_score": sc.aggregate_score,
                "total_latency_ms": sc.total_latency_ms,
                "graph_rag_activations": sc.graph_rag_activations,
                "memory_recalls": sc.memory_recalls,
                "turns": [
                    {
                        "turn": tr.turn_number,
                        "overall": round(tr.score.overall, 3),
                        "latency_ms": tr.latency_ms,
                        "matched": tr.matched_keywords,
                    }
                    for tr in sc.turns
                ],
            })

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=5, name="Multi-Turn LLM-as-Judge",
            status="passed",
            duration_ms=duration,
            details={
                "report": {
                    "overall_score": report.overall_score,
                    "total_duration_ms": report.total_duration_ms,
                    "scenarios": scenarios_data,
                },
            },
        )
    except Exception as e:
        return PhaseResult(
            phase=5, name="Multi-Turn LLM-as-Judge", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_6() -> PhaseResult:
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
            phase=6, name="Ablation Study (Vector-Only)", status="passed",
            duration_ms=duration,
            details={"ablation": {"comparisons": comparisons}},
        )
    except Exception as e:
        return PhaseResult(
            phase=6, name="Ablation Study (Vector-Only)", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_7(collector: Any) -> PhaseResult:
    """Phase 7: Scrape Prometheus post-benchmark and compute deltas."""
    t = time.monotonic()
    try:
        await collector.scrape_all()

        deltas: Dict[str, Any] = {}
        for source in ("zeroclaw", "ingestion"):
            delta = collector.compute_delta(source)
            if delta:
                deltas[source] = {
                    "duration_s": delta.duration_seconds,
                    "changed_metrics": len(delta.deltas),
                    "counters_incremented": len(delta.counters),
                    "deltas": [asdict(d) for d in delta.deltas[:50]],
                }

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=7, name="Prometheus Post-Benchmark", status="passed",
            duration_ms=duration,
            details={"deltas": deltas},
        )
    except Exception as e:
        return PhaseResult(
            phase=7, name="Prometheus Post-Benchmark", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_8() -> PhaseResult:
    """Phase 8: Collect /v1/metrics from ingestion service."""
    t = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=10.0) as client:
            r = await client.get(f"{SERVICES['ingestion']}/v1/metrics")
            r.raise_for_status()
            metrics = r.json() if "json" in r.headers.get("content-type", "") else {"raw": r.text}

        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=8, name="Ingestion Service Metrics", status="passed",
            duration_ms=duration,
            details={"metrics": metrics},
        )
    except Exception as e:
        return PhaseResult(
            phase=8, name="Ingestion Service Metrics", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


async def run_phase_9() -> PhaseResult:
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
        phase=9, name="Algorithm Micro-Benchmarks",
        status="passed" if not errors else "failed",
        duration_ms=duration,
        details={"benchmarks": [asdict(b) for b in all_benchmarks]},
        errors=errors,
    )


async def run_phase_10(report: FullBenchmarkReport) -> PhaseResult:
    """Phase 10: Generate unified report (summary computation)."""
    t = time.monotonic()
    try:
        phase_statuses = {p.phase: p.status for p in report.phases}
        _LOG.info("Phase 10: report generated — %s", phase_statuses)
        duration = (time.monotonic() - t) * 1000
        return PhaseResult(
            phase=10, name="Report Generation", status="passed",
            duration_ms=duration,
            details={"phase_statuses": phase_statuses},
        )
    except Exception as e:
        return PhaseResult(
            phase=10, name="Report Generation", status="failed",
            duration_ms=(time.monotonic() - t) * 1000, errors=[str(e)])


# ---------------------------------------------------------------------------
# Phase 9 micro-benchmark subroutines
# ---------------------------------------------------------------------------

async def _bench_decomposer() -> List[AlgorithmBenchmark]:
    """Benchmark QueryDecomposer with 20 queries of varying complexity."""
    from core.query_decomposer import QueryDecomposer

    qd = QueryDecomposer()
    queries = [
        "What is MultiplexMemory?",
        "How does Qdrant differ from Grafeo?",
        "What happens if the graph database is down?",
        "How does MultiplexMemory connect to Grafeo through the retrieval pipeline?",
        "Compare Static Schema Graph and Dynamic Local Graph in terms of persistence and use case",
        "What are the 5 memory layers and what role does each play?",
        "Explain RRF fusion and how it combines results from vector, FTS, and graph stages",
        "What is the AgREE loop and how does it use connected components to detect gaps?",
        "If Qdrant returns 10 results and Grafeo returns 5 entity seeds, how does RRF merge them?",
        "Describe the full query pipeline from user question to final ranked response",
        "What is ZeroClaw?",
        "List all retrieval stages",
        "How does BFS expansion work in graph_rag?",
        "What is the role of confidence scores in entity extraction?",
        "How are chunk IDs linked to graph entities?",
        "What is the difference between dense and sparse vector search?",
        "Explain keyword extraction and stop word filtering",
        "How does the LocalGraphBuilder create cross-passage bridges?",
        "What Grafeo algorithms are used and for what purpose?",
        "Summarize the reranking strategy: BGE vs ColBERT",
    ]

    results: List[AlgorithmBenchmark] = []
    for q in queries:
        t = time.monotonic()
        try:
            decomp = qd.decompose(q)
            lat = (time.monotonic() - t) * 1000
            results.append(AlgorithmBenchmark(
                name=f"decompose: {q[:50]}",
                category="decomposer",
                latency_ms=lat,
                success=True,
                details={
                    "tier": decomp.tier.name,
                    "sub_questions": len(decomp.sub_questions),
                    "is_complex": decomp.is_complex,
                    "keywords": len(decomp.keywords),
                },
            ))
        except Exception as e:
            lat = (time.monotonic() - t) * 1000
            results.append(AlgorithmBenchmark(
                name=f"decompose: {q[:50]}",
                category="decomposer",
                latency_ms=lat,
                success=False,
                details={"error": str(e)},
            ))
    return results


async def _bench_grafeo_algos() -> List[AlgorithmBenchmark]:
    """Benchmark Grafeo native algorithms via direct Cypher calls."""
    results: List[AlgorithmBenchmark] = []
    async with httpx.AsyncClient(timeout=10.0) as client:
        setup_stmts = [
            "MERGE (a:BenchNode {id: 'bn_1', name: 'A', namespace: 'bench_algo'})",
            "MERGE (b:BenchNode {id: 'bn_2', name: 'B', namespace: 'bench_algo'})",
            "MERGE (c:BenchNode {id: 'bn_3', name: 'C', namespace: 'bench_algo'})",
            "MERGE (d:BenchNode {id: 'bn_4', name: 'D', namespace: 'bench_algo'})",
            "MERGE (e:BenchNode {id: 'bn_5', name: 'E', namespace: 'bench_algo'})",
            "MATCH (a:BenchNode {id:'bn_1'}),(b:BenchNode {id:'bn_2'}) MERGE (a)-[:BENCH_REL]->(b)",
            "MATCH (b:BenchNode {id:'bn_2'}),(c:BenchNode {id:'bn_3'}) MERGE (b)-[:BENCH_REL]->(c)",
            "MATCH (c:BenchNode {id:'bn_3'}),(d:BenchNode {id:'bn_4'}) MERGE (c)-[:BENCH_REL]->(d)",
            "MATCH (d:BenchNode {id:'bn_4'}),(e:BenchNode {id:'bn_5'}) MERGE (d)-[:BENCH_REL]->(e)",
            "MATCH (e:BenchNode {id:'bn_5'}),(a:BenchNode {id:'bn_1'}) MERGE (e)-[:BENCH_REL]->(a)",
        ]
        for cypher in setup_stmts:
            try:
                await client.post(f"{SERVICES['grafeo']}/cypher", json={"query": cypher})
            except Exception:
                pass

        algos = [
            ("PageRank",
             "CALL algo.pagerank() YIELD nodeId, score RETURN nodeId, score LIMIT 10"),
            ("Louvain",
             "CALL algo.louvain() YIELD nodeId, communityId RETURN nodeId, communityId LIMIT 10"),
            ("ConnectedComponents",
             "CALL algo.connected_components() YIELD nodeId, componentId "
             "RETURN nodeId, componentId LIMIT 10"),
            ("BFS",
             "MATCH (start:BenchNode {id:'bn_1'}) "
             "MATCH (start)-[*1..3]-(end) RETURN DISTINCT end.id, end.name LIMIT 10"),
        ]
        for algo_name, cypher in algos:
            t = time.monotonic()
            try:
                r = await client.post(
                    f"{SERVICES['grafeo']}/cypher", json={"query": cypher})
                lat = (time.monotonic() - t) * 1000
                data = r.json() if r.status_code == 200 else {}
                row_count = len(data.get("rows", []))
                results.append(AlgorithmBenchmark(
                    name=algo_name, category="grafeo",
                    latency_ms=lat, success=r.status_code == 200,
                    details={"rows": row_count, "status": r.status_code},
                ))
            except Exception as e:
                lat = (time.monotonic() - t) * 1000
                results.append(AlgorithmBenchmark(
                    name=algo_name, category="grafeo",
                    latency_ms=lat, success=False,
                    details={"error": str(e)},
                ))

        try:
            await client.post(f"{SERVICES['grafeo']}/cypher", json={
                "query": "MATCH (n:BenchNode {namespace: 'bench_algo'}) DETACH DELETE n"
            })
        except Exception:
            pass

    return results


async def _bench_agree_loop() -> List[AlgorithmBenchmark]:
    """Benchmark AgREE loop evaluations."""
    from core.agree_loop import AgREELoop, AgREEConfig
    from core.local_graph_builder import LocalGraphAnalysis
    from core.query_decomposer import SubQuestion

    results: List[AlgorithmBenchmark] = []

    test_cases = [
        ("well_connected", 10, 1,
         [{"id": 0, "members": ["A", "B", "C", "D"]}],
         [{"entity": "A", "chunks": ["c1", "c2"]}],
         "SUFFICIENT"),
        ("disconnected", 10, 5, [], [], "GAPS_FOUND"),
        ("partial_coverage", 8, 2,
         [{"id": 0, "members": ["A"]}], [], "GAPS_FOUND"),
        ("good_bridges", 6, 1,
         [{"id": 0, "members": ["A", "B"]}],
         [{"entity": "A", "chunks": ["c1", "c2"]},
          {"entity": "B", "chunks": ["c2", "c3"]}],
         "SUFFICIENT"),
        ("empty_graph", 0, 0, [], [], "SUFFICIENT"),
        ("large_well_connected", 20, 1,
         [{"id": 0, "members": [f"N{i}" for i in range(20)]}],
         [{"entity": f"N{i}", "chunks": [f"c{i}"]} for i in range(5)],
         "SUFFICIENT"),
        ("many_components", 15, 8,
         [{"id": i, "members": [f"N{i}"]} for i in range(8)],
         [], "GAPS_FOUND"),
        ("weak_bridges", 10, 2,
         [{"id": 0, "members": ["A", "B", "C"]}],
         [{"entity": "A", "chunks": ["c1"]}],
         "GAPS_FOUND"),
        ("strong_coverage", 12, 1,
         [{"id": 0, "members": ["MultiplexMemory", "Qdrant", "Grafeo"]}],
         [{"entity": "MultiplexMemory", "chunks": ["c1", "c2"]}],
         "SUFFICIENT"),
        ("no_keywords", 5, 1,
         [{"id": 0, "members": ["X", "Y"]}], [], "GAPS_FOUND"),
    ]

    keywords = ["MultiplexMemory", "Qdrant", "Grafeo"]
    sub_qs = [SubQuestion(text="What is MultiplexMemory?", keywords=["MultiplexMemory"])]

    for name, nc, cc, comms, bridges, expected in test_cases:
        agree = AgREELoop(AgREEConfig())
        analysis = LocalGraphAnalysis(
            namespace=f"test_{name}",
            node_count=nc,
            edge_count=nc * 2,
            connected_components=cc,
            communities=comms,
            pagerank_top=[
                {"node_id": m, "score": 0.1}
                for c in comms for m in c.get("members", [])[:3]
            ],
            betweenness_top=[],
            evidence_chains=bridges,
            bridges=[],
        )
        t = time.monotonic()
        result = agree.evaluate(analysis, sub_qs, keywords)
        lat = (time.monotonic() - t) * 1000
        matched = result.verdict.name == expected
        results.append(AlgorithmBenchmark(
            name=f"agree_{name}",
            category="agree",
            latency_ms=lat,
            success=matched,
            details={
                "verdict": result.verdict.name,
                "expected": expected,
                "coverage": round(result.coverage_score, 3),
            },
        ))

    return results


async def _bench_qdrant_modes() -> List[AlgorithmBenchmark]:
    """Benchmark Qdrant search modes (dense, sparse/FTS, hybrid)."""
    results: List[AlgorithmBenchmark] = []
    test_queries = [
        "MultiplexMemory layers",
        "AgREE self-reflection loop",
        "graph seeded retrieval pipeline",
    ]

    try:
        from core.embedding_client import EmbeddingClient
        from core.qdrant_client import QdrantClientWrapper

        emb = EmbeddingClient()
        qdrant = QdrantClientWrapper()

        for q in test_queries:
            embeddings = await emb.get_embeddings([q])
            if not embeddings:
                continue

            t = time.monotonic()
            try:
                sr = await qdrant.search(
                    namespace="sota_benchmark", query_vector=embeddings[0], limit=5)
                lat = (time.monotonic() - t) * 1000
                results.append(AlgorithmBenchmark(
                    name=f"qdrant_dense: {q[:40]}",
                    category="qdrant", latency_ms=lat, success=True,
                    details={"hits": len(sr)},
                ))
            except Exception as e:
                lat = (time.monotonic() - t) * 1000
                results.append(AlgorithmBenchmark(
                    name=f"qdrant_dense: {q[:40]}",
                    category="qdrant", latency_ms=lat, success=False,
                    details={"error": str(e)},
                ))

        await emb.close()
    except Exception as e:
        results.append(AlgorithmBenchmark(
            name="qdrant_init", category="qdrant",
            latency_ms=0, success=False,
            details={"error": str(e)},
        ))

    return results


# ---------------------------------------------------------------------------
# Report printing
# ---------------------------------------------------------------------------

def print_full_report(report: FullBenchmarkReport) -> None:
    """Print comprehensive console report."""
    print("\n" + "=" * 70)
    print("  SOTA Integration Benchmark Report")
    print(f"  {report.timestamp}")
    print(f"  Total Duration: {report.total_duration_ms:.0f}ms")
    print("=" * 70)

    # Service health (items are dicts after asdict() in phase 1)
    print("\n  Service Health:")
    for s in report.service_health:
        if isinstance(s, dict):
            avail = s.get("available", False)
            lat_val = s.get("latency_ms", 0)
            sname = s.get("name", "?")
            surl = s.get("url", "?")
        else:
            avail, lat_val, sname, surl = s.available, s.latency_ms, s.name, s.url
        icon = "[OK]" if avail else "[FAIL]"
        lat = f" ({lat_val:.0f}ms)" if avail and lat_val > 0 else ""
        print(f"    {icon} {sname}: {surl}{lat}")

    # Phase summary
    print("\n  Phase Summary:")
    for p in report.phases:
        icons = {"passed": "[OK]", "failed": "[FAIL]", "skipped": "[SKIP]"}
        icon = icons.get(p.status, "[ ? ]")
        print(f"    {icon} Phase {p.phase}: {p.name} ({p.duration_ms:.0f}ms)")
        for err in p.errors:
            print(f"          Error: {err}")

    # Algorithm benchmarks
    if report.algorithm_benchmarks:
        print("\n  Algorithm Micro-Benchmarks:")
        by_category: Dict[str, List[Any]] = {}
        for ab in report.algorithm_benchmarks:
            item = ab if isinstance(ab, dict) else asdict(ab)
            by_category.setdefault(item["category"], []).append(item)
        for cat, benchmarks in sorted(by_category.items()):
            lats = [b["latency_ms"] for b in benchmarks]
            ok = sum(1 for b in benchmarks if b["success"])
            avg_lat = sum(lats) / len(lats) if lats else 0
            p50 = sorted(lats)[len(lats) // 2] if lats else 0
            print(f"    {cat}: {ok}/{len(benchmarks)} passed, "
                  f"avg={avg_lat:.1f}ms, "
                  f"p50={p50:.1f}ms, "
                  f"max={max(lats):.1f}ms" if lats else f"    {cat}: no data")

    # Graph-RAG query results
    if report.graph_rag_results:
        print("\n  Graph-RAG Query Results:")
        for r in report.graph_rag_results:
            level = r.get("level", "?")
            lat = r.get("total_ms", 0)
            entities = r.get("expected_entity_hits", 0)
            verdict = r.get("agree_verdict", "?")
            query_text = r.get("query", "")[:60]
            print(f"    L{level}: {query_text}... "
                  f"({lat}ms, {entities} entities, {verdict})")

    # Multi-turn scores
    if report.multi_turn_results:
        print("\n  Multi-Turn Judge Scores:")
        scenarios = report.multi_turn_results.get("scenarios", [])
        for s in scenarios:
            score = s.get("aggregate_score", 0)
            name = s.get("scenario_name", "?")
            turns = len(s.get("turns", []))
            print(f"    {name}: {score:.2f} ({turns} turns)")

    # Ablation
    if report.ablation_results:
        print("\n  Ablation (Full vs Vector-Only):")
        for c in report.ablation_results.get("comparisons", []):
            qid = c.get("query_id", "?")
            lift = c.get("graph_lift", 0)
            sign = "+" if lift >= 0 else ""
            print(f"    {qid}: full={c.get('full_hits',0)} vec={c.get('vec_hits',0)} "
                  f"lift={sign}{lift}")

    # Prometheus deltas
    if report.prometheus_deltas:
        print("\n  Prometheus Deltas:")
        for source, info in report.prometheus_deltas.items():
            changed = info.get("changed_metrics", 0) if isinstance(info, dict) else 0
            counters = info.get("counters_incremented", 0) if isinstance(info, dict) else 0
            print(f"    {source}: {changed} changed, {counters} counters incremented")

    # Summary
    print("\n  Overall Summary:")
    for k, v in report.summary.items():
        print(f"    {k}: {v}")

    print("\n" + "=" * 70)


# ---------------------------------------------------------------------------
# Orchestrator
# ---------------------------------------------------------------------------

async def run_full_benchmark(
    phases: Optional[List[int]] = None,
    use_llm_judge: bool = False,
    output_path: Optional[str] = None,
) -> FullBenchmarkReport:
    """Run the complete 10-phase benchmark."""
    from prometheus_collector import PrometheusCollector

    t_start = time.monotonic()
    all_phases = phases or list(range(1, 11))

    report = FullBenchmarkReport(
        timestamp=datetime.utcnow().isoformat(),
        total_duration_ms=0,
        phases=[],
        service_health=[],
        algorithm_benchmarks=[],
        graph_rag_results=[],
        multi_turn_results=None,
        prometheus_deltas=None,
        ingestion_metrics=None,
        ablation_results=None,
    )

    collector = PrometheusCollector()

    if 1 in all_phases:
        _LOG.info(">>> Phase 1: Service Health Check")
        phase_result = await run_phase_1()
        report.phases.append(phase_result)
        report.service_health = phase_result.details.get("services", [])

    if 2 in all_phases:
        _LOG.info(">>> Phase 2: Ingest Benchmark Document")
        phase_result = await run_phase_2()
        report.phases.append(phase_result)

    if 3 in all_phases:
        _LOG.info(">>> Phase 3: Prometheus Baseline")
        phase_result = await run_phase_3(collector)
        report.phases.append(phase_result)

    if 4 in all_phases:
        _LOG.info(">>> Phase 4: Graph-RAG Queries")
        phase_result = await run_phase_4()
        report.phases.append(phase_result)
        report.graph_rag_results = phase_result.details.get("results", [])

    if 5 in all_phases:
        _LOG.info(">>> Phase 5: Multi-Turn LLM-as-Judge")
        phase_result = await run_phase_5(use_llm_judge)
        report.phases.append(phase_result)
        report.multi_turn_results = phase_result.details.get("report")

    if 6 in all_phases:
        _LOG.info(">>> Phase 6: Ablation Study")
        phase_result = await run_phase_6()
        report.phases.append(phase_result)
        report.ablation_results = phase_result.details.get("ablation")

    if 7 in all_phases:
        _LOG.info(">>> Phase 7: Prometheus Post-Benchmark")
        phase_result = await run_phase_7(collector)
        report.phases.append(phase_result)
        report.prometheus_deltas = phase_result.details.get("deltas")

    if 8 in all_phases:
        _LOG.info(">>> Phase 8: Ingestion Service Metrics")
        phase_result = await run_phase_8()
        report.phases.append(phase_result)
        report.ingestion_metrics = phase_result.details.get("metrics")

    if 9 in all_phases:
        _LOG.info(">>> Phase 9: Algorithm Micro-Benchmarks")
        phase_result = await run_phase_9()
        report.phases.append(phase_result)
        report.algorithm_benchmarks = phase_result.details.get("benchmarks", [])

    report.total_duration_ms = (time.monotonic() - t_start) * 1000

    passed = sum(1 for p in report.phases if p.status == "passed")
    failed = sum(1 for p in report.phases if p.status == "failed")
    skipped = sum(1 for p in report.phases if p.status == "skipped")
    algo_benchmarks = report.algorithm_benchmarks
    algo_ok = sum(1 for b in algo_benchmarks
                  if (b.get("success") if isinstance(b, dict) else b.success))
    report.summary = {
        "phases_passed": passed,
        "phases_failed": failed,
        "phases_skipped": skipped,
        "total_phases": len(report.phases),
        "algorithm_benchmarks_passed": algo_ok,
        "algorithm_benchmarks_total": len(algo_benchmarks),
        "overall_status": "PASSED" if failed == 0 else "FAILED",
    }

    if 10 in all_phases:
        _LOG.info(">>> Phase 10: Report Generation")
        report.phases.append(await run_phase_10(report))

    print_full_report(report)

    if output_path:
        save_report(report, output_path)

    return report


def save_report(report: FullBenchmarkReport, path: str) -> None:
    """Save report as JSON."""
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    data = asdict(report)
    Path(path).write_text(
        json.dumps(data, indent=2, default=str), encoding="utf-8")
    print(f"\n  Report saved to: {path}")


def main() -> None:
    import argparse

    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    )

    parser = argparse.ArgumentParser(description="SOTA Full Benchmark Orchestrator")
    parser.add_argument(
        "--phases", type=str, default=None,
        help="Comma-separated phase numbers (e.g. 1,4,9)")
    parser.add_argument(
        "--output", type=str, default=None,
        help="Output JSON path")
    parser.add_argument(
        "--llm-judge", action="store_true",
        help="Use LLM for scoring in Phase 5")
    args = parser.parse_args()

    phases = None
    if args.phases:
        phases = [int(p.strip()) for p in args.phases.split(",")]

    asyncio.run(run_full_benchmark(
        phases=phases,
        use_llm_judge=args.llm_judge,
        output_path=args.output,
    ))


if __name__ == "__main__":
    main()
