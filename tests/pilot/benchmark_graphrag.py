# -*- coding: utf-8 -*-
"""Graph-RAG benchmark runner.

8 queries across 4 difficulty levels (L1-L4) against sota-hybrid-memory.md.
Measures: latency, decomposition quality, graph analytics, AgREE coverage,
evidence chains, and optionally ablation (graph vs. vector only).
"""
import sys, os, json, asyncio, time, logging
from pathlib import Path
from dataclasses import dataclass, field, asdict
from typing import List, Dict, Any, Optional

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "services", "ingestion_service"))

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
_LOG = logging.getLogger("benchmark_graphrag")

NAMESPACE = "sota_benchmark"
RESULTS_DIR = Path(__file__).resolve().parent / "benchmark_results"


@dataclass
class BenchmarkQuery:
    id: str
    level: str
    query: str
    expected_entities: List[str] = field(default_factory=list)
    expected_topics: List[str] = field(default_factory=list)


@dataclass
class BenchmarkResult:
    query_id: str
    level: str
    query: str
    total_ms: int = 0
    decompose_count: int = 0
    decompose_tier: str = ""
    keywords: List[str] = field(default_factory=list)
    passage_count: int = 0
    graph_node_count: int = 0
    graph_edge_count: int = 0
    connected_components: int = 0
    community_count: int = 0
    evidence_chain_count: int = 0
    agree_verdict: str = ""
    agree_iterations: int = 0
    agree_coverage: float = 0.0
    gap_count: int = 0
    graph_seed_count: int = 0
    expected_entity_hits: int = 0
    expected_entity_total: int = 0
    error: Optional[str] = None


# ── Benchmark queries ──────────────────────────────────────────────────

QUERIES: List[BenchmarkQuery] = [
    # L1: Single-fact retrieval
    BenchmarkQuery(
        id="L1_01", level="L1",
        query="What backend types does MultiplexMemory support?",
        expected_entities=["MultiplexMemory", "SQLite", "Qdrant", "Grafeo"],
        expected_topics=["memory layers"],
    ),
    BenchmarkQuery(
        id="L1_02", level="L1",
        query="What embedding model does the Embedding Hub use for reranking?",
        expected_entities=["BGE", "bge-reranker"],
        expected_topics=["reranking", "embedding"],
    ),
    # L2: Multi-fact / comparison
    BenchmarkQuery(
        id="L2_01", level="L2",
        query="Compare the Static Schema Graph and the Dynamic Local Graph: when is each built and what data do they contain?",
        expected_entities=["Grafeo", "SchemaGraphBuilder", "LocalGraphBuilder"],
        expected_topics=["dual-graph", "static", "dynamic"],
    ),
    BenchmarkQuery(
        id="L2_02", level="L2",
        query="What algorithms does Qdrant provide for hybrid search and how are they used in the retrieval pipeline?",
        expected_entities=["Qdrant", "BM25", "RRF", "MMR"],
        expected_topics=["hybrid search", "retrieval"],
    ),
    # L3: Multi-hop reasoning
    BenchmarkQuery(
        id="L3_01", level="L3",
        query="Trace the data flow from document ingestion through entity extraction to graph-seeded retrieval. Which components and protocols are involved at each step?",
        expected_entities=["SchemaGraphBuilder", "Grafeo", "Qdrant", "gRPC"],
        expected_topics=["ingestion", "extraction", "retrieval"],
    ),
    BenchmarkQuery(
        id="L3_02", level="L3",
        query="How does the AgREE self-reflection loop detect context gaps, and what Grafeo algorithms does it use for evaluation?",
        expected_entities=["AgREE", "Grafeo", "PageRank", "Louvain"],
        expected_topics=["self-reflection", "evaluation", "graph analytics"],
    ),
    # L4: Synthesis / conditional reasoning
    BenchmarkQuery(
        id="L4_01", level="L4",
        query="If Grafeo is unavailable, which components of the Graph-RAG pipeline degrade and what fallback strategies exist? How would this affect query decomposition and evidence chains?",
        expected_entities=["Grafeo", "LocalGraphBuilder", "AgREE", "Qdrant"],
        expected_topics=["fallback", "degradation", "resilience"],
    ),
    BenchmarkQuery(
        id="L4_02", level="L4",
        query="Design a minimal test scenario that exercises the core SOTA hybrid memory layers (SQLite, Qdrant, Grafeo, KnowledgeGraph), both graphs, the BGE reranker, and the AgREE loop. What would the expected evidence chain look like?",
        expected_entities=["MultiplexMemory", "SQLite", "Qdrant", "Grafeo", "KnowledgeGraph", "BGE", "AgREE"],
        expected_topics=["testing", "evidence chains", "integration"],
    ),
]


# ── Runner ─────────────────────────────────────────────────────────────

async def run_query(query: BenchmarkQuery, base_url: str) -> BenchmarkResult:
    """Execute a single benchmark query against the /v1/query endpoint."""
    import httpx

    result = BenchmarkResult(
        query_id=query.id, level=query.level, query=query.query,
        expected_entity_total=len(query.expected_entities),
    )

    t0 = time.monotonic()
    try:
        async with httpx.AsyncClient(timeout=60.0) as client:
            resp = await client.post(
                f"{base_url}/v1/query",
                json={
                    "query": query.query,
                    "namespace": NAMESPACE,
                    "top_k": 10,
                    "max_agree_iterations": 3,
                    "include_analysis": True,
                },
            )
            resp.raise_for_status()
            data = resp.json()

        result.total_ms = data.get("total_ms", int((time.monotonic() - t0) * 1000))
        result.decompose_count = len(data.get("sub_questions", []))
        result.keywords = data.get("keywords", [])
        result.passage_count = len(data.get("passages", []))
        result.graph_seed_count = len(data.get("graph_seeds", []))

        analysis = data.get("analysis", {})
        result.graph_node_count = analysis.get("node_count", 0)
        result.graph_edge_count = analysis.get("edge_count", 0)
        result.connected_components = analysis.get("connected_components", 0)
        result.community_count = analysis.get("communities", 0)
        result.evidence_chain_count = len(data.get("evidence_chains", []))

        agree = data.get("agree", {})
        result.agree_verdict = agree.get("verdict", "")
        result.agree_iterations = agree.get("iterations", 0)
        result.agree_coverage = agree.get("coverage_score", 0.0)
        result.gap_count = len(agree.get("gaps", []))

        all_text = json.dumps(data).lower()
        hits = sum(1 for e in query.expected_entities if e.lower() in all_text)
        result.expected_entity_hits = hits

    except Exception as e:
        result.total_ms = int((time.monotonic() - t0) * 1000)
        result.error = str(e)
        _LOG.error("Query %s failed: %s", query.id, e)

    return result


async def run_benchmark(base_url: str = "http://localhost:8888"):
    """Run all benchmark queries and produce a report."""
    _LOG.info("=== Graph-RAG Benchmark ===")
    _LOG.info("Endpoint: %s", base_url)
    _LOG.info("Namespace: %s", NAMESPACE)
    _LOG.info("Queries: %d", len(QUERIES))

    results: List[BenchmarkResult] = []

    for q in QUERIES:
        _LOG.info("[%s] %s: %s", q.level, q.id, q.query[:60])
        r = await run_query(q, base_url)

        status = "OK" if not r.error else f"FAIL: {r.error[:50]}"
        _LOG.info("  -> %s | %dms | passages=%d nodes=%d edges=%d agree=%s coverage=%.2f entities=%d/%d",
                  status, r.total_ms, r.passage_count, r.graph_node_count,
                  r.graph_edge_count, r.agree_verdict, r.agree_coverage,
                  r.expected_entity_hits, r.expected_entity_total)
        results.append(r)

    print_report(results)
    save_report(results)
    return results


def print_report(results: List[BenchmarkResult]):
    """Print a summary table."""
    print("\n" + "=" * 90)
    print("GRAPH-RAG BENCHMARK REPORT")
    print("=" * 90)
    print(f"{'ID':<8} {'Lvl':<4} {'ms':>6} {'Pass':>5} {'Nodes':>6} {'CC':>3} "
          f"{'AgREE':>8} {'Cov':>5} {'Hits':>8} {'Err':<6}")
    print("-" * 90)

    for r in results:
        err = "Y" if r.error else ""
        hit_str = f"{r.expected_entity_hits}/{r.expected_entity_total}"
        print(f"{r.query_id:<8} {r.level:<4} {r.total_ms:>6} {r.passage_count:>5} "
              f"{r.graph_node_count:>6} {r.connected_components:>3} "
              f"{r.agree_verdict:>8} {r.agree_coverage:>5.2f} {hit_str:>8} {err:<6}")

    print("-" * 90)

    by_level: Dict[str, List[BenchmarkResult]] = {}
    for r in results:
        by_level.setdefault(r.level, []).append(r)

    print("\nPer-level summary:")
    for lvl in sorted(by_level.keys()):
        lvl_results = by_level[lvl]
        avg_ms = sum(r.total_ms for r in lvl_results) / len(lvl_results)
        avg_cov = sum(r.agree_coverage for r in lvl_results) / len(lvl_results)
        total_hits = sum(r.expected_entity_hits for r in lvl_results)
        total_expected = sum(r.expected_entity_total for r in lvl_results)
        hit_rate = total_hits / total_expected if total_expected > 0 else 0
        errors = sum(1 for r in lvl_results if r.error)
        print(f"  {lvl}: avg_ms={avg_ms:.0f} avg_coverage={avg_cov:.2f} "
              f"entity_hit_rate={hit_rate:.1%} errors={errors}")

    overall_ms = sum(r.total_ms for r in results) / len(results) if results else 0
    overall_cov = sum(r.agree_coverage for r in results) / len(results) if results else 0
    total_errors = sum(1 for r in results if r.error)
    print(f"\n  Overall: avg_ms={overall_ms:.0f} avg_coverage={overall_cov:.2f} errors={total_errors}/{len(results)}")
    print("=" * 90)


def save_report(results: List[BenchmarkResult]):
    """Save results to JSON."""
    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    ts = time.strftime("%Y%m%d_%H%M%S")
    path = RESULTS_DIR / f"benchmark_{ts}.json"

    data = {
        "timestamp": ts,
        "namespace": NAMESPACE,
        "query_count": len(results),
        "results": [asdict(r) for r in results],
    }

    path.write_text(json.dumps(data, indent=2, ensure_ascii=False), encoding="utf-8")
    _LOG.info("Report saved to %s", path)


# ── Ablation: vector-only baseline ────────────────────────────────────

async def run_ablation_vector_only(base_url: str = "http://localhost:8888"):
    """Run same queries with graph features disabled (vector search only).
    
    Compares with full pipeline to measure graph contribution.
    """
    import httpx

    _LOG.info("=== Ablation: Vector-Only Baseline ===")
    results_full: List[BenchmarkResult] = []
    results_vector: List[BenchmarkResult] = []

    for q in QUERIES[:4]:
        r_full = await run_query(q, base_url)
        results_full.append(r_full)

        r_vector = BenchmarkResult(
            query_id=q.id + "_vec", level=q.level, query=q.query,
            expected_entity_total=len(q.expected_entities),
        )

        t0 = time.monotonic()
        try:
            from core.embedding_client import EmbeddingClient
            from core.qdrant_client import QdrantClientWrapper

            emb = EmbeddingClient()
            qdrant = QdrantClientWrapper()
            embeddings = await emb.get_embeddings([q.query])
            if embeddings:
                search_results = await qdrant.search(
                    namespace=NAMESPACE, query_vector=embeddings[0], limit=10,
                )
                r_vector.passage_count = len(search_results)
                all_text = json.dumps(search_results).lower()
                r_vector.expected_entity_hits = sum(
                    1 for e in q.expected_entities if e.lower() in all_text
                )
            r_vector.total_ms = int((time.monotonic() - t0) * 1000)
            await emb.close()
        except Exception as e:
            r_vector.total_ms = int((time.monotonic() - t0) * 1000)
            r_vector.error = str(e)

        results_vector.append(r_vector)

    print("\n--- Ablation: Full Pipeline vs. Vector-Only ---")
    print(f"{'ID':<8} {'Full ms':>8} {'Vec ms':>8} {'Full Hits':>10} {'Vec Hits':>10} {'Graph Lift':>11}")
    for rf, rv in zip(results_full, results_vector):
        lift = rf.expected_entity_hits - rv.expected_entity_hits
        print(f"{rf.query_id:<8} {rf.total_ms:>8} {rv.total_ms:>8} "
              f"{rf.expected_entity_hits}/{rf.expected_entity_total:>4} "
              f"{rv.expected_entity_hits}/{rv.expected_entity_total:>4} "
              f"{'+' if lift >= 0 else ''}{lift:>10}")


# ── Main ──────────────────────────────────────────────────────────────

async def main():
    import argparse
    parser = argparse.ArgumentParser(description="Graph-RAG Benchmark Runner")
    parser.add_argument("--url", default="http://localhost:8888", help="Ingestion service base URL")
    parser.add_argument("--ablation", action="store_true", help="Run ablation study (vector-only baseline)")
    args = parser.parse_args()

    await run_benchmark(args.url)

    if args.ablation:
        await run_ablation_vector_only(args.url)


if __name__ == "__main__":
    asyncio.run(main())
